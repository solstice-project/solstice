//! Effective-to-real address translation.
//!
//! An effective address is read through one of five maps, decided in this order:
//!
//! 1. **E=R override.**  In privileged state, `EA[0:11] = 0x800` names a real address
//!    directly: `real = EA[12:63]`.
//! 2. **E=DS override.**  In privileged state, `EA[0:11] = 0x801` names direct-store space
//!    (I/O); the machine services the access.
//! 3. **Real mode.**  With translation off for the access kind (`MSR[IR]` for a fetch,
//!    `MSR[DR]` for data), `real = EA[4:63]`.
//! 4. **Tags active mode**: the address is its own virtual address, 16 zero bits and the 64-bit
//!    EA (Book III 4.4.2's SLS rule).  The model presents an earlier PowerPC AS implementation,
//!    which applies that rule to every tags-active address: 4.4.1's PLS addresses (`EA[0:15] =
//!    0`), which the 1999 architecture sends through the SLB, are not, and no SLB entry or
//!    segment table is consulted for them.
//! 5. **Tags inactive mode**: the address goes through the segment lookaside buffer
//!    ([`crate::slb`]): the entry whose ESID is `EA[0:35]` supplies a 52-bit VSID, and the
//!    virtual address is `VSID || EA[36:63]` (4.4.1).  An SLB miss searches the segment table the
//!    ASR names (11.1.1, [`crate::slb::table_search`]); a miss there too is a segment fault.  In 32-bit mode the EA is truncated to 32 bits first, so only ESIDs 0 to 15
//!    occur.
//!
//! Either virtual address is then looked up in the hashed page table (4.5): its 68-bit virtual
//! page number is hashed into the primary group, then the secondary group under the complemented
//! hash, and an entry matches on its 57-bit abbreviated VPN.
//!
//! Protection follows the tags mode (4.9): Figure 23 (`PR`, `US` and PP) in tags active mode,
//! Figure 24 (the SLB entry's `Ks` / `Kp` keyed by `PR`, and PP) in tags inactive mode.  A fetch
//! is refused from a no-execute or guarded page, and from a no-execute segment.
//!
//! Reference and change recording is done on the way: `R` is set on any
//! access, `C` on a store, written back into the page-table entry in guest memory.
//!
//! A small direct-mapped cache in front of the search ([`Tlb`]) remembers the last
//! translation of each effective page in each tags mode.  It is invalidated exactly as the
//! architecture requires software to invalidate a real TLB: by the `tlbie` family, by the SLB
//! instructions, by a write to `SDR1`, and by any HOST write that lands inside the page table
//! (which the guest cannot know to invalidate for).  A guest store into the page table does NOT
//! invalidate; the architecture requires the guest to issue `tlbie` after such a store, and a
//! model that invalidated for it would hide a guest that forgets.

use crate::mem::Memory;
use crate::regs::{msr, spr, Regs};
use crate::slb::{self, Segment, ESID_SHIFT};
use crate::trap::{Access, Trap};

/// PTE doubleword 0, IBM bit 63: valid.
pub const PTE_V: u64 = 1;
/// PTE doubleword 0, IBM bit 62: the entry lives in the secondary group.
pub const PTE_H: u64 = 2;
/// The abbreviated virtual page number field of doubleword 0 (IBM bits 0:56), after shifting
/// right 7: bits 0:56 of the virtual page number.
pub const PTE_AVPN_MASK: u64 = 0x01FF_FFFF_FFFF_FFFF;
/// PTE doubleword 1, IBM bits 12:51: the real page number.
pub const PTE_RPN_MASK: u64 = 0x000F_FFFF_FFFF_F000;
/// PTE doubleword 1, IBM bit 55: referenced.
pub const PTE_R: u64 = 0x100;
/// PTE doubleword 1, IBM bit 56: changed.
pub const PTE_C: u64 = 0x80;
/// PTE doubleword 1, IBM bit 1: tag set (a tagged quadword was stored into the page).
pub const PTE_TS: u64 = 0x4000_0000_0000_0000;
/// PTE doubleword 1, IBM bit 61: instruction fetches are prohibited.
pub const PTE_N: u64 = 0x4;
/// PTE doubleword 1, IBM bit 60: guarded storage cannot contain instructions.
pub const PTE_G: u64 = 0x8;
/// PTE doubleword 1, IBM bit 0: page-protection bit 0.
pub const PTE_PP0: u64 = 1 << 63;
/// PTE doubleword 1, IBM bits 62:63: page-protection bits 1:2.
pub const PTE_PP12: u64 = 0x3;

/// The number of entries in the translation cache (one per effective page, direct-mapped).
pub const TLB_ENTRIES: usize = 4096;
const TLB_PROTECTION_VALID: u8 = 0x80;
/// A cache entry's key is the effective page (52 bits) with this bit set when it was translated
/// in tags inactive mode, so one mode's answer is never the other's.
const TLB_TAGS_INACTIVE: u64 = 1 << 63;
/// The segment's part in an access's protection, as a cache entry keeps it: `Ks`, `Kp` and the
/// segment's `N` in bits 0:2; bit 7 says they are present (an SLS address has a segment of no
/// keys and no `N`; an entry read from a state file has none until its first hit).
const SEG_KS: u8 = 1;
const SEG_KP: u8 = 2;
const SEG_N: u8 = 4;
const SEG_VALID: u8 = 0x80;

/// The outcome of translating one effective address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Translation {
    /// The real address.
    Real(u64),
    /// Direct-store space: the machine services the access.
    DirectStore,
    /// No page-table entry: a storage interrupt.
    NoPte,
    /// No SLB or segment-table entry maps the effective address: a storage interrupt saying the
    /// segment table search failed.
    SegmentMiss,
    /// The page-table entry does not permit this access: a storage interrupt.
    Protection,
    /// An instruction fetch from a no-execute or guarded page, or a no-execute segment.
    NoExecute,
    /// The SLB entry needs something this model does not implement.
    Slb(&'static str),
}

/// Which of the maps an effective address is read through.  Decided by the MSR and the
/// address alone, never by guest memory or the SLB, so it can be answered without a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EaForm {
    /// The E=R override: `real = EA[12:63]`.
    Er(u64),
    /// The E=DS override: direct-store space.
    Ds,
    /// Translation off for this access kind: `real = EA[4:63]`.
    RealMode(u64),
    /// Tags active: the hashed page table, at the zero-extended EA.
    Hashed,
    /// Tags inactive: through the segment lookaside buffer, then the hashed page table.
    Segmented,
}

/// The state a translation was valid in: the page table's generation and the MSR bits
/// that choose the map.  A real address is a fact about an effective address in a machine
/// state, not about the address alone; carrying the state lets a consumer tell a current
/// answer from a stale one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XlateCtx {
    /// The translation generation (see [`Tlb::generation`]).
    pub gen: u32,
    /// `MSR[PR]`, `MSR[IR]`, `MSR[DR]` and `MSR[TA]` packed as bits 0, 1, 2 and 3.
    pub form_bits: u8,
}

impl XlateCtx {
    /// The context of the current machine state.
    #[inline(always)]
    pub fn of(regs: &Regs, gen: u32) -> XlateCtx {
        let m = regs.msr;
        let form_bits = ((m & msr::PR != 0) as u8)
            | (((m & msr::IR != 0) as u8) << 1)
            | (((m & msr::DR != 0) as u8) << 2)
            | (((m & msr::TAG != 0) as u8) << 3);
        XlateCtx { gen, form_bits }
    }
}

/// A real address together with the context that produced it.  Only this module mints
/// one, so a `Real` is always an answer the translation path gave, never an assertion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Real {
    addr: u64,
    ctx: XlateCtx,
}

impl Real {
    #[inline(always)]
    pub(crate) fn new(addr: u64, ctx: XlateCtx) -> Real {
        Real { addr, ctx }
    }

    /// The address, unconditionally: for reporting, where a stale frame is still the
    /// frame that was used.
    #[inline(always)]
    pub fn addr(&self) -> u64 {
        self.addr
    }

    /// The context the address was minted in.
    #[inline(always)]
    pub fn ctx(&self) -> XlateCtx {
        self.ctx
    }

    /// The address if it is still the answer in context `now`.
    #[inline(always)]
    pub fn get(&self, now: XlateCtx) -> Option<u64> {
        if self.ctx == now {
            Some(self.addr)
        } else {
            None
        }
    }
}

/// The virtual page an access names: the 68-bit virtual page number of its 80-bit virtual
/// address (4 KB pages), and the SLB entry that supplied the VSID (`None` for an SLS address).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualPage {
    pub vpn: u128,
    pub segment: Option<Segment>,
}

#[derive(Clone, Copy)]
struct TlbEntry {
    gen: u32,
    /// `EA >> 12`, with [`TLB_TAGS_INACTIVE`].
    page: u64,
    /// The real page, page-aligned.
    real: u64,
    /// The real address of the entry's doubleword 1, for the R/C write-back.
    pte: u64,
    /// Bit 0: R is already set in the entry; bit 1: C is.
    /// Bits 2:6 cache PP, N, and G as returned by [`protection_bits`]; bit 7 says
    /// those bits are present (old saved states have only R/C here).
    rc: u8,
    /// Derived fetch decision: PR/US in bits 2:3, outcome in bits 0:1
    /// (0 unknown, 1 allowed, 2 PP denied, 3 N/G denied). Rebuilt after restore.
    fetch: u8,
    /// Derived: the segment's keys and N ([`SEG_VALID`]).  Rebuilt after restore.
    seg: u8,
}

/// Why the translation cache was flushed for a change to segment state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentFlush {
    Slbie,
    Slbia,
    Slbmte,
    Mtsr,
    /// A write that changed the ASR.
    Asr,
}

/// The translation cache's counts by tags mode and by segment cause: what a workload costs it.
/// Saved with the SLB (`Cpu::save_state`, version 2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TlbMeter {
    /// Hits and misses of tags-inactive lookups (the rest of [`Tlb::hits`] / [`Tlb::misses`] are
    /// tags-active).
    pub ti_hits: u64,
    pub ti_misses: u64,
    /// Flushes by segment cause.
    pub slbie: u64,
    pub slbia: u64,
    pub slbmte: u64,
    pub mtsr: u64,
    pub asr: u64,
}

/// The translation cache.
///
/// An entry is current while its generation is its tags mode's: [`Tlb::flush`] moves both modes'
/// generations, [`Tlb::flush_for_segments`] only the tags-inactive one -- tags-active translation
/// reads no SLB, segment table or ASR, so a change to them changes none of its answers.
pub struct Tlb {
    entries: Vec<TlbEntry>,
    /// The flush counter: moves on every flush, and is the generation a flush gives the modes it
    /// moves.
    gen: u32,
    /// The generations of tags-active and tags-inactive entries.
    ta_gen: u32,
    ti_gen: u32,
    /// Off, every access searches the page table.
    pub on: bool,
    pub hits: u64,
    pub misses: u64,
    pub flushes: u64,
    /// Flushes by the `tlbie` family.
    pub flush_tlbie: u64,
    /// Flushes by a write to `SDR1`.
    pub flush_sdr1: u64,
    /// Flushes by a host write into the page table.
    pub flush_foreign: u64,
    /// On every hit, also search the page table and compare (a self-check).
    pub verify: bool,
    /// Hits whose cached answer disagreed with a fresh search: `(ea, cached, fresh)`,
    /// where a fresh value of `u64::MAX` means the search now faults.
    pub mismatches: Vec<(u64, u64, u64)>,
    pub verified: u64,
    /// Counts by tags mode and segment cause.
    pub meter: TlbMeter,
}

impl Default for Tlb {
    fn default() -> Self {
        Tlb {
            entries: vec![TlbEntry { gen: 0, page: 0, real: 0, pte: 0, rc: 0, fetch: 0, seg: 0 }; TLB_ENTRIES],
            gen: 1,
            ta_gen: 1,
            ti_gen: 1,
            on: true,
            hits: 0,
            misses: 0,
            flushes: 0,
            flush_tlbie: 0,
            flush_sdr1: 0,
            flush_foreign: 0,
            verify: false,
            mismatches: Vec::new(),
            verified: 0,
            meter: TlbMeter::default(),
        }
    }
}

impl Tlb {
    /// The flush counter: moves on every flush.
    #[inline(always)]
    pub fn generation(&self) -> u32 {
        self.gen
    }

    /// The generation of the current tags mode's entries: the `gen` half of a [`XlateCtx`], which
    /// carries the mode too.
    #[inline(always)]
    pub fn generation_for(&self, regs: &Regs) -> u32 {
        if regs.msr & msr::TAG != 0 { self.ta_gen } else { self.ti_gen }
    }

    /// The generation an entry under cache key `page` must have to be current.
    #[inline(always)]
    fn mode_gen(&self, page: u64) -> u32 {
        if page & TLB_TAGS_INACTIVE != 0 { self.ti_gen } else { self.ta_gen }
    }

    /// Move the flush counter; on its rollover every entry is dropped and both modes start again.
    #[inline(always)]
    fn advance(&mut self) -> bool {
        self.gen = self.gen.wrapping_add(1);
        self.flushes += 1;
        if self.gen == 0 {
            self.gen = 1;
            for e in self.entries.iter_mut() {
                e.gen = 0;
            }
            self.ta_gen = 1;
            self.ti_gen = 1;
            return true;
        }
        false
    }

    /// Drop every entry.  O(1): both modes' generations move, so stale entries never match.
    #[inline(always)]
    pub fn flush(&mut self) {
        self.advance();
        self.ta_gen = self.gen;
        self.ti_gen = self.gen;
    }

    /// Drop the tags-inactive entries.
    #[inline(always)]
    fn flush_tags_inactive(&mut self) {
        self.advance();
        self.ti_gen = self.gen;
    }

    /// Flush for a change to segment state: an SLB instruction, a segment-register write, a new
    /// segment table.  Only tags-inactive translation reads them.
    pub fn flush_for_segments(&mut self, why: SegmentFlush) {
        self.flush_tags_inactive();
        let m = &mut self.meter;
        match why {
            SegmentFlush::Slbie => m.slbie += 1,
            SegmentFlush::Slbia => m.slbia += 1,
            SegmentFlush::Slbmte => m.slbmte += 1,
            SegmentFlush::Mtsr => m.mtsr += 1,
            SegmentFlush::Asr => m.asr += 1,
        }
    }

    /// Flush for a `tlbie`-class instruction.
    pub fn flush_for_tlbie(&mut self) {
        self.flush();
        self.flush_tlbie += 1;
    }

    /// Flush for a write to `SDR1`.
    pub fn flush_for_sdr1(&mut self) {
        self.flush();
        self.flush_sdr1 += 1;
    }

    /// The page table's real range `(base, end)` from `SDR1`.
    #[inline(always)]
    pub fn hpt_range(regs: &Regs) -> (u64, u64) {
        page_table(regs.spr[spr::SDR1 as usize])
    }

    /// A host write landed at `[real, real + len)`: flush if that is inside the page table, and
    /// the tags-inactive translations if it is inside the segment table the ASR names.
    #[inline(always)]
    pub fn note_foreign_write(&mut self, regs: &Regs, real: u64, len: u64) {
        let (lo, hi) = Self::hpt_range(regs);
        let end = real.wrapping_add(len);
        if real < hi && end > lo {
            self.flush();
            self.flush_foreign += 1;
            return;
        }
        let stab = regs.spr[spr::ASR as usize] & slb::ASR_STABORG;
        if stab != 0 && real < stab + 0x1000 && end > stab {
            // the segment table: only tags-inactive translation reads it
            self.flush_tags_inactive();
            self.flush_foreign += 1;
        }
    }
}

/// The cache key of `ea` in the current tags mode.
#[inline(always)]
fn tlb_key(regs: &Regs, ea: u64) -> u64 {
    (ea >> 12) | if regs.msr & msr::TAG == 0 { TLB_TAGS_INACTIVE } else { 0 }
}

/// Which map `ea` is read through for `access` in the current machine state.
#[inline(always)]
pub fn form(regs: &Regs, ea: u64, access: Access) -> EaForm {
    let m = regs.msr;
    if m & msr::PR == 0 {
        match ea >> 52 {
            0x800 => return EaForm::Er(ea & ((1u64 << 52) - 1)),
            0x801 => return EaForm::Ds,
            _ => {}
        }
    }
    let relocate = match access {
        Access::Fetch => m & msr::IR != 0,
        _ => m & msr::DR != 0,
    };
    if !relocate {
        return EaForm::RealMode(ea & 0x0FFF_FFFF_FFFF_FFFF);
    }
    relocated_form(regs)
}

/// The map a relocated address is read through: hashed as it stands in tags active mode, through
/// the SLB in tags inactive mode.
#[inline(always)]
fn relocated_form(regs: &Regs) -> EaForm {
    if regs.msr & msr::TAG != 0 {
        EaForm::Hashed
    } else {
        EaForm::Segmented
    }
}

/// The virtual page `ea` names under `form` ([`EaForm::Hashed`] or [`EaForm::Segmented`]), or
/// why it has none: no SLB entry and none in the segment table the ASR names
/// ([`Translation::SegmentMiss`]), or an entry this model cannot translate through.
#[inline(always)]
pub fn virtual_page(regs: &Regs, mem: &Memory, ea: u64, form: EaForm) -> Result<VirtualPage, Translation> {
    if form == EaForm::Hashed {
        return Ok(VirtualPage { vpn: (ea >> 12) as u128, segment: None });
    }
    let ea = ea & regs.ea_mask();
    let found = match regs.slb.search(ea) {
        Some(s) => Some(s),
        None => slb::table_search(regs.spr[spr::ASR as usize], ea, |a| mem.read_u64(a).ok()).map_err(Translation::Slb)?,
    };
    match found {
        None => Err(Translation::SegmentMiss),
        Some(s) if s.entry.large() => {
            Err(Translation::Slb("an SLB entry with L = 1: this model implements no large page size"))
        }
        Some(s) => Ok(VirtualPage {
            vpn: ((s.entry.vsid() as u128) << 16) | ((ea >> 12) & 0xFFFF) as u128,
            segment: Some(s),
        }),
    }
}

/// Translate `ea` for `access`, searching the page table when the form calls for it.
#[inline(always)]
pub fn translate(regs: &Regs, mem: &mut Memory, ea: u64, access: Access) -> Translation {
    match form(regs, ea, access) {
        EaForm::Er(r) | EaForm::RealMode(r) => Translation::Real(r),
        EaForm::Ds => Translation::DirectStore,
        f => match virtual_page(regs, mem, ea, f) {
            Ok(vp) => hashed(regs, mem, ea, vp, access),
            Err(x) => x,
        },
    }
}

/// [`translate`] through the cache.  The answer is identical, R and C write-backs
/// included; only the search is skipped on a hit.
#[inline(always)]
pub fn translate_cached(regs: &Regs, mem: &mut Memory, tlb: &mut Tlb, ea: u64, access: Access) -> Translation {
    let f = form(regs, ea, access);
    match f {
        EaForm::Er(r) | EaForm::RealMode(r) => return Translation::Real(r),
        EaForm::Ds => return Translation::DirectStore,
        EaForm::Hashed | EaForm::Segmented => {}
    }
    if !tlb.on {
        return translate(regs, mem, ea, access);
    }
    let page = tlb_key(regs, ea);
    let i = (page as usize) & (TLB_ENTRIES - 1);
    let gen = tlb.mode_gen(page);
    let hit = {
        let e = &tlb.entries[i];
        e.gen == gen && e.page == page
    };
    let ti = page & TLB_TAGS_INACTIVE != 0;
    if hit {
        tlb.hits += 1;
        if ti {
            tlb.meter.ti_hits += 1;
        }
        let e = &tlb.entries[i];
        // A completed fetch has already recorded R. Reuse its authority only while the
        // entry and PR/US agree; legacy entries and the verifier still take the full path.
        if access == Access::Fetch
            && e.fetch == (fetch_context(regs) | 1)
            && e.rc & (TLB_PROTECTION_VALID | 1) == (TLB_PROTECTION_VALID | 1)
            && !tlb.verify
        {
            return Translation::Real(e.real | (ea & 0xFFF));
        }
        if e.seg & SEG_VALID == 0 {
            // an entry read from a state file: the SLB it was made under is the SLB now
            match virtual_page(regs, mem, ea, f) {
                Ok(vp) => tlb.entries[i].seg = segment_bits(vp.segment),
                Err(x) => return x,
            }
        }
        let (pte, mut rc, real, seg) = {
            let e = &tlb.entries[i];
            (e.pte, e.rc, e.real, e.seg)
        };
        if rc & TLB_PROTECTION_VALID == 0 {
            let pte1 = mem.read_u64(pte).unwrap_or(0);
            rc = (rc & 0b11) | (protection_bits(pte1) << 2) | TLB_PROTECTION_VALID;
            tlb.entries[i].rc = rc;
            tlb.entries[i].fetch = 0;
        }
        if access == Access::Fetch {
            let context = fetch_context(regs);
            let e = &mut tlb.entries[i];
            if e.fetch & 0b11 == 0 || e.fetch & 0b1100 != context {
                e.fetch = context | match access_denial(regs, rc >> 2, seg, access) {
                    None => 1,
                    Some(Translation::NoExecute) => 3,
                    _ => 2,
                };
            }
            match e.fetch & 0b11 {
                2 => return Translation::Protection,
                3 => return Translation::NoExecute,
                _ => {}
            }
        } else if let Some(denied) = access_denial(regs, rc >> 2, seg, access) {
            return denied;
        }
        let want = if access == Access::Store { 0b11 } else { 0b01 };
        if rc & want != want {
            let v = mem.read_u64(pte).unwrap_or(0);
            let nv = v | PTE_R | if access == Access::Store { PTE_C } else { 0 };
            if nv != v {
                let _ = mem.write_u64(pte, nv);
            }
            tlb.entries[i].rc = rc | want;
        }
        let out = real | (ea & 0xFFF);
        if tlb.verify {
            tlb.verified += 1;
            let fresh = match translate(regs, mem, ea, access) {
                Translation::Real(r) => r,
                _ => u64::MAX,
            };
            if fresh != out && tlb.mismatches.len() < 64 {
                tlb.mismatches.push((ea, out, fresh));
            }
        }
        return Translation::Real(out);
    }
    tlb.misses += 1;
    if ti {
        tlb.meter.ti_misses += 1;
    }
    let vp = match virtual_page(regs, mem, ea, f) {
        Ok(vp) => vp,
        Err(x) => return x,
    };
    let x = hashed(regs, mem, ea, vp, access);
    if let Translation::Real(real) = x {
        if let Some((pte, rc)) = locate_pte(regs, mem, vp) {
            let fetch = if access == Access::Fetch { fetch_context(regs) | 1 } else { 0 };
            let seg = segment_bits(vp.segment);
            tlb.entries[i] = TlbEntry { gen, page, real: real & !0xFFF, pte, rc, fetch, seg };
        }
    }
    x
}

/// The real page a fetch at `ea` answers with, without a search, while the MSR and the
/// translation generation stand: the forms that need no search (`false`: not a cache hit), and
/// an entry [`translate_cached`]'s fetch fast path would take (`true`).  `None` otherwise.
#[inline]
pub fn fetch_page(regs: &Regs, tlb: &Tlb, ea: u64) -> Option<(u64, bool)> {
    match form(regs, ea, Access::Fetch) {
        EaForm::Er(r) | EaForm::RealMode(r) => Some((r & !0xFFF, false)),
        EaForm::Ds => None,
        EaForm::Hashed | EaForm::Segmented => {
            if !tlb.on || tlb.verify {
                return None;
            }
            let page = tlb_key(regs, ea);
            let e = &tlb.entries[(page as usize) & (TLB_ENTRIES - 1)];
            (e.gen == tlb.mode_gen(page)
                && e.page == page
                && e.fetch == (fetch_context(regs) | 1)
                && e.rc & (TLB_PROTECTION_VALID | 1) == (TLB_PROTECTION_VALID | 1))
                .then_some((e.real, true))
        }
    }
}

/// The real range `(base, end)` of the page table `sdr1` names: a 60-bit real address, as a real
/// mode address is, and 2^18 to 2^49 bytes.  The high four bits are ignored, so no sum over the
/// table wraps, and every reader of the table agrees on where it lies, whatever the guest wrote.
#[inline(always)]
pub fn page_table(sdr1: u64) -> (u64, u64) {
    let base = sdr1 & 0x0FFF_FFFF_FFFC_0000;
    (base, base + (1u64 << ((sdr1 & 0x1F) + 18)))
}

/// The page table's base and its group mask from `SDR1`, and the virtual page's abbreviated
/// virtual page number (VPN bits 0:56) and 39-bit primary hash (Book III 4.5.3: VPN bits 13:51
/// exclusive-ORed with 23 zero bits and the VPN's low 16 bits).
#[inline(always)]
fn table_geometry(regs: &Regs, vpn: u128) -> (u64, u64, u64, u64) {
    let (base, end) = Tlb::hpt_range(regs);
    let group_mask = (end - base) / 128 - 1;
    let avpn = (vpn >> 11) as u64 & PTE_AVPN_MASK;
    let hash = ((vpn >> 16) as u64 & 0x7F_FFFF_FFFF) ^ (vpn as u64 & 0xFFFF);
    (base, group_mask, avpn, hash)
}

/// The secondary hash: the one's complement of the 39-bit primary hash.
#[inline(always)]
fn secondary(hash: u64) -> u64 {
    !hash & 0x7F_FFFF_FFFF
}

/// PP in bits 0:2, followed by N and G in bits 3 and 4.
#[inline(always)]
fn protection_bits(pte1: u64) -> u8 {
    (((pte1 & PTE_PP0 != 0) as u8) << 2)
        | (pte1 & PTE_PP12) as u8
        | (((pte1 & PTE_N != 0) as u8) << 3)
        | (((pte1 & PTE_G != 0) as u8) << 4)
}

/// The segment's part in protection ([`SEG_VALID`]): none for an SLS address.
#[inline(always)]
fn segment_bits(segment: Option<Segment>) -> u8 {
    SEG_VALID
        | segment.map_or(0, |s| {
            (s.entry.ks() as u8) | ((s.entry.kp() as u8) << 1) | ((s.entry.no_execute() as u8) << 2)
        })
}

#[inline(always)]
fn fetch_context(regs: &Regs) -> u8 {
    (((regs.msr & msr::PR != 0) as u8) << 2)
        | (((regs.msr & msr::US != 0) as u8) << 3)
}

/// Apply the page-protection table of the tags mode: Figure 23 (`PR`, `US`) in tags active
/// mode, Figure 24 (the key `Kp` in problem state, `Ks` in privileged state) in tags inactive
/// mode.  A fetch is refused first from a no-execute or guarded page or a no-execute segment.
/// This machine refuses reserved PP values and the implementation-dependent instruction fetch
/// from a no-access page: neither can safely grant an access the entry does not authorize.
#[inline(always)]
fn access_denial(regs: &Regs, protection: u8, seg: u8, access: Access) -> Option<Translation> {
    if access == Access::Fetch && (protection & 0b1_1000 != 0 || seg & SEG_N != 0) {
        return Some(Translation::NoExecute);
    }
    let pp = protection & 0b111;
    let pr = regs.msr & msr::PR != 0;
    let authority = if regs.msr & msr::TAG != 0 {
        let us = regs.msr & msr::US != 0;
        match pp {
            0b000 => if us { 0 } else { 2 },
            0b001 => if us { 1 } else { 2 },
            0b010 => 2,
            0b011 => 1,
            0b100 => if pr { 0 } else { 2 },
            0b101 => if pr { 1 } else { 2 },
            _ => 0,
        }
    } else {
        let key = seg & if pr { SEG_KP } else { SEG_KS } != 0;
        match (key, pp) {
            (false, 0b000 | 0b100 | 0b001 | 0b101 | 0b010) => 2,
            (false, 0b011) => 1,
            (true, 0b000 | 0b100) => 0,
            (true, 0b001 | 0b101 | 0b011) => 1,
            (true, 0b010) => 2,
            _ => 0,
        }
    };
    if authority == 0 || (access == Access::Store && authority != 2) {
        Some(Translation::Protection)
    } else {
        None
    }
}

/// The page-table search: the primary group, then the secondary group.
fn hashed(regs: &Regs, mem: &mut Memory, ea: u64, vp: VirtualPage, access: Access) -> Translation {
    let (base, group_mask, avpn, hash) = table_geometry(regs, vp.vpn);
    let seg = segment_bits(vp.segment);
    for (h, hv) in [(0u64, hash), (PTE_H, secondary(hash))] {
        if let Some(x) = search_group(regs, mem, base + (hv & group_mask) * 128, avpn, h, ea, seg, access) {
            return x;
        }
    }
    Translation::NoPte
}

/// Whether doubleword 0 of an entry matches `(V = 1, H = h, AVPN)`.
#[inline(always)]
fn pte_matches(pte0: u64, avpn: u64, h: u64) -> bool {
    pte0 & PTE_V != 0 && pte0 & PTE_H == h && (pte0 >> 7) & PTE_AVPN_MASK == avpn
}

/// Test the eight entries of one group for `(V = 1, H = h, AVPN)`.  `None` = no match
/// in this group.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn search_group(regs: &Regs, mem: &mut Memory, group: u64, avpn: u64, h: u64, ea: u64, seg: u8, access: Access) -> Option<Translation> {
    for i in 0..8u64 {
        let p = group + i * 16;
        let pte0 = match mem.read_u64(p) {
            Ok(v) => v,
            Err(_) => return Some(Translation::NoPte),
        };
        if !pte_matches(pte0, avpn, h) {
            continue;
        }
        let pte1 = mem.read_u64(p + 8).unwrap_or(0);
        if let Some(denied) = access_denial(regs, protection_bits(pte1), seg, access) {
            return Some(denied);
        }
        let real = (pte1 & PTE_RPN_MASK) | (ea & 0xFFF);
        let mut new1 = pte1 | PTE_R;
        if access == Access::Store {
            new1 |= PTE_C;
        }
        if new1 != pte1 {
            let _ = mem.write_u64(p + 8, new1);
        }
        return Some(Translation::Real(real));
    }
    None
}

/// A HOST PROBE's translation: the SLB and page-table search with NO write-back and no cache
/// fill.
///
/// The guest's own translation sets Referenced (and Changed on a store) in the entry it
/// matches -- that is architecture, and [`search_group`] does it. A HOST probe
/// reading guest memory to name something must not: an instrument that writes is not an
/// instrument. So this is that search with the write-back removed, and it takes no `Access`,
/// because a probe is neither a load nor a store.
///
/// The FORM rules here are the HOST's, not [`form`]'s, and differ from the guest's in two
/// ways, each of which would change an answer: `MSR[IR]` relocates every probe (the guest
/// uses `DR` for data); and the E=R / E=DS overrides are read in any state (the guest, only
/// while `MSR[PR] = 0`).  The virtual address is the guest's: an SLS address as it stands, any
/// other through the current SLB, so an address no SLB entry maps has no answer.
pub fn probe(regs: &Regs, mem: &Memory, ea: u64, forced: bool) -> Option<u64> {
    match ea >> 52 {
        0x800 => return Some(ea & ((1u64 << 52) - 1)),
        0x801 => return None,
        _ => {}
    }
    let relocated = regs.msr & msr::IR != 0;
    if !relocated && !forced {
        return Some(ea & 0x0FFF_FFFF_FFFF_FFFF);
    }
    if regs.spr[spr::SDR1 as usize] == 0 {
        return if relocated { None } else { Some(ea & 0x0FFF_FFFF_FFFF_FFFF) };
    }
    if let Some(e) = virtual_page(regs, mem, ea, relocated_form(regs)).ok().and_then(|vp| find_pte(regs, mem, vp)) {
        return Some((e.pte1 & PTE_RPN_MASK) | (ea & 0xFFF));
    }
    //  `forced` is the diagnostic-dump form: walk first whatever the MSR says, and fall back
    //  to the real-mode identity only when the walk misses AND we really are in real mode.
    if forced && !relocated {
        return Some(ea & 0x0FFF_FFFF_FFFF_FFFF);
    }
    None
}

/// The page-table entry a diagnostic walk matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkEntry {
    /// The real address of the entry's doubleword 0.
    pub at: u64,
    pub pte0: u64,
    pub pte1: u64,
    /// Found in the secondary group.
    pub secondary: bool,
    /// Its slot in the group (0..8).
    pub slot: u8,
}

/// The entry of `vp` in the page table, read-only.
fn find_pte(regs: &Regs, mem: &Memory, vp: VirtualPage) -> Option<WalkEntry> {
    let (base, group_mask, avpn, hash) = table_geometry(regs, vp.vpn);
    for (h, hv) in [(0u64, hash), (PTE_H, secondary(hash))] {
        let group = base + (hv & group_mask) * 128;
        for i in 0..8u64 {
            let p = group + i * 16;
            let pte0 = mem.read_u64(p).ok()?;
            if pte_matches(pte0, avpn, h) {
                let pte1 = mem.read_u64(p + 8).unwrap_or(0);
                return Some(WalkEntry { at: p, pte0, pte1, secondary: h != 0, slot: i as u8 });
            }
        }
    }
    None
}

/// A diagnostic walk of one effective address: which map reads it, the SLB entry and virtual
/// page a relocated access would use, the page table's geometry, the groups searched, the entry
/// matched, and what each kind of access would be answered now.  Read-only: nothing is written
/// (no R or C), nothing cached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walk {
    /// The data side's map (`DR`): `E=R`, `E=DS`, `real mode`, `hashed` or `slb`.
    pub form: &'static str,
    /// The instruction side's map (`IR`).
    pub fetch_form: &'static str,
    pub sdr1: u64,
    /// The page table's real range.
    pub table: (u64, u64),
    /// The SLB or segment table entry that maps the address (`None` for an SLS address, or when
    /// none does).
    pub segment: Option<Segment>,
    /// Why a relocated access has no virtual address: no SLB entry, or one this model cannot
    /// translate through.  `None` when it has one.
    pub segment_fault: Option<&'static str>,
    /// The 68-bit virtual page number (0 with `segment_fault`).
    pub vpn: u128,
    pub avpn: u64,
    /// The primary hash and the two groups' real addresses.
    pub hash: u64,
    pub groups: (u64, u64),
    pub entry: Option<WalkEntry>,
    /// The real address the entry gives (the hashed map), or the override's / real mode's.
    pub real: Option<u64>,
    /// The answer a load, a store and a fetch would get now: `None` allowed, else why not.
    pub load: Option<&'static str>,
    pub store: Option<&'static str>,
    pub fetch: Option<&'static str>,
}

fn form_name(f: EaForm) -> &'static str {
    match f {
        EaForm::Er(_) => "E=R",
        EaForm::Ds => "E=DS",
        EaForm::RealMode(_) => "real mode",
        EaForm::Hashed => "hashed",
        EaForm::Segmented => "slb",
    }
}

fn denial_name(x: Translation) -> &'static str {
    match x {
        Translation::Real(_) => "allowed",
        Translation::DirectStore => "direct-store space",
        Translation::NoPte => "no page-table entry",
        Translation::SegmentMiss => "no SLB entry",
        Translation::Protection => "page protection",
        Translation::NoExecute => "no-execute or guarded page, or no-execute segment",
        Translation::Slb(why) => why,
    }
}

/// Walk `ea` for a diagnostic ([`Walk`]).
pub fn walk(regs: &Regs, mem: &Memory, ea: u64) -> Walk {
    let vp = virtual_page(regs, mem, ea, relocated_form(regs));
    let (segment, segment_fault, vpn) = match vp {
        Ok(v) => (v.segment, None, v.vpn),
        Err(x) => (None, Some(denial_name(x)), 0),
    };
    let (base, group_mask, avpn, hash) = table_geometry(regs, vpn);
    let (avpn, hash, groups) = match vp {
        Ok(_) => (avpn, hash, (base + (hash & group_mask) * 128, base + (secondary(hash) & group_mask) * 128)),
        Err(_) => (0, 0, (0, 0)),
    };
    let entry = match vp {
        Ok(v) if regs.spr[spr::SDR1 as usize] != 0 => find_pte(regs, mem, v),
        _ => None,
    };
    let answer = |access: Access| -> Option<&'static str> {
        let x = match form(regs, ea, access) {
            EaForm::Er(_) | EaForm::RealMode(_) => return None,
            EaForm::Ds => Translation::DirectStore,
            EaForm::Hashed | EaForm::Segmented => match (vp, entry) {
                (Err(x), _) => x,
                (Ok(_), None) => Translation::NoPte,
                (Ok(v), Some(e)) => access_denial(regs, protection_bits(e.pte1), segment_bits(v.segment), access)
                    .unwrap_or(Translation::Real(0)),
            },
        };
        match x {
            Translation::Real(_) => None,
            x => Some(denial_name(x)),
        }
    };
    let data = form(regs, ea, Access::Load);
    let real = match data {
        EaForm::Er(r) | EaForm::RealMode(r) => Some(r),
        _ => entry.map(|e| (e.pte1 & PTE_RPN_MASK) | (ea & 0xFFF)),
    };
    Walk {
        form: form_name(data),
        fetch_form: form_name(form(regs, ea, Access::Fetch)),
        sdr1: regs.spr[spr::SDR1 as usize],
        table: Tlb::hpt_range(regs),
        segment,
        segment_fault,
        vpn,
        avpn,
        hash,
        groups,
        entry,
        real,
        load: answer(Access::Load),
        store: answer(Access::Store),
        fetch: answer(Access::Fetch),
    }
}

impl Tlb {
    /// The cached translation of `ea`'s page in the current tags mode, if the cache holds a
    /// current one: its frame.
    pub fn cached(&self, regs: &Regs, ea: u64) -> Option<u64> {
        let page = tlb_key(regs, ea);
        let e = &self.entries[(page as usize) & (TLB_ENTRIES - 1)];
        (self.on && e.gen == self.mode_gen(page) && e.page == page).then_some(e.real)
    }

    /// How many entries hold a current translation.
    pub fn live_entries(&self) -> usize {
        self.entries.iter().filter(|e| e.gen == self.mode_gen(e.page)).count()
    }
}

/// The effective pages page-table entries translate for in the current tags mode, rebuilt from
/// an entry and the index of the group it lies in ([`EffectiveForms::pages`]): its abbreviated VPN
/// gives the VPN's bits 0:56 and its group (complemented for the secondary hash) the low 11.  In
/// tags active mode a virtual address whose high 16 bits are zero is its own effective address;
/// in tags inactive mode an address is reached through every valid SLB entry, and every valid
/// entry of the segment table the ASR names, that holds its VSID.  The segments are read once.
pub struct EffectiveForms {
    tags_active: bool,
    /// `(VSID, ESID)` of the SLB's valid entries, then the segment table's.
    segments: Vec<(u64, u64)>,
}

impl EffectiveForms {
    /// The forms the processor's current state can use.
    pub fn of(regs: &Regs, mem: &Memory) -> EffectiveForms {
        let tags_active = regs.msr & msr::TAG != 0;
        let mut segments = Vec::new();
        if !tags_active {
            segments.extend(regs.slb.entries.iter().filter(|e| e.valid()).map(|e| (e.vsid(), e.esid())));
            let stab = regs.spr[spr::ASR as usize] & slb::ASR_STABORG;
            if stab != 0 {
                for at in (0..256u64).map(|i| stab + i * 16) {
                    let (Ok(d0), Ok(d1)) = (mem.read_u64(at), mem.read_u64(at + 8)) else { continue };
                    if d0 & slb::STE_V != 0 && d0 & slb::STE_T == 0 {
                        segments.push((d1 >> slb::VSID_SHIFT, d0 >> slb::ESID_SHIFT));
                    }
                }
            }
        }
        EffectiveForms { tags_active, segments }
    }

    /// The effective pages the entry with doubleword 0 `pte0` in group `group` translates for:
    /// page-aligned, the SLB's first, without repeats.
    pub fn pages(&self, pte0: u64, group: u64) -> Vec<u64> {
        let avpn = (pte0 >> 7) & PTE_AVPN_MASK;
        let hash = if pte0 & PTE_H != 0 { !group } else { group };
        let vpn = ((avpn as u128) << 11) | ((hash ^ (avpn >> 5)) & 0x7FF) as u128;
        if self.tags_active {
            return if vpn >> 52 == 0 { vec![(vpn << 12) as u64] } else { Vec::new() };
        }
        let (vsid, page) = ((vpn >> 16) as u64, (vpn as u64 & 0xFFFF) << 12);
        let mut out = Vec::new();
        for ea in self.segments.iter().filter(|s| s.0 == vsid).map(|s| (s.1 << ESID_SHIFT) | page) {
            if !out.contains(&ea) {
                out.push(ea);
            }
        }
        out
    }
}

/// Find the entry a successful search just matched: the real address of its doubleword
/// 1 and which of R and C it holds.
#[inline(always)]
fn locate_pte(regs: &Regs, mem: &mut Memory, vp: VirtualPage) -> Option<(u64, u8)> {
    let e = find_pte(regs, mem, vp)?;
    let rc = (e.pte1 & PTE_R != 0) as u8
        | (((e.pte1 & PTE_C != 0) as u8) << 1)
        | (protection_bits(e.pte1) << 2)
        | TLB_PROTECTION_VALID;
    Some((e.at + 8, rc))
}

/// Record a tagged quadword store in the page's entry: set `TS` in doubleword 1 of the
/// entry translating `ea`.  Only a translated address has an entry; the
/// override and real-mode forms return `false`.  Uses the cache's copy of the entry
/// address, so the cache must be on.  Returns `true` if it set a bit that was clear.
pub fn record_tag_set(regs: &Regs, mem: &mut Memory, tlb: &mut Tlb, ea: u64) -> bool {
    if !matches!(form(regs, ea, Access::Store), EaForm::Hashed | EaForm::Segmented) {
        return false;
    }
    if !matches!(translate_cached(regs, mem, tlb, ea, Access::Store), Translation::Real(_)) {
        return false;
    }
    let page = tlb_key(regs, ea);
    let i = (page as usize) & (TLB_ENTRIES - 1);
    if !(tlb.on && tlb.entries[i].gen == tlb.mode_gen(page) && tlb.entries[i].page == page) {
        return false;
    }
    let pte = tlb.entries[i].pte;
    let v = mem.read_u64(pte).unwrap_or(0);
    if v & PTE_TS == 0 {
        let _ = mem.write_u64(pte, v | PTE_TS);
        return true;
    }
    false
}

/// Turn a translation outcome into the trap the interpreter returns.
#[inline(always)]
pub fn fault(pc: u64, ea: u64, access: Access, x: Translation) -> Trap {
    match x {
        Translation::DirectStore => Trap::DirectStore { pc, ea, access },
        Translation::NoPte => Trap::PageFault { pc, ea, access },
        Translation::SegmentMiss => Trap::SegmentFault { pc, ea, access },
        Translation::Protection => Trap::Protection { pc, ea, access },
        Translation::NoExecute => Trap::NoExecute { pc, ea },
        Translation::Real(real) => Trap::Unmapped { pc, ea, real, access },
        Translation::Slb(why) => Trap::Slb { pc, ea, access, why },
    }
}


// -- the state file (`solstice_formats::state`)
solstice_formats::state_struct!(XlateCtx { gen, form_bits });
solstice_formats::state_struct!(Real { addr, ctx });
solstice_formats::state_struct!(TlbEntry { gen, page, real, pte, rc } skip { fetch = 0, seg = 0 });
/// The cache's record, as before the modes had generations of their own: read back, both modes
/// start at the flush counter (the processor's state restores the saved ones after it).
impl solstice_formats::state::State for Tlb {
    fn put(&self, w: &mut solstice_formats::state::Writer) {
        self.entries.put(w);
        self.gen.put(w);
        self.on.put(w);
        self.hits.put(w);
        self.misses.put(w);
        self.flushes.put(w);
        self.flush_tlbie.put(w);
        self.flush_sdr1.put(w);
        self.flush_foreign.put(w);
        self.verify.put(w);
        self.mismatches.put(w);
        self.verified.put(w);
    }
    fn get(r: &mut solstice_formats::state::Reader) -> Result<Self, solstice_formats::state::StateError> {
        let entries = r.get()?;
        let gen = r.get()?;
        Ok(Tlb {
            entries,
            gen,
            ta_gen: gen,
            ti_gen: gen,
            on: r.get()?,
            hits: r.get()?,
            misses: r.get()?,
            flushes: r.get()?,
            flush_tlbie: r.get()?,
            flush_sdr1: r.get()?,
            flush_foreign: r.get()?,
            verify: r.get()?,
            mismatches: r.get()?,
            verified: r.get()?,
            meter: TlbMeter::default(),
        })
    }
}

impl Tlb {
    /// The two modes' generations, saved with the SLB (`Cpu::save_state`, version 2).
    pub fn mode_generations(&self) -> (u32, u32) {
        (self.ta_gen, self.ti_gen)
    }

    /// Restore the modes' generations [`Tlb::mode_generations`] gave.  (A cache read from a state
    /// that has none starts both at the flush counter: [`Tlb`]'s own record.)
    pub fn set_mode_generations(&mut self, saved: (u32, u32)) {
        (self.ta_gen, self.ti_gen) = saved;
    }
}
solstice_formats::state_struct!(TlbMeter { ti_hits, ti_misses, slbie, slbia, slbmte, mtsr, asr });

#[cfg(test)]
mod tests {
    use super::*;

    /// Protection with no segment keys: an SLS address, or a segment with `Ks = Kp = 0`.
    fn deny(regs: &Regs, protection: u8, access: Access) -> Option<Translation> {
        access_denial(regs, protection, SEG_VALID, access)
    }

    #[test]
    fn tags_active_page_protection_table() {
        // Authority for PP 000..101, ordered as PR/US 11, 10, 01, 00.
        // 0 = none, 1 = read-only, 2 = read/write.
        let expected = [
            [0, 2, 0, 2],
            [1, 2, 1, 2],
            [2, 2, 2, 2],
            [1, 1, 1, 1],
            [0, 0, 2, 2],
            [1, 1, 2, 2],
        ];
        for (pp, row) in expected.iter().enumerate() {
            for (state, authority) in row.iter().enumerate() {
                let mut regs = Regs::new();
                regs.msr = msr::TAG
                    | if state < 2 { msr::PR } else { 0 }
                    | if state & 1 == 0 { msr::US } else { 0 };
                assert_eq!(deny(&regs, pp as u8, Access::Load).is_none(), *authority != 0);
                assert_eq!(deny(&regs, pp as u8, Access::Store).is_none(), *authority == 2);
                assert_eq!(deny(&regs, pp as u8, Access::Fetch).is_none(), *authority != 0);
                for ng in [0b0_1000, 0b1_0000, 0b1_1000] {
                    assert_eq!(deny(&regs, pp as u8 | ng, Access::Fetch), Some(Translation::NoExecute));
                }
                for reserved in [0b110, 0b111] {
                    for access in [Access::Load, Access::Store, Access::Fetch] {
                        assert_eq!(deny(&regs, reserved, access), Some(Translation::Protection));
                    }
                }
            }
        }
    }

    #[test]
    fn no_execute_and_guarded_pages_refuse_instruction_fetches() {
        let regs = Regs::new();
        assert_eq!(deny(&regs, 0b010, Access::Fetch), None);
        assert_eq!(deny(&regs, 0b0_1010, Access::Fetch), Some(Translation::NoExecute));
        assert_eq!(deny(&regs, 0b1_0010, Access::Fetch), Some(Translation::NoExecute));
    }

    #[test]
    fn fetch_decision_is_derived_and_not_saved() {
        use solstice_formats::state::{Reader, Writer};

        let (mut r, mut m) = setup();
        r.msr |= msr::IR;
        let mut tlb = Tlb::default();
        let ea = 0x0001_0001_2345_6000;
        map_primary(&r, &mut m, ea, 0x20_0000 | PTE_PP0);
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::Real(0x20_0000));
        let i = (ea as usize >> 12) & (TLB_ENTRIES - 1);
        assert_eq!(tlb.entries[i].fetch, 1, "a cold successful fetch seeds the decision");
        r.msr |= msr::PR;
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::Protection);
        assert_eq!(tlb.entries[i].fetch, fetch_context(&r) | 2);

        let mut w = Writer::new();
        w.put(&tlb);
        let bytes = w.into_bytes();
        let mut reader = Reader::new(&bytes, "TLB");
        let mut restored: Tlb = reader.get().unwrap();
        reader.finish().unwrap();
        assert_eq!(restored.entries[i].fetch, 0, "restore cannot reuse an old authority decision");
        let mut w = Writer::new();
        w.put(&restored);
        assert_eq!(w.into_bytes(), bytes, "derived state changes no snapshot byte");
        assert_eq!(translate_cached(&r, &mut m, &mut restored, ea, Access::Fetch), Translation::Protection);
        r.msr &= !msr::PR;
        assert_eq!(translate_cached(&r, &mut m, &mut restored, ea, Access::Fetch), Translation::Real(0x20_0000));
    }

    #[test]
    fn fetch_decision_requires_a_valid_entry_even_for_page_zero_and_collisions() {
        let (mut r, mut m) = setup();
        r.msr |= msr::IR;
        let mut tlb = Tlb::default();
        let zero = 0u64;
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, zero, Access::Fetch), Translation::NoPte);
        let p = map_primary(&r, &mut m, zero, 0x20_0000 | 0b010);
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, zero, Access::Fetch), Translation::Real(0x20_0000));
        let ea = ((TLB_ENTRIES as u64) << 12) | (1 << 28);
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::NoPte,
                   "an allowed cached page cannot authorize another page at the same index");
        map_primary(&r, &mut m, ea, 0x30_0000 | 0b010 | PTE_N);
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Real(0x30_0000));
        assert_eq!(tlb.entries[0].fetch, 0, "a replacement cannot inherit the prior page's permission");
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::NoExecute);
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, zero, Access::Fetch), Translation::Real(0x20_0000));
        m.write_u64(p, 0).unwrap();
        tlb.flush_for_sdr1();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, zero, Access::Fetch), Translation::NoPte);
        tlb.gen = u32::MAX;
        tlb.entries[0].gen = 1;
        tlb.flush();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, zero, Access::Fetch), Translation::NoPte,
                   "generation rollover must not revive the cached page-zero permission");
    }

    #[test]
    fn cached_fetch_fast_return_requires_r_and_preserves_verification() {
        let (mut r, mut m) = setup();
        r.msr |= msr::IR;
        let mut tlb = Tlb::default();
        let ea = 0x0001_0001_2345_6000;
        let p = map_primary(&r, &mut m, ea, 0x20_0000 | 0b010);
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::Real(0x20_0000));
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::Real(0x20_0000));
        let i = (ea as usize >> 12) & (TLB_ENTRIES - 1);
        assert_eq!(tlb.entries[i].fetch, fetch_context(&r) | 1);
        // Exercise an entry whose authority is known but whose R write-back is outstanding.
        tlb.entries[i].rc &= !1;
        m.write_u64(p + 8, 0x20_0000 | 0b010).unwrap();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::Real(0x20_0000));
        assert_ne!(m.read_u64(p + 8).unwrap() & PTE_R, 0, "a fetch still records an outstanding R");
        assert_ne!(tlb.entries[i].rc & 1, 0);
        assert_eq!((tlb.hits, tlb.misses), (2, 1));

        tlb.verify = true;
        // A guest PTE change without tlbie leaves the cached permission authoritative,
        // but verification must notice that a new walk would now refuse the fetch.
        m.write_u64(p + 8, 0x20_0000 | 0b010 | PTE_N).unwrap();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::Real(0x20_0000));
        assert_eq!(tlb.verified, 1);
        assert_eq!(tlb.mismatches, vec![(ea, 0x20_0000, u64::MAX)]);
        assert_eq!((tlb.hits, tlb.misses), (3, 1));
    }

    /// The four maps and the order they are decided in: the overrides before real mode,
    /// and only in privileged state.
    #[test]
    fn the_forms_and_their_order() {
        let mut r = Regs::new();
        let mut m = Memory::new(0x10_0000);
        r.msr = msr::SF;
        let er = 0x800u64 << 52 | 0x1234;
        let ds = 0x801u64 << 52 | 0x5678;
        let plain = 0x0001_0001_2345_6000u64;

        assert_eq!(form(&r, er, Access::Load), EaForm::Er(0x1234));
        assert_eq!(form(&r, ds, Access::Load), EaForm::Ds);
        assert_eq!(form(&r, plain, Access::Load), EaForm::RealMode(plain));

        r.msr = msr::SF | msr::TAG | msr::IR | msr::DR;
        assert_eq!(form(&r, er, Access::Load), EaForm::Er(0x1234), "the override wins over translation");
        assert_eq!(form(&r, ds, Access::Fetch), EaForm::Ds);
        assert_eq!(form(&r, plain, Access::Load), EaForm::Hashed);

        r.msr = msr::SF | msr::IR | msr::DR;
        assert_eq!(form(&r, plain, Access::Load), EaForm::Segmented, "tags inactive: every address uses the SLB");
        match fault(0x1000, plain, Access::Load, translate(&r, &mut m, plain, Access::Load)) {
            Trap::SegmentFault { ea, access, .. } => assert_eq!((ea, access), (plain, Access::Load)),
            other => panic!("an empty SLB is a segment fault, got {other:?}"),
        }
        assert_eq!(form(&r, er, Access::Load), EaForm::Er(0x1234));

        r.msr = msr::SF | msr::TAG | msr::IR | msr::DR;
        assert_eq!(form(&r, 0, Access::Load), EaForm::Hashed, "a PLS address is its own virtual address too");
        assert_eq!(form(&r, 0x0001_0000_0000_0000, Access::Fetch), EaForm::Hashed);

        r.msr = msr::SF | msr::TAG | msr::DR;
        assert_eq!(form(&r, plain, Access::Load), EaForm::Hashed);
        assert_eq!(form(&r, plain, Access::Fetch), EaForm::RealMode(plain), "IR and DR are separate");

        r.msr = msr::SF | msr::TAG | msr::IR | msr::DR | msr::PR;
        assert_eq!(form(&r, er, Access::Load), EaForm::Hashed, "the overrides are privileged");
        assert_eq!(form(&r, ds, Access::Load), EaForm::Hashed);
    }

    /// The cache never changes which map an address uses.
    #[test]
    fn the_cache_agrees_with_the_search_on_every_form() {
        let (mut r, mut m) = setup();
        r.msr = msr::SF | msr::TAG | msr::DR;
        let mut tlb = Tlb::default();
        for ea in [0x800u64 << 52 | 0x1234, 0x801u64 << 52, 0x0001_0001_2345_6000] {
            for access in [Access::Fetch, Access::Load, Access::Store] {
                let plain = translate(&r, &mut m, ea, access);
                let cached = translate_cached(&r, &mut m, &mut tlb, ea, access);
                assert_eq!(plain, cached, "ea {ea:#x} access {access:?}");
            }
        }
    }

    /// A 256 KB page table at real 0x100000 (HTABSIZE 0), data translation on.
    fn setup() -> (Regs, Memory) {
        let mut r = Regs::new();
        r.msr = msr::SF | msr::TAG | msr::DR;
        r.spr[spr::SDR1 as usize] = 0x10_0000;
        (r, Memory::new(0x40_0000))
    }

    fn group_of(hash: u64) -> u64 {
        0x10_0000 + (hash & ((1 << 11) - 1)) * 128
    }

    fn map_primary(r: &Regs, m: &mut Memory, ea: u64, pte1: u64) -> u64 {
        let (_, _, avpn, hash) = table_geometry(r, (ea >> 12) as u128);
        let p = group_of(hash);
        m.write_u64(p, avpn << 7 | PTE_V).unwrap();
        m.write_u64(p + 8, pte1).unwrap();
        p
    }

    /// A hit answers what the search answers, R and C included, and a flush forgets.
    #[test]
    fn hits_keep_r_and_c_and_a_flush_forgets() {
        let (r, mut m) = setup();
        let mut tlb = Tlb::default();
        let ea: u64 = 0x0001_0001_2345_6000;
        let hash = ((ea >> 28) & 0xF_FFFF_FFFF) ^ ((ea >> 12) & 0xFFFF);
        let p = group_of(hash);
        m.write_u64(p, ((ea >> 12) >> 11) << 7 | PTE_V).unwrap();
        m.write_u64(p + 8, 0x20_0000).unwrap();

        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea | 0x44, Access::Load), Translation::Real(0x20_0044));
        assert_eq!(m.read_u64(p + 8).unwrap() & (PTE_R | PTE_C), PTE_R, "R on a load");
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea | 0x08, Access::Load), Translation::Real(0x20_0008));
        assert_eq!((tlb.hits, tlb.misses), (1, 1));

        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Store), Translation::Real(0x20_0000));
        assert_eq!(m.read_u64(p + 8).unwrap() & (PTE_R | PTE_C), PTE_R | PTE_C, "C on a store");

        m.write_u64(p + 8, 0x30_0000).unwrap();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Real(0x20_0000),
                   "cached until a flush");
        tlb.flush();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Real(0x30_0000));
    }

    #[test]
    fn pte_protection_is_enforced_on_walks_hits_and_state_changes() {
        let (mut r, mut m) = setup();
        let mut tlb = Tlb::default();
        let ea: u64 = 0x0001_0001_2345_6000;
        let p = map_primary(&r, &mut m, ea, 0x20_0000 | 0b011);

        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Store), Translation::Protection,
                   "a cold read-only translation refuses the store");
        assert_eq!(m.read_u64(p + 8).unwrap() & (PTE_R | PTE_C), 0, "a refusal changes neither R nor C");
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Real(0x20_0000));
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Store), Translation::Protection,
                   "the cached translation keeps its protection");

        m.write_u64(p + 8, 0x20_0000 | PTE_PP0).unwrap(); // PP 100
        tlb.flush();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Real(0x20_0000));
        r.msr |= msr::PR;
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Protection,
                   "a hit is checked again after entering problem state");

        m.write_u64(p + 8, 0x20_0000 | PTE_PP0 | 1).unwrap(); // PP 101
        tlb.flush();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Real(0x20_0000));
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Store), Translation::Protection,
                   "PP 101 is read-only in problem state");
    }

    #[test]
    fn pte_execute_controls_and_no_access_refuse_fetches() {
        let (mut r, mut m) = setup();
        r.msr |= msr::IR;
        let mut tlb = Tlb::default();
        let ea: u64 = 0x0001_0001_2345_6000;
        let p = map_primary(&r, &mut m, ea, 0x20_0000 | 0b010 | PTE_N);
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::NoExecute);

        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::NoExecute,
                   "a cached no-execute page still refuses instruction fetches");

        m.write_u64(p + 8, 0x20_0000 | 0b010 | PTE_G).unwrap();
        tlb.flush();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::NoExecute);

        m.write_u64(p + 8, 0x20_0000).unwrap(); // PP 000: no access in user state
        r.msr |= msr::US;
        tlb.flush();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::Protection);

        m.write_u64(p + 8, 0x20_0000 | PTE_PP0 | 0b010).unwrap(); // reserved PP 110
        r.msr &= !msr::US;
        tlb.flush();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Protection);
    }

    #[test]
    fn an_old_saved_tlb_recovers_protection_on_its_first_hit() {
        use solstice_formats::state::{Reader, Writer};

        let (r, mut m) = setup();
        let mut tlb = Tlb::default();
        let ea: u64 = 0x0001_0001_2345_6000;
        map_primary(&r, &mut m, ea, 0x20_0000 | 0b011);
        assert!(matches!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Real(_)));
        let i = (ea as usize >> 12) & (TLB_ENTRIES - 1);
        tlb.entries[i].rc &= 0b11; // the encoding written before protection was cached

        let save = |tlb: &Tlb| {
            let mut w = Writer::new();
            w.put(tlb);
            w.into_bytes()
        };
        let old = save(&tlb);
        let mut reader = Reader::new(&old, "old TLB");
        let mut restored: Tlb = reader.get().unwrap();
        reader.finish().unwrap();
        assert_eq!(save(&restored), old, "reading and saving an old state changes no byte");

        assert_eq!(translate_cached(&r, &mut m, &mut restored, ea, Access::Store), Translation::Protection);
        assert_ne!(restored.entries[i].rc & TLB_PROTECTION_VALID, 0);
    }

    #[test]
    fn legacy_fetch_recovery_retains_pp_and_no_execute_causes() {
        let (mut r, mut m) = setup();
        r.msr |= msr::IR | msr::PR;
        let ea = 0x0001_0001_2345_6000;
        for (bits, expected) in [
            (PTE_PP0, Translation::Protection),
            (0b010 | PTE_N, Translation::NoExecute),
            (0b010 | PTE_G, Translation::NoExecute),
        ] {
            let mut tlb = Tlb::default();
            let p = map_primary(&r, &mut m, ea, 0x20_0000 | 0b010);
            assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), Translation::Real(0x20_0000));
            let i = (ea as usize >> 12) & (TLB_ENTRIES - 1);
            tlb.entries[i].rc &= 0b11;
            // Recovery must discard any derived decision before interpreting old R/C-only state.
            m.write_u64(p + 8, 0x20_0000 | bits).unwrap();
            assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), expected);
            assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Fetch), expected);
        }
    }

    /// A host write inside the page table flushes; one outside does not; a write that
    /// straddles the table's edge does.
    #[test]
    fn a_host_write_into_the_page_table_flushes() {
        let (r, _m) = setup();
        let mut tlb = Tlb::default();
        let (lo, hi) = Tlb::hpt_range(&r);
        assert_eq!((lo, hi), (0x10_0000, 0x14_0000));
        let f0 = tlb.flushes;
        tlb.note_foreign_write(&r, 0x20_0000, 8);
        assert_eq!(tlb.flushes, f0);
        tlb.note_foreign_write(&r, 0x13_FFF8, 8);
        assert_eq!(tlb.flushes, f0 + 1);
        tlb.note_foreign_write(&r, 0x0F_FFF8, 16);
        assert_eq!(tlb.flushes, f0 + 2);
        tlb.note_foreign_write(&r, hi - 1, 1);
        assert_eq!(tlb.flushes, f0 + 3, "the last byte of the table is inside it");
        tlb.note_foreign_write(&r, hi + 4096, 1);
        assert_eq!(tlb.flushes, f0 + 3);
    }

    /// An entry with H = 1 in the secondary group translates; the same
    /// entry is invisible in the primary group.
    #[test]
    fn the_secondary_group_is_searched() {
        let (r, mut m) = setup();
        let ea: u64 = 0x0001_0001_2345_6000;
        let hash = ((ea >> 28) & 0xF_FFFF_FFFF) ^ ((ea >> 12) & 0xFFFF);
        let avpn = (ea >> 12) >> 11;
        let pte0 = (avpn << 7) | PTE_H | PTE_V;
        assert_eq!(translate(&r, &mut m, ea, Access::Store), Translation::NoPte);
        let p = group_of(hash);
        m.write_u64(p, pte0).unwrap();
        m.write_u64(p + 8, 0x20_0000).unwrap();
        assert_eq!(translate(&r, &mut m, ea, Access::Load), Translation::NoPte, "H = 1 does not match in the primary group");
        m.write_u64(p, 0).unwrap();
        let s = group_of(secondary(hash)) + 5 * 16;
        m.write_u64(s, pte0).unwrap();
        m.write_u64(s + 8, 0x20_0000).unwrap();
        assert_eq!(translate(&r, &mut m, ea | 0x44, Access::Store), Translation::Real(0x20_0044));
        assert_eq!(m.read_u64(s + 8).unwrap() & (PTE_R | PTE_C), PTE_R | PTE_C);
    }

    // ---- the SLB route ----------------------------------------------------------------

    use crate::slb::{ESID_SHIFT, KP, KS, L, N, V, VSID_SHIFT};

    /// A 52-bit VSID with bits set above the 39 the hash keeps and above the 41 the old
    /// abbreviated-VPN compare kept.
    const VSID: u64 = 0xF_EDCB_A987_6543;
    /// A tags-inactive address in a 64-bit segment and its ESID.
    const TI_EA: u64 = 0x0000_0012_3456_7000;

    fn install(r: &mut Regs, index: u64, esid: u64, vsid: u64, flags: u64) {
        r.slb.move_to_entry((vsid << VSID_SHIFT) | flags, (esid << ESID_SHIFT) | V | index).unwrap();
    }

    /// The Book III 4.5.3 primary hash and abbreviated VPN for VSID `vsid` and `ea`, computed
    /// from the definition: VPN = VSID || EA[36:51]; hash = VPN[13:51] XOR (23 zeros || VPN[52:67]).
    fn by_the_book(vsid: u64, ea: u64) -> (u64, u64) {
        let page = (ea >> 12) & 0xFFFF;
        ((vsid & 0x7F_FFFF_FFFF) ^ page, (vsid << 5) | (page >> 11))
    }

    fn map_at(m: &mut Memory, group: u64, slot: u64, avpn: u64, h: u64, pte1: u64) -> u64 {
        let p = group + slot * 16;
        m.write_u64(p, (avpn << 7) | h | PTE_V).unwrap();
        m.write_u64(p + 8, pte1).unwrap();
        p
    }

    fn ti() -> (Regs, Memory) {
        let (mut r, m) = setup();
        r.msr = msr::SF | msr::IR | msr::DR;
        install(&mut r, 3, TI_EA >> ESID_SHIFT, VSID, 0);
        (r, m)
    }

    #[test]
    fn a_nonzero_vsid_hashes_its_80_bit_virtual_address_and_matches_the_full_avpn() {
        let (r, mut m) = ti();
        let ea = TI_EA | 0x5000;
        let (hash, avpn) = by_the_book(VSID, ea);
        let vp = virtual_page(&r, &m, ea, EaForm::Segmented).unwrap();
        assert_eq!(vp.vpn, ((VSID as u128) << 16) | ((ea >> 12) & 0xFFFF) as u128);
        assert_eq!(vp.segment.unwrap().origin, slb::Origin::Slb(3));
        let (_, _, g_avpn, g_hash) = table_geometry(&r, vp.vpn);
        assert_eq!((g_hash, g_avpn), (hash, avpn));
        assert!(avpn >> 41 != 0, "the VSID reaches the AVPN's high 16 bits");

        // An entry equal in the low 41 AVPN bits only does not match.
        let p = map_at(&mut m, group_of(hash), 0, avpn & 0x1FF_FFFF_FFFF, 0, 0x20_0000 | 0b010);
        assert_eq!(translate(&r, &mut m, ea, Access::Load), Translation::NoPte);
        m.write_u64(p, (avpn << 7) | PTE_V).unwrap();
        assert_eq!(translate(&r, &mut m, ea | 0x44, Access::Store), Translation::Real(0x20_0044));
        assert_eq!(m.read_u64(p + 8).unwrap() & (PTE_R | PTE_C), PTE_R | PTE_C, "R and C are recorded");

        // The secondary group, under the complemented hash and H = 1.
        m.write_u64(p, 0).unwrap();
        let s = map_at(&mut m, group_of(secondary(hash)), 6, avpn, PTE_H, 0x30_0000 | 0b010);
        assert_eq!(translate(&r, &mut m, ea, Access::Fetch), Translation::Real(0x30_0000));
        assert_eq!(m.read_u64(s + 8).unwrap() & (PTE_R | PTE_C), PTE_R);
        assert_eq!(walk(&r, &m, ea).entry.map(|e| (e.at, e.secondary, e.slot)), Some((s, true, 6)));
    }

    #[test]
    fn tags_active_addresses_are_their_own_virtual_addresses_and_consult_no_slb() {
        let (mut r, mut m) = setup();
        for ea in [0x0001_0001_2345_6000u64, 0x0000_0000_0900_0000] {
            map_primary(&r, &mut m, ea, 0x20_0000 | 0b010);
            assert_eq!(translate(&r, &mut m, ea, Access::Load), Translation::Real(0x20_0000), "{ea:#x}: no SLB entry needed");
            install(&mut r, 0, ea >> ESID_SHIFT, 0x99, 0);
            r.spr[spr::ASR as usize] = 0x30_0000;
            assert_eq!(translate(&r, &mut m, ea, Access::Load), Translation::Real(0x20_0000), "{ea:#x}: nor a segment table");
            r.slb.invalidate_all();
            r.slb.invalidate_entry(ea);
            r.spr[spr::ASR as usize] = 0;
        }
    }

    #[test]
    fn tags_inactive_misses_search_the_segment_table_the_asr_names() {
        // the system's own form: ASR[63] = 0, entries V and Kp (0x90), ESIDs 0..15 in groups 0..15
        let (mut r, mut m) = setup();
        r.msr = msr::IR | msr::DR; // 32-bit, tags inactive
        let stab = 0x30_0000u64;
        // ESID 3: primary group 3; the entry in slot 2, Kp = 1
        m.write_u64(stab + 3 * 128 + 32, (3 << ESID_SHIFT) | slb::STE_V | slb::STE_KP).unwrap();
        m.write_u64(stab + 3 * 128 + 40, 0x4_4444 << VSID_SHIFT).unwrap();
        let ea = 0x3000_5000u64;
        let (hash, avpn) = by_the_book(0x4_4444, ea);
        map_at(&mut m, group_of(hash), 0, avpn, 0, 0x20_0000 | 0b001);
        assert_eq!(translate(&r, &mut m, ea, Access::Load), Translation::SegmentMiss, "an ASR of zero names no table");
        r.spr[spr::ASR as usize] = stab;
        assert_eq!(translate(&r, &mut m, ea, Access::Store), Translation::Real(0x20_0000), "privileged: Ks = 0");
        r.msr |= msr::PR;
        assert_eq!(translate(&r, &mut m, ea, Access::Store), Translation::Protection, "problem state: Kp = 1, PP 001");
        let w = walk(&r, &m, ea);
        assert_eq!(w.segment.map(|s| (s.origin, s.entry.vsid())), Some((slb::Origin::Table(stab + 3 * 128 + 32), 0x4_4444)));
        assert_eq!(r.slb.valid_entries(), 0, "the table's entry is not written into the SLB");
        assert_eq!(translate(&r, &mut m, 0x4000_0000, Access::Fetch), Translation::SegmentMiss, "not in the table either");
        install(&mut r, 5, 3, 0x5_5555, 0);
        assert_eq!(translate(&r, &mut m, ea, Access::Load), Translation::NoPte, "the SLB answers first");
    }

    #[test]
    fn tags_inactive_translates_every_address_through_the_slb_and_32_bit_mode_truncates_first() {
        let (mut r, mut m) = setup();
        r.msr = msr::IR | msr::DR; // 32-bit, tags inactive
        install(&mut r, 1, 1, 0x7_0001, 0);
        let (hash, avpn) = by_the_book(0x7_0001, 0x1000_2000);
        map_at(&mut m, group_of(hash), 0, avpn, 0, 0x20_0000 | 0b010);
        assert_eq!(translate(&r, &mut m, 0x1000_2008, Access::Load), Translation::Real(0x20_0008));
        assert_eq!(translate(&r, &mut m, 0xFFFF_FFFF_1000_2008, Access::Load), Translation::Real(0x20_0008),
                   "EA[0:31] are taken as zero: ESID 1, not ESID 0xFFFF_FFFF_1");
        assert_eq!(translate(&r, &mut m, 0x2000_0000, Access::Fetch), Translation::SegmentMiss);
        r.msr |= msr::SF;
        assert_eq!(translate(&r, &mut m, 0xFFFF_FFFF_1000_2008, Access::Load), Translation::SegmentMiss,
                   "in 64-bit mode the whole EA names the segment");
        assert_eq!(form(&r, 0x0001_0000_0000_0000, Access::Load), EaForm::Segmented, "every address, with tags inactive");
    }

    #[test]
    fn a_large_page_segment_stops_rather_than_guessing_a_size() {
        let (mut r, mut m) = setup();
        r.msr = msr::SF | msr::DR;
        install(&mut r, 0, 0, 1, L);
        match translate(&r, &mut m, 0x1000, Access::Load) {
            Translation::Slb(why) => assert!(why.contains("L = 1"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(fault(0x1000, 0x1000, Access::Load, Translation::Slb("x")), Trap::Slb { .. }));
    }

    /// Figure 24, every key and PP, in both states, and every fetch refusal.
    #[test]
    fn tags_inactive_page_protection_is_figure_24() {
        // authority for PP 000..111 under Key 0 and Key 1; 0 none, 1 read-only, 2 read/write
        let figure = [[2, 2, 2, 1, 2, 2, 0, 0], [0, 1, 2, 1, 0, 1, 0, 0]];
        for pr in [false, true] {
            for (ks, kp) in [(false, false), (false, true), (true, false), (true, true)] {
                let mut r = Regs::new();
                r.msr = msr::SF | if pr { msr::PR } else { 0 };
                let seg = SEG_VALID | (ks as u8 * SEG_KS) | (kp as u8 * SEG_KP);
                let key = if pr { kp } else { ks };
                for pp in 0..8u8 {
                    let a = figure[key as usize][pp as usize];
                    let ok = |x: Access| access_denial(&r, pp, seg, x).is_none();
                    assert_eq!(ok(Access::Load), a != 0, "pr {pr} key {key} pp {pp:03b} load");
                    assert_eq!(ok(Access::Store), a == 2, "pr {pr} key {key} pp {pp:03b} store");
                    assert_eq!(ok(Access::Fetch), a != 0, "pr {pr} key {key} pp {pp:03b} fetch");
                    for refused in [0b0_1000, 0b1_0000] {
                        assert_eq!(access_denial(&r, pp | refused, seg, Access::Fetch), Some(Translation::NoExecute));
                    }
                    assert_eq!(access_denial(&r, pp, seg | SEG_N, Access::Fetch), Some(Translation::NoExecute),
                               "a no-execute segment");
                    assert_eq!(access_denial(&r, pp, seg | SEG_N, Access::Load).is_none(), a != 0,
                               "N refuses fetches only");
                }
            }
        }
        // US, which tags inactive mode does not have, plays no part.
        let mut r = Regs::new();
        r.msr = msr::SF | msr::US;
        assert_eq!(access_denial(&r, 0b000, SEG_VALID, Access::Store), None);
    }

    #[test]
    fn the_slb_keys_and_n_reach_translation_and_the_cache() {
        let (mut r, mut m) = ti();
        let mut tlb = Tlb::default();
        let (hash, avpn) = by_the_book(VSID, TI_EA);
        map_at(&mut m, group_of(hash), 0, avpn, 0, 0x20_0000 | 0b001); // PP 001
        r.slb.entries[3].rs |= KP | N;
        r.msr |= msr::PR;
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, TI_EA, Access::Load), Translation::Real(0x20_0000));
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, TI_EA, Access::Store), Translation::Protection,
                   "Kp = 1, PP 001: read only in problem state");
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, TI_EA, Access::Fetch), Translation::NoExecute);
        r.msr &= !msr::PR;
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, TI_EA, Access::Store), Translation::Real(0x20_0000),
                   "Ks = 0: read/write in privileged state");
        assert_eq!((tlb.hits, tlb.misses), (3, 1));
        r.slb.entries[3].rs |= KS;
        tlb.flush();
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, TI_EA, Access::Store), Translation::Protection);
    }

    #[test]
    fn the_cache_keeps_the_two_tags_modes_apart() {
        let (mut r, mut m) = setup();
        r.msr |= msr::IR;
        let mut tlb = Tlb::default();
        let ea = 0x0001_0001_2345_6000u64;
        map_primary(&r, &mut m, ea, 0x20_0000 | 0b010);
        install(&mut r, 0, ea >> ESID_SHIFT, VSID, 0);
        let (hash, avpn) = by_the_book(VSID, ea);
        map_at(&mut m, group_of(hash), 7, avpn, 0, 0x30_0000 | 0b010);
        for access in [Access::Fetch, Access::Load] {
            assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, access), Translation::Real(0x20_0000), "tags active: SLS");
        }
        assert_eq!(fetch_page(&r, &tlb, ea), Some((0x20_0000, true)));
        r.msr &= !msr::TAG;
        assert_eq!(tlb.cached(&r, ea), None, "the tags-active entry is not the tags-inactive answer");
        assert_eq!(fetch_page(&r, &tlb, ea), None);
        for access in [Access::Fetch, Access::Load] {
            assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, access), Translation::Real(0x30_0000), "tags inactive: SLB");
        }
        assert_eq!(fetch_page(&r, &tlb, ea), Some((0x30_0000, true)));
        r.msr |= msr::TAG;
        assert_eq!(tlb.cached(&r, ea), None, "and the other way: one direct-mapped slot, the later mode's");
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Real(0x20_0000));
        assert_ne!(XlateCtx::of(&r, 1), XlateCtx::of(&Regs { msr: r.msr & !msr::TAG, ..r.clone() }, 1),
                   "TA is part of a real address's context");
    }

    #[test]
    fn probe_and_walk_go_through_the_slb() {
        let (mut r, mut m) = ti();
        let (hash, avpn) = by_the_book(VSID, TI_EA);
        let p = map_at(&mut m, group_of(hash), 2, avpn, 0, 0x20_0000 | 0b011);
        assert_eq!(probe(&r, &m, TI_EA | 0x10, false), Some(0x20_0010));
        assert_eq!(m.read_u64(p + 8).unwrap() & (PTE_R | PTE_C), 0, "a probe writes nothing");
        let w = walk(&r, &m, TI_EA);
        assert_eq!((w.form, w.fetch_form, w.segment_fault), ("slb", "slb", None));
        assert_eq!(w.segment.map(|s| (s.origin, s.entry.vsid())), Some((slb::Origin::Slb(3), VSID)));
        assert_eq!((w.hash, w.avpn, w.entry.map(|e| e.at)), (hash, avpn, Some(p)));
        assert_eq!((w.load, w.store, w.fetch), (None, Some("page protection"), None));
        r.slb.invalidate_entry(TI_EA);
        assert_eq!(probe(&r, &m, TI_EA, false), None, "no SLB entry, no answer");
        let w = walk(&r, &m, TI_EA);
        assert_eq!((w.segment, w.segment_fault, w.entry), (None, Some("no SLB entry"), None));
        assert_eq!(w.load, Some("no SLB entry"));
    }

    #[test]
    fn an_entry_names_the_pages_the_current_mode_reaches_it_from() {
        let (mut r, mut m) = ti();
        let ea = TI_EA | 0x5000;
        let (hash, avpn) = by_the_book(VSID, ea);
        let pages = |r: &Regs, m: &Memory, pte0: u64, g: u64| EffectiveForms::of(r, m).pages(pte0, g);
        for (h, g) in [(0, hash), (PTE_H, secondary(hash))] {
            assert_eq!(pages(&r, &m, (avpn << 7) | h | PTE_V, g & 0x7FF), vec![ea]);
        }
        install(&mut r, 9, 0x77, VSID, 0);
        let other = (0x77 << 28) | (ea & 0xFFF_F000);
        assert_eq!(pages(&r, &m, (avpn << 7) | PTE_V, hash & 0x7FF), vec![ea, other]);
        let stab = 0x30_0000u64;
        m.write_u64(stab + 0x450, (0x88 << ESID_SHIFT) | slb::STE_V).unwrap();
        m.write_u64(stab + 0x458, VSID << VSID_SHIFT).unwrap();
        r.spr[spr::ASR as usize] = stab;
        assert_eq!(pages(&r, &m, (avpn << 7) | PTE_V, hash & 0x7FF), vec![ea, other, (0x88 << 28) | (ea & 0xFFF_F000)]);
        let small = 0x0000_0001_2345_6000u64; // a virtual page with VA[0:15] = 0
        let (_, _, s_avpn, s_hash) = table_geometry(&r, (small >> 12) as u128);
        assert_eq!(pages(&r, &m, (s_avpn << 7) | PTE_V, s_hash & 0x7FF), Vec::<u64>::new(),
                   "tags inactive: no segment holds its VSID, and no tags-active form is offered");
        r.msr |= msr::TAG;
        for tagged in [0x0001_0001_2345_6000u64, small] {
            let (_, _, avpn, hash) = table_geometry(&r, (tagged >> 12) as u128);
            assert_eq!(pages(&r, &m, (avpn << 7) | PTE_V, hash & 0x7FF), vec![tagged], "tags active: its own address");
        }
        assert_eq!(pages(&r, &m, (avpn << 7) | PTE_V, hash & 0x7FF), Vec::<u64>::new(), "tags active: no segment forms");
    }

    /// The search and the flush range agree on where the table lies, and no sum wraps, for any
    /// value of `SDR1` and the ASR.  By values: the CI's profile has no overflow checks.
    #[test]
    fn a_table_at_the_top_of_the_address_space_does_not_wrap() {
        for (sdr1, range) in [
            (0x0000_0000_0010_0000, (0x10_0000, 0x14_0000)),
            (0xFFFF_FFFF_FFFC_0000, (0x0FFF_FFFF_FFFC_0000, 0x1000_0000_0000_0000)),
            (0xFFFF_FFFF_FFFC_0001, (0x0FFF_FFFF_FFFC_0000, 0x1000_0000_0004_0000)),
            (u64::MAX, (0x0FFF_FFFF_FFFC_0000, 0x1001_FFFF_FFFC_0000)),
        ] {
            assert_eq!(page_table(sdr1), range, "{sdr1:#x}");
            let (mut r, mut m) = setup();
            r.spr[spr::SDR1 as usize] = sdr1;
            let mut tlb = Tlb::default();
            for n in 0..64u64 {
                let ea = 0x0001_0001_2000_0000 + n * 0x123_4000;
                let (a, b) = walk(&r, &m, ea).groups;
                for g in [a, b] {
                    assert!(range.0 <= g && g + 128 <= range.1, "{sdr1:#x}: group {g:#x} is outside the table");
                }
                assert_eq!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::NoPte);
            }
            tlb.note_foreign_write(&r, 0x1000, 8);
            assert_eq!(tlb.flush_foreign, 0);
            tlb.note_foreign_write(&r, range.1 - 8, 8);
            assert_eq!(tlb.flush_foreign, 1);
        }
        let (mut r, _m) = setup();
        r.spr[spr::ASR as usize] = u64::MAX;
        let mut tlb = Tlb::default();
        tlb.note_foreign_write(&r, 0x1000, 8);
        assert_eq!(tlb.flush_foreign, 0);
        tlb.note_foreign_write(&r, 0x0FFF_FFFF_FFFF_FFF8, 8);
        assert_eq!(tlb.flush_foreign, 1);
    }

    #[test]
    fn a_host_write_into_the_segment_table_flushes_the_tags_inactive_translations() {
        let (mut r, _m) = setup();
        let mut tlb = Tlb::default();
        r.spr[spr::ASR as usize] = 0x30_0000;
        let (ta, ti) = (tlb.ta_gen, tlb.ti_gen);
        tlb.note_foreign_write(&r, 0x30_0ff8, 8);
        assert_eq!((tlb.ta_gen, tlb.flush_foreign), (ta, 1), "the tags-active entries stay");
        assert_ne!(tlb.ti_gen, ti);
        tlb.note_foreign_write(&r, 0x30_1000, 8);
        assert_eq!(tlb.flush_foreign, 1, "past the table");
        r.spr[spr::ASR as usize] = 0;
        tlb.note_foreign_write(&r, 0x0, 8);
        assert_eq!(tlb.flush_foreign, 1, "an ASR of zero names no table");
    }

    #[test]
    fn a_restored_cache_entry_rebuilds_its_segment_keys_from_the_slb() {
        use solstice_formats::state::{Reader, Writer};
        let (mut r, mut m) = ti();
        r.slb.entries[3].rs |= KS;
        let mut tlb = Tlb::default();
        let (hash, avpn) = by_the_book(VSID, TI_EA);
        map_at(&mut m, group_of(hash), 0, avpn, 0, 0x20_0000 | 0b001);
        assert_eq!(translate_cached(&r, &mut m, &mut tlb, TI_EA, Access::Load), Translation::Real(0x20_0000));
        let mut w = Writer::new();
        w.put(&tlb);
        let bytes = w.into_bytes();
        let mut reader = Reader::new(&bytes, "TLB");
        let mut back: Tlb = reader.get().unwrap();
        reader.finish().unwrap();
        assert_eq!(back.entries[(TI_EA as usize >> 12) & (TLB_ENTRIES - 1)].seg, 0, "derived, not saved");
        assert_eq!(translate_cached(&r, &mut m, &mut back, TI_EA, Access::Store), Translation::Protection,
                   "Ks = 1 and PP 001 refuse the store on the restored entry's first hit");
        assert_eq!((back.hits, back.misses), (tlb.hits + 1, tlb.misses));
    }

    #[test]
    fn a_segment_flush_keeps_the_tags_active_entries_and_drops_the_tags_inactive_ones() {
        let (mut r, mut m) = setup();
        r.msr |= msr::IR;
        let mut tlb = Tlb::default();
        // a tags-active page and a tags-inactive one in different cache slots
        let (ea, ti_ea) = (0x0001_0001_2345_6000u64, TI_EA | 0x1000);
        map_primary(&r, &mut m, ea, 0x20_0000 | 0b010);
        install(&mut r, 0, ti_ea >> ESID_SHIFT, VSID, 0);
        let (hash, avpn) = by_the_book(VSID, ti_ea);
        map_at(&mut m, group_of(hash), 7, avpn, 0, 0x30_0000 | 0b010);
        let ta = r.clone();
        let ti = Regs { msr: r.msr & !msr::TAG, ..r.clone() };
        assert_eq!(translate_cached(&ta, &mut m, &mut tlb, ea, Access::Fetch), Translation::Real(0x20_0000));
        assert_eq!(translate_cached(&ti, &mut m, &mut tlb, ti_ea, Access::Fetch), Translation::Real(0x30_0000));
        let (ta_ctx, ti_ctx) = (XlateCtx::of(&ta, tlb.generation_for(&ta)), XlateCtx::of(&ti, tlb.generation_for(&ti)));
        let hits = tlb.hits;
        tlb.flush_for_segments(SegmentFlush::Slbia);
        assert_eq!(tlb.cached(&ta, ea), Some(0x20_0000), "tags active reads no segment state");
        assert_eq!(fetch_page(&ta, &tlb, ea), Some((0x20_0000, true)));
        assert_eq!(XlateCtx::of(&ta, tlb.generation_for(&ta)), ta_ctx, "a tags-active real address stays current");
        assert_eq!(tlb.cached(&ti, ti_ea), None);
        assert_eq!(fetch_page(&ti, &tlb, ti_ea), None);
        assert_ne!(XlateCtx::of(&ti, tlb.generation_for(&ti)), ti_ctx);
        assert_eq!(translate_cached(&ta, &mut m, &mut tlb, ea, Access::Load), Translation::Real(0x20_0000));
        assert_eq!(tlb.hits, hits + 1, "the tags-active lookup hit");
        assert_eq!((tlb.meter.slbia, tlb.flush_tlbie), (1, 0));

        assert_eq!(translate_cached(&ti, &mut m, &mut tlb, ti_ea, Access::Load), Translation::Real(0x30_0000));
        assert_eq!(tlb.meter.ti_misses, 2, "the tags-inactive lookup searched again");
        tlb.flush_for_tlbie();
        assert_eq!((tlb.cached(&ta, ea), tlb.cached(&ti, ti_ea)), (None, None), "a tlbie drops both modes");
        assert_eq!(tlb.live_entries(), 0);
    }

    #[test]
    fn a_rollover_in_a_segment_flush_drops_both_modes() {
        let (mut r, mut m) = setup();
        r.msr |= msr::IR;
        let mut tlb = Tlb::default();
        let ea = 0x0001_0001_2345_6000u64;
        map_primary(&r, &mut m, ea, 0x20_0000 | 0b010);
        assert!(matches!(translate_cached(&r, &mut m, &mut tlb, ea, Access::Load), Translation::Real(_)));
        tlb.gen = u32::MAX;
        tlb.ta_gen = u32::MAX;
        let i = (ea as usize >> 12) & (TLB_ENTRIES - 1);
        tlb.entries[i].gen = 1;
        tlb.flush_for_segments(SegmentFlush::Asr);
        assert_eq!(tlb.generation_for(&r), 1);
        assert_eq!(tlb.cached(&r, ea), None, "an entry from before the rollover cannot come back");
    }
}
