//! Floating point on the processor: the instructions of [`Float`] and the helpers only they use
//! (the long float operand, the result and compare CCs, the conversions to and from binary
//! and packed, the non-finite results).

use super::delegated::Delegated;
use crate::decode::types::Reg;
use super::observe::Observer;
use crate::decode::types::Cc;
use super::{prog, Bus, Fault, SysImpi, M32, R};
use crate::address::VirtualAddress;
use crate::decode::float::Float;
use crate::decode::types::{FloatReg, Imm8, Storage};
use super::linkage::SvlOperands;

/// The fraction's leftmost bit of a long float: on in a masked (quiet) not-a-number, off in an
/// unmasked one.
const QUIET_NAN_BIT: u64 = 0x0008_0000_0000_0000;

/// The sign bit of a long float.
const SIGN_BIT: u64 = 0x8000_0000_0000_0000;

/// The masked not-a-number an invalid operation not caused by a not-a-number operand gives: a
/// fraction of a 1 in its leftmost bit and zeros (SC21-9037 p.6-19).
const DEFAULT_NAN: u64 = 0x7FF8_0000_0000_0000;

/// `x` rounded to the nearest integer, a tie to the even one (IEEE roundTiesToEven).
fn round_half_even(x: f64) -> f64 {
    if (x - x.trunc()).abs() == 0.5 {
        2.0 * (x / 2.0).round()
    } else {
        x.round()
    }
}

/// How a conversion to an integer or a packed decimal rounds: one of the task's four rounding
/// modes (SC21-9037-03 ch.6: nearest with ties to even, toward zero, toward positive infinity,
/// toward negative infinity), decimal round (add a half away from zero, then truncate: the
/// conversions' option bit 8), or truncation toward zero (CVLFBT, and the task's toward-zero
/// mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rounding {
    Nearest,
    Decimal,
    Truncate,
    Up,
    Down,
}

impl Rounding {
    /// The rounding mode in the TDE's computational attributes (TDE +A0 bits 1-2, SC21-9037-03
    /// ch.5): 00 toward positive infinity, 01 toward negative infinity, 10 toward zero, 11 to
    /// nearest.  SSCA (`BE e8`) sets it.
    const fn of_attributes(a0: u8) -> Rounding {
        match a0 & 0x60 {
            0x00 => Rounding::Up,
            0x20 => Rounding::Down,
            0x40 => Rounding::Truncate,
            _ => Rounding::Nearest,
        }
    }
    fn apply(self, v: f64) -> f64 {
        match self {
            Rounding::Nearest => round_half_even(v),
            Rounding::Decimal => (v + 0.5f64.copysign(v)).trunc(),
            Rounding::Truncate => v.trunc(),
            Rounding::Up => v.ceil(),
            Rounding::Down => v.floor(),
        }
    }
    /// Whether a decimal magnitude, cut short by dropping the digits `rest`, steps up by one in
    /// its last kept digit: `neg` the value's sign, `odd` whether the last kept digit is odd (a
    /// tie to nearest goes to the even one).  Decimal round adds 5 in the first dropped digit.
    fn rounds_up(self, neg: bool, odd: bool, rest: &[u8]) -> bool {
        let inexact = rest.iter().any(|&d| d != 0);
        match (self, rest.split_first()) {
            (_, None) => false,
            (Rounding::Decimal, Some((&first, _))) => first >= 5,
            (Rounding::Truncate, _) => false,
            (Rounding::Up, _) => !neg && inexact,
            (Rounding::Down, _) => neg && inexact,
            (Rounding::Nearest, Some((&first, tail))) => first > 5 || (first == 5 && (odd || tail.iter().any(|&d| d != 0))),
        }
    }
}

/// The decimal form of the finite `v`: (exponent, significand, negative), the significand
/// `digits` digits with one integer digit (as an integer of those digits, so that |v| is about
/// significand * 10**(exponent - digits + 1)), rounded by `rounding` from `v`'s exact decimal
/// value; zero gives exponent 0, significand 0.
fn decimal_form(v: f64, digits: usize, rounding: Rounding) -> (i64, u128, bool) {
    let neg = v.is_sign_negative();
    if v == 0.0 {
        return (0, 0, neg);
    }
    // every binary float has a finite decimal expansion: 767 significant digits at most
    let text = format!("{:.800e}", v.abs());
    let (mant, exp) = text.split_once('e').expect("the e format has an exponent");
    let mut exp: i64 = exp.parse().expect("the e format's exponent");
    let all: Vec<u8> = mant.bytes().filter(u8::is_ascii_digit).map(|c| c - b'0').collect();
    let (kept, rest) = all.split_at(digits.min(all.len()));
    let mut sig = kept.iter().fold(0u128, |s, &d| s * 10 + d as u128);
    let up = rounding.rounds_up(neg, sig % 2 == 1, rest);
    sig *= 10u128.pow((digits - kept.len()) as u32);
    if up {
        sig += 1;
        if sig == 10u128.pow(digits as u32) {
            sig /= 10;
            exp += 1;
        }
    }
    (exp, sig, neg)
}

/// The finite `v` as a packed-decimal magnitude of `total` digits, `frac` of them fraction
/// (each 0..=31): `v`'s exact decimal value cut to `frac` fraction digits and rounded
/// by `rounding`; `None` when a nonzero integer digit does not fit.
fn fixed_form(v: f64, total: usize, frac: usize, rounding: Rounding) -> Option<u128> {
    // every binary float has a finite decimal expansion: 1074 fraction digits at most
    let text = format!("{:.1100}", v.abs());
    let (int, fraction) = text.split_once('.').expect("the fixed format has a point");
    let int = int.trim_start_matches('0').as_bytes();
    if int.len() > total.saturating_sub(frac) {
        return None;
    }
    let fraction: Vec<u8> = fraction.bytes().map(|c| c - b'0').collect();
    let (kept, rest) = fraction.split_at(frac);
    let mut m = int.iter().map(|c| c - b'0').chain(kept.iter().copied()).fold(0u128, |m, d| m * 10 + d as u128);
    if rounding.rounds_up(v.is_sign_negative(), m % 2 == 1, rest) {
        m += 1;
    }
    (m < 10u128.pow(total as u32)).then_some(m)
}

/// The float of width `w` nearest the decimal form: the significand digits `sig` (one integer
/// digit), of sign `neg`, times ten to `exp`.
fn decimal_form_value(w: Width, neg: bool, sig: &[u8], exp: i128) -> f64 {
    let digits: String = sig.iter().map(|&d| char::from(b'0' + d)).collect();
    // beyond these the value is an infinity or a zero whatever the digits
    let scale = (exp - (sig.len() as i128 - 1)).clamp(-100_000, 100_000);
    let text = format!("{}{digits}e{scale}", if neg { "-" } else { "" });
    match w {
        Width::Short => text.parse::<f32>().expect("a decimal literal") as f64,
        Width::Long => text.parse::<f64>().expect("a decimal literal"),
    }
}

/// Whether the nonzero decimal form `sig` (one integer digit) times ten to `exp` is below `t` in
/// magnitude, compared exactly (every float has a finite decimal expansion).
fn decimal_form_below(sig: &[u8], exp: i128, t: f64) -> bool {
    let lead = sig.iter().take_while(|&&d| d == 0).count();
    let mut d = &sig[lead..];
    while let [rest @ .., 0] = d {
        d = rest;
    }
    let text = format!("{:.800e}", t.abs());
    let (mant, te) = text.split_once('e').expect("the e format has an exponent");
    let te: i128 = te.parse().expect("the e format's exponent");
    let mut tv: Vec<u8> = mant.bytes().filter(u8::is_ascii_digit).map(|c| c - b'0').collect();
    while tv.last() == Some(&0) {
        tv.pop();
    }
    let e = exp - lead as i128;
    e < te || (e == te && d < tv.as_slice())
}

/// A float operand's width: short (IEEE single, 4 bytes, the arithmetic's result rounded to
/// single) or long (double, 8 bytes).  Every storage form comes in both widths, AE the short
/// group and CE the long; the register forms carry the width in the extender.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Width {
    Short,
    Long,
}

impl Width {
    /// The width of a float instruction.
    fn of(insn: Float) -> Width {
        use Float::*;
        match insn {
            Csfr { .. } | Asfr { .. } | Ssfr { .. } | Msfr { .. } | Dsfr { .. } | Sqrsfr { .. } | Cpsfr { .. } => Width::Short,
            Csfrs { .. } | Asfrs { .. } | Ssfrs { .. } | Msfrs { .. } | Dsfrs { .. } | Lsf { .. } | Stsf { .. } => Width::Short,
            Csf { .. } | Asf { .. } | Ssf { .. } | Msf { .. } | Dsf { .. } | Cvsfb { .. } | Cvbsf { .. } => Width::Short,
            Cvsfpd { .. } | Cvpdsf { .. } | Csfmf1 { .. } | Csfmf2 { .. } => Width::Short,
            Cvsfbt { .. } | Cvsfdf { .. } | Cvdfsf { .. } => Width::Short,
            _ => Width::Long,
        }
    }
    /// `short` for the short width, `long` for the long: the pair's names.
    const fn pick(self, short: &'static str, long: &'static str) -> &'static str {
        match self {
            Width::Short => short,
            Width::Long => long,
        }
    }
    /// `short` for the short width, `long` for the long: a pair of bit patterns.
    const fn pick_bits(self, short: u64, long: u64) -> u64 {
        match self {
            Width::Short => short,
            Width::Long => long,
        }
    }
    /// `short` for the short width, `long` for the long.
    const fn pick_f64(self, short: f64, long: f64) -> f64 {
        match self {
            Width::Short => short,
            Width::Long => long,
        }
    }
    /// The fraction of the float of this width whose bits are `b` (a short's in the low word).
    const fn fraction(self, b: u64) -> u64 {
        match self {
            Width::Short => b & 0x007F_FFFF,
            Width::Long => b & 0x000F_FFFF_FFFF_FFFF,
        }
    }
    /// The bits `b` of a not-a-number of this width with the fraction's leftmost bit on (made
    /// masked), as the value it reads as.
    fn masked_nan(self, b: u64) -> f64 {
        match self {
            Width::Short => f32::from_bits(b as u32 | 0x0040_0000) as f64,
            Width::Long => f64::from_bits(b | QUIET_NAN_BIT),
        }
    }
    /// The float of this width whose bits are `b`.
    fn of_bits(self, b: u64) -> f64 {
        match self {
            Width::Short => f32::from_bits(b as u32) as f64,
            Width::Long => f64::from_bits(b),
        }
    }
    /// `v` rounded to the width (a long value is already there).
    fn round(self, v: f64) -> f64 {
        match self {
            Width::Short => v as f32 as f64,
            Width::Long => v,
        }
    }
    /// A signed integer converted to the width: one rounding, to single or to double.
    fn of_i64(self, i: i64) -> f64 {
        match self {
            Width::Short => i as f32 as f64,
            Width::Long => i as f64,
        }
    }
}

/// The four arithmetic operations of the float groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arith {
    Add,
    Sub,
    Mul,
    Div,
}

impl Arith {
    fn apply(self, l: f64, r: f64) -> f64 {
        match self {
            Arith::Add => l + r,
            Arith::Sub => l - r,
            Arith::Mul => l * r,
            Arith::Div => l / r,
        }
    }
    /// The storage group's name (ASF..DSF, ALF..DLF) for the exception messages.
    const fn storage_name(self, w: Width) -> &'static str {
        match self {
            Arith::Add => w.pick("AE e1 ASF", "CE e1 ALF"),
            Arith::Sub => w.pick("AE e2 SSF", "CE e2 SLF"),
            Arith::Mul => w.pick("AE e3 MSF", "CE e3 MLF"),
            Arith::Div => w.pick("AE e4 DSF", "CE e4 DLF"),
        }
    }
}

impl<B: Bus, O: Observer> SysImpi<B, O> {
    pub(crate) fn exec_float(&mut self, insn: Float) -> R<()> {
        let w = Width::of(insn);
        match insn {
            Float::Csfr { f1, f2 }
            | Float::Asfr { f1, f2 }
            | Float::Ssfr { f1, f2 }
            | Float::Msfr { f1, f2 }
            | Float::Dsfr { f1, f2 }
            | Float::Lfr { f1, f2 }
            | Float::Clfr { f1, f2 }
            | Float::Alfr { f1, f2 }
            | Float::Slfr { f1, f2 }
            | Float::Mlfr { f1, f2 }
            | Float::Dlfr { f1, f2 } => self.float_rr(insn, f1, f2)?,
            // CPLFR / CPSFR Fn (0E.4 / 0E.5, complement long / short float register; this
            // crate's names): F(n) <- -F(n), the CC by the result as the float arithmetic's
            // (fcc); an AS/400 addition, its semantics from the licensed internal code's use.
            // TLFR, TSFR, SPLFR and LXSFR (0E.2, .3, .6, .8) follow; SPSFR and SETTM (0E.7, .B)
            // are not implemented.
            // SQRLFR / SQRSFR Fn (0E.0 / 0E.1): F(n) <- sqrt F(n), CC by the result (an AS/400
            // addition, its semantics from the licensed internal code's use).
            // The square root as CLFMF1's (SC21-9037 p.10-85): -0 gives -0, +infinity
            // +infinity; any other negative operand, or an unmasked not-a-number, is the
            // floating-point invalid operand exception (sqrt_invalid).
            Float::Sqrlfr { f } | Float::Sqrsfr { f } => {
                let a = f;
                let x0 = f64::from_bits(self.cpu.f[a.index()]);
                let name = w.pick("0E e1 SQRSFR", "0E e0 SQRLFR");
                let v = if x0.is_nan() {
                    if self.cpu.f[a.index()] & QUIET_NAN_BIT == 0 {
                        self.sqrt_invalid(name, x0, f64::from_bits(self.cpu.f[a.index()] | QUIET_NAN_BIT))?
                    } else {
                        x0
                    }
                } else if x0 < 0.0 {
                    self.sqrt_invalid(name, x0, f64::from_bits(DEFAULT_NAN))?
                } else {
                    x0.sqrt()
                };
                // a not-a-number keeps its bits
                let v = if v.is_nan() { v } else { w.round(v) };
                self.cpu.f[a.index()] = v.to_bits();
                self.cpu.cc = Self::fcc(v);
            }
            Float::Tlfr { f } => {
                // TLFR Fn (0E e2): the CC from F(n) against zero, as a compare: 0 zero (either
                // sign), 1 negative, 2 positive, 3 not a number; F(n) is not changed.
                self.cpu.cc = Self::fcmp(f64::from_bits(self.cpu.f[f.index()]), 0.0);
            }
            Float::Tsfr { f } => {
                // TSFR Fn (0E e3): TLFR on the short value LSF loaded; F(n) is not changed.  A
                // value no short holds stops the run: how the test reads it is not established.
                let v = self.short_in(f, "0E e3 TSFR")?;
                self.cpu.cc = Self::fcmp(v, 0.0);
            }
            Float::Lxsfr { f } => {
                // LXSFR Fn (0E e8): F(n) <- the short value in F(n), extended to long.  Registers
                // hold a short's value exactly, so F(n) keeps its bits; the CC is not changed.
                // A not-a-number stops the run, as LXSF's does.
                let v = self.short_in(f, "0E e8 LXSFR")?;
                if v.is_nan() {
                    return Err(Fault::NotImpl(format!("0E e8 LXSFR of a not-a-number (F{:X})", f.number())));
                }
            }
            Float::Splfr { f } => {
                // SPLFR Fn (0E e6): F(n) <- |F(n)|, the sign bit cleared; the CC is not changed.
                self.cpu.f[f.index()] &= !SIGN_BIT;
            }
            Float::Lxsf { f, op } => self.lxsf(f, op)?,
            Float::Strf { f, op } => self.strf(f, op)?,
            Float::Cplfr { f } | Float::Cpsfr { f } => {
                let a = f;
                let v = w.round(-f64::from_bits(self.cpu.f[a.index()]));
                self.cpu.f[a.index()] = v.to_bits();
                self.cpu.cc = Self::fcc(v);
            }
            Float::Csfrs { f, op }
            | Float::Asfrs { f, op }
            | Float::Ssfrs { f, op }
            | Float::Msfrs { f, op }
            | Float::Dsfrs { f, op }
            | Float::Lsf { f, op }
            | Float::Stsf { f, op }
            | Float::Clfrs { f, op }
            | Float::Alfrs { f, op }
            | Float::Slfrs { f, op }
            | Float::Mlfrs { f, op }
            | Float::Dlfrs { f, op }
            | Float::Llf { f, op }
            | Float::Stlf { f, op } => self.float_rs(insn, f, op)?,
            Float::Asf { op1, op2, b3 }
            | Float::Ssf { op1, op2, b3 }
            | Float::Msf { op1, op2, b3 }
            | Float::Dsf { op1, op2, b3 }
            | Float::Alf { op1, op2, b3 }
            | Float::Slf { op1, op2, b3 }
            | Float::Mlf { op1, op2, b3 }
            | Float::Dlf { op1, op2, b3 } => {
                // ASF/SSF/MSF/DSF (SC21-9037 p.10-180 DSF: 'AE | B3 | e | B1 D1 | B2 D2') and
                // ALF/SLF/MLF/DLF (p.10-8, 10-392, 10-311, 10-179): B3 = 0: op1 op= op2, else
                // op1 = op2 op op3 with op3 at B(B3) -- the manual's example AE34 4050 4060,
                // B(3) = ..0070 holding the divisor.  Round to nearest; the short result is
                // rounded to single before the non-finite checks (a single overflow is one).
                // The long group's CC is the result against 0; the short group leaves it.
                let op = match insn {
                    Float::Asf { .. } | Float::Alf { .. } => Arith::Add,
                    Float::Ssf { .. } | Float::Slf { .. } => Arith::Sub,
                    Float::Msf { .. } | Float::Mlf { .. } => Arith::Mul,
                    _ => Arith::Div,
                };
                let (a1, a2) = (self.ea_of(op1), self.ea_of(op2));
                let b3_at = self.cpu.va(b3);
                let (l, r) = if b3 == Reg::new(0) { (self.f_read(w, a1)?, self.f_read(w, a2)?) } else { (self.f_read(w, a2)?, self.f_read(w, b3_at)?) };
                let v = w.round(op.apply(l, r));
                let Some(v) = self.fp_result(v, l, r, Some(op), op.storage_name(w))? else { return Ok(()) };
                self.f_write(w, a1, v)?;
                if w == Width::Long {
                    self.cpu.cc = Self::fcc(v);
                }
            }
            Float::Csfmf1 { op1, op2, .. } | Float::Csfmf2 { op1, op2, .. } | Float::Clfmf1 { op1, op2, .. } | Float::Clfmf2 { op1, op2, .. } => {
                // CLFMF1 / CLFMF2 (SC21-9037 p.10-84.1..84.4) and their short twins CSFMF1 /
                // CSFMF2 (p.10-90..92): op1 <- f(op2) with the function in halfword register F.
                // These are implicit SVL instructions (SC21-9037 appendix B): the SVL routine
                // at table entry AE / CE performs them.  This crate computes seven functions
                // itself (0001 sine, 0003 cosine, 0005 tangent, 0006 arc tangent, 0010 e^x,
                // 0011 ln, 0020 square root; the MF2 forms: 0001 = op2 to the power of the
                // float at B(B3)), in double, the short result rounded to single; CC
                // unchanged; an MF1 form's complex or infinite argument is a floating-point
                // invalid operand (fp_result), the MF2 forms' cases are power's.  Every other
                // function code goes to the SVL routine before any operand is read: B1/B2 the
                // operand addresses, r(E) the I-byte (the B3 field and the extender), as the
                // implicit SVLs of MPL/DPL; whether the code is defined, and its result and
                // exceptions, are the routine's.  The MF2 forms are delegated (delegated.rs):
                // routed, every MF2 code, power too, takes the implicit SVL.
                let (a1, a2) = (self.ea_of(op1), self.ea_of(op2));
                if let Float::Csfmf2 { b3, .. } | Float::Clfmf2 { b3, .. } = insn {
                    let form = if w == Width::Short { Delegated::Csfmf2 } else { Delegated::Clfmf2 };
                    if self.delegate(form, b3.index() as u8, a1, a2)? {
                        return Ok(());
                    }
                }
                let ctl = self.r(Reg::new(0xF)) & 0xFFFF;
                let mf1 = matches!(insn, Float::Csfmf1 { .. } | Float::Clfmf1 { .. });
                let computed = if mf1 { matches!(ctl, 0x0001 | 0x0003 | 0x0005 | 0x0006 | 0x0010 | 0x0011 | 0x0020) } else { ctl == 0x0001 };
                if !computed {
                    return self.math_function_svl(insn, a1, a2);
                }
                // the source's bits, not its value: whether a not-a-number is masked is in
                // its fraction, which widening a short loses
                let xb = self.f_bits(w, a2)?;
                let x1 = w.of_bits(xb);
                let (v, name) = match insn {
                    Float::Csfmf1 { .. } | Float::Clfmf1 { .. } => match ctl {
                        0x0001 => (x1.sin(), w.pick("AE eE CSFMF1 sine", "CE eE CLFMF1 sine")),
                        0x0003 => (x1.cos(), w.pick("AE eE CSFMF1 cosine", "CE eE CLFMF1 cosine")),
                        0x0005 => (x1.tan(), w.pick("AE eE CSFMF1 tangent", "CE eE CLFMF1 tangent")),
                        0x0006 => (x1.atan(), w.pick("AE eE CSFMF1 arc tangent", "CE eE CLFMF1 arc tangent")),
                        0x0010 => (x1.exp(), w.pick("AE eE CSFMF1 exponential", "CE eE CLFMF1 exponential")),
                        0x0011 => (x1.ln(), w.pick("AE eE CSFMF1 natural logarithm", "CE eE CLFMF1 natural logarithm")),
                        _ /* 0020, the last computed */ => (if x1 == 0.0 { x1 } else { x1.sqrt() }, w.pick("AE eE CSFMF1 square root", "CE eE CLFMF1 square root")),
                    },
                    Float::Csfmf2 { b3, .. } | Float::Clfmf2 { b3, .. } => {
                        // Computed, the rules are SC21-9037's for each form (power).  The
                        // guest's routine gives other results in some cases, so the chassis's
                        // default routes both forms to it (delegated.rs).
                        let yb = self.f_bits(w, self.cpu.va(b3))?;
                        let name = w.pick("AE eF CSFMF2 power", "CE eF CLFMF2 power");
                        let Some(v) = self.power(w, xb, yb, name)? else { return Ok(()) };
                        self.f_write(w, a1, v)?;
                        return Ok(());
                    }
                    _ => unreachable!("the MF arm took {insn:?}"),
                };
                let Some(v) = self.fp_result(v, x1, 0.0, None, name)? else { return Ok(()) };
                self.f_write(w, a1, v)?;
            }
            Float::Csf { op1, op2, .. } | Float::Clf { op1, op2, .. } => {
                // CSF / CLF (p.10-72): both fullword aligned, else specification, suppressed;
                // CC 0 equal, 1 op1 low, 2 op1 high, 3 unordered; operands unchanged.
                let (a1, a2) = (self.ea_of(op1), self.ea_of(op2));
                if a1.bits() & 3 != 0 || a2.bits() & 3 != 0 {
                    return prog(0x18, format!("specification ({} operands {a1:012X} {a2:012X} not fullword aligned)", w.pick("CSF", "CLF")));
                }
                let (l, r) = (self.f_read(w, a1)?, self.f_read(w, a2)?);
                self.cpu.cc = Self::fcmp(l, r);
            }
            Float::Cvslf { op1, op2, .. } => {
                // CVSLF, convert short to long float (SC21-9037 p.10-150): op1 8 bytes
                // (long), op2 4 bytes (short); the IEEE widening (zero-padded significand,
                // re-biased exponent; inf/NaN keep their kind); CC not changed.
                let (a1, a2) = (self.ea_of(op1), self.ea_of(op2));
                let v = self.f_read(Width::Short, a2)?;
                self.f_write(Width::Long, a1, v)?;
            }
            Float::Cvlsf { op1, op2, .. } => {
                // CVLSF (p.10-130): op1 (4 bytes) <- op2 (8 bytes) rounded to short; CC unchanged
                let (a1, a2) = (self.ea_of(op1), self.ea_of(op2));
                let v = self.f_read(Width::Long, a2)?;
                self.f_write(Width::Short, a1, v)?;
            }
            Float::Cvpdsf { op1, op2, x } | Float::Cvpdlf { op1, op2, x } => {
                // CVPDSF / CVPDLF, packed decimal to short / long float (SC21-9037 p.10-138,
                // p.10-136): op1 4 / 8 bytes, op2 packed of R(F)'s total digits (high byte,
                // 1..31; length total/2 + 1 bytes, an even count ignores the leftmost digit),
                // fraction digits in R(F)'s low byte; rounded to the nearest (the default mode);
                // CC not changed.  Invalid digit or sign codes: the data exception (packed_f).
                // A delegated form: routed, its implicit SVL instead (delegate).
                let (a1, a2) = (self.ea_of(op1), self.ea_of(op2));
                let form = if w == Width::Short { Delegated::Cvpdsf } else { Delegated::Cvpdlf };
                if self.delegate(form, x.value(), a1, a2)? {
                    return Ok(());
                }
                let v = self.packed_f(a2, w.pick("CVPDSF", "CVPDLF"))?;
                self.f_write(w, a1, v)?;
            }
            Float::Cvsfpd { op1, op2, options } | Float::Cvlfpd { op1, op2, options } => {
                // CVSFPD / CVLFPD, short / long float to packed decimal (SC21-9037-03
                // p.10-147/148, p.10-127/128): op2 a float, op1 packed with halfword R(F): high
                // byte the total digits (1..31), low byte the fractional (0..31), length
                // total/2 + 1 bytes (an even total leaves the leftmost digit 0); the float's
                // exact decimal value rounded to the fraction digits by options bit 8: 1 =
                // decimal round (add 5 past the last digit, truncate), 0 = the task's rounding
                // mode (TDE +A0 bits 1-2, as CVLFB); a zero result is plus; integer digits lost, an infinity or a NaN: exception
                // 4A, invalid floating-point conversion, suppressed.  Signs: the decimal ops'
                // preferred F/D.  A delegated form: routed, its implicit SVL instead (delegate).
                let name = w.pick("CVSFPD", "CVLFPD");
                let (a1, a2) = (self.ea_of(op1), self.ea_of(op2));
                let opt = options.value();
                let form = if w == Width::Short { Delegated::Cvsfpd } else { Delegated::Cvlfpd };
                if self.delegate(form, opt, a1, a2)? {
                    return Ok(());
                }
                let rf = self.r(Reg::new(0xF)) & 0xFFFF;
                let (total, frac) = ((rf >> 8) as u32, (rf & 0xFF) as u32);
                if !(1..=31).contains(&total) || frac > 31 {
                    return prog(0x18, format!("specification ({name} digits {total}/{frac})"));
                }
                let v = self.f_read(w, a2)?;
                if !v.is_finite() {
                    return prog(0x4A, format!("invalid floating-point conversion ({name}: {v})"));
                }
                let rounding = if opt & 8 != 0 { Rounding::Decimal } else { self.task_rounding() };
                let Some(m) = fixed_form(v, total as usize, frac as usize, rounding) else {
                    return prog(0x4A, format!("invalid floating-point conversion ({name}: {v} does not fit {total} digits, {frac} fractional)"));
                };
                let len = (total / 2 + 1) as usize;
                let (bytes, _) = crate::decimal::pack(if v.is_sign_negative() { -(m as i128) } else { m as i128 }, len);
                self.wr(a1, &bytes)?;
            }
            Float::Cvsfb { op1, op2, options }
            | Float::Cvlfb { op1, op2, options }
            | Float::Cvsfbt { op1, op2, options }
            | Float::Cvlfbt { op1, op2, options } => {
                // CVSFB / CVLFB, short / long float to binary (SC21-9037 p.10-122 and CVSFB):
                // op1 a 2/4/8-byte signed integer, op2 a fullword-aligned float; the options
                // nibble (bits 8..11): bit 8 1 = decimal round (add 1/2, truncate), 0 = the
                // floating-point rounding mode in effect, the task's (TDE +A0 bits 1-2, which
                // SSCA sets: a compiled TRUNC is SSCA to toward-zero, CVLFB, SSCA back); bits
                // 9..11 the length 001 = 2, 011 = 4, 111 = 8.  Out
                // of range (NaN, infinity included): exception 4A, invalid floating-point
                // conversion, suppressed.  CVSFBT / CVLFBT (AE.6 / CE.6):
                // the same operands and length codes, the result truncated toward zero.  CC
                // unchanged.
                let (name, rounding) = match insn {
                    Float::Cvsfbt { .. } => ("CVSFBT", Rounding::Truncate),
                    Float::Cvlfbt { .. } => ("CVLFBT", Rounding::Truncate),
                    _ if options.value() & 8 != 0 => (w.pick("CVSFB", "CVLFB"), Rounding::Decimal),
                    _ => (w.pick("CVSFB", "CVLFB"), self.task_rounding()),
                };
                let (a1, a2) = (self.ea_of(op1), self.ea_of(op2));
                if a2.bits() & 3 != 0 {
                    return prog(0x18, format!("specification ({name} source {a2:012X} not fullword aligned)"));
                }
                let v = self.f_read(w, a2)?;
                self.f_to_bin(name, a1, v, options.value(), rounding)?;
            }
            Float::Cvsfdf { op1, op2, options } | Float::Cvlfdf { op1, op2, options } => {
                // CVSFDF / CVLFDF, short / long float to decimal form: the float at B(E) ->
                // M * 10**E, the packed exponent E to op1 and the packed significand M to op2
                // (one integer digit, the rest fraction).
                // Halfword R(F): high byte the exponent's digits (5..31), low byte the
                // significand's (1..31), else a specification exception; each length is
                // digits/2 + 1 bytes.  The significand is the source's exact decimal value,
                // normalized and rounded to its digits by options bit 8: 1 = decimal round (add 5
                // in the first digit dropped, truncate), 0 = the task's rounding mode (TDE +A0
                // bits 1-2, as CVLFB; SC21-9037-03 p.10-125, p.10-145); a carry out of the integer digit shifts it right and adds 1 to the
                // exponent.  Zero: exponent +0, significand 0 with the source's sign.  An
                // infinity or NaN: exception 4A, suppressed.  Preferred signs F / D; CC unchanged.
                // No alignment is asked of the float at B(E): the Boundary Requirements of both
                // (SC21-9037-03 p.10-125, p.10-145) say only that overlap of op1 and op2 is
                // unpredictable, where CVSFB/CVLFB's (p.10-122) ask a fullword source.
                let name = w.pick("CVSFDF", "CVLFDF");
                let (a1, a2) = (self.ea_of(op1), self.ea_of(op2));
                let (ed, md) = self.df_digits(name, 5)?;
                let v = self.f_read(w, self.cpu.va(Reg::new(0xE)))?;
                if !v.is_finite() {
                    return prog(0x4A, format!("invalid floating-point conversion ({name}: {v})"));
                }
                let rounding = if options.value() & 8 != 0 { Rounding::Decimal } else { self.task_rounding() };
                let (exp, sig, neg) = decimal_form(v, md, rounding);
                let (eb, _) = crate::decimal::pack(exp as i128, ed / 2 + 1);
                let (mut sb, _) = crate::decimal::pack(sig as i128, md / 2 + 1);
                if neg {
                    let last = sb.len() - 1;
                    sb[last] = (sb[last] & 0xF0) | 0xD;
                }
                self.wr(a1, &eb)?;
                self.wr(a2, &sb)?;
            }
            Float::Cvdfsf { op1, op2, .. } | Float::Cvdflf { op1, op2, .. } => {
                // CVDFSF / CVDFLF, decimal form to short / long float: op1 <- M * 10**E, the
                // packed exponent E at op2 and the packed significand M at B(E) (one integer
                // digit, the rest fraction).  Halfword R(F):
                // high byte the exponent's digits, low byte the significand's (1..31 each), else a
                // specification exception.  Converted as if to infinite precision and rounded to
                // the width in the current mode (nearest, ties to even); a zero significand gives
                // a zero of its sign.  Invalid digit or sign codes: the data exception,
                // suppressed.  A finite value too large for the width: the floating-point
                // overflow exception when the TDE allows it, suppressed (op1 unchanged), else the
                // infinity.  A nonzero value below the smallest normal of the width (before
                // rounding): the floating-point underflow exception when the TDE allows it,
                // suppressed, else the denormalized rounded value.  CC unchanged.
                let name = w.pick("CVDFSF", "CVDFLF");
                let a1 = self.ea_of(op1);
                let a2 = self.ea_of(op2);
                let (ed, md) = self.df_digits(name, 1)?;
                let (eneg, edig) = self.packed_digits(name, a2, ed)?;
                let (mneg, mdig) = self.packed_digits(name, self.cpu.va(Reg::new(0xE)), md)?;
                let exp = edig.iter().fold(0i128, |e, &d| e * 10 + d as i128);
                let exp = if eneg { -exp } else { exp };
                let v = decimal_form_value(w, mneg, &mdig, exp);
                if v.is_infinite() {
                    let mask = self.cpu.cur.map_or(0, |t| self.m8(t.address() + 0x15));
                    if mask & 0x20 != 0 {
                        return prog(0x28, format!("{name}: floating-point overflow"));
                    }
                }
                let normal = w.pick_f64(f32::MIN_POSITIVE as f64, f64::MIN_POSITIVE);
                if mdig.iter().any(|&d| d != 0) && decimal_form_below(&mdig, exp, normal) {
                    let mask = self.cpu.cur.map_or(0, |t| self.m8(t.address() + 0x15));
                    if mask & 0x10 != 0 {
                        return prog(0x2A, format!("{name}: floating-point underflow"));
                    }
                }
                self.f_write(w, a1, v)?;
            }
            Float::Cvbsf { op1, op2, length } | Float::Cvblf { op1, op2, length } => {
                // CVBSF / CVBLF, convert binary to short / long float (SC21-9037 p.10-102,
                // CONVERT BINARY TO LONG FLOAT): the signed binary integer at op2 (L = x[1] >>
                // 4: 3 = 4 bytes, 7 = 8 bytes, else a specification exception) to the float at
                // op1 (fullword aligned), rounded once to the width; CC unchanged.  The format
                // is IEEE-754 (the manual's own examples: 00FF0000 -> 4B7F0000 single,
                // 00000000000000FF -> 406FE00000000000 double).
                let name = w.pick("CVBSF", "CVBLF");
                let (l, a1, a2) = (length.value(), self.ea_of(op1), self.ea_of(op2));
                if a1.bits() & 3 != 0 {
                    return prog(0x18, format!("specification ({name} receiver {a1:012X} not fullword aligned)"));
                }
                let v = w.of_i64(self.bin_src(name, a2, l)?);
                self.f_write(w, a1, v)?;
            }
        }
        Ok(())
    }

    /// A math-function instruction (CSFMF1/2, CLFMF1/2) handed to its SVL routine: the
    /// implicit SVL with index = the opcode (AE short, CE long), B1/B2 <- the operand
    /// addresses, r(E) <- the I-byte (the B3 field in the high digit, the extender E / F in the
    /// low one).  The routine returns with SVX past the instruction.
    fn math_function_svl(&mut self, insn: Float, a1: VirtualAddress, a2: VirtualAddress) -> R<()> {
        let (opcode, high, ext) = match insn {
            Float::Csfmf1 { x, .. } => (0xAE, x.value(), 0xE),
            Float::Clfmf1 { x, .. } => (0xCE, x.value(), 0xE),
            Float::Csfmf2 { b3, .. } => (0xAE, b3.index() as u8, 0xF),
            Float::Clfmf2 { b3, .. } => (0xCE, b3.index() as u8, 0xF),
            _ => unreachable!("not a math function: {insn:?}"),
        };
        self.svl(opcode, SvlOperands::implicit(a1, a2, Imm8::new((high << 4) | ext)), 0)
    }

    /// The floating-point rounding mode in effect: the current task's (TDE +A0 bits 1-2); to
    /// nearest when no task runs.
    fn task_rounding(&self) -> Rounding {
        match self.cpu.cur {
            Some(t) => Rounding::of_attributes(self.m8(t.address() + 0xA0)),
            None => Rounding::Nearest,
        }
    }

    /// The float operand of width `w` at `a`: IEEE single or double (the formats shown by
    /// SC21-9037-03's CVBSF and CVBLF examples), as a double.
    fn f_read(&mut self, w: Width, a: VirtualAddress) -> R<f64> {
        match w {
            Width::Short => Ok(f32::from_bits(self.u32_(a)? as u32) as f64),
            Width::Long => self.lf(a),
        }
    }
    /// The bits of the float of width `w` at `a` (a short's in the low word).
    fn f_bits(&mut self, w: Width, a: VirtualAddress) -> R<u64> {
        match w {
            Width::Short => self.u32_(a),
            Width::Long => Ok(self.lf(a)?.to_bits()),
        }
    }
    /// `v` stored at `a` in width `w` (a short store rounds to single).
    fn f_write(&mut self, w: Width, a: VirtualAddress, v: f64) -> R<()> {
        match w {
            Width::Short => self.w32(a, (v as f32).to_bits() as u64),
            Width::Long => self.w_lf(a, v),
        }
    }
    /// A long float operand: 8 bytes at `a`, IEEE-754 double (the format shown by
    /// SC21-9037-03's CVBLF example: 0000000000000FF -> 406FE00000000000 = 255.0; the short
    /// group was shown IEEE single the same way).
    fn lf(&mut self, a: VirtualAddress) -> R<f64> {
        let b = self.rd(a, 8)?;
        Ok(f64::from_bits(u64::from_be_bytes(b.try_into().unwrap())))
    }
    fn w_lf(&mut self, a: VirtualAddress, v: f64) -> R<()> {
        self.wr(a, &v.to_bits().to_be_bytes())
    }
    /// The float groups' result CC (SC21-9037-03 ALF p.10-8): 0 = 0, 1 < 0, 2 > 0, 3 unordered.
    fn fcc(v: f64) -> Cc {
        Cc::float(v)
    }
    /// The float compare CC (CLF p.10-72): 0 equal, 1 op1 low, 2 op1 high, 3 unordered.
    fn fcmp(a: f64, b: f64) -> Cc {
        Cc::partial(a.partial_cmp(&b))
    }
    /// Float to a 2/4/8-byte signed integer at `a1` (CVLFB/CVSFB p.10-122), rounded by
    /// `rounding`; `opt` bits 9..11 the length 001/011/111.  Out of range (NaN and infinity
    /// included): exception 4A, invalid floating-point conversion, which cannot be masked; the
    /// instruction is suppressed (SC21-9037-03 p.10-122).
    fn f_to_bin(&mut self, name: &str, a1: VirtualAddress, v: f64, opt: u8, rounding: Rounding) -> R<()> {
        let r = rounding.apply(v);
        // `r` is whole, so the range is lo <= r < -lo: -lo (2^15, 2^31, 2^63) is exact as a
        // float where i64::MAX is not (it rounds up to 2^63, which would pass and saturate)
        let (n, lo) = match opt & 7 {
            1 => (2, i16::MIN as f64),
            3 => (4, i32::MIN as f64),
            7 => (8, i64::MIN as f64),
            _ => return prog(0x18, format!("specification ({name} length code {:X})", opt & 7)),
        };
        if !(r >= lo && r < -lo) {
            return prog(0x4A, format!("invalid floating-point conversion ({name}: {v} out of a {n}-byte integer's range)"));
        }
        let i = if r == 0.0 { 0i64 } else { r as i64 };
        match n {
            2 => self.w16(a1, i as u64 & 0xFFFF),
            4 => self.w32(a1, i as u64 & M32),
            _ => self.wr(a1, &i.to_be_bytes()),
        }
    }
    /// A 4/8-byte signed integer at `a2` by the length code `l` (3 = 4 bytes, 7 = 8; CVBLF/CVBSF).
    fn bin_src(&mut self, name: &str, a2: VirtualAddress, l: u8) -> R<i64> {
        Ok(match l {
            3 => self.u32_(a2)? as u32 as i32 as i64,
            7 => {
                let b = self.rd(a2, 8)?;
                i64::from_be_bytes(b.try_into().unwrap())
            }
            _ => return prog(0x18, format!("specification ({name} source length code {l:X})")),
        })
    }

    /// The decimal-form conversions' digit counts in halfword R(F): the high byte (from `min_exp`
    /// through 31) and the low byte (1 through 31), else a specification exception.
    fn df_digits(&self, name: &str, min_exp: usize) -> R<(usize, usize)> {
        let rf = self.r(Reg::new(0xF)) & 0xFFFF;
        let (e, m) = ((rf >> 8) as usize, (rf & 0xFF) as usize);
        if !(min_exp..=31).contains(&e) || !(1..=31).contains(&m) {
            return prog(0x18, format!("specification ({name} digit counts {e}/{m})"));
        }
        Ok((e, m))
    }

    /// The `digits` decimal digits of the packed field at `a` (digits/2 + 1 bytes, right
    /// adjusted: an even count leaves the leftmost digit position out, unchecked) and whether
    /// its sign is minus (B or D).  An invalid sign or digit code is the data exception, 1E.
    fn packed_digits(&mut self, name: &str, a: VirtualAddress, digits: usize) -> R<(bool, Vec<u8>)> {
        let n = digits / 2 + 1;
        let b = self.rd(a, n)?;
        let sign = b[n - 1] & 15;
        let mut all = Vec::with_capacity(2 * n);
        for (k, &c) in b.iter().enumerate() {
            all.push(c >> 4);
            if k < n - 1 {
                all.push(c & 15);
            }
        }
        let used = all[all.len() - digits..].to_vec();
        if sign < 0xA || used.iter().any(|&d| d > 9) {
            return prog(0x1E, format!("{name} data exception: {}", super::hex(&b)));
        }
        Ok((matches!(sign, 0xB | 0xD), used))
    }

    /// The packed operand of CVPDSF/CVPDLF (SC21-9037 p.10-138/10-136): R(F) = total digits
    /// (high byte, 1..31) / fraction digits (low byte); length total/2 + 1 bytes, right-adjusted
    /// (an even count ignores the leftmost digit, unchecked).  An invalid sign or digit code is
    /// the data exception, 1E, the operation suppressed (p.10-136, p.2-20): the first operand
    /// is left as it was.
    fn packed_f(&mut self, a2: VirtualAddress, name: &str) -> R<f64> {
        let rf = self.r(Reg::new(15));
        let (total, frac) = (((rf >> 8) & 0xFF) as usize, (rf & 0xFF) as usize);
        if !(1..=31).contains(&total) || frac > 31 {
            return prog(0x18, format!("{name} digit counts {total}/{frac} (specification)"));
        }
        let n = total / 2 + 1;
        let b = self.rd(a2, n)?;
        let sign = b[n - 1] & 15;
        let mut digits = Vec::with_capacity(2 * n);
        for (k, &c) in b.iter().enumerate() {
            digits.push(c >> 4);
            if k < n - 1 {
                digits.push(c & 15);
            }
        }
        let used = &digits[digits.len() - total..];
        if sign < 0xA || used.iter().any(|&d| d > 9) {
            return prog(0x1E, format!("{name} data exception: {}", super::hex(&b)));
        }
        let mut v: f64 = 0.0;
        for &d in used {
            v = v * 10.0 + d as f64;
        }
        v /= 10f64.powi(frac as i32);
        if matches!(sign, 0xB | 0xD) {
            v = -v;
        }
        Ok(v)
    }

    /// 78: the floating-point register group (this crate's names and operand format; an AS/400
    /// addition, its semantics inferred by analogy with the storage group): F(n) is a long float; .8-.C
    /// CLFRS/ALFRS/SLFRS/MLFRS/DLFRS F(n) against the long float at D(B), .D LLF load, .E STLF
    /// store; .0-.4 the short analogs, .5 LSF / .6 STSF convert.  A short result is rounded to
    /// single after the non-finite checks.
    fn float_rs(&mut self, insn: Float, f: FloatReg, op: Storage) -> R<()> {
        use Float::*;
        let (n, a, w) = (f, self.ea_of(op), Width::of(insn));
        let cur = f64::from_bits(self.cpu.f[n.index()]);
        match insn {
            Csfrs { .. } | Clfrs { .. } => {
                let r = self.f_read(w, a)?;
                self.cpu.cc = Self::fcmp(cur, r);
            }
            Asfrs { .. } | Ssfrs { .. } | Msfrs { .. } | Dsfrs { .. } | Alfrs { .. } | Slfrs { .. } | Mlfrs { .. } | Dlfrs { .. } => {
                let r = self.f_read(w, a)?;
                let (arith, name) = match insn {
                    Asfrs { .. } | Alfrs { .. } => (Arith::Add, w.pick("78 e1 ASFRS", "78 e9 ALFRS")),
                    Ssfrs { .. } | Slfrs { .. } => (Arith::Sub, w.pick("78 e2 SSFRS", "78 eA SLFRS")),
                    Msfrs { .. } | Mlfrs { .. } => (Arith::Mul, w.pick("78 e3 MSFRS", "78 eB MLFRS")),
                    _ => (Arith::Div, w.pick("78 e4 DSFRS", "78 eC DLFRS")),
                };
                let Some(v) = self.fp_result(arith.apply(cur, r), cur, r, Some(arith), name)? else { return Ok(()) };
                let v = w.round(v);
                self.cpu.f[n.index()] = v.to_bits();
                self.cpu.cc = Self::fcc(v);
            }
            Lsf { .. } | Llf { .. } => {
                self.cpu.f[n.index()] = self.f_read(w, a)?.to_bits();
            }
            Stsf { .. } | Stlf { .. } => {
                self.f_write(w, a, cur)?;
            }
            _ => unreachable!("float_rs given {insn:?}"),
        }
        Ok(())
    }

    /// F(n) as the short value it must hold for TSFR and LXSFR: a not-a-number, or a value a
    /// short float represents exactly.  Anything else stops the run as not implemented.
    fn short_in(&self, f: FloatReg, name: &str) -> R<f64> {
        let v = f64::from_bits(self.cpu.f[f.index()]);
        if v.is_nan() || v as f32 as f64 == v {
            Ok(v)
        } else {
            Err(Fault::NotImpl(format!("{name} of {v:e} (F{:X}): not a short float value", f.number())))
        }
    }

    /// LXSF Fn,D(B) (78 e7): F(n) <- the short float at D(B), extended to long; exact, so the CC
    /// is not changed and no exception arises.  A not-a-number operand stops the run as not
    /// implemented: how its fraction and its signalling bit carry into the long form is not
    /// established.
    fn lxsf(&mut self, f: FloatReg, op: Storage) -> R<()> {
        let a = self.ea_of(op);
        let v = self.f_read(Width::Short, a)?;
        if v.is_nan() {
            return Err(Fault::NotImpl(format!("78 e7 LXSF of the short not-a-number at {a:012X}")));
        }
        self.cpu.f[f.index()] = v.to_bits();
        Ok(())
    }

    /// STRF Fn,D(B) (78 eF): the short float at D(B) <- F(n) rounded to short, to the nearest (a
    /// tie to the even); F(n) and the CC are not changed.  Zero (either sign) and values whose
    /// magnitude is at least the smallest normal short and rounds to at most the largest are
    /// stored.  Anything else -- an infinity, a not-a-number, a magnitude below the smallest
    /// normal short or rounding past the largest -- stops the run as not implemented: whether
    /// it is an underflow, overflow or invalid operand exception, and its masked result, are
    /// not established.
    fn strf(&mut self, f: FloatReg, op: Storage) -> R<()> {
        let a = self.ea_of(op);
        let v = f64::from_bits(self.cpu.f[f.index()]);
        let r = v as f32;
        if v != 0.0 && !(v.abs() >= f32::MIN_POSITIVE as f64 && r.is_finite()) {
            return Err(Fault::NotImpl(format!("78 eF STRF of {v:e} (F{:X}): not a finite normal short float", f.number())));
        }
        self.w32(a, r.to_bits() as u64)
    }

    /// The register-to-register float family (this crate's names and operand format, semantics
    /// taken as the 78 group's): 08-0C CSFR ASFR SSFR MSFR DSFR (short: the result rounded to single),
    /// 1C LFR load, 38-3C CLFR ALFR SLFR MLFR DLFR (long).  F(r1) <- F(r1) op F(r2); compares set
    /// the CLF CC, results the ALF CC.
    fn float_rr(&mut self, insn: Float, f1: FloatReg, f2: FloatReg) -> R<()> {
        use Float::*;
        let (r1, r2, w) = (f1, f2, Width::of(insn));
        let (a, b) = (f64::from_bits(self.cpu.f[r1.index()]), f64::from_bits(self.cpu.f[r2.index()]));
        let (arith, name) = match insn {
            Csfr { .. } | Clfr { .. } => {
                self.cpu.cc = Self::fcmp(a, b);
                return Ok(());
            }
            Lfr { .. } => {
                self.cpu.f[r1.index()] = self.cpu.f[r2.index()];
                return Ok(());
            }
            Asfr { .. } | Alfr { .. } => (Arith::Add, w.pick("09 ASFR", "39 ALFR")),
            Ssfr { .. } | Slfr { .. } => (Arith::Sub, w.pick("0A SSFR", "3A SLFR")),
            Msfr { .. } | Mlfr { .. } => (Arith::Mul, w.pick("0B MSFR", "3B MLFR")),
            _ => (Arith::Div, w.pick("0C DSFR", "3C DLFR")),
        };
        // the non-finite results as the 78 group's (fp_result, SC21 p.2-21/p.5-6): masked, the
        // IEEE value is stored (an infinite operand from a masked overflow adds to infinity).
        let Some(v) = self.fp_result(arith.apply(a, b), a, b, Some(arith), name)? else { return Ok(()) };
        let v = w.round(v);
        self.cpu.f[r1.index()] = v.to_bits();
        self.cpu.cc = Self::fcc(v);
        Ok(())
    }

    /// MF2 power, X ** Y with X the float of width `w` whose bits are `xb` and Y `yb`'s
    /// (SC21-9037 p.10-87 CLFMF2, p.10-92 CSFMF2); `None` when the instruction is suppressed
    /// without an exception (never: fp_result's convention).  In order:
    /// - a not-a-number operand (neither page has a rule; p.2-7 and p.6-19): the result is the
    ///   not-a-number operand with the larger fraction (ALF's rule for two, p.10-25), made
    ///   masked; an unmasked one among them is the floating-point invalid operand exception;
    /// - CSFMF2: both sources zero is the specification exception (p.10-92);
    /// - an infinite source: CSFMF2, either one is the floating-point invalid operand exception
    ///   (p.10-92); CLFMF2, +infinity to the -infinity is (p.10-87's table of affine cases,
    ///   whose first row, +infinity to the +infinity is +infinity, is IEEE pow's), any other
    ///   gives IEEE pow's value with no exception (fp_result: an infinite operand);
    /// - a complex result (a negative finite base to a finite power not an integer, IEEE pow's
    ///   not-a-number): CLFMF2 the floating-point invalid operand exception (p.10-87), CSFMF2
    ///   the specification exception (p.10-92);
    /// - else IEEE pow rounded to the width, through fp_result: an infinite result from finite
    ///   operands is the floating-point overflow exception (p.6-19, as both pages say), and so
    ///   is zero to a negative power (neither page has a rule, and the zero divide exception is
    ///   a division's, p.6-21, not in either page's list).  The floating-point underflow
    ///   exception is not modelled, as for the MF1 forms and the 78 group: a tiny result is the
    ///   denormalized rounded value p.6-21 gives for the masked exception.
    ///
    /// The invalid operand exception is suppressed when the TDE allows it, else the result is
    /// the masked not-a-number (fp_invalid); the specification exception is suppressed.
    fn power(&mut self, w: Width, xb: u64, yb: u64, name: &str) -> R<Option<f64>> {
        let (x, y) = (w.of_bits(xb), w.of_bits(yb));
        if x.is_nan() || y.is_nan() {
            let quiet = w.pick_bits(0x0040_0000, QUIET_NAN_BIT);
            let nans = [xb, yb].into_iter().filter(|&b| w.of_bits(b).is_nan());
            let unmasked = nans.clone().any(|b| b & quiet == 0);
            // the larger fraction, the first on a tie
            let n = nans.reduce(|a, b| if w.fraction(b) > w.fraction(a) { b } else { a }).expect("a not-a-number operand");
            let n = w.masked_nan(n);
            return if unmasked { self.fp_invalid(name, &format!("unmasked not-a-number in {x} ** {y}"), n).map(Some) } else { Ok(Some(n)) };
        }
        let short = w == Width::Short;
        if short && x == 0.0 && y == 0.0 {
            return prog(0x18, format!("specification ({name} of {x} ** {y})"));
        }
        let invalid_infinity = if short { x.is_infinite() || y.is_infinite() } else { x == f64::INFINITY && y == f64::NEG_INFINITY };
        if invalid_infinity {
            return self.fp_invalid(name, &format!("{x} ** {y}"), f64::from_bits(DEFAULT_NAN)).map(Some);
        }
        let v = w.round(x.powf(y));
        if v.is_nan() {
            if short {
                return prog(0x18, format!("specification ({name}: {x} ** {y} is complex)"));
            }
            return self.fp_invalid(name, &format!("{x} ** {y} is complex"), f64::from_bits(DEFAULT_NAN)).map(Some);
        }
        self.fp_result(v, x, y, None, name)
    }

    /// A square root's floating-point invalid operand exception (fp_invalid).
    fn sqrt_invalid(&mut self, name: &str, x: f64, masked: f64) -> R<f64> {
        self.fp_invalid(name, &format!("square root of {x}"), masked)
    }

    /// The floating-point invalid operand exception (SC21-9037 p.6-19, p.2-21 code 42) of
    /// `what`: masked (TDE+15 bit 02 off), `masked` is the result and the instruction
    /// completes; allowed, the exception is raised and the operation suppressed, the receiver
    /// unchanged.
    fn fp_invalid(&mut self, name: &str, what: &str, masked: f64) -> R<f64> {
        let mask = self.cpu.cur.map_or(0, |t| self.m8(t.address() + 0x15));
        if mask & 0x02 != 0 {
            return prog(0x42, format!("{name}: floating-point invalid operand ({what})"));
        }
        Ok(masked)
    }

    /// A floating-point result that is not finite (SC21 p.2-21: 2E zero divide,
    /// suppressed; 28 overflow, completed; 42 invalid operand, suppressed if not masked,
    /// completed if masked; p.5-6: the TDE's exception mask, bits 10-14 = overflow, underflow,
    /// zero divide, inexact, invalid operand, a bit on allowing the exception -- byte +15 bits
    /// 20/10/08/04/02).
    /// Masked, the IEEE value (inf, NaN) is the result and the instruction completes; allowed,
    /// the exception is raised (a masked division by zero gives infinity and completes).
    /// `op` is the arithmetic that gave `v` from `l` and `r` (a division by zero is its own
    /// exception); `None` for a function of `l` alone.
    fn fp_result(&mut self, v: f64, l: f64, r: f64, op: Option<Arith>, name: &str) -> R<Option<f64>> {
        if v.is_finite() {
            return Ok(Some(v));
        }
        let mask = self.cpu.cur.map_or(0, |t| self.m8(t.address() + 0x15));
        if op == Some(Arith::Div) && r == 0.0 && !l.is_nan() {
            if mask & 0x08 != 0 {
                return prog(0x2E, format!("{name}: floating-point zero divide ({l} / 0)"));
            }
            return Ok(Some(v));
        }
        if v.is_nan() {
            if mask & 0x02 != 0 {
                return prog(0x42, format!("{name}: floating-point invalid operand ({l}, {r})"));
            }
            return Ok(Some(v));
        }
        // an infinite operand gives an infinite result without an exception (IEEE)
        if l.is_infinite() || r.is_infinite() {
            return Ok(Some(v));
        }
        // infinite from finite operands: overflow, completed
        if mask & 0x20 != 0 {
            return prog(0x28, format!("{name}: floating-point overflow ({l}, {r})"));
        }
        Ok(Some(v))
    }
}

#[cfg(test)]
mod cvbsf_tests {
    /// SC21-9037 p.10-102's example: 00FF0000 converts to 4B7F0000 (IEEE single).
    #[test]
    fn cvbsf_is_ieee_single() {
        assert_eq!((0x00FF_0000u32 as i32 as f32).to_bits(), 0x4B7F_0000);
        assert_eq!((-1_f32).to_bits(), 0xBF80_0000);
        // DSF's example (p.10-182): 41000000 (8.0) / BF800000 (-1.0) = C1000000 (-8.0)
        assert_eq!((f32::from_bits(0x4100_0000) / f32::from_bits(0xBF80_0000)).to_bits(), 0xC100_0000);
        // CVSFPD's packing: 42.0 into 3 digits = 2 bytes 042F
        assert_eq!(crate::decimal::pack(42, 2).0, vec![0x04, 0x2F]);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{real, NoBus, VR};
    use crate::decode::types::ByteReg;
    use super::*;

    const PD: u64 = 0x10000;
    const OPW: u64 = 0x8000; // the operand word: a frame's real address

    /// A 1 MB store with its PD at real 0x10000 (pointer at 0x1A) and B0 = V=R 0.
    fn sys(frame: u64) -> SysImpi<NoBus> {
        let mut m = vec![0u8; 1 << 20];
        m[0x1A..0x20].copy_from_slice(&PD.to_be_bytes()[2..]);
        m[OPW as usize..OPW as usize + 4].copy_from_slice(&(frame as u32).to_be_bytes());
        let mut c = SysImpi::from_image(m, crate::system::test_hlic(0x9000, 0x100, 0xA000), NoBus);
        c.cpu.b[0] = VR;
        c
    }

    /// A task with one available CRE (0x41000) on its list, the SVL table at 0x50000 with
    /// entries AE and CE (all sixteen base registers saved, execute flag on) entering offsets
    /// 0x0300 and 0x0400 of the table's segment, and the ACQ at 0x42000.
    fn with_math_svl(c: &mut SysImpi<NoBus>) {
        let (t, cre, tab) = (0x40000u64, 0x41000u64, 0x50000usize);
        c.cpu.cur = crate::system::test_tde(t);
        c.cpu.mem.bytes[t as usize + 0xC] = 0x08; // a CRE list
        c.rw6(real(t + 0xE), VR | cre).unwrap();
        c.rw6(real(0x62), VR | tab as u64).unwrap();
        c.rw6(real(0x6A), VR | 0x42000).unwrap();
        c.cpu.mem.bytes[tab + 4 * 0xAE..tab + 4 * 0xAE + 4].copy_from_slice(&[0x0F, 0x20, 0x03, 0x00]);
        c.cpu.mem.bytes[tab + 4 * 0xCE..tab + 4 * 0xCE + 4].copy_from_slice(&[0x0F, 0x20, 0x04, 0x00]);
    }

    /// CLFMF1 768(B3),240(B0) (`CE0E 3768 0240`): with R(F) = 0011 the natural logarithm of
    /// the 2.0 at 240(B0) is computed in place; with R(F) = 0002 (a function this crate does
    /// not compute) the instruction is the implicit SVL through table entry CE instead: no
    /// result, B1/B2 the operand addresses, r(E) the I-byte 0E, B(E) the CRE, the caller's
    /// IAR and registers (R(F) among them) saved in it, and SVX returns past the instruction.
    #[test]
    fn an_uncomputed_math_function_is_the_implicit_svl_ce() {
        let mut c = sys(0);
        with_math_svl(&mut c);
        let get = |c: &SysImpi<NoBus>, at: usize| u64::from_be_bytes(c.cpu.mem.bytes[at..at + 8].try_into().unwrap());
        c.cpu.b[3] = VR | 0x20000;
        c.cpu.mem.bytes[0x240..0x248].copy_from_slice(&2.0f64.to_bits().to_be_bytes());
        let insn = [0xCE, 0x0E, 0x37, 0x68, 0x02, 0x40];
        c.set_r(Reg::new(15), 0x0011);
        c.execute(0xCE, &insn).unwrap();
        assert_eq!(get(&c, 0x20768), 2.0f64.ln().to_bits(), "0011 computed");
        c.cpu.mem.bytes[0x20768..0x20770].copy_from_slice(&[0xA5; 8]);
        c.set_r(Reg::new(15), 0x0002);
        c.cpu.cc = Cc::new(2);
        c.cpu.iar = 0x0596; // past the instruction
        let caller = c.cpu.b;
        c.execute(0xCE, &insn).unwrap();
        assert_eq!(&c.cpu.mem.bytes[0x20768..0x20770], &[0xA5; 8], "no result: the routine's to store");
        assert_eq!((c.cpu.iar, c.cpu.b[0] & 0xFFFF), (0x0400, 0x0400), "entered entry CE's routine");
        assert_eq!((c.cpu.b[1], c.cpu.b[2]), (VR | 0x20768, VR | 0x240), "B1/B2 = the operand addresses");
        assert_eq!(c.rb(ByteReg::new(0xE)), 0x0E, "r(E) = the I-byte");
        assert_eq!(c.cpu.b[0xE], VR | 0x41000, "B(E) = the CRE");
        assert_eq!(c.cpu.mem.u16(real(0x41000 + 0xC)), 0x0596, "the saved IAR is past the instruction");
        assert_eq!(c.cpu.mem.u16(real(0x41000 + 0x6C)), 0x0002, "R(F), the function, saved with BF");
        c.execute(0x3E, &[0x3E, 0x00]).unwrap(); // the routine's SVX
        assert_eq!((c.cpu.iar, c.cpu.b, c.cpu.cc.bits()), (0x0596, caller, 2), "back past the instruction, registers and CC restored");
    }

    /// Each form goes through its own entry with its own I-byte: CSFMF1 (x = 5) through AE
    /// with 5E, CLFMF2 / CSFMF2 (B3 = 6) with an uncomputed function through CE / AE with 6F;
    /// the operands are not read first (operand 2 is outside storage).
    #[test]
    fn each_math_function_form_takes_its_entry_and_i_byte() {
        for (insn, f, entry, ibyte) in [
            ([0xAEu8, 0x5E, 0x40, 0x50, 0x50, 0x00], 0x0007u64, 0x0300u16, 0x5Eu64),
            ([0xCE, 0x6F, 0x40, 0x50, 0x50, 0x00], 0x0002, 0x0400, 0x6F),
            ([0xAE, 0x6F, 0x40, 0x50, 0x50, 0x00], 0x0000, 0x0300, 0x6F),
        ] {
            let mut c = sys(0);
            with_math_svl(&mut c);
            c.cpu.b[4] = VR | 0x20000;
            c.cpu.b[5] = VR | 0xFFFF_0000; // beyond the 1 MB store
            c.cpu.b[6] = VR | 0xFFFF_0000;
            c.set_r(Reg::new(15), f);
            c.execute(insn[0], &insn).unwrap();
            assert_eq!(c.cpu.iar, entry, "{insn:02X?}");
            assert_eq!(c.rb(ByteReg::new(0xE)), ibyte, "{insn:02X?}");
            assert_eq!(c.cpu.b[2], VR | 0xFFFF_0000, "{insn:02X?}");
        }
    }

    /// A query's generated arc sine, `CE0E 5031 5029` (CLFMF1 031(B5),029(B5), R(F) = 0002,
    /// operands on odd addresses): the implicit SVL CE with B1/B2 the two operands and r(E) 0E.
    #[test]
    fn a_generated_arc_sine_traps_to_entry_ce() {
        let mut c = sys(0);
        with_math_svl(&mut c);
        c.cpu.b[5] = VR | 0x20000;
        c.set_r(Reg::new(15), 0x0002);
        c.execute(0xCE, &[0xCE, 0x0E, 0x50, 0x31, 0x50, 0x29]).unwrap();
        assert_eq!((c.cpu.iar, c.cpu.b[1], c.cpu.b[2], c.rb(ByteReg::new(0xE))), (0x0400, VR | 0x20031, VR | 0x20029, 0x0E));
    }

    /// A math function whose SVL table entry has the execute flag off is a no-operation (SC21
    /// p.6-7): nothing stored, no exception, the IAR unchanged.
    #[test]
    fn a_math_function_svl_with_the_entry_off_does_nothing() {
        let mut c = sys(0);
        with_math_svl(&mut c);
        c.cpu.mem.bytes[0x50000 + 4 * 0xCE + 1] = 0x00;
        c.cpu.b[4] = VR | 0x20000;
        c.cpu.mem.bytes[0x20050..0x20058].copy_from_slice(&[0xA5; 8]);
        c.set_r(Reg::new(15), 0x0004);
        c.cpu.iar = 0x0123;
        c.execute(0xCE, &[0xCE, 0x0E, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!((c.cpu.iar, &c.cpu.mem.bytes[0x20050..0x20058]), (0x0123, &[0xA5u8; 8][..]));
    }

    /// The functions this crate computes keep being computed, with no SVL table at all: sine,
    /// cosine, tangent, arc tangent and ln of 0.5 long, and the power 2 ** 0.5 (CLFMF2, the
    /// exponent at B(6)) in both widths.
    #[test]
    fn the_computed_math_functions_need_no_svl() {
        let mut c = sys(0);
        let get = |c: &SysImpi<NoBus>, at: usize| f64::from_bits(u64::from_be_bytes(c.cpu.mem.bytes[at..at + 8].try_into().unwrap()));
        c.cpu.b[4] = VR | 0x20000;
        c.cpu.b[6] = VR | 0x20070;
        c.cpu.mem.bytes[0x20060..0x20068].copy_from_slice(&0.5f64.to_bits().to_be_bytes());
        for (f, want) in [(0x0001u64, 0.5f64.sin()), (0x0003, 0.5f64.cos()), (0x0005, 0.5f64.tan()), (0x0006, 0.5f64.atan()), (0x0011, 0.5f64.ln())] {
            c.set_r(Reg::new(15), f);
            c.execute(0xCE, &[0xCE, 0x0E, 0x40, 0x50, 0x40, 0x60]).unwrap();
            assert_eq!(get(&c, 0x20050), want, "function {f:04X}");
        }
        c.set_r(Reg::new(15), 0x0001);
        c.cpu.mem.bytes[0x20060..0x20068].copy_from_slice(&2.0f64.to_bits().to_be_bytes());
        c.cpu.mem.bytes[0x20070..0x20078].copy_from_slice(&0.5f64.to_bits().to_be_bytes());
        c.execute(0xCE, &[0xCE, 0x6F, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(get(&c, 0x20050), 2.0f64.sqrt(), "CLFMF2 power");
        c.cpu.mem.bytes[0x20060..0x20064].copy_from_slice(&2.0f32.to_bits().to_be_bytes());
        c.cpu.mem.bytes[0x20070..0x20074].copy_from_slice(&0.5f32.to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x6F, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(&c.cpu.mem.bytes[0x20050..0x20054], &(2.0f64.sqrt() as f32).to_bits().to_be_bytes(), "CSFMF2 power");
    }

    /// An MF2 power's outcome: the receiver's bits, or the program exception's code.
    type Power = Result<u64, u8>;

    /// MF2 power (function 0001) of the operands with bits `x` and `y` in width `w`, the task's
    /// exception mask (TDE+15) `mask`: the receiver's bits, or the program exception's code,
    /// the receiver unchanged for every exception but overflow: p.2-21 completes an overflow,
    /// and what it stores then is fp_result's (not modelled), so it is not pinned here.
    fn mf2_power(w: Width, x: u64, y: u64, mask: u8) -> Power {
        use crate::address::{RealAddress, Tde};
        let mut c = sys(0);
        c.cpu.b[4] = VR | 0x20000;
        c.cpu.b[6] = VR | 0x20070;
        c.set_r(Reg::new(15), 0x0001);
        c.cpu.cur = Some(Tde(RealAddress::new(0x8D00)));
        c.cpu.mem.bytes[0x8D15] = mask;
        let n = w.pick_bits(4, 8) as usize;
        let at = |v: u64| v.to_be_bytes()[8 - n..].to_vec();
        c.cpu.mem.bytes[0x20050..0x20050 + n].copy_from_slice(&at(0xA5A5_A5A5_A5A5_A5A5));
        c.cpu.mem.bytes[0x20060..0x20060 + n].copy_from_slice(&at(x));
        c.cpu.mem.bytes[0x20070..0x20070 + n].copy_from_slice(&at(y));
        let op = w.pick_bits(0xAE, 0xCE) as u8;
        let r = c.execute(op, &[op, 0x6F, 0x40, 0x50, 0x40, 0x60]);
        let out = c.cpu.mem.bytes[0x20050..0x20050 + n].iter().fold(0u64, |v, &b| v << 8 | b as u64);
        match r {
            Ok(()) => Ok(out),
            Err(Fault::Prog(a)) => {
                if a.code != 0x28 {
                    assert_eq!(out, 0xA5A5_A5A5_A5A5_A5A5 >> (64 - 8 * n), "{x:X} ** {y:X}: suppressed");
                }
                Err(a.code)
            }
            other => panic!("{x:X} ** {y:X}: {other:?}"),
        }
    }

    /// CLFMF2's power (SC21-9037 p.10-87), each case with every floating-point exception
    /// masked (TDE+15 00) and allowed (3E): an infinite result from finite operands -- zero to
    /// a negative power among them -- is the overflow exception (28), masked the infinity; a
    /// complex result and +inf ** -inf are the invalid operand exception (42), masked the
    /// masked not-a-number 7FF8..; a masked not-a-number operand is the result with no
    /// exception, an unmasked one is 42, masked the larger fraction made masked; +inf ** +inf
    /// and the other infinite operands are IEEE pow's with no exception.  With every exception
    /// masked, a tiny result is the denormalized value.  With underflow allowed, p.10-87
    /// signals underflow even for an exact result; underflow is not modelled, so no case pins
    /// what happens then.
    #[test]
    fn clfmf2_power_follows_the_manual() {
        let f = |v: f64| v.to_bits();
        let (inf, ninf) = (f(f64::INFINITY), f(f64::NEG_INFINITY));
        // (x, y, masked result, allowed result)
        let cases: [(u64, u64, Power, Power); 16] = [
            (f(2.0), f(10.0), Ok(f(1024.0)), Ok(f(1024.0))),
            (f(10.0), f(400.0), Ok(inf), Err(0x28)),
            (f(-10.0), f(401.0), Ok(ninf), Err(0x28)),
            (f(0.0), f(-1.0), Ok(inf), Err(0x28)),
            (f(-0.0), f(-3.0), Ok(ninf), Err(0x28)),
            (f(0.0), f(0.0), Ok(f(1.0)), Ok(f(1.0))),
            (f(-8.0), f(1.0 / 3.0), Ok(DEFAULT_NAN), Err(0x42)),
            (inf, ninf, Ok(DEFAULT_NAN), Err(0x42)),
            (inf, inf, Ok(inf), Ok(inf)),
            (f(2.0), inf, Ok(inf), Ok(inf)),
            (ninf, f(3.0), Ok(ninf), Ok(ninf)),
            (inf, f(-2.0), Ok(0), Ok(0)),
            (0x7FF8_0000_0000_0005, f(0.0), Ok(0x7FF8_0000_0000_0005), Ok(0x7FF8_0000_0000_0005)),
            (0x7FF8_0000_0000_0001, 0xFFF8_0000_0000_0002, Ok(0xFFF8_0000_0000_0002), Ok(0xFFF8_0000_0000_0002)),
            (f(1.0), 0x7FF0_0000_0000_0003, Ok(0x7FF8_0000_0000_0003), Err(0x42)),
            (0x7FF8_0000_0000_0001, 0x7FF0_0000_0000_0009, Ok(0x7FF8_0000_0000_0001), Err(0x42)),
        ];
        for (x, y, masked, allowed) in cases {
            assert_eq!(mf2_power(Width::Long, x, y, 0x00), masked, "{x:X} ** {y:X} masked");
            assert_eq!(mf2_power(Width::Long, x, y, 0x3E), allowed, "{x:X} ** {y:X} allowed");
        }
        // zero to a negative power is no zero divide: that mask bit alone lets it complete
        assert_eq!(mf2_power(Width::Long, f(0.0), f(-1.0), 0x08), Ok(inf));
        // masked, an exact denormalized result (underflow allowed is not modelled: see above)
        assert_eq!(mf2_power(Width::Long, f(2.0), f(-1074.0), 0x00), Ok(1));
    }

    /// CSFMF2's power (SC21-9037 p.10-92), where it differs from CLFMF2's: a complex result and
    /// both sources zero are the specification exception (18), whatever the mask; any
    /// infinite source is the invalid operand exception (42), masked 7FC00000.  The rest as
    /// CLFMF2's, the result rounded to short first (10 ** 40 overflows), a not-a-number's
    /// fraction compared in the short form, and underflow likewise pinned only masked.
    #[test]
    fn csfmf2_power_follows_the_manual() {
        let f = |v: f32| v.to_bits() as u64;
        let (inf, ninf) = (f(f32::INFINITY), f(f32::NEG_INFINITY));
        let cases: [(u64, u64, Power, Power); 13] = [
            (f(2.0), f(0.5), Ok(f(2.0f32.sqrt())), Ok(f(2.0f32.sqrt()))),
            (f(10.0), f(40.0), Ok(inf), Err(0x28)),
            (f(0.0), f(-1.0), Ok(inf), Err(0x28)),
            (f(0.0), f(0.0), Err(0x18), Err(0x18)),
            (f(-0.0), f(0.0), Err(0x18), Err(0x18)),
            (f(-1.0), f(0.5), Err(0x18), Err(0x18)),
            (inf, f(2.0), Ok(0x7FC0_0000), Err(0x42)),
            (f(2.0), ninf, Ok(0x7FC0_0000), Err(0x42)),
            (inf, inf, Ok(0x7FC0_0000), Err(0x42)),
            (f(0.0), f(3.0), Ok(0), Ok(0)),
            (0x7FC0_0002, f(1.0), Ok(0x7FC0_0002), Ok(0x7FC0_0002)),
            (0x7F80_0001, f(1.0), Ok(0x7FC0_0001), Err(0x42)),
            (0x7F80_0003, 0x7FC0_0001, Ok(0x7FC0_0001), Err(0x42)),
        ];
        for (x, y, masked, allowed) in cases {
            assert_eq!(mf2_power(Width::Short, x, y, 0x00), masked, "{x:X} ** {y:X} masked");
            assert_eq!(mf2_power(Width::Short, x, y, 0x3E), allowed, "{x:X} ** {y:X} allowed");
        }
        // masked, an exact denormalized result (underflow allowed is not modelled)
        assert_eq!(mf2_power(Width::Short, f(2.0), f(-149.0), 0x00), Ok(1));
    }

    #[test]
    fn a_tie_rounds_to_the_even_integer() {
        let r: Vec<f64> = [2.5, 3.5, -2.5, -3.5, 2.4, 2.6, -0.5, 0.5, 1e300].iter().map(|&x| super::round_half_even(x)).collect();
        assert_eq!(r, [2.0, 4.0, -2.0, -4.0, 2.0, 3.0, -0.0, 0.0, 1e300]);
    }

    /// CE e9 CVBLF, the manual's example (SC21-9037-03, CONVERT BINARY TO LONG FLOAT): `CE79 4050 4060`, 8-byte source
    /// 00000000000000FF -> 406FE00000000000 (255.0 as an IEEE double); CC unchanged.
    #[test]
    fn cvblf_manual_example_is_ieee_double() {
        let mut c = sys(0);
        c.cpu.mem.bytes[0x20060..0x20068].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0xFF]);
        c.cpu.b[4] = VR | 0x20000;
        c.cpu.cc = Cc::new(1);
        c.execute(0xCE, &[0xCE, 0x79, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(&c.cpu.mem.bytes[0x20050..0x20058], &[0x40, 0x6F, 0xE0, 0, 0, 0, 0, 0]);
        assert_eq!(c.cpu.cc.bits(), 1);
        // the 4-byte source form (L = 3), negative
        c.cpu.mem.bytes[0x20060..0x20064].copy_from_slice(&(-2i32).to_be_bytes());
        c.execute(0xCE, &[0xCE, 0x39, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(&c.cpu.mem.bytes[0x20050..0x20058], &(-2.0f64).to_bits().to_be_bytes());
    }

    /// CE e1 ALF two-operand, CE e3 MLF three-operand (B3 = 5), CE e0 CLF's CC, CE e8 CVLFB and
    /// e6 CVLFBT (truncate) on 2.5.
    #[test]
    fn long_float_storage_group() {
        let mut c = sys(0);
        let put = |c: &mut SysImpi<NoBus>, at: usize, v: f64| c.cpu.mem.bytes[at..at + 8].copy_from_slice(&v.to_bits().to_be_bytes());
        let get = |c: &SysImpi<NoBus>, at: usize| f64::from_bits(u64::from_be_bytes(c.cpu.mem.bytes[at..at + 8].try_into().unwrap()));
        c.cpu.b[4] = VR | 0x20000;
        c.cpu.b[5] = VR | 0x20070;
        put(&mut c, 0x20050, 1.5);
        put(&mut c, 0x20060, -4.0);
        put(&mut c, 0x20070, 3.0);
        c.execute(0xCE, &[0xCE, 0x01, 0x40, 0x50, 0x40, 0x60]).unwrap(); // ALF 050(B4),060(B4)
        assert_eq!(get(&c, 0x20050), -2.5);
        assert_eq!(c.cpu.cc.bits(), 1, "negative result");
        c.execute(0xCE, &[0xCE, 0x53, 0x40, 0x50, 0x40, 0x60]).unwrap(); // MLF 050(B4),060(B4),B5: -4 * 3
        assert_eq!(get(&c, 0x20050), -12.0);
        c.execute(0xCE, &[0xCE, 0x00, 0x40, 0x50, 0x40, 0x60]).unwrap(); // CLF -12 vs -4
        assert_eq!(c.cpu.cc.bits(), 1);
        put(&mut c, 0x20050, 2.5);
        c.execute(0xCE, &[0xCE, 0x38, 0x40, 0x58, 0x40, 0x50]).unwrap(); // CVLFB 058(B4),050(B4), 4 bytes, nearest
        assert_eq!(&c.cpu.mem.bytes[0x20058..0x2005C], &2i32.to_be_bytes(), "ties to even");
        c.execute(0xCE, &[0xCE, 0xB8, 0x40, 0x58, 0x40, 0x50]).unwrap(); // decimal round
        assert_eq!(&c.cpu.mem.bytes[0x20058..0x2005C], &3i32.to_be_bytes());
        put(&mut c, 0x20050, -2.75);
        c.execute(0xCE, &[0xCE, 0x36, 0x40, 0x58, 0x40, 0x50]).unwrap(); // CVLFBT: truncate
        assert_eq!(&c.cpu.mem.bytes[0x20058..0x2005C], &(-2i32).to_be_bytes());
        c.execute(0xCE, &[0xCE, 0x07, 0x40, 0x58, 0x40, 0x50]).unwrap(); // CVLSF
        assert_eq!(f32::from_bits(u32::from_be_bytes(c.cpu.mem.bytes[0x20058..0x2005C].try_into().unwrap())), -2.75);
    }

    /// CVLFB of a value outside the 4-byte range (25264513494.1): exception 4A,
    /// invalid floating-point conversion, the instruction suppressed -- operand 1 unchanged
    /// (SC21-9037-03 p.10-122).
    #[test]
    fn an_out_of_range_conversion_is_exception_4a() {
        let mut c = sys(0);
        c.cpu.b[4] = VR | 0x20000;
        c.cpu.mem.bytes[0x20050..0x20058].copy_from_slice(&25264513494.11765f64.to_bits().to_be_bytes());
        c.cpu.mem.bytes[0x20058..0x2005C].copy_from_slice(&[0xA5; 4]);
        match c.execute(0xCE, &[0xCE, 0x38, 0x40, 0x58, 0x40, 0x50]) {
            Err(super::super::Fault::Prog(a)) => assert_eq!(a.code, 0x4A),
            other => panic!("expected exception 4A, got {other:?}"),
        }
        assert_eq!(&c.cpu.mem.bytes[0x20058..0x2005C], &[0xA5; 4], "suppressed: operand 1 unchanged");
    }

    /// CVLFB to 8 bytes at the top of the range: 2^63 is out of range (exception 4A, operand 1
    /// unchanged), 2^63 - 1024 (the float below it) converts.
    #[test]
    fn an_eight_byte_conversion_of_two_to_the_63_is_exception_4a() {
        let mut c = sys(0);
        c.cpu.b[4] = VR | 0x20000;
        c.cpu.mem.bytes[0x20050..0x20058].copy_from_slice(&2f64.powi(63).to_bits().to_be_bytes());
        c.cpu.mem.bytes[0x20058..0x20060].copy_from_slice(&[0xA5; 8]);
        match c.execute(0xCE, &[0xCE, 0x78, 0x40, 0x58, 0x40, 0x50]) {
            Err(super::super::Fault::Prog(a)) => assert_eq!(a.code, 0x4A),
            other => panic!("expected exception 4A, got {other:?}"),
        }
        assert_eq!(&c.cpu.mem.bytes[0x20058..0x20060], &[0xA5; 8], "suppressed: operand 1 unchanged");
        c.cpu.mem.bytes[0x20050..0x20058].copy_from_slice(&(2f64.powi(63) - 1024.0).to_bits().to_be_bytes());
        c.execute(0xCE, &[0xCE, 0x78, 0x40, 0x58, 0x40, 0x50]).unwrap();
        assert_eq!(&c.cpu.mem.bytes[0x20058..0x20060], &0x7FFF_FFFF_FFFF_FC00u64.to_be_bytes());
    }

    /// 3A SLFR F1,F0, 39 ALFR, 38 CLFR, 1C LFR, 0A SSFR rounds to single.
    #[test]
    fn float_register_to_register_family() {
        let mut c = sys(0);
        c.cpu.f[0] = 2.5f64.to_bits();
        c.cpu.f[1] = 10.0f64.to_bits();
        c.execute(0x3A, &[0x3A, 0x10]).unwrap(); // SLFR F1,F0
        assert_eq!(f64::from_bits(c.cpu.f[1]), 7.5);
        assert_eq!(c.cpu.cc.bits(), 2);
        c.execute(0x38, &[0x38, 0x01]).unwrap(); // CLFR F0,F1: 2.5 < 7.5
        assert_eq!(c.cpu.cc.bits(), 1);
        c.execute(0x1C, &[0x1C, 0x21]).unwrap(); // LFR F2,F1
        c.execute(0x39, &[0x39, 0x20]).unwrap(); // ALFR F2,F0
        assert_eq!(f64::from_bits(c.cpu.f[2]), 10.0);
        c.cpu.f[3] = 0.1f64.to_bits();
        c.cpu.f[4] = 0.0f64.to_bits();
        c.execute(0x0A, &[0x0A, 0x43]).unwrap(); // SSFR F4,F3 = -0.1 as single
        assert_eq!(f64::from_bits(c.cpu.f[4]), -0.1f32 as f64);
        assert_eq!(c.cpu.cc.bits(), 1);
    }

    /// 78: LLF F1 <- storage, MLFRS F1 *= storage, ALFRS, STLF.
    #[test]
    fn float_register_group_round_trip() {
        let mut c = sys(0);
        let put = |c: &mut SysImpi<NoBus>, at: usize, v: f64| c.cpu.mem.bytes[at..at + 8].copy_from_slice(&v.to_bits().to_be_bytes());
        c.cpu.b[1] = VR | 0x20000;
        put(&mut c, 0x200F0, 6.0);
        put(&mut c, 0x200F8, 0.5);
        c.execute(0x78, &[0x78, 0x1D, 0x10, 0xF0]).unwrap(); // LLF F1,0F0(B1)
        assert_eq!(f64::from_bits(c.cpu.f[1]), 6.0);
        c.execute(0x78, &[0x78, 0x1B, 0x10, 0xF8]).unwrap(); // MLFRS F1,0F8(B1)
        assert_eq!(f64::from_bits(c.cpu.f[1]), 3.0);
        assert_eq!(c.cpu.cc.bits(), 2);
        c.execute(0x78, &[0x78, 0x19, 0x10, 0xF0]).unwrap(); // ALFRS F1,0F0(B1)
        c.execute(0x78, &[0x78, 0x1E, 0x10, 0x58]).unwrap(); // STLF F1,058(B1)
        assert_eq!(&c.cpu.mem.bytes[0x20058..0x20060], &9.0f64.to_bits().to_be_bytes());
        c.execute(0x78, &[0x78, 0x18, 0x10, 0xF0]).unwrap(); // CLFRS F1 (9) vs 6
        assert_eq!(c.cpu.cc.bits(), 2);
    }

    /// SC21-9037 p.10-150: `AE7` CVSLF widens a short float in storage to a long one; CC kept.
    #[test]
    fn cvslf_widens_a_short_float() {
        let mut c = sys(0);
        let vr = |r: u64| VirtualAddress::vr(crate::system::real(r));
        c.w32(vr(0x138), 1.5f32.to_bits() as u64).unwrap();
        c.cpu.b[3] = VR;
        c.cpu.cc = Cc::new(3);
        c.execute(0xAE, &[0xAE, 0x07, 0x31, 0x40, 0x31, 0x38]).unwrap(); // CVSLF 140(B3),138(B3)
        assert_eq!((c.lf(vr(0x140)).unwrap(), c.cpu.cc.bits()), (1.5, 3));
    }

    /// SC21-9037 p.10-138: `AEB` CVPDSF, packed (R(F) = 05 02: 5 digits, 2 fraction) to short.
    #[test]
    fn cvpdsf_converts_packed_to_short_float() {
        let mut c = sys(0);
        c.cpu.b[3] = VR;
        for (packed, want) in [([0x12u8, 0x34, 0x5C], 123.45f32), ([0x00, 0x05, 0x0D], -0.5)] {
            for (k, b) in packed.iter().enumerate() {
                c.w8(VirtualAddress::vr(crate::system::real(0x200 + k as u64)), *b as u64).unwrap();
            }
            c.set_r(Reg::new(15), 0x0502);
            c.execute(0xAE, &[0xAE, 0x0B, 0x31, 0x00, 0x32, 0x00]).unwrap(); // CVPDSF 100(B3),200(B3)
            assert_eq!(f32::from_bits(c.u32_(VirtualAddress::vr(crate::system::real(0x100))).unwrap() as u32), want);
        }
    }

    /// `39` ALFR with an infinite operand stores inf (no exception, the run goes
    /// on) as the 78 group's results do.
    #[test]
    fn alfr_with_an_infinite_operand_stores_inf() {
        let mut c = sys(0);
        c.cpu.f[1] = 96.955f64.to_bits();
        c.cpu.f[2] = f64::INFINITY.to_bits();
        c.execute(0x39, &[0x39, 0x12]).unwrap(); // ALFR F1,F2
        assert_eq!((f64::from_bits(c.cpu.f[1]), c.cpu.cc.bits()), (f64::INFINITY, 2));
    }

    /// `0E e4` CPLFR complements a long float register and sets
    /// the result CC (fcc): 2.5 -> -2.5 CC 1, -4 -> 4 CC 2, 0 -> -0 CC 0.
    #[test]
    fn cplfr_complements_and_sqrlfr_roots_a_float_register() {
        let mut c = sys(0);
        for (v, r, cc) in [(2.5f64, -2.5f64, 1u8), (-4.0, 4.0, 2), (0.0, -0.0, 0)] {
            c.cpu.f[1] = v.to_bits();
            c.execute(0x0E, &[0x0E, 0x14]).unwrap(); // CPLFR F1
            assert_eq!((f64::from_bits(c.cpu.f[1]), c.cpu.cc.bits()), (r, cc), "F1 {v}");
        }
        assert!(c.execute(0x0E, &[0x0E, 0x17]).is_err(), "0E e7 is not implemented");
        c.cpu.f[0] = 6.25f64.to_bits();
        c.execute(0x0E, &[0x0E, 0x00]).unwrap(); // SQRLFR F0
        assert_eq!((f64::from_bits(c.cpu.f[0]), c.cpu.cc.bits()), (2.5, 2));
        c.cpu.f[0] = (-1.0f64).to_bits();
        c.execute(0x0E, &[0x0E, 0x00]).unwrap(); // no task: the exception masked
        assert_eq!((c.cpu.f[0], c.cpu.cc.bits()), (DEFAULT_NAN, 3), "the square root of a negative, masked");
    }

    /// The short and long forms of each storage pair checked against their expected bits: ASF/ALF on 0.1 + 0.2
    /// (single and double rounding; ASF leaves the CC, ALF sets it), DSF/DLF on 1/3, CSF's CC,
    /// CVSFB on the tie 2.5 (nearest and decimal round), CVBSF/CVBLF on 2^60 + 2^36 + 1 (an
    /// integer whose single rounding differs from a rounding through double), CVSFPD/CVLFPD on
    /// the tie 2.5, CVPDLF on 123.45, CSFMF1/CLFMF1's square root and exponential, and the
    /// register forms SQRSFR, CPSFR, ASFRS and DSFRS.
    #[test]
    fn short_and_long_pairs_pin_their_bits() {
        let mut c = sys(0);
        let put32 = |c: &mut SysImpi<NoBus>, at: usize, v: f32| c.cpu.mem.bytes[at..at + 4].copy_from_slice(&v.to_bits().to_be_bytes());
        let put64 = |c: &mut SysImpi<NoBus>, at: usize, v: f64| c.cpu.mem.bytes[at..at + 8].copy_from_slice(&v.to_bits().to_be_bytes());
        let get32 = |c: &SysImpi<NoBus>, at: usize| u32::from_be_bytes(c.cpu.mem.bytes[at..at + 4].try_into().unwrap());
        let get64 = |c: &SysImpi<NoBus>, at: usize| u64::from_be_bytes(c.cpu.mem.bytes[at..at + 8].try_into().unwrap());
        c.cpu.b[4] = VR | 0x20000;
        c.cpu.b[5] = VR | 0x20070;
        // ASF 050(B4),060(B4): 0.1 + 0.2 in single; the CC is not changed
        put32(&mut c, 0x20050, 0.1);
        put32(&mut c, 0x20060, 0.2);
        c.cpu.cc = Cc::new(3);
        c.execute(0xAE, &[0xAE, 0x01, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!((get32(&c, 0x20050), c.cpu.cc.bits()), (0x3E99_999A, 3), "ASF");
        // ALF: the same in double; CC 2
        put64(&mut c, 0x20050, 0.1);
        put64(&mut c, 0x20060, 0.2);
        c.execute(0xCE, &[0xCE, 0x01, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!((get64(&c, 0x20050), c.cpu.cc.bits()), (0x3FD3_3333_3333_3334, 2), "ALF");
        // DSF 050(B4),060(B4),B5: op1 <- op2 / op3 = 1 / 3 in single; DLF the same in double
        put32(&mut c, 0x20060, 1.0);
        put32(&mut c, 0x20070, 3.0);
        c.execute(0xAE, &[0xAE, 0x54, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(get32(&c, 0x20050), 0x3EAA_AAAB, "DSF");
        put64(&mut c, 0x20060, 1.0);
        put64(&mut c, 0x20070, 3.0);
        c.execute(0xCE, &[0xCE, 0x54, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(get64(&c, 0x20050), 0x3FD5_5555_5555_5555, "DLF");
        // CSF 060(B4),070(B4): 1 < 3, CC 1
        put32(&mut c, 0x20060, 1.0);
        put32(&mut c, 0x20070, 3.0);
        c.execute(0xAE, &[0xAE, 0x00, 0x40, 0x60, 0x40, 0x70]).unwrap();
        assert_eq!(c.cpu.cc.bits(), 1, "CSF");
        // CVSFB 058(B4),050(B4): 2.5 to a 4-byte integer, nearest (ties even) then decimal round
        put32(&mut c, 0x20050, 2.5);
        c.execute(0xAE, &[0xAE, 0x38, 0x40, 0x58, 0x40, 0x50]).unwrap();
        assert_eq!(get32(&c, 0x20058), 2, "CVSFB nearest");
        c.execute(0xAE, &[0xAE, 0xB8, 0x40, 0x58, 0x40, 0x50]).unwrap();
        assert_eq!(get32(&c, 0x20058), 3, "CVSFB decimal round");
        // CVBSF 050(B4),060(B4) (L = 7): 2^60 + 2^36 + 1 rounds once to single, up; through
        // double it would round down to 2^60
        let x: i64 = (1 << 60) + (1 << 36) + 1;
        assert_ne!((x as f32).to_bits(), (x as f64 as f32).to_bits(), "the pin tells one rounding from two");
        c.cpu.mem.bytes[0x20060..0x20068].copy_from_slice(&x.to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x79, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(get32(&c, 0x20050), (x as f32).to_bits(), "CVBSF");
        c.execute(0xCE, &[0xCE, 0x79, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(get64(&c, 0x20050), (x as f64).to_bits(), "CVBLF");
        // CVSFPD 050(B4),060(B4) with R(F) = 03 00 (3 digits, none fractional): 2.5 -> 002F
        // nearest, 003F decimal round; CVLFPD the same from a double
        c.set_r(Reg::new(15), 0x0300);
        put32(&mut c, 0x20060, 2.5);
        c.execute(0xAE, &[0xAE, 0x0A, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(&c.cpu.mem.bytes[0x20050..0x20052], &[0x00, 0x2F], "CVSFPD nearest");
        c.execute(0xAE, &[0xAE, 0x8A, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(&c.cpu.mem.bytes[0x20050..0x20052], &[0x00, 0x3F], "CVSFPD decimal round");
        put64(&mut c, 0x20060, 2.5);
        c.execute(0xCE, &[0xCE, 0x0A, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(&c.cpu.mem.bytes[0x20050..0x20052], &[0x00, 0x2F], "CVLFPD nearest");
        c.execute(0xCE, &[0xCE, 0x8A, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(&c.cpu.mem.bytes[0x20050..0x20052], &[0x00, 0x3F], "CVLFPD decimal round");
        // CVPDLF 050(B4),060(B4), R(F) = 05 02: 12345C -> 123.45 as a double
        c.set_r(Reg::new(15), 0x0502);
        c.cpu.mem.bytes[0x20060..0x20063].copy_from_slice(&[0x12, 0x34, 0x5C]);
        c.execute(0xCE, &[0xCE, 0x0B, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(get64(&c, 0x20050), 123.45f64.to_bits(), "CVPDLF");
        // CSFMF1 / CLFMF1 050(B4),060(B4) compute sqrt (0020) and exp (0010) in double,
        // then round the short form to single.  FreeBSD's libm gives exp(1) one ULP above
        // the nearest double.  Allow that difference only for the long form of exp(1).
        for (fun, x, short, long, max_ulps) in [
            (0x0020u64, 2.0f64, 0x3FB5_04F3u32, 0x3FF6_A09E_667F_3BCDu64, 0),
            (0x0010, 0.5, 0x3FD3_094C, 0x3FFA_6129_8E1E_069C, 0),
            (0x0010, 1.0, 0x402D_F854, 0x4005_BF0A_8B14_5769, 1),
        ] {
            c.set_r(Reg::new(15), fun);
            put32(&mut c, 0x20060, x as f32);
            c.execute(0xAE, &[0xAE, 0x0E, 0x40, 0x50, 0x40, 0x60]).unwrap();
            assert_eq!(get32(&c, 0x20050), short, "CSFMF1 {fun:04X}({x})");
            put64(&mut c, 0x20060, x);
            c.execute(0xCE, &[0xCE, 0x0E, 0x40, 0x50, 0x40, 0x60]).unwrap();
            let got = get64(&c, 0x20050);
            assert!(got.abs_diff(long) <= max_ulps, "CLFMF1 {fun:04X}({x}) got {got:016X}, expected {long:016X} within {max_ulps} ULP");
        }
        // SQRSFR F0 and CPSFR F1: the register forms round to single
        c.cpu.f[0] = 2.0f64.to_bits();
        c.execute(0x0E, &[0x0E, 0x01]).unwrap();
        assert_eq!(c.cpu.f[0], (2.0f64.sqrt() as f32 as f64).to_bits(), "SQRSFR");
        c.cpu.f[1] = 0.1f64.to_bits();
        c.execute(0x0E, &[0x0E, 0x15]).unwrap();
        assert_eq!((c.cpu.f[1], c.cpu.cc.bits()), ((-(0.1f32 as f64)).to_bits(), 1), "CPSFR");
        // ASFRS F1,0F0(B1): F1 (0.1) + a short 0.2 from storage, rounded to single; DSFRS by a
        // short 0 is infinity with CC 2 (no task: the zero-divide exception is masked)
        c.cpu.b[1] = VR | 0x20000;
        c.cpu.f[1] = 0.1f64.to_bits();
        put32(&mut c, 0x200F0, 0.2);
        c.execute(0x78, &[0x78, 0x11, 0x10, 0xF0]).unwrap();
        assert_eq!((c.cpu.f[1], c.cpu.cc.bits()), (((0.1f64 + 0.2f32 as f64) as f32 as f64).to_bits(), 2), "ASFRS");
        put32(&mut c, 0x200F0, 0.0);
        c.execute(0x78, &[0x78, 0x14, 0x10, 0xF0]).unwrap();
        assert_eq!((f64::from_bits(c.cpu.f[1]), c.cpu.cc.bits()), (f64::INFINITY, 2), "DSFRS by zero");
    }

    fn put32(c: &mut SysImpi<NoBus>, at: usize, bits: u32) {
        c.cpu.mem.bytes[at..at + 4].copy_from_slice(&bits.to_be_bytes());
    }
    fn get32(c: &SysImpi<NoBus>, at: usize) -> u32 {
        u32::from_be_bytes(c.cpu.mem.bytes[at..at + 4].try_into().unwrap())
    }

    /// `0E e2` TLFR sets the CC from the register against zero (0 zero of either sign, 1
    /// negative, 2 positive, 3 not a number) and leaves the register as it was.
    #[test]
    fn tlfr_tests_a_float_register_against_zero() {
        let mut c = sys(0);
        for (bits, cc) in [
            (2.5f64.to_bits(), 2u8),
            ((-2.5f64).to_bits(), 1),
            (0.0f64.to_bits(), 0),
            ((-0.0f64).to_bits(), 0),
            (f64::MIN_POSITIVE.to_bits(), 2),
            (f64::NEG_INFINITY.to_bits(), 1),
            (f64::INFINITY.to_bits(), 2),
            (DEFAULT_NAN, 3),
            (0xFFF0_0000_0000_0001, 3),
        ] {
            c.cpu.f[7] = bits;
            c.cpu.cc = Cc::new(if cc == 3 { 0 } else { 3 });
            c.execute(0x0E, &[0x0E, 0x72]).unwrap(); // TLFR F7
            assert_eq!((c.cpu.cc.bits(), c.cpu.f[7]), (cc, bits), "{bits:016X}");
        }
    }

    /// `0E e6` SPLFR clears the register's sign bit and nothing else; the CC is kept.
    #[test]
    fn splfr_makes_a_float_register_positive() {
        let mut c = sys(0);
        for (bits, want) in [
            ((-2.5f64).to_bits(), 2.5f64.to_bits()),
            (2.5f64.to_bits(), 2.5f64.to_bits()),
            ((-0.0f64).to_bits(), 0),
            (f64::NEG_INFINITY.to_bits(), f64::INFINITY.to_bits()),
            (0xFFF8_0000_0000_0123, 0x7FF8_0000_0000_0123),
        ] {
            c.cpu.f[1] = bits;
            c.cpu.cc = Cc::new(1);
            c.execute(0x0E, &[0x0E, 0x16]).unwrap(); // SPLFR F1
            assert_eq!((c.cpu.f[1], c.cpu.cc.bits()), (want, 1), "{bits:016X}");
        }
        c.cpu.f[0] = (-1.0f64).to_bits();
        c.execute(0x0E, &[0x0E, 0x06]).unwrap(); // SPLFR F0: only the named register
        assert_eq!((c.cpu.f[0], c.cpu.f[1]), (1.0f64.to_bits(), 0x7FF8_0000_0000_0123));
    }

    /// The short operand path of a math-function dispatcher: `LSF F1,148(B3); TSFR F1; BC
    /// mE,..` -- CC 3 falls through to the not-a-number handling (the sign masked off, the quiet
    /// bit tested), every other CC goes on to `LXSFR F1; STLF F1,0C0(B3)`, the long form the
    /// not-a-number path makes with CVSLF. So TSFR gives CC 3 exactly for a not-a-number, and
    /// LXSFR leaves in F(n) the long value CVSLF gives for the same short.
    #[test]
    fn the_short_operand_path_tests_then_extends() {
        let mut c = sys(0);
        c.cpu.b[3] = VR | 0x20000;
        for v in [1.5f32, -0.1, 0.0, -0.0, f32::MAX, f32::MIN_POSITIVE, f32::from_bits(1), f32::INFINITY] {
            put32(&mut c, 0x20148, v.to_bits());
            c.execute(0x78, &[0x78, 0x15, 0x31, 0x48]).unwrap(); // LSF F1,148(B3)
            c.execute(0x0E, &[0x0E, 0x13]).unwrap(); // TSFR F1
            let want = if v == 0.0 { 0 } else if v < 0.0 { 1 } else { 2 };
            assert_eq!(c.cpu.cc.bits(), want, "{v:e}");
            c.execute(0x0E, &[0x0E, 0x18]).unwrap(); // LXSFR F1
            assert_eq!((c.cpu.f[1], c.cpu.cc.bits()), ((v as f64).to_bits(), want), "{v:e}");
            c.execute(0x78, &[0x78, 0x1E, 0x30, 0xC0]).unwrap(); // STLF F1,0C0(B3)
            let at = 0x200C0;
            let stored = u64::from_be_bytes(c.cpu.mem.bytes[at..at + 8].try_into().unwrap());
            assert_eq!(stored, (v as f64).to_bits(), "{v:e}");
        }
        for nan in [0x7FC0_0000u32, 0xFF80_0001] {
            put32(&mut c, 0x20148, nan);
            c.execute(0x78, &[0x78, 0x15, 0x31, 0x48]).unwrap(); // LSF F1,148(B3)
            c.execute(0x0E, &[0x0E, 0x13]).unwrap(); // TSFR F1
            assert_eq!(c.cpu.cc.bits(), 3, "{nan:08X}");
            assert!(matches!(c.execute(0x0E, &[0x0E, 0x18]), Err(Fault::NotImpl(_))), "{nan:08X}");
        }
    }

    /// TSFR and LXSFR on a register already holding a short value (+0.5 and -0.25, set directly,
    /// not by LSF): F1 = 3FE0000000000000 gives CC 2, F1 = BFD0000000000000 CC 1, and LXSFR
    /// keeps both the register and the CC.
    #[test]
    fn tsfr_and_lxsfr_on_a_register_holding_a_short_value() {
        let mut c = sys(0);
        for (bits, cc) in [(0x3FE0_0000_0000_0000u64, 2u8), (0xBFD0_0000_0000_0000, 1)] {
            c.cpu.f[1] = bits;
            c.cpu.cc = Cc::new(3);
            c.execute(0x0E, &[0x0E, 0x13]).unwrap(); // TSFR F1
            assert_eq!((c.cpu.f[1], c.cpu.cc.bits()), (bits, cc), "{bits:016X}");
            c.execute(0x0E, &[0x0E, 0x18]).unwrap(); // LXSFR F1
            assert_eq!((c.cpu.f[1], c.cpu.cc.bits()), (bits, cc), "{bits:016X}");
        }
    }

    /// TSFR and LXSFR of a register value no short float holds stop the run, leaving the register
    /// and the CC.
    #[test]
    fn tsfr_and_lxsfr_stop_on_a_long_value() {
        let mut c = sys(0);
        for b in [[0x0Eu8, 0x23], [0x0E, 0x28]] {
            c.cpu.f[2] = 0.1f64.to_bits();
            c.cpu.cc = Cc::new(1);
            assert!(matches!(c.execute(0x0E, &b), Err(Fault::NotImpl(_))), "{b:02X?}");
            assert_eq!((c.cpu.f[2], c.cpu.cc.bits()), (0.1f64.to_bits(), 1), "{b:02X?}");
        }
    }

    /// An arc-sine prologue: `LLF F0,008(B1); LFR F1,F0; SPLFR F1; STLF F1,0A0(B3)`, then the
    /// high halfword stored is compared with 3FF0 (|x| < 1) and `TLFR F0` picks the sign of the
    /// result for |x| = 1.
    #[test]
    fn the_arc_sine_prologue_takes_the_magnitude_and_tests_the_sign() {
        let mut c = sys(0);
        c.cpu.b[1] = VR | 0x20000;
        c.cpu.b[3] = VR | 0x30000;
        for (x, high, cc) in [(-0.5f64, 0x3FE0u16, 1u8), (0.5, 0x3FE0, 2), (-1.0, 0x3FF0, 1), (1.0, 0x3FF0, 2)] {
            c.cpu.mem.bytes[0x20008..0x20010].copy_from_slice(&x.to_bits().to_be_bytes());
            c.execute(0x78, &[0x78, 0x0D, 0x10, 0x08]).unwrap(); // LLF F0,008(B1)
            c.execute(0x1C, &[0x1C, 0x10]).unwrap(); // LFR F1,F0
            c.execute(0x0E, &[0x0E, 0x16]).unwrap(); // SPLFR F1
            c.execute(0x78, &[0x78, 0x1E, 0x30, 0xA0]).unwrap(); // STLF F1,0A0(B3)
            assert_eq!(u16::from_be_bytes([c.cpu.mem.bytes[0x300A0], c.cpu.mem.bytes[0x300A1]]), high, "|{x}|");
            c.execute(0x0E, &[0x0E, 0x02]).unwrap(); // TLFR F0
            assert_eq!((c.cpu.cc.bits(), f64::from_bits(c.cpu.f[0])), (cc, x), "{x}");
        }
    }

    /// `78 e7` LXSF loads a short float extended exactly to long (a subnormal short is a normal
    /// long), the CC kept; a not-a-number stops as not implemented with the register unchanged.
    #[test]
    fn lxsf_loads_a_short_float_extended() {
        let mut c = sys(0);
        c.cpu.b[5] = VR | 0x20000;
        for v in [0.1f32, -3.75, 0.0, -0.0, f32::MAX, f32::MIN_POSITIVE, f32::from_bits(1), f32::NEG_INFINITY] {
            put32(&mut c, 0x20004, v.to_bits());
            c.cpu.cc = Cc::new(3);
            c.execute(0x78, &[0x78, 0x07, 0x50, 0x04]).unwrap(); // LXSF F0,004(B5)
            assert_eq!((c.cpu.f[0], c.cpu.cc.bits()), ((v as f64).to_bits(), 3), "{v:e}");
        }
        c.cpu.f[0] = 1.0f64.to_bits();
        for nan in [0x7FC0_0000u32, 0xFF80_0001] {
            put32(&mut c, 0x20004, nan);
            match c.execute(0x78, &[0x78, 0x07, 0x50, 0x04]) {
                Err(Fault::NotImpl(t)) => assert!(t.starts_with("78 e7 LXSF"), "{t}"),
                r => panic!("{nan:08X}: {r:?}"),
            }
            assert_eq!(c.cpu.f[0], 1.0f64.to_bits(), "{nan:08X}: unchanged");
        }
    }

    /// `78 eF` STRF stores the register rounded to short, to the nearest with a tie to the
    /// even, the register and the CC kept; the bounds of the stored range are the largest
    /// finite short (and what rounds to it) and the smallest normal one.
    #[test]
    fn strf_stores_a_float_register_rounded_to_short() {
        let mut c = sys(0);
        c.cpu.b[5] = VR | 0x20000;
        let one = 1.0f64.to_bits();
        for (bits, want) in [
            (0.1f64.to_bits(), 0x3DCC_CCCDu32),
            ((-3.75f64).to_bits(), 0xC070_0000),
            (one + (1 << 28), 0x3F80_0000), // 1 + 2^-24: the tie goes to the even, down
            (one + (3 << 28), 0x3F80_0002), // 1 + 3 * 2^-24: the tie goes to the even, up
            (0.0f64.to_bits(), 0),
            ((-0.0f64).to_bits(), 0x8000_0000),
            (0x47EF_FFFF_E091_FF3D, 0x7F7F_FFFF), // above the largest short, rounding to it
            (0x3810_0000_0000_0000, 0x0080_0000), // the smallest normal short
        ] {
            c.cpu.f[7] = bits;
            c.cpu.cc = Cc::new(3);
            c.execute(0x78, &[0x78, 0x7F, 0x50, 0x04]).unwrap(); // STRF F7,004(B5)
            assert_eq!((get32(&c, 0x20004), c.cpu.f[7], c.cpu.cc.bits()), (want, bits, 3), "{bits:016X}");
        }
    }

    /// STRF of a value with no finite normal short form stops as not implemented, the storage
    /// operand unchanged: an infinity, a not-a-number, a magnitude rounding past the largest
    /// short (the halfway point included) and one below the smallest normal short.
    #[test]
    fn strf_outside_the_normal_short_range_stops() {
        let mut c = sys(0);
        c.cpu.b[5] = VR | 0x20000;
        for bits in [
            f64::INFINITY.to_bits(),
            f64::NEG_INFINITY.to_bits(),
            DEFAULT_NAN,
            1e39f64.to_bits(),
            0x47EF_FFFF_F000_0000, // halfway between the largest short and the next power: to the even, past it
            0x380F_FFFF_FF9F_DBA8, // just below the smallest normal short
            (-1e-40f64).to_bits(),
        ] {
            c.cpu.f[7] = bits;
            put32(&mut c, 0x20004, 0xA5A5_A5A5);
            match c.execute(0x78, &[0x78, 0x7F, 0x50, 0x04]) {
                Err(Fault::NotImpl(t)) => assert!(t.starts_with("78 eF STRF"), "{t}"),
                r => panic!("{bits:016X}: {r:?}"),
            }
            assert_eq!(get32(&c, 0x20004), 0xA5A5_A5A5, "{bits:016X}: storage unchanged");
        }
    }

    /// The short-float-to-integer idiom, on a negative value: `LXSF F0,004(B5); TLFR F0` (CC 1,
    /// so the magnitude path), `SPLFR F0; STLF F0,110(B3); CVLFBT 108(B3),110(B3),x3` -- the
    /// truncated magnitude, negated afterwards.
    /// Then a long value is stored back short with `LLF F7,108(B3); STRF F7,004(B5)`.
    #[test]
    fn the_float_conversion_idiom_negates_the_truncated_magnitude() {
        let mut c = sys(0);
        c.cpu.b[3] = VR | 0x30000;
        c.cpu.b[5] = VR | 0x20000;
        put32(&mut c, 0x20004, (-1234.75f32).to_bits());
        c.execute(0x78, &[0x78, 0x07, 0x50, 0x04]).unwrap(); // LXSF F0,004(B5)
        c.execute(0x0E, &[0x0E, 0x02]).unwrap(); // TLFR F0
        assert_eq!(c.cpu.cc.bits(), 1, "negative: BC mB falls through");
        c.execute(0x0E, &[0x0E, 0x06]).unwrap(); // SPLFR F0
        c.execute(0x78, &[0x78, 0x0E, 0x31, 0x10]).unwrap(); // STLF F0,110(B3)
        c.execute(0xCE, &[0xCE, 0x36, 0x31, 0x08, 0x31, 0x10]).unwrap(); // CVLFBT 108(B3),110(B3),x3
        assert_eq!(get32(&c, 0x30108), 1234);
        c.cpu.mem.bytes[0x30108..0x30110].copy_from_slice(&(-0.3f64).to_bits().to_be_bytes());
        c.execute(0x78, &[0x78, 0x7D, 0x31, 0x08]).unwrap(); // LLF F7,108(B3)
        c.execute(0x78, &[0x78, 0x7F, 0x50, 0x04]).unwrap(); // STRF F7,004(B5)
        assert_eq!(get32(&c, 0x20004), (-0.3f32).to_bits());
    }

    /// The storage operand of LXSF and STRF on a page not in store: the page fault (a program
    /// exception), not a stop, and the register unchanged.
    #[test]
    fn lxsf_and_strf_fault_on_an_absent_page() {
        let mut c = sys(0);
        c.cpu.b[5] = 0xB000_0000_0000;
        c.cpu.f[7] = 2.0f64.to_bits();
        for b in [[0x78u8, 0x77, 0x50, 0x04], [0x78, 0x7F, 0x50, 0x04]] {
            assert!(matches!(c.execute(0x78, &b), Err(Fault::Prog(_))), "{b:02X?}");
            assert_eq!(c.cpu.f[7], 2.0f64.to_bits());
        }
    }

    /// The 0E extenders kept unimplemented (SPSFR, SETTM) and the unnamed ones stop, leaving
    /// the register and the CC; the neighbouring implemented forms still run.
    #[test]
    fn the_unimplemented_0e_extenders_stop() {
        let mut c = sys(0);
        for e in [0x7u8, 0x9, 0xA, 0xB] {
            c.cpu.f[2] = (-6.0f64).to_bits();
            c.cpu.cc = Cc::new(3);
            match c.execute(0x0E, &[0x0E, 0x20 | e]) {
                Err(Fault::NotImpl(t)) => assert!(t.starts_with(&format!("0E e{e:X}")), "{t}"),
                r => panic!("0E e{e:X}: {r:?}"),
            }
            assert_eq!((c.cpu.f[2], c.cpu.cc.bits()), ((-6.0f64).to_bits(), 3), "0E e{e:X}");
        }
        c.execute(0x0E, &[0x0E, 0x24]).unwrap(); // CPLFR F2
        assert_eq!(f64::from_bits(c.cpu.f[2]), 6.0);
        c.execute(0x0E, &[0x0E, 0x21]).unwrap(); // SQRSFR F2
        assert_eq!(f64::from_bits(c.cpu.f[2]), 6.0f64.sqrt() as f32 as f64);
    }
}

#[cfg(test)]
mod conversion_tests {
    use super::super::{Fault, NoBus, VR};
    use super::*;
    use crate::address::{RealAddress, Tde};

    fn sys() -> SysImpi<NoBus> {
        let m = vec![0u8; 1 << 20];
        let mut c = SysImpi::from_image(m, crate::system::test_hlic(0x9000, 0x100, 0xA000), NoBus);
        c.cpu.b[0] = VR;
        c
    }
    fn put(c: &mut SysImpi<NoBus>, at: usize, b: &[u8]) {
        c.cpu.mem.bytes[at..at + b.len()].copy_from_slice(b);
    }
    fn get(c: &SysImpi<NoBus>, at: usize, n: usize) -> Vec<u8> {
        c.cpu.mem.bytes[at..at + n].to_vec()
    }
    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len() / 2)
            .map(|k| u8::from_str_radix(&s[2 * k..2 * k + 2], 16).unwrap())
            .collect()
    }
    fn code(r: R<()>) -> u8 {
        match r {
            Err(Fault::Prog(a)) => a.code,
            other => panic!("expected a program exception, got {other:?}"),
        }
    }
    /// A current task whose exception mask (TDE byte +15) is `mask`.
    fn task(c: &mut SysImpi<NoBus>, mask: u8) {
        c.cpu.cur = Some(Tde(RealAddress::new(0x8D00)));
        c.cpu.mem.bytes[0x8D15] = mask;
    }

    /// `AE 36 3188 9004` CVSFBT 188(B3),004(B9),x3: the 4-byte integer at op1 <- the short
    /// float at op2 with its fraction dropped, toward zero on both signs; CC unchanged; the
    /// length codes are CVLFBT's (1 = 2 bytes, 7 = 8 bytes).
    #[test]
    fn cvsfbt_truncates_a_short_float_to_an_integer() {
        let mut c = sys();
        c.cpu.b[3] = VR | 0x20000;
        c.cpu.b[9] = VR | 0x30000;
        c.cpu.cc = Cc::new(3);
        for (x, want) in [
            (2.75f32, 2i32),
            (-2.75, -2),
            (0.999, 0),
            (-0.5, 0),
            (255.0, 255),
            (16777216.0, 16777216),
        ] {
            put(&mut c, 0x30004, &x.to_bits().to_be_bytes());
            c.execute(0xAE, &[0xAE, 0x36, 0x31, 0x88, 0x90, 0x04])
                .unwrap();
            assert_eq!(get(&c, 0x20188, 4), want.to_be_bytes(), "{x}");
        }
        assert_eq!(c.cpu.cc.bits(), 3, "CC unchanged");
        put(&mut c, 0x30004, &(-1234.9f32).to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x16, 0x31, 0x88, 0x90, 0x04])
            .unwrap(); // x1: 2 bytes
        assert_eq!(get(&c, 0x20188, 2), (-1234i16).to_be_bytes());
        put(&mut c, 0x30004, &(-3.0e15f32).to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x76, 0x31, 0x88, 0x90, 0x04])
            .unwrap(); // x7: 8 bytes
        assert_eq!(get(&c, 0x20188, 8), ((-3.0e15f32) as i64).to_be_bytes());
    }

    /// CVSFBT's refusals, each suppressed (op1 unchanged): a source not fullword aligned is a
    /// specification exception before the operand is read; an invalid length code is a
    /// specification exception; a value outside the integer's range, an infinity or a NaN is
    /// the invalid floating-point conversion exception, 4A.
    #[test]
    fn cvsfbt_refuses_as_cvlfbt_does() {
        let mut c = sys();
        c.cpu.b[3] = VR | 0x20000;
        c.cpu.b[9] = VR | 0x30000;
        put(&mut c, 0x20188, &[0xA5; 8]);
        let cases: [(f32, [u8; 6], u8); 6] = [
            (1.0, [0xAE, 0x36, 0x31, 0x88, 0x90, 0x06], 0x18), // 006(B9): halfword aligned only
            (1.0, [0xAE, 0x26, 0x31, 0x88, 0x90, 0x04], 0x18), // length code 2
            (3.0e9, [0xAE, 0x36, 0x31, 0x88, 0x90, 0x04], 0x4A),
            (40000.0, [0xAE, 0x16, 0x31, 0x88, 0x90, 0x04], 0x4A),
            (f32::INFINITY, [0xAE, 0x36, 0x31, 0x88, 0x90, 0x04], 0x4A),
            (f32::NAN, [0xAE, 0x76, 0x31, 0x88, 0x90, 0x04], 0x4A),
        ];
        for (x, b, want) in cases {
            put(&mut c, 0x30004, &x.to_bits().to_be_bytes());
            assert_eq!(code(c.execute(0xAE, &b)), want, "{x} {b:02X?}");
            assert_eq!(get(&c, 0x20188, 8), [0xA5; 8], "suppressed: {x}");
        }
        // the largest 4-byte value converts; one more does not
        put(&mut c, 0x30004, &2147483520.0f32.to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x36, 0x31, 0x88, 0x90, 0x04])
            .unwrap();
        assert_eq!(get(&c, 0x20188, 4), 2147483520i32.to_be_bytes());
        put(&mut c, 0x30004, &2147483648.0f32.to_bits().to_be_bytes());
        assert_eq!(
            code(c.execute(0xAE, &[0xAE, 0x36, 0x31, 0x88, 0x90, 0x04])),
            0x4A
        );
    }

    /// The neighbours CVSFB (AE e8, rounds) and CVLFBT (CE e6, truncates) are unchanged.
    #[test]
    fn cvsfb_and_cvlfbt_keep_their_rounding() {
        let mut c = sys();
        c.cpu.b[3] = VR | 0x20000;
        c.cpu.b[5] = VR | 0x30000;
        put(&mut c, 0x30004, &2.5f32.to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x38, 0x31, 0x08, 0x50, 0x04])
            .unwrap();
        assert_eq!(
            get(&c, 0x20108, 4),
            2i32.to_be_bytes(),
            "CVSFB: nearest, ties to even"
        );
        c.execute(0xAE, &[0xAE, 0xB8, 0x31, 0x08, 0x50, 0x04])
            .unwrap();
        assert_eq!(
            get(&c, 0x20108, 4),
            3i32.to_be_bytes(),
            "CVSFB: decimal round"
        );
        c.execute(0xAE, &[0xAE, 0xB6, 0x31, 0x08, 0x50, 0x04])
            .unwrap();
        assert_eq!(
            get(&c, 0x20108, 4),
            2i32.to_be_bytes(),
            "CVSFBT: truncated whatever bit 8"
        );
        put(&mut c, 0x30008, &2.75f64.to_bits().to_be_bytes());
        c.execute(0xCE, &[0xCE, 0x36, 0x31, 0x08, 0x50, 0x08])
            .unwrap();
        assert_eq!(get(&c, 0x20108, 4), 2i32.to_be_bytes(), "CVLFBT");
    }

    /// CVLFB and CVSFB with options bit 8 off round by the task's rounding mode (TDE +A0 bits
    /// 1-2, SC21-9037-03 ch.5: 00 toward positive infinity, 01 toward negative infinity, 10
    /// toward zero, 11 to nearest), the mode SSCA sets: a compiled TRUNC is SSCA to toward-zero,
    /// CVLFB, SSCA back.  Decimal round (bit 8) overrides the mode.
    #[test]
    fn cvlfb_rounds_by_the_tasks_rounding_mode() {
        let mut c = sys();
        let t = 0x8D00usize;
        c.cpu.cur = Some(Tde(RealAddress::new(t as u32)));
        c.cpu.b[3] = VR | 0x20000;
        c.cpu.b[5] = VR | 0x30000;
        let convert = |c: &mut SysImpi<NoBus>, mode: u8, v: f64, options: u8| {
            c.cpu.mem.bytes[t + 0xA0] = mode;
            put(c, 0x30008, &v.to_bits().to_be_bytes());
            c.execute(0xCE, &[0xCE, (options << 4) | 8, 0x31, 0x08, 0x50, 0x08]).unwrap();
            i32::from_be_bytes(get(c, 0x20108, 4).try_into().unwrap())
        };
        // 997 * 0.8, the value V2R1's TCP truncates
        for (mode, plus, minus, name) in [(0x60u8, 798, -798, "nearest"), (0x40, 797, -797, "toward zero"), (0x00, 798, -797, "toward +inf"), (0x20, 797, -798, "toward -inf")] {
            assert_eq!(convert(&mut c, mode, 797.6, 3), plus, "CVLFB 797.6, {name}");
            assert_eq!(convert(&mut c, mode, -797.6, 3), minus, "CVLFB -797.6, {name}");
            assert_eq!(convert(&mut c, mode | 0x80, 797.6, 3), plus, "bit 0 of the attributes is not the mode ({name})");
            assert_eq!(convert(&mut c, mode, 797.6, 0xB), 798, "decimal round overrides {name}");
            assert_eq!(convert(&mut c, mode, 2.0, 3), 2, "an integer needs no rounding ({name})");
        }
        assert_eq!(convert(&mut c, 0x60, 2.5, 3), 2, "nearest: a tie to even");
        assert_eq!(convert(&mut c, 0x40, 0.999999, 3), 0, "toward zero");
        // the short form follows the same mode
        c.cpu.mem.bytes[t + 0xA0] = 0x40;
        put(&mut c, 0x30004, &2.75f32.to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x38, 0x31, 0x08, 0x50, 0x04]).unwrap();
        assert_eq!(get(&c, 0x20108, 4), 2i32.to_be_bytes(), "CVSFB toward zero");
    }

    /// CVLFPD and CVSFPD with options bit 8 off round the float's exact decimal value to the
    /// fraction digits by the task's rounding mode (TDE +A0 bits 1-2, as CVLFB; SC21-9037-03
    /// p.10-127, p.10-147); decimal round (bit 8) overrides the mode; a zero result is plus.
    #[test]
    fn cvlfpd_rounds_by_the_tasks_rounding_mode() {
        let mut c = sys();
        let t = 0x8D00usize;
        c.cpu.cur = Some(Tde(RealAddress::new(t as u32)));
        c.cpu.b[4] = VR | 0x20000;
        // R(F) 05 02: 5 digits, 2 of them fraction, 3 bytes
        c.set_r(Reg::new(15), 0x0502);
        let convert = |c: &mut SysImpi<NoBus>, mode: u8, v: f64, options: u8| {
            c.cpu.mem.bytes[t + 0xA0] = mode;
            put(c, 0x20060, &v.to_bits().to_be_bytes());
            c.execute(0xCE, &[0xCE, (options << 4) | 0xA, 0x40, 0x50, 0x40, 0x60]).unwrap();
            get(c, 0x20050, 3)
        };
        // 12.3125 and 12.6875 are exact: the third and fourth fraction digits are dropped
        for (mode, name, up_lo, up_hi, neg_lo, neg_hi) in [
            (0x60u8, "nearest", "01231F", "01269F", "01231D", "01269D"),
            (0x40, "toward zero", "01231F", "01268F", "01231D", "01268D"),
            (0x00, "toward +inf", "01232F", "01269F", "01231D", "01268D"),
            (0x20, "toward -inf", "01231F", "01268F", "01232D", "01269D"),
        ] {
            assert_eq!(convert(&mut c, mode, 12.3125, 0), hex(up_lo), "CVLFPD 12.3125, {name}");
            assert_eq!(convert(&mut c, mode, 12.6875, 0), hex(up_hi), "CVLFPD 12.6875, {name}");
            assert_eq!(convert(&mut c, mode, -12.3125, 0), hex(neg_lo), "CVLFPD -12.3125, {name}");
            assert_eq!(convert(&mut c, mode, -12.6875, 0), hex(neg_hi), "CVLFPD -12.6875, {name}");
            assert_eq!(convert(&mut c, mode, 12.3125, 8), hex("01231F"), "decimal round overrides {name}");
            assert_eq!(convert(&mut c, mode, -12.375, 8), hex("01238D"), "decimal round, a half away from zero ({name})");
            assert_eq!(convert(&mut c, mode, 12.25, 0), hex("01225F"), "an exact value needs no rounding ({name})");
        }
        assert_eq!(convert(&mut c, 0x60, 12.375, 0), hex("01238F"), "nearest: a tie to the even digit");
        assert_eq!(convert(&mut c, 0x60, 12.385, 0), hex("01238F"), "nearest: 12.385 is 12.38499... exactly");
        // the exact value, not a product: 0.1 is 0.1000000000000000055..., above a tenth
        c.set_r(Reg::new(15), 0x0301);
        assert_eq!(convert(&mut c, 0x00, 0.1, 0)[..2], hex("002F"), "toward +inf: 0.1 to 0.2");
        assert_eq!(convert(&mut c, 0x60, 0.1, 0)[..2], hex("001F"), "nearest: 0.1");
        // a zero result is plus whatever the source's sign
        assert_eq!(convert(&mut c, 0x40, -0.04, 0)[..2], hex("000F"), "toward zero: -0.04 to +0.0");
        // a carry into a digit the field does not have: exception 4A, suppressed
        c.set_r(Reg::new(15), 0x0201);
        put(&mut c, 0x20050, &[0x77, 0x7F]);
        c.cpu.mem.bytes[t + 0xA0] = 0x00;
        put(&mut c, 0x20060, &9.91f64.to_bits().to_be_bytes());
        assert_eq!(code(c.execute(0xCE, &[0xCE, 0x0A, 0x40, 0x50, 0x40, 0x60])), 0x4A, "9.91 toward +inf is 10.0");
        assert_eq!(get(&c, 0x20050, 2), hex("777F"), "suppressed");
        // a fraction count above the total: the leading fraction digits must be zero
        c.set_r(Reg::new(15), 0x0103);
        assert_eq!(convert(&mut c, 0x40, 0.0079, 0)[..1], hex("7F"), "0.0079 toward zero in 1 digit, 3 fraction");
        put(&mut c, 0x20060, &0.0123f64.to_bits().to_be_bytes());
        assert_eq!(code(c.execute(0xCE, &[0xCE, 0x0A, 0x40, 0x50, 0x40, 0x60])), 0x4A, "0.0123 does not fit 1 digit, 3 fraction");
        // the short form follows the same mode
        c.set_r(Reg::new(15), 0x0502);
        c.cpu.mem.bytes[t + 0xA0] = 0x00;
        put(&mut c, 0x20060, &12.3125f32.to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x0A, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(get(&c, 0x20050, 3), hex("01232F"), "CVSFPD toward +inf");
        c.cpu.mem.bytes[t + 0xA0] = 0x20;
        put(&mut c, 0x20060, &(-12.3125f32).to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x0A, 0x40, 0x50, 0x40, 0x60]).unwrap();
        assert_eq!(get(&c, 0x20050, 3), hex("01232D"), "CVSFPD toward -inf");
    }

    /// CVLFDF and CVSFDF with options bit 8 off round the significand by the task's rounding
    /// mode (TDE +A0 bits 1-2, as CVLFB; SC21-9037-03 p.10-125, p.10-145); decimal round (bit 8)
    /// overrides the mode; a carry out of the integer digit adds 1 to the exponent.
    #[test]
    fn cvlfdf_rounds_by_the_tasks_rounding_mode() {
        let mut c = sys();
        let t = 0x8D00usize;
        c.cpu.cur = Some(Tde(RealAddress::new(t as u32)));
        c.cpu.b[2] = VR | 0xC0000;
        c.cpu.b[0xE] = VR | 0xC0300;
        // R(F) 05 02: a 5-digit exponent, a 2-digit significand
        c.set_r(Reg::new(15), 0x0502);
        let convert = |c: &mut SysImpi<NoBus>, mode: u8, v: f64, options: u8| {
            c.cpu.mem.bytes[t + 0xA0] = mode;
            put(c, 0xC0300, &v.to_bits().to_be_bytes());
            c.execute(0xCE, &[0xCE, (options << 4) | 0xC, 0x20, 0x40, 0x20, 0x80]).unwrap();
            (get(c, 0xC0040, 3), get(c, 0xC0080, 2))
        };
        let df = |e: &str, m: &str| (hex(e), hex(m));
        for (mode, name, lo, hi, neg_lo, neg_hi, carry) in [
            (0x60u8, "nearest", "023F", "027F", "023D", "027D", ("00000F", "099F")),
            (0x40, "toward zero", "023F", "026F", "023D", "026D", ("00000F", "099F")),
            (0x00, "toward +inf", "024F", "027F", "023D", "026D", ("00001F", "010F")),
            (0x20, "toward -inf", "023F", "026F", "024D", "027D", ("00000F", "099F")),
        ] {
            assert_eq!(convert(&mut c, mode, 2.3125, 0), df("00000F", lo), "CVLFDF 2.3125, {name}");
            assert_eq!(convert(&mut c, mode, 2.6875, 0), df("00000F", hi), "CVLFDF 2.6875, {name}");
            assert_eq!(convert(&mut c, mode, -2.3125, 0), df("00000F", neg_lo), "CVLFDF -2.3125, {name}");
            assert_eq!(convert(&mut c, mode, -2.6875, 0), df("00000F", neg_hi), "CVLFDF -2.6875, {name}");
            assert_eq!(convert(&mut c, mode, 9.9375, 0), df(carry.0, carry.1), "CVLFDF 9.9375, {name}");
            assert_eq!(convert(&mut c, mode, 2.3125, 8), df("00000F", "023F"), "decimal round overrides {name}");
            assert_eq!(convert(&mut c, mode, -2.25, 8), df("00000F", "023D"), "decimal round, a half away from zero ({name})");
        }
        assert_eq!(convert(&mut c, 0x60, 2.25, 0), df("00000F", "022F"), "nearest: a tie to the even digit");
        // the short form follows the same mode
        c.cpu.mem.bytes[t + 0xA0] = 0x00;
        put(&mut c, 0xC0300, &2.3125f32.to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x0C, 0x20, 0x40, 0x20, 0x80]).unwrap();
        assert_eq!((get(&c, 0xC0040, 3), get(&c, 0xC0080, 2)), df("00000F", "024F"), "CVSFDF toward +inf");
        c.cpu.mem.bytes[t + 0xA0] = 0x40;
        put(&mut c, 0xC0300, &(-2.6875f32).to_bits().to_be_bytes());
        c.execute(0xAE, &[0xAE, 0x0C, 0x20, 0x40, 0x20, 0x80]).unwrap();
        assert_eq!((get(&c, 0xC0040, 3), get(&c, 0xC0080, 2)), df("00000F", "026D"), "CVSFDF toward zero");
    }

    /// CVLFDF and CVDFLF both ways: 123.0 (405EC00000000000)
    /// in decimal form with R(F) 0712 is the 7-digit exponent +2 and the 18-digit significand
    /// 1.23000000000000000 -- and back.
    #[test]
    fn long_float_and_decimal_form_convert_both_ways() {
        let mut c = sys();
        c.cpu.b[2] = VR | 0xC0000;
        c.cpu.b[0xE] = VR | 0xC0300;
        c.set_r(Reg::new(15), 0x0712);
        c.cpu.cc = Cc::new(2);
        put(&mut c, 0xC0300, &hex("405E C000 0000 0000"));
        c.execute(0xCE, &[0xCE, 0x0C, 0x20, 0x64, 0x20, 0x70])
            .unwrap(); // CVLFDF 064(B2),070(B2)
        assert_eq!(get(&c, 0xC0064, 4), hex("0000 002F"));
        assert_eq!(get(&c, 0xC0070, 10), hex("0123 0000 0000 0000 000F"));
        assert_eq!(c.cpu.cc.bits(), 2, "CC unchanged");
        put(&mut c, 0xC0300, &hex("0123 0000 0000 0000 000F"));
        put(&mut c, 0xC0064, &hex("0000 002F"));
        c.execute(0xCE, &[0xCE, 0x0D, 0x20, 0x40, 0x20, 0x64])
            .unwrap(); // CVDFLF 040(B2),064(B2)
        assert_eq!(get(&c, 0xC0040, 8), hex("405E C000 0000 0000"));
        assert_eq!(c.cpu.cc.bits(), 2, "CC unchanged");
    }

    /// CVDFSF with R(F) 0709, exponent +0, the 9-digit significand
    /// 3.48046875 -> 405EC000; CVSFDF turns it back into 15 digits (R(F) 070F, as the manual's
    /// text has it) and into 9 (R(F) 0709, its figure's 5-byte significand).  SC21-9037-03's
    /// CVSFDF example gives both.
    #[test]
    fn short_float_and_decimal_form_convert_both_ways() {
        let mut c = sys();
        c.cpu.b[2] = VR | 0xC0000;
        c.cpu.b[0xE] = VR | 0xC0300;
        c.set_r(Reg::new(15), 0x0709);
        put(&mut c, 0xC0064, &hex("0000 000F"));
        put(&mut c, 0xC0300, &hex("3480 4687 5F"));
        c.execute(0xAE, &[0xAE, 0x0D, 0x20, 0x58, 0x20, 0x64])
            .unwrap(); // CVDFSF 058(B2),064(B2)
        assert_eq!(get(&c, 0xC0058, 4), hex("405E C000"));
        put(&mut c, 0xC0300, &hex("405E C000"));
        c.set_r(Reg::new(15), 0x070F);
        c.execute(0xAE, &[0xAE, 0x0C, 0x20, 0x64, 0x20, 0x7E])
            .unwrap(); // CVSFDF 064(B2),07E(B2)
        assert_eq!(get(&c, 0xC0064, 4), hex("0000 000F"));
        assert_eq!(get(&c, 0xC007E, 8), hex("3480 4687 5000 000F"));
        put(&mut c, 0xC0064, &hex("FFFF FFFF"));
        put(&mut c, 0xC007E, &hex("FFFF FFFF FFFF FFFF"));
        c.set_r(Reg::new(15), 0x0709);
        c.execute(0xAE, &[0xAE, 0x0C, 0x20, 0x64, 0x20, 0x7E])
            .unwrap(); // CVSFDF 064(B2),07E(B2)
        assert_eq!(get(&c, 0xC0064, 4), hex("0000 000F"));
        assert_eq!(get(&c, 0xC007E, 8), hex("3480 4687 5FFF FFFF"), "the figure's 5 bytes, nothing past them");
    }

    /// The significand's rounding (options bit 8), its carry into the exponent, the signs, zero,
    /// a short source's exact value, and an even digit count's unused leftmost position.
    #[test]
    fn float_to_decimal_form_rounds_the_significand() {
        let mut c = sys();
        c.cpu.b[2] = VR | 0xC0000;
        c.cpu.b[0xE] = VR | 0xC0300;
        // (source, options, R(F), exponent bytes, significand bytes)
        let cases: [(f64, u8, u16, &str, &str); 9] = [
            (2.5, 0x0, 0x0501, "00000F", "2F"), // nearest: the tie to even
            (2.5, 0x8, 0x0501, "00000F", "3F"), // decimal round
            (3.5, 0x0, 0x0501, "00000F", "4F"),
            (-9.96, 0x0, 0x0502, "00001F", "010D"), // a carry: -1.0 * 10**1
            (-0.0, 0x0, 0x0503, "00000F", "000D"),  // zero keeps the sign; the exponent is +0
            (0.0, 0x8, 0x0503, "00000F", "000F"),
            (1.0e-300, 0x0, 0x0603, "0000300D", "100F"),
            (
                0.1,
                0x0,
                0x051F,
                "00001D",
                "1000000000000000055511151231258F",
            ), // the exact value, 31 digits
            (12345.0, 0x8, 0x0504, "00004F", "01235F"), // 4 digits: the leftmost position 0
        ];
        for (v, opt, rf, e, m) in cases {
            put(&mut c, 0xC0300, &v.to_bits().to_be_bytes());
            c.set_r(Reg::new(15), rf as u64);
            c.execute(0xCE, &[0xCE, (opt << 4) | 0xC, 0x20, 0x40, 0x20, 0x80])
                .unwrap();
            let (el, ml) = ((rf >> 8) as usize / 2 + 1, (rf & 0xFF) as usize / 2 + 1);
            assert_eq!(
                (get(&c, 0xC0040, el), get(&c, 0xC0080, ml)),
                (hex(e), hex(m)),
                "{v} x{opt:X} {rf:04X}"
            );
        }
        // a short source converts its own exact value (0.1f = 0.100000001490116...)
        put(&mut c, 0xC0300, &0.1f32.to_bits().to_be_bytes());
        c.set_r(Reg::new(15), 0x0509);
        c.execute(0xAE, &[0xAE, 0x0C, 0x20, 0x40, 0x20, 0x80])
            .unwrap();
        assert_eq!(
            (get(&c, 0xC0040, 3), get(&c, 0xC0080, 5)),
            (hex("00001D"), hex("100000001F"))
        );
    }

    /// Float to decimal form's refusals, each suppressed: digit counts outside 5..31 / 1..31 are
    /// a specification exception; an infinity or a NaN is exception 4A.
    #[test]
    fn float_to_decimal_form_refuses_bad_counts_and_non_finite_values() {
        let mut c = sys();
        c.cpu.b[2] = VR | 0xC0000;
        c.cpu.b[0xE] = VR | 0xC0300;
        put(&mut c, 0xC0040, &[0xA5; 32]);
        for (v, rf, want) in [
            (1.0f64, 0x0405u16, 0x18),
            (1.0, 0x2005, 0x18),
            (1.0, 0x0500, 0x18),
            (1.0, 0x0520, 0x18),
            (f64::INFINITY, 0x0505, 0x4A),
            (f64::NAN, 0x0505, 0x4A),
        ] {
            put(&mut c, 0xC0300, &v.to_bits().to_be_bytes());
            c.set_r(Reg::new(15), rf as u64);
            assert_eq!(
                code(c.execute(0xCE, &[0xCE, 0x0C, 0x20, 0x40, 0x20, 0x50])),
                want,
                "{v} {rf:04X}"
            );
            assert_eq!(get(&c, 0xC0040, 32), [0xA5; 32], "suppressed");
        }
        put(&mut c, 0xC0300, &f32::NEG_INFINITY.to_bits().to_be_bytes());
        c.set_r(Reg::new(15), 0x0505);
        assert_eq!(
            code(c.execute(0xAE, &[0xAE, 0x0C, 0x20, 0x40, 0x20, 0x50])),
            0x4A
        );
    }

    /// Decimal form to float: the nearest value of the width (ties to even), the exponent's sign,
    /// a zero significand's sign, an even digit count's leftmost position left out unchecked.
    #[test]
    fn decimal_form_to_float_rounds_to_the_width() {
        let mut c = sys();
        c.cpu.b[2] = VR | 0xC0000;
        c.cpu.b[0xE] = VR | 0xC0300;
        let cases: [(u16, &str, &str, f64, f32); 5] = [
            (0x0103, "1D", "100F", 0.1, 0.1),         // 1.00 * 10**-1
            (0x0104, "0F", "F1234D", -1.234, -1.234), // 4 digits: the leftmost nibble F unchecked
            (0x0203, "300F", "000D", -0.0, -0.0),
            (0x0211, "000F", "16777217000000000F", 1.6777217, 1.6777217),
            (0x0301, "308F", "1F", 1e308, f32::INFINITY),
        ];
        for (rf, e, m, long, short) in cases {
            c.set_r(Reg::new(15), rf as u64);
            put(&mut c, 0xC0064, &hex(e));
            put(&mut c, 0xC0300, &hex(m));
            c.execute(0xCE, &[0xCE, 0x0D, 0x20, 0x40, 0x20, 0x64])
                .unwrap();
            assert_eq!(
                get(&c, 0xC0040, 8),
                long.to_bits().to_be_bytes(),
                "CVDFLF {e} {m}"
            );
            c.execute(0xAE, &[0xAE, 0x0D, 0x20, 0x40, 0x20, 0x64])
                .unwrap();
            assert_eq!(
                get(&c, 0xC0040, 4),
                short.to_bits().to_be_bytes(),
                "CVDFSF {e} {m}"
            );
        }
        // 16777217 is a tie between two singles: the even one, 16777216
        c.set_r(Reg::new(15), 0x0108);
        put(&mut c, 0xC0064, &hex("7F"));
        put(&mut c, 0xC0300, &hex("016777217F"));
        c.execute(0xAE, &[0xAE, 0x0D, 0x20, 0x40, 0x20, 0x64])
            .unwrap();
        assert_eq!(get(&c, 0xC0040, 4), 16777216f32.to_bits().to_be_bytes());
    }

    /// `CE0D 5000 4B31` CVDFLF 000(B5),B31(B4) and `AE0D 5000 4B31` CVDFSF with R(F) 0511: a
    /// 5-digit exponent and a 17-digit significand, which need not be normalized (leading zero
    /// digits scale the value down).
    #[test]
    fn decimal_form_with_a_five_digit_exponent_and_seventeen_digit_significand() {
        let mut c = sys();
        c.cpu.b[4] = VR | 0xC0000;
        c.cpu.b[5] = VR | 0xC0200;
        c.cpu.b[0xE] = VR | 0xC0300;
        c.set_r(Reg::new(15), 0x0511);
        let cases: [(&str, &str, u64, u32); 3] = [
            ("00009F", "1000 0000 0000 0000 0F", 0x41CD_CD65_0000_0000, 0x4E6E_6B28), // 1.0E9
            ("00000F", "0000 0010 0000 0000 0D", 0xBEB0_C6F7_A0B5_ED8D, 0xB586_37BD), // -0.000001
            ("00000F", "2500 0000 0000 0000 0F", 0x4004_0000_0000_0000, 0x4020_0000), // 2.5
        ];
        for (e, m, long, short) in cases {
            put(&mut c, 0xC0B31, &hex(e));
            put(&mut c, 0xC0300, &hex(m));
            c.execute(0xCE, &[0xCE, 0x0D, 0x50, 0x00, 0x4B, 0x31]).unwrap();
            assert_eq!(get(&c, 0xC0200, 8), long.to_be_bytes(), "CVDFLF {e} {m}");
            c.execute(0xAE, &[0xAE, 0x0D, 0x50, 0x00, 0x4B, 0x31]).unwrap();
            assert_eq!(get(&c, 0xC0200, 4), short.to_be_bytes(), "CVDFSF {e} {m}");
        }
    }

    /// Decimal form to float below the smallest normal of the width (R(F) 0511): when the TDE
    /// allows the floating-point underflow exception it is raised (2A) and the operation
    /// suppressed; masked, the denormalized value rounded to the nearest.  The test is on the
    /// exact value, before rounding: a value just under the smallest normal is tiny even when
    /// it rounds up to it.
    #[test]
    fn decimal_form_to_float_below_the_smallest_normal() {
        let mut c = sys();
        c.cpu.b[4] = VR | 0xC0000;
        c.cpu.b[5] = VR | 0xC0200;
        c.cpu.b[0xE] = VR | 0xC0300;
        c.set_r(Reg::new(15), 0x0511);
        // (opcode, exponent, significand, tiny, the masked result)
        let cases: [(u8, &str, &str, bool, u64); 9] = [
            (0xCE, "00330D", "1000 0000 0000 0000 0C", true, 0),                    // 1E-330
            (0xCE, "00320D", "4940 6564 5841 2465 4C", true, 0x2710),               // 4.94E-320
            (0xCE, "00324D", "4940 6564 5841 2465 4C", true, 1),                    // 4.94E-324
            (0xCE, "00324D", "4940 6564 5841 2465 4D", true, 0x8000_0000_0000_0001), // its negative
            (0xCE, "00308D", "2225 0738 5850 7201 3C", true, 0x0010_0000_0000_0000), // rounds up
            (0xCE, "00308D", "2225 0738 5850 7201 4C", false, 0x0010_0000_0000_0000),
            (0xAE, "00046D", "1000 0000 0000 0000 0C", true, 0),                    // 1E-46
            (0xAE, "00038D", "1175 4943 5082 2287 5C", true, 0x0080_0000),         // rounds up
            (0xAE, "00038D", "1175 4943 5082 2287 6C", false, 0x0080_0000),
        ];
        for (op, e, m, tiny, masked) in cases {
            let n = if op == 0xCE { 8 } else { 4 };
            put(&mut c, 0xC0B31, &hex(e));
            put(&mut c, 0xC0300, &hex(m));
            put(&mut c, 0xC0200, &[0xA5; 8]);
            task(&mut c, 0x10);
            let r = c.execute(op, &[op, 0x0D, 0x50, 0x00, 0x4B, 0x31]);
            if tiny {
                assert_eq!(code(r), 0x2A, "{op:02X} {e} {m}");
                assert_eq!(get(&c, 0xC0200, 8), [0xA5; 8], "suppressed: {e} {m}");
            } else {
                r.unwrap();
                assert_eq!(get(&c, 0xC0200, n), masked.to_be_bytes()[8 - n..], "{e} {m}");
            }
            task(&mut c, 0x00);
            c.execute(op, &[op, 0x0D, 0x50, 0x00, 0x4B, 0x31]).unwrap();
            assert_eq!(get(&c, 0xC0200, n), masked.to_be_bytes()[8 - n..], "masked: {e} {m}");
        }
        // a zero significand is no underflow
        put(&mut c, 0xC0B31, &hex("00330D"));
        put(&mut c, 0xC0300, &hex("0000 0000 0000 0000 0D"));
        task(&mut c, 0x10);
        c.execute(0xCE, &[0xCE, 0x0D, 0x50, 0x00, 0x4B, 0x31]).unwrap();
        assert_eq!(get(&c, 0xC0200, 8), (-0.0f64).to_bits().to_be_bytes());
    }

    /// Decimal form to float's refusals, suppressed: bad digit counts (specification), a bad
    /// digit or sign in either operand (data), and a finite value too large for the width when
    /// the TDE allows the floating-point overflow exception (28); masked, the infinity.
    #[test]
    fn decimal_form_to_float_refuses_bad_operands_and_unmasked_overflow() {
        let mut c = sys();
        c.cpu.b[2] = VR | 0xC0000;
        c.cpu.b[0xE] = VR | 0xC0300;
        put(&mut c, 0xC0040, &[0xA5; 8]);
        let cases: [(u16, &str, &str, u8); 5] = [
            (0x0001, "0F", "1F", 0x18),
            (0x2001, "0F", "1F", 0x18),
            (0x0100, "0F", "1F", 0x18),
            (0x0101, "0A", "18", 0x1E), // sign 8
            (0x0101, "AF", "1F", 0x1E), // digit A
        ];
        for (rf, e, m, want) in cases {
            c.set_r(Reg::new(15), rf as u64);
            put(&mut c, 0xC0064, &hex(e));
            put(&mut c, 0xC0300, &hex(m));
            assert_eq!(
                code(c.execute(0xCE, &[0xCE, 0x0D, 0x20, 0x40, 0x20, 0x64])),
                want,
                "{rf:04X} {e} {m}"
            );
            assert_eq!(get(&c, 0xC0040, 8), [0xA5; 8], "suppressed");
        }
        c.set_r(Reg::new(15), 0x0201);
        put(&mut c, 0xC0064, &hex("039F"));
        put(&mut c, 0xC0300, &hex("1F"));
        task(&mut c, 0x20);
        assert_eq!(
            code(c.execute(0xAE, &[0xAE, 0x0D, 0x20, 0x40, 0x20, 0x64])),
            0x28
        );
        assert_eq!(get(&c, 0xC0040, 4), [0xA5; 4], "suppressed");
        c.execute(0xCE, &[0xCE, 0x0D, 0x20, 0x40, 0x20, 0x64])
            .unwrap(); // 1e39 fits a long float
        assert_eq!(get(&c, 0xC0040, 8), 1e39f64.to_bits().to_be_bytes());
        task(&mut c, 0x00);
        c.execute(0xAE, &[0xAE, 0x0D, 0x20, 0x40, 0x20, 0x64])
            .unwrap();
        assert_eq!(
            get(&c, 0xC0040, 4),
            f32::INFINITY.to_bits().to_be_bytes(),
            "masked: the infinity"
        );
    }
}
