//! Unit tests of the processor, one per architectural rule they pin.

use crate::clock::ClockEventKind;
use crate::cpu::{Cpu, ATTN};
use crate::callout::{HotSite, BUDGET_ALWAYS};
use crate::mmu::{self, PTE_RPN_MASK, PTE_V};
use crate::regs::{msr, spr, vector, xer};
use crate::tags::loss;
use crate::trap::{Access, Exit, Interrupt, Trap};

/// The `settag` word.
const SETTAG: u32 = 0x7C01_03E6;

/// A processor with 64 KB of RAM, `words` placed at 0x1000 and the program counter
/// there, in tags active mode (which is the mode the guest runs in; `MSR[SF]` is left
/// clear because it changes arithmetic width, and the tests that care set it).
fn cpu_with(words: &[u32]) -> Cpu {
    let mut c = Cpu::new(0x10000);
    for (i, w) in words.iter().enumerate() {
        c.mem.write_u32(0x1000 + 4 * i as u64, *w).unwrap();
    }
    c.regs.pc = 0x1000;
    c.regs.msr = msr::TAG;
    c
}

/// `sel rD, rA, rB` on XER bit index `xbi`, register-register form.
fn sel_rr(xbi: u32, d: u32, a: u32, b: u32) -> u32 {
    (30 << 26) | (a << 21) | (d << 16) | (b << 11) | (xbi << 7) | 30
}

/// An X-form word of primary opcode 31.
fn x31(rt: u32, ra: u32, rb: u32, xo: u32, rc: u32) -> u32 {
    (31u32 << 26) | (rt << 21) | (ra << 16) | (rb << 11) | (xo << 1) | rc
}

/// A constructed PowerPC AS bccbr word (primary opcode 0, extended opcode 257).
fn bccbr(bo: u32, bi: u32, bh: u32) -> u32 {
    (bo << 21) | (bi << 16) | (bh << 11) | (257 << 1)
}

// ------------------------------------------------------------------ the basics

#[test]
fn addi_and_the_record_forms() {
    // addi r3,r0,-1 ; andi. r4,r3,0xff ; cmpdi cr1,r3,0
    let mut c = cpu_with(&[0x3860_FFFF, 0x7064_00FF, 0x2CA3_0000]);
    c.step().unwrap();
    assert_eq!(c.regs.gpr[3], u64::MAX);
    c.step().unwrap();
    assert_eq!(c.regs.gpr[4], 0xFF);
    assert_eq!(c.regs.crf(0), 4, "GT");
    assert_eq!(c.regs.xer & xer::FXCC, xer::GT);
    c.step().unwrap();
    assert_eq!(c.regs.crf(1), 8, "LT");
    assert_eq!(c.regs.xer & xer::FXCC, xer::LT);
    assert_eq!(c.steps, 3);
}

#[test]
fn attn_and_an_unknown_primary_opcode() {
    let mut c = cpu_with(&[ATTN]);
    assert!(matches!(c.step(), Err(Trap::Attn { pc: 0x1000 })));
    let mut c = cpu_with(&[0x0400_0000]);
    assert!(matches!(c.step(), Err(Trap::Illegal { .. })));
}

#[test]
fn bccbr_forms_its_target_from_ctr_and_r31() {
    // Vary the instruction address independently: the selected digit comes from r31.
    let word = bccbr(4, 6, 0); // branch when CR[6] is false
    let mut c = cpu_with(&[word]);
    c.regs.msr |= msr::SF;
    c.regs.ctr = 0xffff_ffff_1234_5678;
    c.regs.gpr[31] = 0xa500;
    c.regs.pc = 0x1c04;
    c.execute(0x1c00, crate::word::Word(word)).unwrap();
    assert_eq!(c.regs.pc, 0xffff_ffff_1234_56b8);

    c.regs.pc = 0x2d04;
    c.execute(0x2d00, crate::word::Word(bccbr(4, 6, 2))).unwrap();
    assert_eq!(c.regs.pc, 0xffff_ffff_1234_56b8);

    // BH=1 selects the other r31 nibble; BH=3 has the same low bit.
    for bh in [1, 3] {
        c.regs.pc = 0x3e04;
        c.execute(0x3e00, crate::word::Word(bccbr(4, 6, bh))).unwrap();
        assert_eq!(c.regs.pc, 0xffff_ffff_1234_5578);
    }

    // Setting the tested CR bit leaves the sequential PC alone.
    c.regs.pc = 0x1234;
    c.regs.set_cr_bit(6, true);
    c.execute(0x4f00, crate::word::Word(word)).unwrap();
    assert_eq!(c.regs.pc, 0x1234);
}

#[test]
fn bccbr_reads_the_selected_r31_nibble_on_every_execution() {
    const CTR: u64 = 0xffff_ffff_1234_5678;
    // The target replaces bits 9:6 with r31[15:12] for even BH, r31[11:8]
    // for odd BH. All other CTR bits survive, except the two alignment bits.
    const TARGET_BASE: u64 = 0xffff_ffff_1234_5438;

    for bh in 0..4 {
        let mut c = cpu_with(&[bccbr(4, 6, bh)]); // branch when CR[6] is false
        c.regs.msr |= msr::SF;
        c.regs.ctr = CTR;
        let (selected_shift, other_shift) = if bh & 1 == 0 { (12, 8) } else { (8, 12) };
        for digit in 0..16u64 {
            for other_digit in [0, 15u64] {
                for unrelated in [0, !0xff00u64] {
                    // Re-execute at the same PC with only r31 changed: dispatch
                    // must use its current value, including after earlier branches.
                    let r31 = (digit << selected_shift) | (other_digit << other_shift) | unrelated;
                    c.regs.gpr[31] = r31;
                    c.regs.pc = 0x1000;
                    c.step().unwrap();
                    assert_eq!(c.regs.pc, TARGET_BASE | (digit << 6), "BH={bh}, r31={r31:#018x}");
                    assert_eq!(c.regs.ctr, CTR);
                }
            }
        }
    }
}

#[test]
fn bccbr_ignores_the_ctr_decrement_selector() {
    let word = bccbr(0, 6, 0);
    let mut c = cpu_with(&[word]);
    c.regs.ctr = 0x1234_5678;
    c.regs.gpr[31] = 0xa500;
    c.step().unwrap();
    assert_eq!(c.regs.ctr, 0x1234_5678);
    assert_eq!(c.regs.pc, 0x1234_56b8);
}

#[test]
fn bccbr_truncates_the_target_in_32_bit_mode() {
    let mut c = cpu_with(&[bccbr(20, 6, 0)]); // BO=20 ignores CR
    c.regs.ctr = 0xffff_ffff_1234_5678;
    c.regs.gpr[31] = 0xa500;
    c.step().unwrap();
    assert_eq!(c.regs.pc, 0x1234_56b8);
}

#[test]
fn an_unknown_opcode_zero_instruction_is_unimplemented_not_illegal() {
    let mut c = cpu_with(&[0x0013_0200]);
    assert_eq!(
        c.step(),
        Err(Trap::Unimplemented {
            pc: 0x1000,
            word: 0x0013_0200,
            what: "primary opcode 0 instruction",
        })
    );
}

#[test]
fn an_all_zero_instruction_is_architecturally_illegal() {
    let mut c = cpu_with(&[0]);
    assert_eq!(c.step(), Err(Trap::Illegal { pc: 0x1000, word: 0 }));
}

#[test]
fn an_unmapped_access_leaves_the_program_counter_and_is_not_a_step() {
    let mut c = cpu_with(&[0xE863_0000]); // ld r3,0(r3)
    c.regs.gpr[3] = 0x7000_0000;
    match c.step() {
        Err(Trap::Unmapped { pc, real, .. }) => {
            assert_eq!(pc, 0x1000);
            assert_eq!(real, 0x7000_0000);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(c.regs.pc, 0x1000);
    assert_eq!(c.steps, 0);
}

#[test]
fn the_e_r_override_names_a_real_address() {
    let mut c = cpu_with(&[0xE863_0010]); // ld r3,0x10(r3)
    c.regs.gpr[3] = 0x8000_0000_0000_2000;
    c.mem.write_u64(0x2010, 0xDEAD).unwrap();
    c.step().unwrap();
    assert_eq!(c.regs.gpr[3], 0xDEAD);
}

#[test]
fn quadword_and_multiple_doubleword_forms() {
    // stq r4,0x100(r1) ; lq r6,0x100(r1) ; stmd r28,-32(r1) ; lmd r28,-32(r1)
    let mut c = cpu_with(&[0xF881_0102, 0xE0C1_0100, 0xFB81_FFE3, 0xEB81_FFE3]);
    c.regs.gpr[1] = 0x4000;
    c.regs.gpr[4] = 0x1111;
    c.regs.gpr[5] = 0x2222;
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!((c.regs.gpr[6], c.regs.gpr[7]), (0x1111, 0x2222));
    for (r, gpr) in c.regs.gpr.iter_mut().enumerate().skip(28) {
        *gpr = r as u64 * 0x100;
    }
    c.step().unwrap();
    assert_eq!(c.mem.read_u64(0x4000 - 32 + 24).unwrap(), 31 * 0x100);
    c.regs.gpr[30] = 0;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[30], 30 * 0x100);
}

/// `lsdi`: bytes fill the register from its high byte; a partial register is
/// left-justified.
#[test]
fn string_doubleword_partial_tail() {
    let mut c = cpu_with(&[0x7D04_2CEA]); // lsdi r8,r4,5
    c.regs.gpr[4] = 0x2000;
    c.mem.write(0x2000, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    c.step().unwrap();
    assert_eq!(c.regs.gpr[8], 0x0102_0304_0500_0000);
}

/// `stsdi` then `lsdi` across a page boundary: twenty bytes from r30 on, the register
/// number wrapping to r0, whose high four bytes are the tail.
#[test]
fn string_doubleword_crosses_a_page_and_wraps_the_registers() {
    let mut c = cpu_with(&[x31(30, 4, 20, 757, 0), x31(8, 5, 20, 629, 0)]); // stsdi r30,r4,20 ; lsdi r8,r5,20
    c.regs.gpr[4] = 0x2FFA;
    c.regs.gpr[5] = 0x2FFA;
    c.regs.gpr[30] = 0x0102_0304_0506_0708;
    c.regs.gpr[31] = 0x1112_1314_1516_1718;
    c.regs.gpr[0] = 0x2122_2324_2526_2728;
    c.step().unwrap();
    let mut got = [0u8; 21];
    c.mem.read(0x2FFA, &mut got).unwrap();
    assert_eq!(got, [1, 2, 3, 4, 5, 6, 7, 8, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x21, 0x22, 0x23, 0x24, 0]);
    c.step().unwrap();
    assert_eq!(c.regs.gpr[8..11], [0x0102_0304_0506_0708, 0x1112_1314_1516_1718, 0x2122_2324_0000_0000]);
}

/// `stswi` then `lswi` across a page boundary, with a partial last word.
#[test]
fn string_word_crosses_a_page() {
    let mut c = cpu_with(&[x31(6, 4, 7, 725, 0), x31(10, 5, 7, 597, 0)]); // stswi r6,r4,7 ; lswi r10,r5,7
    c.regs.gpr[4] = 0x2FFE;
    c.regs.gpr[5] = 0x2FFE;
    c.regs.gpr[6] = 0xFFFF_FFFF_0102_0304;
    c.regs.gpr[7] = 0xFFFF_FFFF_0506_0708;
    c.step().unwrap();
    let mut got = [0u8; 8];
    c.mem.read(0x2FFE, &mut got).unwrap();
    assert_eq!(got, [1, 2, 3, 4, 5, 6, 7, 0]);
    c.step().unwrap();
    assert_eq!(c.regs.gpr[10..12], [0x0102_0304, 0x0506_0700]);
}

/// A string store clears the tag of every quadword it touches, and only those.
#[test]
fn string_store_clears_the_tags_it_covers() {
    let mut c = cpu_with(&[x31(8, 4, 3, 757, 0)]); // stsdi r8,r4,3
    c.regs.gpr[4] = 0x210E;
    for q in [0x2100, 0x2110, 0x2120] {
        c.tags.set(q, true);
    }
    c.step().unwrap();
    assert_eq!([c.tags.get(0x2100), c.tags.get(0x2110), c.tags.get(0x2120)], [false, false, true]);
}

/// A string that reaches device space sends that page's bytes to the handler one at a
/// time, as a run of byte stores would.
#[test]
fn string_store_into_device_space_goes_byte_by_byte() {
    use std::{cell::RefCell, rc::Rc};
    let mut c = cpu_with(&[x31(8, 4, 6, 757, 0)]); // stsdi r8,r4,6
    c.regs.gpr[4] = 0x2FFD;
    c.regs.gpr[8] = 0x0102_0304_0506_0000;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    c.mmio.ranges.push((0x3000, 0x4000));
    c.mmio.handler = Some(Box::new(move |real, size, store, v, _, _| {
        log.borrow_mut().push((real, size, store, v));
        0
    }));
    c.step().unwrap();
    let mut ram = [0u8; 3];
    c.mem.read(0x2FFD, &mut ram).unwrap();
    assert_eq!(ram, [1, 2, 3]);
    assert_eq!(*seen.borrow(), [(0x3000, 1, true, 4), (0x3001, 1, true, 5), (0x3002, 1, true, 6)]);
}

// ------------------------------------------------------------ select and txer

#[test]
fn select_reads_the_compare_condition_code() {
    // cmpd cr1,r3,r4 ; selrr r5,r3,r4,LT  => min
    let mut c = cpu_with(&[0x7CA3_2000, 0x7865_221E]);
    c.regs.gpr[3] = 5;
    c.regs.gpr[4] = 9;
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.regs.gpr[5], 5);
}

/// A select's five-bit immediate is signed and extends to all 64 bits.
#[test]
fn select_immediate_is_signed_and_extends_to_64_bits() {
    const SELII: u32 = 0x7be5_0a18; // selii r5,IS=-1,IB=1,XBI=4 (LT)
    let mut c = cpu_with(&[SELII]);
    c.regs.xer |= xer::LT;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[5], u64::MAX);
    let mut c = cpu_with(&[SELII]);
    c.regs.xer &= !xer::LT;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[5], 1);
}

/// The model decision pinned: the selects, `txer` and `settag` execute in tags inactive
/// mode (the book makes them illegal there).
#[test]
fn select_txer_and_settag_execute_in_tags_inactive_mode() {
    let mut c = cpu_with(&[sel_rr(4, 5, 3, 4)]);
    c.regs.msr = msr::SF;
    c.regs.gpr[4] = 7;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[5], 7);
    let mut c = cpu_with(&[(31u32 << 26) | (1 << 21) | (1 << 7) | (36 << 1)]);
    c.regs.msr = msr::SF;
    c.regs.xer |= xer::OV;
    assert!(matches!(c.step(), Err(Trap::TrapInstruction { .. })));
    let mut c = cpu_with(&[SETTAG]);
    c.regs.msr = msr::SF;
    c.step().unwrap();
    assert!(c.regs.xer & xer::TAG != 0);
}

#[test]
fn txer_on_so_and_ov() {
    let txer = |to: u32, xbi: u32| (31u32 << 26) | (to << 21) | (xbi << 7) | (36 << 1);
    let mut c = cpu_with(&[txer(1, 1), txer(1, 0)]);
    c.regs.msr = msr::SF | msr::TAG;
    assert!(c.step().is_ok(), "OV clear: no trap");
    assert!(c.step().is_ok(), "SO clear: no trap");
    let mut c = cpu_with(&[txer(1, 1)]);
    c.regs.msr = msr::SF | msr::TAG;
    c.regs.xer |= xer::OV;
    assert!(matches!(c.step(), Err(Trap::TrapInstruction { .. })), "trap on overflow");
    assert_eq!((c.probes.tags.txer_exec[1], c.probes.tags.txer_trap[1]), (1, 1));
}

/// `txer` on the tag bit reads the real bit, and nothing else can answer for it.
#[test]
fn txer_on_the_tag_bit() {
    let w = (31u32 << 26) | (1 << 21) | (11 << 7) | (36 << 1); // txer TO=1, XBI 11
    let mut c = cpu_with(&[w]);
    assert!(c.step().is_ok(), "an untagged quadword's bit is clear: TO=1 does not trap");
    c.regs.pc = 0x1000;
    c.regs.xer |= xer::TAG;
    assert!(matches!(c.step(), Err(Trap::TrapInstruction { .. })), "TO=1 traps on a set bit");
    c.regs.pc = 0x1000;
    c.regs.xer &= !xer::TAG;
    assert!(c.step().is_ok(), "and not on a clear one");
}

/// An untagged quadword answers "untagged" to `sel`, to `txer` and to `lq` alike -- the
/// answer the whole store exists for.
#[test]
fn an_untagged_quadword_answers_untagged_everywhere() {
    let mut c = cpu_with(&[sel_rr(11, 8, 3, 9)]);
    c.regs.gpr[3] = 0xAAA;
    c.regs.gpr[9] = 0xBBB;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[8], 0xBBB, "sel takes the second operand");
    let w0 = (31u32 << 26) | (11 << 7) | (36 << 1); // txer TO=0 XBI 11
    let mut c = cpu_with(&[w0]);
    assert!(matches!(c.step(), Err(Trap::TrapInstruction { .. })), "txer TO=0 traps on a clear bit");
    let mut c = cpu_with(&[0xE0C1_0100u32 | 0b1000]); // lq r6,0x100(r1),PT=8
    c.regs.gpr[1] = 0x4000;
    c.regs.xer |= xer::PT_DECODE | xer::PT_EXACT | xer::TAG;
    c.mem.write_u64(0x4100, 0x0012_3456_789A_BCDE).unwrap();
    c.step().unwrap();
    assert!(c.regs.xer & (xer::PT_DECODE | xer::PT_EXACT | xer::TAG) == 0, "every pointer bit clears");
    let mut c = cpu_with(&[sel_rr(11, 8, 3, 9)]);
    c.regs.xer |= xer::TAG;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[8], 0, "a set bit takes the first operand (r3 = 0 here)");
    assert_eq!(c.probes.tags.sel_sites.len(), 1, "the site census does not depend on the answer");
}

// ------------------------------------------------------------ the tag-select ledger

#[test]
fn the_select_ledger_counts_each_site() {
    let mut c = cpu_with(&[sel_rr(11, 5, 3, 4), sel_rr(11, 6, 3, 4), sel_rr(4, 7, 3, 4)]);
    c.regs.xer |= xer::TAG;
    c.regs.gpr[3] = 0xAAA;
    c.regs.gpr[4] = 0xBBB;
    for _ in 0..3 {
        c.step().unwrap();
    }
    assert_eq!(c.probes.tags.sel_sites.len(), 2, "one entry per site, only for the tag bit");
    let s = c.probes.tags.sel_sites[&0x1000];
    assert_eq!((s.count, s.first_step, s.last_step, s.in_window), (1, 1, 1, 1));
    let s = c.probes.tags.sel_sites[&0x1004];
    assert_eq!((s.count, s.first_step, s.last_step, s.in_window), (1, 2, 2, 1));
    assert!(!c.probes.tags.sel_sites.contains_key(&0x1008));
    assert_eq!(c.regs.gpr[5], 0xAAA);
    assert_eq!(c.regs.gpr[6], 0xAAA);
}

#[test]
fn the_select_ledger_windows_by_step_and_spans_repeats() {
    let mut c = cpu_with(&[sel_rr(11, 5, 3, 4), 0x4BFF_FFFC]); // sel ; b -4
    c.probes.tags.sel_window = (4, 100);
    for _ in 0..6 {
        c.step().unwrap();
    }
    let s = c.probes.tags.sel_sites[&0x1000];
    assert_eq!((s.count, s.in_window), (3, 1), "three executions, one at or after step 4");
    assert_eq!((s.first_step, s.last_step), (1, 5));
    assert_eq!(c.probes.tags.sel_sites.len(), 1);
}

// ------------------------------------------------------------------ the tag store

/// An unaligned `stq` takes the alignment handler and stores nothing.
#[test]
fn stq_unaligned_traps_and_does_not_store() {
    let mut c = cpu_with(&[(62u32 << 26) | (4 << 21) | (1 << 16) | 0x8 | 2]); // stq r4,0x8(r1)
    c.regs.msr = msr::SF | msr::TAG;
    c.regs.gpr[1] = 0x2000;
    c.regs.gpr[4] = 0xAAAA_AAAA_AAAA_AAAA;
    c.regs.gpr[5] = 0xBBBB_BBBB_BBBB_BBBB;
    c.mem.write_u64(0x2008, 0x1234).unwrap();
    match c.step() {
        Err(Trap::Alignment { ea, .. }) => assert_eq!(ea, 0x2008),
        other => panic!("{other:?}"),
    }
    assert_eq!(c.mem.read_u64(0x2008).unwrap(), 0x1234);
}

/// The only invalid form of `lq` is an odd `RT`; `lq rN,d(rN)` is valid.
#[test]
fn lq_forms() {
    let mut c = cpu_with(&[(56u32 << 26) | (4 << 21) | (4 << 16)]); // lq r4,0(r4)
    c.regs.msr = msr::SF | msr::TAG;
    c.regs.gpr[4] = 0x3000;
    c.mem.write_u64(0x3000, 0x1111).unwrap();
    c.mem.write_u64(0x3008, 0x2222).unwrap();
    c.step().unwrap();
    assert_eq!((c.regs.gpr[4], c.regs.gpr[5]), (0x1111, 0x2222));
    let mut c = cpu_with(&[(56u32 << 26) | (5 << 21) | (4 << 16)]);
    c.regs.msr = msr::SF | msr::TAG;
    assert!(matches!(c.step(), Err(Trap::Illegal { .. })), "odd RT");
    for word in [(56u32 << 26) | (4 << 21) | (1 << 16), (62u32 << 26) | (4 << 21) | (1 << 16) | 2] {
        let mut c = cpu_with(&[word]);
        c.regs.msr = msr::SF;
        c.regs.gpr[1] = 0x2000;
        assert!(matches!(c.step(), Err(Trap::Illegal { .. })), "tags inactive");
    }
    let mut c = cpu_with(&[0xE0C1_0100]); // lq r6,0x100(r1) in problem state
    c.regs.msr = msr::SF | msr::TAG | msr::PR;
    c.regs.gpr[1] = 0x4000;
    c.mem.write_u64(0x4100, 0x1234).unwrap();
    c.step().unwrap();
    assert_eq!(c.regs.gpr[6], 0x1234, "not privileged");
}

#[test]
fn stq_stores_the_tag_and_lq_loads_it() {
    // settag ; stq r4,0x100(r1) ; lq r6,0x100(r1)
    let mut c = cpu_with(&[SETTAG, 0xF881_0102, 0xE0C1_0100]);
    c.regs.gpr[1] = 0x4000;
    c.regs.gpr[4] = 0x1111;
    c.regs.gpr[5] = 0x2222;
    for _ in 0..3 {
        c.step().unwrap();
    }
    assert_eq!((c.regs.gpr[6], c.regs.gpr[7]), (0x1111, 0x2222));
    assert!(c.regs.xer & xer::TAG != 0);
    assert_eq!(c.tags.census().1, 1);
    c.regs.xer &= !xer::TAG;
    c.regs.pc = 0x1004;
    c.step().unwrap();
    assert_eq!(c.tags.census().1, 0, "an untagged stq leaves no tag");
    c.regs.xer |= xer::TAG;
    c.step().unwrap();
    assert!(c.regs.xer & xer::TAG == 0, "lq loads the bit, it does not OR it");
    assert_eq!((c.tags.settag_count, c.tags.stq_count, c.tags.stq_tagged_count), (1, 2, 1));
}

/// Any narrower store into the quadword, `dcbz`, and a host write all clear the tag.
#[test]
fn tags_are_cleared_by_other_stores() {
    // settag ; stq r4,0x100(r1) ; stb r0,0x107(r1)
    let mut c = cpu_with(&[SETTAG, 0xF881_0102, 0x9801_0107]);
    c.regs.gpr[1] = 0x4000;
    for _ in 0..3 {
        c.step().unwrap();
    }
    assert_eq!(c.tags.census().1, 0);
    // settag ; stq r4,0(r1) ; dcbz 0,r1
    let mut c = cpu_with(&[SETTAG, 0xF881_0002, 0x7C01_07EC]);
    c.regs.gpr[1] = 0x4000;
    for _ in 0..3 {
        c.step().unwrap();
    }
    assert_eq!(c.mem.read_u64(0x4000).unwrap(), 0);
    assert_eq!(c.tags.census().1, 0);
    let mut c = cpu_with(&[SETTAG, 0xF881_0002]);
    c.regs.gpr[1] = 0x4000;
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.tags.census().1, 1);
    assert_eq!(c.foreign_wrote(0x4008, 4), 1);
    assert_eq!(c.tags.census().1, 0);
}

/// `dcbz` zeroes exactly the declared line holding the address, whatever the line: the bytes
/// on either side keep their value.  A line `dcbz` cannot zero is refused and the line kept,
/// and the declared line survives a saved processor.
#[test]
fn dcbz_zeroes_the_declared_line() {
    use crate::cpu::{DCBZ_LINE, DCBZ_LINES};
    use solstice_formats::state::{Reader, Writer};
    const LINE_AT: u64 = 0x4000;
    const EA: u64 = LINE_AT + 0x58;
    // dcbz 0,r1
    let zeroed = |c: &mut Cpu| {
        for real in (LINE_AT - 0x100..LINE_AT + 0x200).step_by(8) {
            c.mem.write_u64(real, 0x5555_5555_5555_5555).unwrap();
        }
        c.mem.write_u32(0x1000, 0x7C00_0FEC).unwrap();
        c.regs.pc = 0x1000;
        c.regs.gpr[1] = EA;
        c.step().unwrap();
        let zero: Vec<u64> = (LINE_AT - 0x100..LINE_AT + 0x200).step_by(8).filter(|r| c.mem.read_u64(*r).unwrap() == 0).collect();
        (zero[0], zero.len() as u64 * 8)
    };
    let mut c = cpu_with(&[]);
    assert_eq!((c.dcbz_line, zeroed(&mut c)), (DCBZ_LINE, (LINE_AT + 0x40, 32)));
    for (line, at) in [(8, EA), (128, LINE_AT), (256, LINE_AT)] {
        c.set_dcbz_line(line).unwrap();
        assert_eq!(zeroed(&mut c), (at, line), "a line of {line} bytes");
    }
    c.set_dcbz_line(128).unwrap();
    for refused in [0, 4, 48, 96, DCBZ_LINES.end() * 2] {
        let e = c.set_dcbz_line(refused).unwrap_err();
        assert_eq!(e, format!("dcbz zeroes a cache line of a power of two from 8 to 4096 bytes, not {refused}"));
        assert_eq!(c.dcbz_line, 128, "{refused} refused, the line kept");
    }
    let mut w = Writer::new();
    c.save_state(&mut w);
    c.mem.save_state(&mut w);
    let bytes = w.into_bytes();
    let mut d = Cpu::new(0x10000);
    let mut r = Reader::new(&bytes, "dcbz test");
    d.load_state(&mut r).unwrap();
    d.mem.load_state(&mut r).unwrap();
    r.finish().unwrap();
    assert_eq!((d.dcbz_line, zeroed(&mut d)), (128, (LINE_AT, 128)));
}

/// `sel` on the tag bit takes its second operand once the quadword loses its tag, and the
/// untagged answer is ledgered.
#[test]
fn select_reads_the_real_tag_bit() {
    // settag ; stq r4,0x100(r1) ; lq r6,0x100(r1) ; sel r8,r3,r9 (XBI 11)
    let mut c = cpu_with(&[SETTAG, 0xF881_0102, 0xE0C1_0100, sel_rr(11, 8, 3, 9)]);
    c.regs.gpr[1] = 0x4000;
    c.regs.gpr[3] = 0xAAA;
    c.regs.gpr[9] = 0xBBB;
    for _ in 0..4 {
        c.step().unwrap();
    }
    assert_eq!(c.regs.gpr[8], 0xAAA);
    c.mem.write_u32(0x1000, 0x9801_0107).unwrap(); // stb r0,0x107(r1)
    c.regs.pc = 0x1000;
    c.step().unwrap();
    c.regs.pc = 0x1008;
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.regs.gpr[8], 0xBBB, "untagged: the second operand");
    assert_eq!(c.probes.tags.sel_sites[&0x100C].count, 2);
    assert_eq!(c.probes.tags.divergent, vec![(0x100C, c.steps)]);
}

#[test]
fn the_provenance_ledger_names_the_loss() {
    let mut c = cpu_with(&[SETTAG, 0xF881_0102, 0x9801_0107]);
    c.tags.set_provenance(true);
    c.regs.gpr[1] = 0x4000;
    c.step().unwrap();
    c.step().unwrap();
    assert!(c.tags.provenance(0x4100).0);
    assert!(c.tags.provenance(0x4100).1.is_none(), "a re-tagging stq is not a loss");
    c.step().unwrap();
    let (tagged, last, _) = c.tags.provenance(0x4100);
    assert!(!tagged);
    let (cause, _, site) = last.expect("the byte store is recorded");
    assert_eq!((cause, site), (loss::STORE, 0x1008));
    c.tags.set(0x4200, true);
    c.tags.foreign_source = loss::DMA;
    c.foreign_wrote(0x4200, 0x800);
    let (_, last, page) = c.tags.provenance(0x4200);
    assert_eq!(last.unwrap().0, loss::DMA);
    assert_eq!(page.unwrap().1, loss::DMA);
    let mut c = cpu_with(&[SETTAG, 0xF881_0102, 0xF881_0102]);
    c.tags.set_provenance(true);
    c.regs.gpr[1] = 0x4000;
    c.step().unwrap();
    c.step().unwrap();
    c.regs.xer &= !xer::TAG;
    c.step().unwrap();
    assert_eq!(c.tags.provenance(0x4100).1.unwrap().0, loss::STQ_UNTAGGED);
}

/// The loss counts are exact with the per-quadword ledger off, including the `stq`
/// correction.
#[test]
fn clearing_a_range_takes_every_quadword_it_touches_and_no_other() {
    let mut t = crate::tags::TagStore::default();
    t.resize(0x4000);
    let all = |t: &mut crate::tags::TagStore| (0..0x400).for_each(|q| t.set(q * 16, true));
    // inside one quadword; across two; across two words of the bitmap; a page; past the end
    for (real, len, first, last) in [
        (0x108, 8, 0x10, 0x10),
        (0x10C, 8, 0x10, 0x11),
        (0x3FC, 8, 0x3F, 0x40),
        (0x1000, 0x1000, 0x100, 0x1FF),
        (0x3FF8, 0x100, 0x3FF, 0x3FF),
    ] {
        all(&mut t);
        let before = t.loss_counts[loss::STORE as usize];
        t.clear_range(real, len, loss::STORE, 1, 0);
        for q in 0..0x400u64 {
            assert_eq!(t.get(q * 16), !(first..=last).contains(&q), "{real:#x}+{len:#x}: quadword {q:#x}");
        }
        assert_eq!(t.loss_counts[loss::STORE as usize] - before, last - first + 1);
        t.clear_range(real, len, loss::STORE, 2, 0);
        assert_eq!(t.loss_counts[loss::STORE as usize] - before, last - first + 1, "an untagged quadword loses nothing");
    }
    all(&mut t);
    t.clear_range(0x4000, 8, loss::STORE, 3, 0);
    t.clear_range(0x100, 0, loss::STORE, 3, 0);
    assert!((0..0x400).all(|q| t.get(q * 16)), "outside the store, or no bytes");
}

#[test]
fn the_loss_counts_do_not_need_the_ledger() {
    let tally = |c: &Cpu| (c.tags.loss_counts[loss::STORE as usize], c.tags.loss_counts[loss::STQ_UNTAGGED as usize]);
    for (prog, expect) in [([SETTAG, 0xF881_0102, 0x9801_0107], (1, 0)), ([SETTAG, 0xF881_0102, 0xF881_0102], (0, 1))] {
        let mut on = cpu_with(&prog);
        on.tags.set_provenance(true);
        on.regs.gpr[1] = 0x4000;
        let mut off = cpu_with(&prog);
        off.regs.gpr[1] = 0x4000;
        for c in [&mut on, &mut off] {
            c.step().unwrap();
            c.step().unwrap();
            if prog[2] == 0xF881_0102 {
                c.regs.xer &= !xer::TAG;
            }
            c.step().unwrap();
        }
        assert_eq!(tally(&on), tally(&off));
        assert_eq!(tally(&off), expect);
        assert_eq!(off.tags.provenance_len(), 0);
    }
}

/// `lq` sets `XER[41:43]` on every execution, `PT = 0` included.
#[test]
fn lq_pointer_type_bits() {
    let txer9 = (31u32 << 26) | (9 << 7) | (36 << 1); // TO=0: trap if XER[41] clear
    let txer10 = (31u32 << 26) | (10 << 7) | (36 << 1);
    let lq_pt = |pt: u32| 0xE0C1_0100u32 | pt; // lq r6,0x100(r1),PT
    // a TAGGED quadword; high byte 0x00 decodes to 1000
    let mut c = cpu_with(&[lq_pt(0b1000), txer9]);
    c.regs.gpr[1] = 0x4000;
    c.mem.write_u64(0x4100, 0x0012_3456_789A_BCDE).unwrap();
    c.tags.set(0x4100, true);
    c.step().unwrap();
    assert!(c.regs.xer & xer::PT_DECODE != 0);
    assert!(c.regs.xer & xer::PT_EXACT == 0);
    assert!(c.regs.xer & xer::TAG != 0);
    assert!(c.step().is_ok());
    // high byte 0xA8 = 0b1010 || 1000: exact, but decode(10) & 1000 = 0
    let mut c = cpu_with(&[lq_pt(0b1000), txer9]);
    c.regs.gpr[1] = 0x4000;
    c.mem.write_u64(0x4100, 0xA800_0000_0000_0000).unwrap();
    c.tags.set(0x4100, true);
    c.step().unwrap();
    assert!(c.regs.xer & xer::PT_EXACT != 0);
    assert!(c.regs.xer & xer::PT_DECODE == 0);
    assert!(matches!(c.step(), Err(Trap::TrapInstruction { .. })));
    // the real store: an untagged quadword fails every test
    let mut c = cpu_with(&[lq_pt(0b1000)]);
    c.regs.gpr[1] = 0x4000;
    c.regs.xer |= xer::PT_DECODE | xer::TAG;
    c.step().unwrap();
    assert!(c.regs.xer & (xer::PT_DECODE | xer::PT_EXACT | xer::TAG) == 0);
    // PT = 0 with a tagged 0xa0 high byte: XER[42] set, XER[41] clear, txer XBI 10 passes
    let mut c = cpu_with(&[lq_pt(0), txer10]);
    c.regs.msr = msr::SF | msr::TAG;
    c.regs.gpr[1] = 0x2000;
    c.mem.write_u64(0x2100, 0xa000_0000_0000_0006).unwrap();
    c.tags.set(0x2100, true);
    c.step().unwrap();
    assert!(c.regs.xer & xer::PT_EXACT != 0);
    assert!(c.regs.xer & xer::PT_DECODE == 0);
    assert!(c.regs.xer & xer::TAG != 0);
    assert!(c.step().is_ok());
    let mut c = cpu_with(&[lq_pt(0), txer10]);
    c.regs.msr = msr::SF | msr::TAG;
    c.regs.gpr[1] = 0x2000;
    c.mem.write_u64(0x2100, 0xb000_0000_0000_0006).unwrap();
    c.tags.set(0x2100, true);
    c.step().unwrap();
    assert!(c.regs.xer & xer::PT_EXACT == 0);
    assert!(matches!(c.step(), Err(Trap::TrapInstruction { .. })));
}

// ---------------------------------------------------------- the other AS instructions

/// `mcrxrt` copies `0 || XER[41:43]` and leaves the XER alone; tags inactive it is
/// illegal.
#[test]
fn mcrxrt() {
    let mut c = cpu_with(&[0x7c00_0440, 0x7d80_0440]); // mcrxrt cr0 ; mcrxrt cr3
    c.regs.xer = xer::SO | xer::PT_DECODE | xer::TAG;
    c.regs.cr = 0xFFFF_FFFF;
    c.step().unwrap();
    assert_eq!(c.regs.cr >> 28, 0b0101);
    assert_eq!(c.regs.cr & 0x0FFF_FFFF, 0x0FFF_FFFF);
    assert_eq!(c.regs.xer, xer::SO | xer::PT_DECODE | xer::TAG);
    c.regs.xer = xer::PT_EXACT;
    c.step().unwrap();
    assert_eq!((c.regs.cr >> 16) & 0xF, 0b0010);
    let mut c = cpu_with(&[0x7c00_0440]);
    c.regs.msr = 0;
    assert!(matches!(c.step(), Err(Trap::Illegal { .. })));
}

/// The architecture's packed-decimal add idiom: `addc` with the sixes bias sets the
/// decimal carries, `dsixes` turns the carry-less digits into sixes, `subf` removes
/// them; and `dtcs.` on both signs.
#[test]
fn decimal_assist() {
    let mut c = cpu_with(&[x31(5, 3, 4, 10, 0), x31(0, 6, 0, 61, 0), x31(7, 6, 5, 40, 0)]);
    c.regs.msr = msr::SF | msr::TAG;
    c.regs.gpr[3] = 0x6666_6666_6666_6666 + 0x45;
    c.regs.gpr[4] = 0x38;
    for _ in 0..3 {
        c.step().unwrap();
    }
    assert_eq!((c.regs.xer & xer::DC) >> 32, 1, "only digit 15 carried");
    assert!(c.regs.xer & xer::DS != 0);
    assert_eq!(c.regs.gpr[6], 0x6666_6666_6666_6660);
    assert_eq!(c.regs.gpr[7], 0x83, "BCD 45 + 38");
    let mut c = cpu_with(&[x31(3, 4, 0, 93, 1)]); // dtcs. r4,r3
    c.regs.msr = msr::SF | msr::TAG;
    c.regs.gpr[3] = 0x0000_0000_0012_345D;
    c.regs.xer |= xer::CA;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[4], 0x0000_0000_0012_3450);
    assert_eq!(c.regs.xer & xer::FXCC, xer::LT);
    assert_eq!(c.regs.crf(0) & 0xE, 0x8);
    assert_eq!(c.regs.xer & xer::CA, 0);
    let mut c = cpu_with(&[x31(3, 4, 0, 93, 1)]);
    c.regs.msr = msr::SF | msr::TAG;
    c.regs.gpr[3] = 0x123C;
    c.step().unwrap();
    assert_eq!(c.regs.xer & xer::FXCC, xer::GT);
    let mut c = cpu_with(&[x31(3, 4, 0, 93, 1)]);
    c.regs.msr = msr::SF;
    assert!(matches!(c.step(), Err(Trap::Illegal { .. })));
}

/// The offset carry of `addic`: out of bit 40 for a segmented address,
/// out of bit 16 otherwise; `txer TO=1 XBI 3` traps on it.
#[test]
fn offset_carry() {
    let addic = |t: u32, a: u32, si: u16| (12u32 << 26) | (t << 21) | (a << 16) | si as u32;
    let txer3 = (31u32 << 26) | (1 << 21) | (3 << 7) | (36 << 1);
    let run = |base: u64| {
        let mut c = cpu_with(&[addic(4, 3, 0x10), txer3]);
        c.regs.msr = msr::SF | msr::TAG;
        c.regs.gpr[3] = base;
        c.step().unwrap();
        (c.regs.xer & xer::OC != 0, c.step().is_err())
    };
    assert_eq!(run(0x07fa_16c9_46ff_fff8), (true, true), "leaves the 16 MB segment");
    assert_eq!(run(0x07fa_16c9_4600_0200), (false, false));
    assert_eq!(run(0x0000_0000_00ff_fff8), (false, false), "a 48-bit offset does not stop at 16 MB");
    assert_eq!(run(0x0000_ffff_ffff_fff8), (true, true), "carry out of bit 16");
}

/// `cmpla`: unsigned within one segment, incomparable across.
#[test]
fn compare_logical_addresses() {
    let cmpla = |bf: u32, a: u32, b: u32| (31u32 << 26) | (bf << 23) | (1 << 21) | (a << 16) | (b << 11) | (64 << 1);
    let run = |a: u64, b: u64| {
        let mut c = cpu_with(&[cmpla(2, 3, 4)]);
        c.regs.msr = msr::SF | msr::TAG;
        c.regs.xer |= xer::SO;
        c.regs.gpr[3] = a;
        c.regs.gpr[4] = b;
        c.step().unwrap();
        (c.regs.crf(2), (c.regs.xer & xer::FXCC) >> 24)
    };
    assert_eq!(run(0x07fa_16c9_4600_1000, 0x07fa_16c9_4600_2000), (0b1000, 0b1000));
    assert_eq!(run(0x07fa_16c9_46ff_0000, 0x07fa_16c9_4600_2000), (0b0100, 0b0100));
    assert_eq!(run(0x07fa_16c9_4600_1000, 0x07fa_16c9_4600_1000), (0b0010, 0b0010));
    assert_eq!(run(0x07fa_16c9_4600_1000, 0x07fa_16c9_4700_1000), (0b0001, 0b0001), "another segment");
    assert_eq!(run(0x0000_1234_5678_0000, 0x0000_9999_0000_0000), (0b1000, 0b1000), "48-bit space");
    assert_eq!(run(0x0000_1234_5678_0000, 0x0001_0000_0000_0000), (0b0001, 0b0001));
}

/// The tags-active `td` rules for `TO = 0b11110` and `0b11100`, and
/// the five-condition test for every other value and for tags inactive mode.
#[test]
fn trap_doubleword_in_tags_active_mode() {
    fn traps(to: u32, a: u64, b: u64, tags_active: bool) -> bool {
        let mut c = cpu_with(&[x31(to, 3, 4, 68, 0)]);
        c.regs.msr = msr::SF | if tags_active { msr::TAG } else { 0 };
        c.regs.gpr[3] = a;
        c.regs.gpr[4] = b;
        match c.step() {
            Err(Trap::TrapInstruction { .. }) => true,
            Ok(()) => false,
            other => panic!("{other:?}"),
        }
    }
    let base = 0xffff_ffff_c321_4ae0u64;
    assert!(!traps(0b11110, base + 0xf69, base, true), "same segment, a > b");
    assert!(!traps(0b11110, base, base, true));
    assert!(traps(0b11110, 0xffff_ffff_c400_0000, base, true), "the next 16 MB segment");
    assert!(traps(0b11110, base - 1, base, true));
    assert!(traps(0b11110, 0x10, 0xffff_ffff_0000_0000, true));
    assert!(traps(0b11110, base + 0xf69, base, false), "tags inactive: the stock rule");
    assert!(!traps(0b11100, base + 0x10, base, true));
    assert!(traps(0b11100, base - 0x10, base, true));
    assert!(traps(0b11100, 0x0001_0000_0000_0000, 0, true));
    assert!(!traps(0b11100, 0x0000_0000_0100_0000, 0x0000_0000_0200_0000, true));
    assert!(traps(0b11100, base + 0x10, base, false));
    assert!(traps(0b00100, base, base, true));
    assert!(!traps(0b00100, base + 1, base, true));
    assert!(traps(0b11111, base + 1, base, true));
}

// ------------------------------------------------------------------ system state

/// `MSR[US]` round-trips in tags active mode and reads as zero in tags inactive mode.
#[test]
fn msr_us_is_reserved_in_tags_inactive_mode() {
    let mut c = cpu_with(&[0x7d80_0164, 0x7c80_00a6]); // mtmsrd r12 ; mfmsr r4
    c.regs.gpr[12] = msr::TAG | msr::US | msr::FP;
    c.step().unwrap();
    assert_ne!(c.regs.msr & msr::US, 0);
    c.step().unwrap();
    assert_ne!(c.regs.gpr[4] & msr::US, 0);
    let mut c = cpu_with(&[0x7d80_0164, 0x7c80_00a6]);
    c.regs.gpr[12] = msr::US | msr::FP;
    c.step().unwrap();
    assert_eq!(c.regs.msr & msr::US, 0);
    c.step().unwrap();
    assert_eq!(c.regs.gpr[4] & msr::US, 0);
}

/// `scv` from problem state: privileged, translated, to the LEV slot of the real vector page
/// (its E=R form).
#[test]
fn scv_from_problem_state() {
    let scv = |lev: u32| (17u32 << 26) | (lev << 5) | 1;
    let mut c = cpu_with(&[scv(10)]);
    let m0 = msr::SF | msr::TAG | msr::PR | msr::EE | msr::FP | msr::ME;
    c.regs.msr = m0;
    c.step().unwrap();
    assert_eq!(c.regs.lr, 0x1004);
    assert_eq!(c.regs.ctr, m0);
    assert_eq!(c.regs.pc, 0x8000_0000_0000_3140);
    assert_eq!(c.regs.msr & msr::PR, 0);
    assert_eq!(c.regs.msr & msr::FP, 0);
    let kept = msr::IR | msr::DR | msr::SF | msr::TAG | msr::EE | msr::ME;
    assert_eq!(c.regs.msr & kept, kept);
}

#[test]
fn system_call_and_interrupt_entry() {
    let mut c = cpu_with(&[0x4400_0002]); // sc
    c.regs.msr = msr::SF | msr::EE | msr::TAG;
    match c.step() {
        Err(Trap::SystemCall { pc, lev }) => assert_eq!((pc, lev), (0x1000, 0)),
        other => panic!("{other:?}"),
    }
    let pc = c.regs.pc;
    c.deliver(Interrupt::SystemCall, pc + 4);
    assert_eq!(c.regs.pc, 0x8000_0000_0000_0C00, "the vector's E=R form");
    assert_eq!(c.regs.spr[spr::SRR0 as usize], 0x1004);
    assert_eq!(c.regs.spr[spr::SRR1 as usize] & msr::TAG, msr::TAG);
    assert_eq!(c.regs.msr, msr::SF | msr::TAG, "EE cleared, TAG kept");
    assert_eq!(c.steps, 1);
}

/// An interrupt enters at its vector's E=R form, so a handler that turns relocation on in place
/// -- V4R1's external vector does, then branches relative -- goes on fetching through the
/// override with no page table at all; at the bare offset the same fetch is translated and
/// finds nothing.
#[test]
fn a_handler_that_turns_relocation_on_in_place_keeps_fetching() {
    let mut c = Cpu::new(0x10000);
    let handler = [
        0x7ca0_00a6, // mfmsr r5
        0x60a5_0030, // ori r5,r5,0x30 (IR, DR)
        0x7ca0_0164, // mtmsrd r5
        0x4c00_012c, // isync
        0x4800_0100, // b .+0x100
    ];
    for (i, w) in handler.iter().enumerate() {
        c.mem.write_u32(vector::EXTERNAL + 4 * i as u64, *w).unwrap();
    }
    c.mem.write_u32(vector::EXTERNAL + 0x110, 0x6000_0000).unwrap(); // nop
    c.regs.msr = msr::SF | msr::TAG | msr::EE;
    c.deliver(Interrupt::External, 0x1000);
    assert_eq!(c.regs.pc, vector::entry(vector::EXTERNAL));
    for _ in 0..handler.len() {
        c.step().unwrap();
    }
    assert_eq!(c.regs.msr & (msr::IR | msr::DR), msr::IR | msr::DR);
    assert_eq!(c.regs.pc, vector::entry(vector::EXTERNAL + 0x110), "the branch keeps the E=R form");
    c.step().unwrap();
    // the bare offset, relocation on: the hashed page table, which maps nothing here
    c.regs.pc = vector::EXTERNAL + 0x110;
    assert!(c.step().is_err(), "a bare low address is translated");
}

/// The return-into-problem-state watch fires once, only inside the armed segment.
#[test]
fn rfi_watch() {
    let rfid = (19u32 << 26) | (18 << 1);
    let mut c = cpu_with(&[rfid, rfid]);
    c.probes.rfi.arm(0x3d_478a_804e);
    c.regs.msr = msr::SF | msr::ME;
    c.regs.spr[spr::SRR0 as usize] = 0x1004;
    c.regs.spr[spr::SRR1 as usize] = msr::SF | msr::ME;
    c.step().unwrap();
    assert_eq!(c.probes.rfi.hit, None);
    c.regs.spr[spr::SRR0 as usize] = 0x3d47_8a80_4e00_27b8;
    c.regs.spr[spr::SRR1 as usize] = msr::SF | msr::ME | msr::PR;
    c.step().unwrap();
    assert_eq!(c.probes.rfi.hit, Some((2, 0x3d47_8a80_4e00_27b8, msr::SF | msr::ME | msr::PR)));
    assert_eq!(c.probes.rfi.segment, None);
}

/// Every `sc` is recorded by its code in r3, and the r3 a return from interrupt carries back
/// to the instruction after it is recorded as that call's result.
#[test]
fn the_system_call_ledger_pairs_each_call_with_its_return() {
    let sc = 0x4400_0002u32;
    let rfid = (19u32 << 26) | (18 << 1);
    let mut c = cpu_with(&[sc, 0x6000_0000, rfid]);
    c.regs.msr = msr::SF | msr::TAG;
    c.regs.gpr[3] = 0x8004_0000_0000_0011;
    c.regs.gpr[4] = 7;
    c.regs.gpr[11] = 0x17;
    match c.step() {
        Err(Trap::SystemCall { pc: 0x1000, .. }) => {}
        other => panic!("{other:?}"),
    }
    let r = &c.probes.sc.by_code[&0x8004_0000_0000_0011];
    assert_eq!((r.count, r.first_step, r.first_args[0]), (1, 1, 7));
    assert_eq!(r.sites.get(&0x1000), Some(&1));
    assert_eq!(r.r11.get(&0x17), Some(&1));
    assert!(r.results.is_empty(), "no return yet");
    // the handler returns to the instruction after the `sc` with the result in r3
    c.regs.pc = 0x1008;
    c.regs.gpr[3] = 0;
    c.regs.spr[spr::SRR0 as usize] = 0x1004;
    c.regs.spr[spr::SRR1 as usize] = msr::SF | msr::TAG;
    c.step().unwrap();
    assert_eq!(c.regs.pc, 0x1004);
    assert_eq!(c.probes.sc.by_code[&0x8004_0000_0000_0011].results.get(&0), Some(&1));
    assert_eq!(c.probes.sc.total(), 1);
}

/// The SLB instructions through the interpreter: `slbmte` and the moves from are exact round
/// trips, `slbie` and `slbia` invalidate and flush the translation cache, an index beyond the
/// SLB is an invalid form, and every one of them is privileged.
#[test]
fn the_slb_instructions() {
    use crate::slb::{ESID_SHIFT, KP, N, SLB_ENTRIES, V, VSID_SHIFT};
    let rs = (0xF_EDCB_A987_6543u64 << VSID_SHIFT) | KP | N;
    let rb = (0x0_1234_5678u64 << ESID_SHIFT) | V | 9;
    let mut c = cpu_with(&[x31(3, 0, 4, 402, 0), x31(5, 0, 4, 851, 0), x31(6, 0, 4, 915, 0), x31(0, 0, 7, 434, 0)]);
    c.regs.msr = msr::SF | msr::TAG;
    (c.regs.gpr[3], c.regs.gpr[4], c.regs.gpr[7]) = (rs | 0x7F, rb, 0x0_1234_5678u64 << ESID_SHIFT);
    let f0 = c.tlb.flushes;
    c.step().unwrap();
    assert_eq!((c.tlb.flushes, c.tlb.meter.slbmte), (f0 + 1, 1), "slbmte flushes the translation cache");
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!((c.regs.gpr[5], c.regs.gpr[6]), (rs, rb & !0xFFF), "RT[57:63] and RT[37:63] read as zero");
    c.step().unwrap();
    assert!(!c.regs.slb.entries[9].valid(), "slbie with the entry's class (0)");
    assert_eq!((c.tlb.flushes, c.tlb.meter.slbie, c.tlb.flush_tlbie, c.probes.slb_invalidates), (f0 + 2, 1, 0, 1));

    // slbia keeps entry 0 and flushes
    let mut c = cpu_with(&[x31(0, 0, 0, 498, 0)]);
    for i in 0..4u64 {
        c.regs.slb.move_to_entry(i << VSID_SHIFT, (i << ESID_SHIFT) | V | i).unwrap();
    }
    let g = c.tlb.generation();
    c.step().unwrap();
    assert_eq!(c.regs.slb.valid_entries(), 1);
    assert!(c.regs.slb.entries[0].valid());
    assert_ne!(c.tlb.generation(), g);

    // an index the SLB does not have
    for xo in [402, 851, 915] {
        let mut c = cpu_with(&[x31(3, 0, 4, xo, 0)]);
        c.regs.gpr[4] = SLB_ENTRIES as u64;
        assert!(matches!(c.step(), Err(Trap::Illegal { .. })), "xo {xo}");
    }
    // slbfee. is not in the architecture
    let mut c = cpu_with(&[x31(3, 0, 4, 979, 1)]);
    assert!(matches!(c.step(), Err(Trap::Unimplemented { .. })));

    // every SLB and segment-register instruction is privileged
    for xo in [402, 851, 915, 434, 498, 210, 242, 595, 659] {
        let mut c = cpu_with(&[x31(3, 0, 4, xo, 0)]);
        c.regs.msr |= msr::PR;
        assert!(matches!(c.step(), Err(Trap::Privileged { .. })), "xo {xo}");
        assert_eq!((c.regs.slb.stats.slbmte, c.regs.slb.stats.slbia, c.regs.slb.stats.mtsr), (0, 0, 0));
    }
}

/// In 32-bit mode `slbmte`'s and `slbie`'s `RB` lose their high 32 bits; the bridge
/// instructions name entries 0 to 15 by `SR` or by `RB[32:35]`.
#[test]
fn the_slb_in_32_bit_mode_and_the_segment_register_bridge() {
    use crate::slb::{ESID_SHIFT, V};
    let mtsr = x31(3, 7, 0, 210, 0); // mtsr 7, r3
    let mtsrin = x31(3, 0, 4, 242, 0);
    let mfsr = x31(5, 7, 0, 595, 0);
    let mfsrin = x31(6, 0, 4, 659, 0);
    let mut c = cpu_with(&[mtsr, mtsrin, mfsr, mfsrin, x31(8, 0, 9, 402, 0), x31(0, 0, 10, 434, 0)]);
    c.regs.gpr[3] = (0b011 << 28) | 0x12_3456; // Kp N, VSID 0x12_3456
    c.regs.gpr[4] = 0xA000_0000; // RB[32:35] = 10
    c.regs.gpr[9] = 0xFFFF_FFFF_0000_0000 | (2 << ESID_SHIFT) | V | 2;
    c.regs.gpr[10] = 0xFFFF_FFFF_0000_0000 | (7 << ESID_SHIFT);
    for _ in 0..5 {
        c.step().unwrap();
    }
    assert_eq!(c.regs.slb.search(0x7000_0000).map(|s| (s.origin, s.entry.vsid())), Some((crate::slb::Origin::Slb(7), 0x12_3456)));
    assert_eq!(c.regs.slb.search(0xA000_0000).map(|s| s.origin), Some(crate::slb::Origin::Slb(10)));
    assert_eq!((c.regs.gpr[5], c.regs.gpr[6]), ((0b011 << 28) | 0x12_3456, (0b011 << 28) | 0x12_3456));
    assert_eq!(c.regs.slb.entries[2].esid(), 2, "RB[0:31] dropped in 32-bit mode");
    c.step().unwrap();
    assert!(!c.regs.slb.entries[7].valid(), "slbie's ESID from the low 32 bits");
    assert_eq!(c.regs.slb.stats.mtsr, 2);
}

/// A write that changes the ASR names another segment table and flushes the translation cache; a
/// write of the value it holds changes no translation and flushes nothing.
#[test]
fn a_write_to_the_asr_flushes_when_it_changes_the_table() {
    let mtasr = x31(3, 0x18, 0x08, 467, 0); // mtspr ASR (280), r3
    let mut c = cpu_with(&[mtasr, mtasr, mtasr]);
    c.regs.gpr[3] = 0x34c_d000;
    let f0 = c.tlb.flushes;
    c.step().unwrap();
    assert_eq!((c.regs.spr[spr::ASR as usize], c.tlb.flushes, c.tlb.meter.asr), (0x34c_d000, f0 + 1, 1));
    c.step().unwrap();
    assert_eq!(c.tlb.flushes, f0 + 1, "the same table: nothing to flush");
    c.regs.gpr[3] = 0;
    c.step().unwrap();
    assert_eq!((c.tlb.flushes, c.tlb.meter.asr, c.regs.slb.stats.asr_writes), (f0 + 2, 2, 3));
}

/// A translated access no SLB or segment-table entry maps is a segment fault, the instruction
/// not executed and an unfetchable one not a step; the machine delivers it as a storage interrupt.
#[test]
fn a_segment_miss_is_a_segment_fault() {
    let lwz = (32u32 << 26) | (3 << 21) | (4 << 16) | 0x10; // lwz r3, 0x10(r4)
    let mut c = cpu_with(&[lwz]);
    c.regs.msr = msr::SF | msr::DR;
    c.regs.gpr[4] = 0x3000_0000;
    assert_eq!(c.step(), Err(Trap::SegmentFault { pc: 0x1000, ea: 0x3000_0010, access: Access::Load }));
    assert_eq!((c.regs.pc, c.regs.gpr[3]), (0x1000, 0));

    let mut c = cpu_with(&[]);
    c.regs.msr = msr::IR; // 32-bit, tags inactive
    c.regs.pc = 0x1_0040;
    assert_eq!(c.step(), Err(Trap::SegmentFault { pc: 0x1_0040, ea: 0x1_0040, access: Access::Fetch }));
    assert_eq!((c.steps, c.regs.slb.stats.segment_faults), (0, 1), "an unfetchable instruction is not a step");
    c.deliver(Interrupt::InstructionStorage { srr1_status: crate::regs::srr1::ISI_SEGMENT }, 0x1_0040);
    assert_eq!((c.regs.pc, c.regs.spr[spr::SRR0 as usize], c.regs.spr[spr::SRR1 as usize]),
               (vector::entry(vector::ISI), 0x1_0040, msr::IR | crate::regs::srr1::ISI_SEGMENT));
    assert_eq!(c.regs.msr, msr::SF, "SF set, IR clear, TA left inactive");
}

/// The step from tags active to tags inactive by `rfid`: the same effective address names
/// another virtual page, and nothing the tags-active fetch cached -- the code page, the
/// translation cache's entry, the fetched frame's context -- answers the tags-inactive fetch.
#[test]
fn an_rfid_into_tags_inactive_mode_reuses_no_tags_active_translation() {
    use crate::slb::{ESID_SHIFT, V, VSID_SHIFT};
    let addi = |v: u32| (14u32 << 26) | (3 << 21) | v; // li r3, v
    let rfid = (19u32 << 26) | (18 << 1);
    let ea = 0x0001_0000_0000_2000u64; // SLS with tags active; ESID 0x1000_0000_0 with tags inactive
    let mut c = Cpu::new(0x40_0000);
    c.regs.spr[spr::SDR1 as usize] = 0x10_0000;
    c.mem.write_u32(0x20_0000, addi(1)).unwrap();
    c.mem.write_u32(0x30_0000, addi(2)).unwrap();
    c.mem.write_u32(0x1000, rfid).unwrap();
    let group = |hash: u64| 0x10_0000 + (hash & 0x7FF) * 128;
    // the SLS page
    let (hash, avpn) = ((ea >> 28) ^ ((ea >> 12) & 0xFFFF), (ea >> 12) >> 11);
    c.mem.write_u64(group(hash), avpn << 7 | PTE_V).unwrap();
    c.mem.write_u64(group(hash) + 8, 0x20_0000 | 0b010).unwrap();
    // the tags-inactive page, VSID 0x5_0505
    c.regs.slb.move_to_entry(0x5_0505 << VSID_SHIFT, (ea >> ESID_SHIFT << ESID_SHIFT) | V).unwrap();
    let (hash, avpn) = (0x5_0505 ^ ((ea >> 12) & 0xFFFF), (0x5_0505u64 << 5) | (((ea >> 12) & 0xFFFF) >> 11));
    c.mem.write_u64(group(hash) + 16, avpn << 7 | PTE_V).unwrap();
    c.mem.write_u64(group(hash) + 24, 0x30_0000 | 0b010).unwrap();

    c.regs.msr = msr::SF | msr::TAG | msr::IR | msr::DR;
    c.regs.pc = ea;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[3], 1, "tags active: the SLS page");
    let active = c.fetched;
    assert_eq!(c.tlb.cached(&c.regs, ea), Some(0x20_0000));

    c.regs.pc = vector::ER | 0x1000;
    c.regs.spr[spr::SRR0 as usize] = ea;
    c.regs.spr[spr::SRR1 as usize] = msr::SF | msr::IR | msr::DR;
    let g = c.tlb.generation();
    c.step().unwrap();
    assert_eq!((c.regs.msr & msr::TAG, c.regs.pc, c.tlb.generation()), (0, ea, g), "rfid itself flushes nothing");
    assert_eq!(active.get(c.xlate_ctx()), None, "the tags-active frame is stale in tags inactive mode");
    assert_eq!(c.tlb.cached(&c.regs, ea), None);
    c.step().unwrap();
    assert_eq!(c.regs.gpr[3], 2, "tags inactive: VSID || EA[36:63], another frame");
    assert_eq!(c.fetched.addr(), 0x30_0000);
}

/// The two tags modes' generations are saved: a restored processor still answers a tags-active
/// lookup from the cache after a segment flush and searches again for a tags-inactive one.
#[test]
fn the_tags_modes_generations_survive_the_state_file() {
    use crate::cpu::STATE_VERSION;
    use crate::mmu::SegmentFlush;
    use solstice_formats::state::{Reader, Writer};
    let mut c = Cpu::new(0x40_0000);
    c.regs.msr = msr::SF | msr::TAG | msr::DR;
    c.regs.spr[spr::SDR1 as usize] = 0x10_0000;
    let ea = 0x0001_0001_2345_6000u64;
    let hash = (ea >> 28) ^ ((ea >> 12) & 0xFFFF);
    c.mem.write_u64(0x10_0000 + (hash & 0x7FF) * 128, (((ea >> 12) >> 11) << 7) | PTE_V).unwrap();
    c.mem.write_u64(0x10_0000 + (hash & 0x7FF) * 128 + 8, 0x20_0000 | 0b010).unwrap();
    assert_eq!(c.translate(0, ea, Access::Load), Ok(0x20_0000));
    c.tlb.flush_for_segments(SegmentFlush::Slbia);
    let mut w = Writer::new();
    c.save_state(&mut w);
    let bytes = w.into_bytes();
    let mut back = Cpu::new(0x40_0000);
    let mut r = Reader::new(&bytes, "CPU_");
    back.load_state_at(&mut r, STATE_VERSION).unwrap();
    r.finish().unwrap();
    assert_eq!(back.tlb.mode_generations(), c.tlb.mode_generations());
    assert_ne!(back.tlb.mode_generations().0, back.tlb.mode_generations().1);
    assert_eq!(back.tlb.cached(&back.regs, ea), Some(0x20_0000));
}

/// The SLB is saved after the rest of the processor (state version 2), restored exactly, and a
/// version 1 state -- which has none -- reads with every entry invalid.  A restored machine
/// translates through the restored SLB and revives nothing an SLB instruction has since
/// removed.
#[test]
fn the_slb_is_saved_and_a_version_1_state_has_none() {
    use crate::cpu::STATE_VERSION;
    use crate::slb::{ESID_SHIFT, V, VSID_SHIFT};
    use solstice_formats::state::{Reader, Writer};
    let ea = 0x3000_4000u64;
    let page_table = |c: &mut Cpu| {
        let hash = 0x77 ^ 4;
        c.mem.write_u64(0x10_0000 + hash * 128, ((0x77u64 << 5) << 7) | PTE_V).unwrap();
        c.mem.write_u64(0x10_0000 + hash * 128 + 8, 0x20_0000 | 0b010).unwrap();
    };
    let mut c = Cpu::new(0x40_0000);
    c.regs.msr = msr::SF | msr::DR;
    c.regs.spr[spr::SDR1 as usize] = 0x10_0000;
    c.regs.slb.move_to_entry(0x77 << VSID_SHIFT, (3 << ESID_SHIFT) | V | 5).unwrap();
    page_table(&mut c);
    assert_eq!(c.translate(0, ea, Access::Load), Ok(0x20_0000));

    let mut w = Writer::new();
    c.save_state(&mut w);
    let v2 = w.into_bytes();
    let mut back = Cpu::new(0x40_0000);
    page_table(&mut back);
    let mut r = Reader::new(&v2, "CPU_");
    back.load_state_at(&mut r, STATE_VERSION).unwrap();
    r.finish().unwrap();
    assert_eq!(back.regs.slb, c.regs.slb);
    assert_eq!(back.translate(0, ea, Access::Load), Ok(0x20_0000), "a cache hit, through the restored SLB");
    back.regs.slb.invalidate_entry(3 << ESID_SHIFT);
    back.tlb.flush_for_tlbie();
    assert!(matches!(back.translate(0, ea, Access::Load), Err(Trap::SegmentFault { .. })));

    let mut w = Writer::new();
    w.put(&c.regs.slb);
    w.put(&c.tlb.meter);
    w.put(&c.tlb.mode_generations());
    let v1 = &v2[..v2.len() - w.into_bytes().len()];
    let mut old = Cpu::new(0x40_0000);
    old.regs.slb.move_to_entry(1 << VSID_SHIFT, V).unwrap();
    let mut r = Reader::new(v1, "CPU_");
    old.load_state_at(&mut r, 1).unwrap();
    r.finish().unwrap();
    assert_eq!(old.regs.slb.valid_entries(), 0);
    let mut r = Reader::new(v1, "CPU_");
    assert!(Cpu::new(0x40_0000).load_state_at(&mut r, STATE_VERSION).is_err(), "a version 1 state read as version 2 runs short");
}

/// `settag` is exact about its form.
#[test]
fn settag_form() {
    let mut c = cpu_with(&[SETTAG]);
    c.step().unwrap();
    assert!(c.regs.xer & xer::TAG != 0);
    let mut c = cpu_with(&[SETTAG | (1 << 21)]); // a non-zero reserved field
    assert!(matches!(c.step(), Err(Trap::Illegal { .. })));
}

// ---------------------------------------------------------------------- clocks

#[test]
fn the_decrementer_interrupt_and_its_edge() {
    let mut c = cpu_with(&[]);
    c.clock.dec_edge_triggered = true;
    c.regs.msr |= msr::EE;
    c.arm_dec(4);
    for _ in 0..4 {
        c.steps += 1;
        assert!(!c.async_delivery());
    }
    c.steps += 1;
    assert!(c.async_delivery(), "the edge raises one interrupt");
    assert_eq!(c.clock.stats.dec_delivered, 1);
    c.regs.msr |= msr::EE;
    for _ in 0..500 {
        c.steps += 1;
        assert!(!c.async_delivery(), "no second interrupt without a new edge");
    }
    c.arm_dec(0x8000_0000);
    assert!(c.async_delivery(), "a store that sets bit 0 is a new edge");
    assert_eq!(c.clock.stats.dec_delivered, 2);
    // the level-sensitive form re-delivers
    let mut l = cpu_with(&[]);
    l.regs.msr |= msr::EE;
    l.arm_dec(1);
    l.steps += 2;
    assert!(l.async_delivery());
    l.regs.msr |= msr::EE;
    l.steps += 1;
    assert!(l.async_delivery());
    assert_eq!(l.clock.stats.dec_delivered, 2);
    // masked: counted, not delivered
    let mut m = cpu_with(&[]);
    m.arm_dec(1);
    m.steps += 2;
    assert!(!m.async_delivery());
    assert_eq!(m.clock.stats.dec_masked, 1);
}

#[test]
fn the_clock_trace_records_timer_events() {
    // mtspr DEC,r3 ; mtspr SIT,r4 ; mfspr r5,SIT ; mtspr SIT,r0
    let mtspr = |n: u32, rs: u32| (31u32 << 26) | (rs << 21) | ((n & 0x1F) << 16) | ((n >> 5) << 11) | (467 << 1);
    let mfspr = |n: u32, rt: u32| (31u32 << 26) | (rt << 21) | ((n & 0x1F) << 16) | ((n >> 5) << 11) | (339 << 1);
    let mut c = cpu_with(&[mtspr(22, 3), mtspr(1021, 4), mfspr(1021, 5), mtspr(1021, 0)]);
    c.clock.trace.enabled = true;
    c.regs.gpr[3] = 100;
    c.regs.gpr[4] = 0x8000;
    c.step().unwrap();
    c.step().unwrap();
    c.steps += 10_000;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[5], 0, "the timer ran out");
    c.step().unwrap();
    let kinds: Vec<ClockEventKind> = c.clock.trace.events.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, vec![ClockEventKind::DecArmed, ClockEventKind::SitArmed, ClockEventKind::SitExpired, ClockEventKind::SitDisarmed]);
    assert_eq!(c.clock.trace.events[0].value, 100);
    assert_eq!((c.clock.spr_writes[22], c.clock.spr_writes[1021], c.clock.spr_reads[1021]), (1, 2, 1));
}

// --------------------------------------------------------- CTRL

/// Construct an SPR transfer independently of the model's register constants.
fn spr_transfer(n: u32, r: u32, xo: u32) -> u32 {
    x31(r, n & 31, n >> 5, xo, 0)
}

#[test]
fn ctrl_writes_and_reads_one_32_bit_register() {
    // mtctrl r3 ; mfctrl r4 ; mtctrl r5 ; mfctrl r6
    let words = [
        spr_transfer(152, 3, 467), spr_transfer(136, 4, 339),
        spr_transfer(152, 5, 467), spr_transfer(136, 6, 339),
    ];
    for mode in [0, msr::SF, msr::TAG, msr::SF | msr::TAG] {
        for value in [0, 1, 0x8000_0001, 0xffff_ffff, 0x1234_5678_9abc_def1] {
            let mut c = cpu_with(&words);
            c.regs.msr = mode;
            c.regs.gpr[3] = value;
            c.regs.gpr[4] = u64::MAX;
            c.regs.gpr[5] = 0xffff_ffff_0000_0000;
            c.regs.gpr[6] = u64::MAX;
            c.step().unwrap();
            c.step().unwrap();
            assert_eq!(c.regs.gpr[4], value & 0xffff_ffff);
            c.step().unwrap();
            c.step().unwrap();
            assert_eq!(c.regs.gpr[6], 0, "RUN can be cleared, not just set");
            assert_eq!((c.steps, c.regs.pc), (4, 0x1010));
        }
    }
}

#[test]
fn ctrl_problem_state_can_read_but_cannot_write() {
    let write = spr_transfer(152, 3, 467);
    let read = spr_transfer(136, 4, 339);
    for mode in [0, msr::SF, msr::TAG, msr::SF | msr::TAG] {
        let mut c = cpu_with(&[write, read, write, read]);
        c.regs.msr = mode;
        c.regs.gpr[3] = 0xa5a5_0001;
        c.step().unwrap();
        c.regs.msr |= msr::PR;
        c.step().unwrap();
        assert_eq!(c.regs.gpr[4], 0xa5a5_0001);
        c.regs.gpr[3] = 0;
        assert!(matches!(c.step(), Err(Trap::Privileged { pc: 0x1008, word }) if word == write));
        assert_eq!(c.regs.pc, 0x1008);
        c.regs.pc = 0x100c;
        c.step().unwrap();
        assert_eq!(c.regs.gpr[4], 0xa5a5_0001, "refused write leaves CTRL intact");
    }
}

#[test]
fn ctrl_undefined_transfer_directions_respect_privilege() {
    let undefined_read = spr_transfer(152, 4, 339);
    for mode in [0, msr::SF, msr::TAG, msr::SF | msr::TAG] {
        for pr in [0, msr::PR] {
            let mut c = cpu_with(&[
                spr_transfer(152, 3, 467), spr_transfer(136, 5, 467),
                undefined_read, spr_transfer(136, 6, 339),
            ]);
            c.regs.msr = mode;
            c.regs.gpr[3] = 1;
            c.regs.gpr[4] = 0x1234;
            c.regs.gpr[5] = 0;
            c.step().unwrap();
            c.regs.msr |= pr;
            c.step().unwrap();
            if pr == 0 {
                c.step().unwrap();
            } else {
                assert!(matches!(c.step(), Err(Trap::Privileged { pc: 0x1008, word }) if word == undefined_read));
                assert_eq!(c.regs.pc, 0x1008);
                c.regs.pc = 0x100c;
            }
            c.step().unwrap();
            assert_eq!(c.regs.gpr[4], 0x1234, "undefined read leaves its destination intact");
            assert_eq!(c.regs.gpr[6], 1, "undefined transfers leave CTRL intact");
        }
    }
}

#[test]
fn ctrl_reads_zero_extend_even_if_the_saved_cell_has_high_bits() {
    let mut c = cpu_with(&[spr_transfer(136, 4, 339)]);
    c.regs.spr[136] = 0x1234_5678_8000_0001;
    c.regs.gpr[4] = u64::MAX;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[4], 0x8000_0001);
}

#[test]
fn ctrl_readback_survives_a_saved_processor() {
    use solstice_formats::state::{Reader, Writer};
    let mut c = cpu_with(&[spr_transfer(152, 3, 467), spr_transfer(136, 4, 339)]);
    c.regs.gpr[3] = 0x8000_0001;
    c.step().unwrap();
    let mut w = Writer::new();
    c.save_state(&mut w);
    c.mem.save_state(&mut w);
    let bytes = w.into_bytes();
    let mut d = Cpu::new(0x10000);
    let mut r = Reader::new(&bytes, "CTRL test");
    d.load_state(&mut r).unwrap();
    d.mem.load_state(&mut r).unwrap();
    r.finish().unwrap();
    d.step().unwrap();
    assert_eq!(d.regs.gpr[4], 0x8000_0001);
}

// --------------------------------------------------------- reservations

#[test]
fn ldarx_stdcx_round_trip_stores_and_sets_eq() {
    // ldarx r3,0,r4 ; addi r3,r3,1 ; stdcx. r3,0,r4
    let mut c = cpu_with(&[0x7C60_20A8, 0x3863_0001, 0x7C60_21AD]);
    c.regs.gpr[4] = 0x2000;
    c.mem.write_u64(0x2000, 0xA3).unwrap();
    for _ in 0..3 {
        c.step().unwrap();
    }
    assert_eq!(c.mem.read_u64(0x2000).unwrap(), 0xA4);
    assert_eq!((c.regs.cr >> 28) & 2, 2);
    assert_eq!(c.regs.reservation, None);
}

#[test]
fn stdcx_without_a_reservation_or_at_another_address_fails() {
    let mut c = cpu_with(&[0x7C60_21AD]); // stdcx. r3,0,r4
    c.regs.gpr[3] = 0xDEAD;
    c.regs.gpr[4] = 0x2000;
    c.mem.write_u64(0x2000, 0xA3).unwrap();
    c.step().unwrap();
    assert_eq!(c.mem.read_u64(0x2000).unwrap(), 0xA3);
    assert_eq!((c.regs.cr >> 28) & 2, 0);
    let mut c = cpu_with(&[0x7C60_20A8, 0x7C60_29AD]); // ldarx r3,0,r4 ; stdcx. r3,0,r5
    c.regs.gpr[4] = 0x2000;
    c.regs.gpr[5] = 0x2008;
    c.mem.write_u64(0x2000, 0x11).unwrap();
    c.mem.write_u64(0x2008, 0x22).unwrap();
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.mem.read_u64(0x2008).unwrap(), 0x22);
    assert_eq!((c.regs.cr >> 28) & 2, 0);
}

/// The model decision pinned: the reservation is a value compare, so a written-and-
/// restored location still satisfies `stdcx.`, while a changed one fails it.
#[test]
fn stdcx_is_a_value_compare() {
    let mut c = cpu_with(&[0x7C60_20A8, 0x7C60_21AD]);
    c.regs.gpr[4] = 0x2000;
    c.mem.write_u64(0x2000, 0x11).unwrap();
    c.step().unwrap();
    c.mem.write_u64(0x2000, 0x99).unwrap();
    c.mem.write_u64(0x2000, 0x11).unwrap();
    c.step().unwrap();
    assert_eq!((c.regs.cr >> 28) & 2, 2);
    let mut c = cpu_with(&[0x7C60_20A8, 0x7C60_21AD]);
    c.regs.gpr[4] = 0x2000;
    c.mem.write_u64(0x2000, 0x11).unwrap();
    c.step().unwrap();
    c.mem.write_u64(0x2000, 0x99).unwrap();
    c.step().unwrap();
    assert_eq!((c.regs.cr >> 28) & 2, 0);
    assert_eq!(c.mem.read_u64(0x2000).unwrap(), 0x99);
}

// ------------------------------------------------------------------ translation

const HTAB: u64 = 0x4_0000; // 256 KB, HTABSIZE 0: 2048 groups

/// Install a page-table entry mapping effective page `ea` to `frame`; returns the
/// entry's address.
fn map_page(c: &mut Cpu, ea: u64, frame: u64) -> u64 {
    let avpn = (ea >> 12) >> 11;
    let hash = ((ea >> 28) & 0xF_FFFF_FFFF) ^ ((ea >> 12) & 0xFFFF);
    let group = HTAB + (hash & ((1u64 << 11) - 1)) * 128;
    for i in 0..8u64 {
        let p = group + i * 16;
        if c.mem.read_u64(p).unwrap() & PTE_V == 0 {
            c.mem.write_u64(p, (avpn << 7) | PTE_V).unwrap();
            c.mem.write_u64(p + 8, frame & PTE_RPN_MASK).unwrap();
            return p;
        }
    }
    panic!("no free entry");
}

/// A processor with data translation on and the page table at `HTAB`; fetches stay in
/// real mode.
fn translating_cpu(words: &[u32]) -> Cpu {
    let mut c = Cpu::new(0x10_0000);
    for (i, w) in words.iter().enumerate() {
        c.mem.write_u32(0x1000 + 4 * i as u64, *w).unwrap();
    }
    c.regs.pc = 0x1000;
    c.regs.spr[spr::SDR1 as usize] = HTAB;
    c.regs.msr = msr::SF | msr::TAG | msr::DR;
    c
}

/// A guest store into the page table does not invalidate; `tlbie` and a host write do.
#[test]
fn page_table_invalidation_rules() {
    const EA: u64 = 0x0001_0000_1000_0000;
    const FRAME: u64 = 0x9_0000;
    let mut c = translating_cpu(&[]);
    let pte = map_page(&mut c, EA, FRAME);
    assert_eq!(c.translate(0, EA, Access::Load), Ok(FRAME));
    let gen0 = c.tlb.generation();
    c.store(0, 0x8000_0000_0000_0000 | (pte + 8), 8, 0xA_0000).unwrap();
    assert_eq!(c.tlb.generation(), gen0, "a guest store into the table must not invalidate");
    assert_eq!(c.translate(0, EA, Access::Load), Ok(FRAME));
    c.regs.pc = 0x1000;
    c.mem.write_u32(0x1000, 0x7C00_0264).unwrap(); // tlbie
    c.step().unwrap();
    assert_ne!(c.tlb.generation(), gen0);
    assert_eq!(c.translate(0, EA, Access::Load), Ok(0xA_0000));
    let gen1 = c.tlb.generation();
    c.mem.write_u64(pte + 8, FRAME).unwrap();
    c.foreign_wrote(pte + 8, 8);
    assert_ne!(c.tlb.generation(), gen1);
    assert_eq!(c.translate(0, EA, Access::Load), Ok(FRAME));
}

/// A translated store to a read-only page faults before changing memory or the PTE's C bit.
#[test]
fn page_protection_rejects_a_store_on_the_incident_path() {
    const EA: u64 = 0x0001_0000_1000_0000;
    const FRAME: u64 = 0x9_0000;
    let mut c = translating_cpu(&[0xF864_0000]); // std r3,0(r4)
    let pte = map_page(&mut c, EA, FRAME);
    c.mem.write_u64(pte + 8, FRAME | 0b011).unwrap();
    c.mem.write_u64(FRAME, 0x1122_3344_5566_7788).unwrap();
    c.regs.gpr[3] = 0xAABB_CCDD_EEFF_0011;
    c.regs.gpr[4] = EA;
    assert_eq!(c.step(), Err(Trap::Protection { pc: 0x1000, ea: EA, access: Access::Store }),
               "a cold CPU store must fault before executing");
    assert_eq!(c.translate(0x1000, EA, Access::Load), Ok(FRAME));
    assert_eq!(c.step(),
               Err(Trap::Protection { pc: 0x1000, ea: EA, access: Access::Store }));
    assert_eq!(c.mem.read_u64(FRAME).unwrap(), 0x1122_3344_5566_7788);
    assert_eq!(c.mem.read_u64(pte + 8).unwrap() & mmu::PTE_C, 0);
}

/// A real processor fetch preserves the N/G cause through translation and the trap.
#[test]
fn no_execute_and_guarded_fetches_raise_their_own_trap() {
    const EA: u64 = 0x0001_0000_1000_0000;
    const FRAME: u64 = 0x9_0000;
    let mut c = translating_cpu(&[]);
    let pte = map_page(&mut c, EA, FRAME);
    c.regs.msr |= msr::IR;
    c.mem.write_u32(FRAME, 0x6000_0000).unwrap();

    for bit in [mmu::PTE_N, mmu::PTE_G] {
        c.mem.write_u64(pte + 8, FRAME | 0b010 | bit).unwrap();
        c.tlb.flush();
        assert_eq!(c.fetch(EA), Err(Trap::NoExecute { pc: EA, ea: EA }),
                   "a cold walk must retain the N/G fetch refusal");
        assert_eq!(c.translate(EA, EA, Access::Load), Ok(FRAME));
        assert_eq!(c.fetch(EA), Err(Trap::NoExecute { pc: EA, ea: EA }),
                   "a warm TLB must retain the N/G fetch refusal");
        assert_eq!(c.fetch(EA), Err(Trap::NoExecute { pc: EA, ea: EA }),
                   "the cached fetch decision must retain the N/G cause");
    }
}

/// Fetch permission changes with either privilege bit without a TLB flush.
#[test]
fn cached_cpu_fetch_rechecks_pr_and_us_in_both_directions() {
    const EA: u64 = 0x0001_0000_1000_0000;
    const FRAME: u64 = 0x9_0000;
    let mut c = translating_cpu(&[]);
    let pte = map_page(&mut c, EA, FRAME);
    c.regs.msr |= msr::IR;
    c.mem.write_u32(FRAME, 0x6000_0000).unwrap(); // ori r0,r0,0
    for (pp, privilege) in [(mmu::PTE_PP0, msr::PR), (0, msr::US)] {
        c.regs.msr &= !(msr::PR | msr::US);
        c.mem.write_u64(pte + 8, FRAME | pp).unwrap();
        c.tlb.flush();
        for denied in [false, false, true, true, false, false] {
            if denied { c.regs.msr |= privilege; } else { c.regs.msr &= !privilege; }
            c.regs.pc = EA;
            if denied {
                assert_eq!(c.step(), Err(Trap::Protection { pc: EA, ea: EA, access: Access::Fetch }));
                assert_eq!(c.regs.pc, EA, "refused fetch does not execute the instruction");
            } else {
                c.step().unwrap();
                assert_eq!(c.regs.pc, EA + 4);
            }
        }
    }
}

/// A cached permission follows the TLB, not the backing PTE before invalidation.
#[test]
fn cached_cpu_fetch_forgets_permissions_on_architectural_and_host_invalidation() {
    const EA: u64 = 0x0001_0000_1000_0000;
    const FRAME: u64 = 0x9_0000;
    let mut c = translating_cpu(&[0x7C00_0264]); // tlbie
    let pte = map_page(&mut c, EA, FRAME);
    c.regs.msr |= msr::IR;
    c.mem.write_u32(FRAME, 0x6000_0000).unwrap();
    for bit in [mmu::PTE_N, mmu::PTE_G] {
        c.mem.write_u64(pte + 8, FRAME | 0b010).unwrap();
        c.foreign_wrote(pte + 8, 8);
        assert_eq!(c.fetch(EA), Ok((0x6000_0000, FRAME)));
        assert_eq!(c.fetch(EA), Ok((0x6000_0000, FRAME)));
        c.store(0x1000, 0x8000_0000_0000_0000 | (pte + 8), 8, FRAME | 0b010 | bit).unwrap();
        assert_eq!(c.fetch(EA), Ok((0x6000_0000, FRAME)), "guest PTE writes require invalidation");
        c.regs.msr &= !msr::IR;
        c.regs.pc = 0x1000;
        c.step().unwrap();
        c.regs.msr |= msr::IR;
        assert_eq!(c.fetch(EA), Err(Trap::NoExecute { pc: EA, ea: EA }));
        c.mem.write_u64(pte + 8, FRAME | 0b010).unwrap();
        c.foreign_wrote(pte + 8, 8);
        assert_eq!(c.fetch(EA), Ok((0x6000_0000, FRAME)), "host writes invalidate the denied decision too");
    }
}

/// Fetches on one page answer from the page's translation until the translation changes: a
/// host write into the page table, a `tlbie`, or the MSR.
#[test]
fn a_code_page_answers_until_its_translation_changes() {
    const EA: u64 = 0x0001_0000_1000_0000;
    const FRAME_A: u64 = 0x9_0000;
    const FRAME_B: u64 = 0xA_0000;
    let mut c = translating_cpu(&[0x7C00_0264]); // tlbie
    let pte = map_page(&mut c, EA, FRAME_A);
    c.regs.msr |= msr::IR;
    c.mem.write_u32(FRAME_A + 0x10, 0x6000_0000).unwrap();
    c.mem.write_u32(FRAME_B + 0x10, 0x6000_0001).unwrap();
    assert_eq!(c.fetch(EA + 0x10), Ok((0x6000_0000, FRAME_A + 0x10)));
    assert_eq!(c.fetch(EA + 0x10), Ok((0x6000_0000, FRAME_A + 0x10)));

    // a guest store into the table changes nothing until it is invalidated
    c.store(0x1000, 0x8000_0000_0000_0000 | (pte + 8), 8, FRAME_B).unwrap();
    assert_eq!(c.fetch(EA + 0x10), Ok((0x6000_0000, FRAME_A + 0x10)));
    c.regs.msr &= !msr::IR;
    c.regs.pc = 0x1000;
    c.step().unwrap(); // tlbie
    c.regs.msr |= msr::IR;
    assert_eq!(c.fetch(EA + 0x10), Ok((0x6000_0001, FRAME_B + 0x10)), "a tlbie");

    c.mem.write_u64(pte + 8, FRAME_A).unwrap();
    c.foreign_wrote(pte + 8, 8);
    assert_eq!(c.fetch(EA + 0x10), Ok((0x6000_0000, FRAME_A + 0x10)), "a host write");

    // the MSR: privileged fetches only (PP 00 refuses PR = 1)
    c.mem.write_u64(pte + 8, FRAME_A | mmu::PTE_PP0).unwrap();
    c.foreign_wrote(pte + 8, 8);
    assert_eq!(c.fetch(EA + 0x10), Ok((0x6000_0000, FRAME_A + 0x10)));
    c.regs.msr |= msr::PR;
    assert_eq!(c.fetch(EA + 0x10), Err(Trap::Protection { pc: EA + 0x10, ea: EA + 0x10, access: Access::Fetch }));
    c.regs.msr &= !msr::PR;
    assert_eq!(c.fetch(EA + 0x10), Ok((0x6000_0000, FRAME_A + 0x10)));
}

/// A fetch answered from the code page counts as the translation cache's hit, as the cache's
/// own fetch path does: the counts are those of a fetch that searched the cache.
#[test]
fn code_page_fetches_count_as_cache_hits() {
    const EA: u64 = 0x0001_0000_1000_0000;
    const FRAME: u64 = 0x9_0000;
    let mut c = translating_cpu(&[]);
    map_page(&mut c, EA, FRAME);
    c.regs.msr |= msr::IR;
    let (hits, misses) = (c.tlb.hits, c.tlb.misses);
    for i in 0..8 {
        c.fetch(EA + 4 * i).unwrap();
    }
    assert_eq!((c.tlb.hits - hits, c.tlb.misses - misses), (7, 1));
}

/// The next page is translated on its own, from its own entry.
#[test]
fn a_fetch_on_the_next_page_translates_that_page() {
    const PAGE_A: u64 = 0x0001_0000_1000_0000;
    const PAGE_B: u64 = 0x0001_0000_1000_1000;
    const FRAME_A: u64 = 0x9_0000;
    const FRAME_B: u64 = 0x8_1000;
    let mut c = translating_cpu(&[]);
    map_page(&mut c, PAGE_A, FRAME_A);
    map_page(&mut c, PAGE_B, FRAME_B);
    c.regs.msr |= msr::IR;
    c.mem.write_u32(FRAME_A + 0xFFC, 0x6000_0000).unwrap();
    c.mem.write_u32(FRAME_A + 0x1000, 0x6000_0002).unwrap(); // the frame after A: not page B
    c.mem.write_u32(FRAME_B, 0x6000_0001).unwrap();
    assert_eq!(c.fetch(PAGE_A + 0xFFC), Ok((0x6000_0000, FRAME_A + 0xFFC)));
    assert_eq!(c.fetch(PAGE_B), Ok((0x6000_0001, FRAME_B)));
    assert_eq!(c.fetch(PAGE_A + 0xFFC), Ok((0x6000_0000, FRAME_A + 0xFFC)));
}

/// An access that spans two effective pages takes each byte from that page's frame.
#[test]
fn unaligned_access_across_a_page_boundary() {
    const PAGE_A: u64 = 0x0001_0000_1000_0000;
    const PAGE_B: u64 = 0x0001_0000_1000_1000;
    const FRAME_A: u64 = 0x9_0000;
    const FRAME_B: u64 = 0x8_1000;
    // ld r3,0(r4) ; std r5,0(r4)
    let mut c = translating_cpu(&[0xE864_0000, 0xF8A4_0000]);
    map_page(&mut c, PAGE_A, FRAME_A);
    map_page(&mut c, PAGE_B, FRAME_B);
    c.mem.write_u32(FRAME_A + 0xFFC, 0x1110_D61B).unwrap();
    c.mem.write_u32(FRAME_B, 0x1C07_C182).unwrap();
    c.mem.write_u32(FRAME_A + 0x1000, 0xE8BF_05C0).unwrap(); // the decoy after frame A
    c.regs.gpr[4] = PAGE_A + 0xFFC;
    c.step().unwrap();
    assert_eq!(c.regs.gpr[3], 0x1110_D61B_1C07_C182);
    c.regs.gpr[5] = 0x0102_0304_0506_0708;
    c.step().unwrap();
    assert_eq!(c.mem.read_u32(FRAME_A + 0xFFC).unwrap(), 0x0102_0304);
    assert_eq!(c.mem.read_u32(FRAME_B).unwrap(), 0x0506_0708);
    assert_eq!(c.mem.read_u32(FRAME_A + 0x1000).unwrap(), 0xE8BF_05C0);
}

/// The record-tag-set option marks the page's entry on a tagged `stq`.
#[test]
fn tagged_stq_can_record_tag_set_in_the_entry() {
    const EA: u64 = 0x0001_0000_1000_0000;
    let mut c = translating_cpu(&[SETTAG, 0xF881_0002]); // settag ; stq r4,0(r1)
    let pte = map_page(&mut c, EA, 0x9_0000);
    c.tags.record_tag_set = true;
    c.regs.gpr[1] = EA + 0x100;
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.tags.tag_set_recorded, 1);
    assert_ne!(c.mem.read_u64(pte + 8).unwrap() & mmu::PTE_TS, 0);
}

// ---------------------------------------------------------- the run loop

#[test]
fn run_free_of_callouts() {
    let mut c = cpu_with(&[0x3860_0001, 0x3880_0002, 0x38A0_0003]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    assert!(matches!(c.run(3), Exit::Done));
    assert_eq!(c.steps, 3);
    assert_eq!((c.regs.gpr[3], c.regs.gpr[5], c.regs.pc), (1, 3, 0x100C));
}

/// A hot address calls out before the instruction; resuming executes it exactly once.
#[test]
fn a_callout_does_not_double_count() {
    let mut c = cpu_with(&[0x3860_0001, 0x3880_0002, 0x38A0_0003]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    c.host.hot.insert(0x1004, HotSite { budget: BUDGET_ALWAYS, hits: 0 });
    match c.run(10) {
        Exit::Callout { ea, real } => assert_eq!((ea, real), (0x1004, 0x1004)),
        o => panic!("{o:?}"),
    }
    assert_eq!(c.steps, 2);
    assert_eq!(c.regs.gpr[4], 0, "not executed");
    match c.run(10) {
        Exit::Trapped(Trap::Illegal { pc, word: 0 }) => assert_eq!(pc, 0x100C, "ran off the end into zeros"),
        o => panic!("{o:?}"),
    }
    assert_eq!((c.regs.gpr[4], c.regs.gpr[5]), (2, 3));
    assert_eq!(c.steps, 4);
}

/// The instruction a callout was made for is pending until it executes: a stop taken before
/// it leaves it pending (it executes once, uncounted, at the next run), and moving the program
/// counter away leaves nothing pending.
#[test]
fn a_callouts_instruction_is_pending_until_it_executes() {
    let mut c = cpu_with(&[0x3860_0001, 0x3880_0002, 0x38A0_0003]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    assert_eq!(c.host.pending_callout(), None);
    c.host.arm(0x1004);
    assert!(matches!(c.run(10), Exit::Callout { ea: 0x1004, .. }));
    assert_eq!((c.steps, c.host.pending_callout()), (2, Some(0x1004)));
    c.host.stop_requested = true;
    assert!(matches!(c.run(10), Exit::Stopped));
    assert_eq!((c.steps, c.regs.pc, c.regs.gpr[4], c.host.pending_callout()), (2, 0x1004, 0, Some(0x1004)));
    assert!(matches!(c.run(1), Exit::Done));
    assert_eq!((c.steps, c.regs.gpr[4], c.regs.pc), (3, 2, 0x100C), "the pending instruction ran once, uncounted, then one more");
    assert_eq!(c.host.pending_callout(), None);
}

/// A pending callout's instruction abandoned by the host is neither executed nor kept
/// pending: the next run fetches at the PC afresh and calls out there again.
#[test]
fn an_abandoned_callout_instruction_calls_out_again() {
    let mut c = cpu_with(&[0x3860_0001, 0x3880_0002, 0x38A0_0003]);
    c.host.arm(0x1004);
    assert!(matches!(c.run(10), Exit::Callout { ea: 0x1004, .. }));
    assert!(c.host.abandon_pending());
    assert!(!c.host.abandon_pending(), "once");
    assert_eq!(c.host.pending_callout(), None);
    assert!(matches!(c.run(10), Exit::Callout { ea: 0x1004, .. }), "calls out again");
    assert_eq!(c.regs.gpr[4], 0);
}

/// Moving the program counter in the hook skips the instruction; the one at the new
/// address is a fresh step with its own callout.
#[test]
fn a_pc_write_in_the_hook_skips_and_rehooks() {
    let mut c = cpu_with(&[0x3860_0001, 0x3880_0002, 0x38A0_0003]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    c.host.arm(0x1004);
    c.host.arm(0x1008);
    assert!(matches!(c.run(10), Exit::Callout { ea: 0x1004, .. }));
    c.regs.pc = 0x1008;
    assert!(matches!(c.run(10), Exit::Callout { ea: 0x1008, .. }));
    assert_eq!(c.regs.gpr[4], 0);
    assert_eq!(c.steps, 3);
}

#[test]
fn the_deadline_stops_before_the_instruction_and_retries_each_step() {
    let mut c = cpu_with(&[0x3860_0001, 0x3880_0002, 0x38A0_0003]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    c.host.deadline = 2;
    assert!(matches!(c.run(10), Exit::Callout { ea: 0x1004, .. }));
    assert_eq!((c.steps, c.regs.gpr[3], c.regs.gpr[4]), (2, 1, 0));
    c.host.deadline = u64::MAX;
    assert!(matches!(c.run(1), Exit::Done));
    assert_eq!((c.regs.gpr[4], c.regs.gpr[5]), (2, 3), "the pending instruction is not charged to the budget");
}

#[test]
fn a_stop_request_returns_before_the_instruction_and_is_one_shot() {
    let mut c = cpu_with(&[0x3860_0001, 0x3880_0002]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    c.host.arm(0x1000);
    assert!(matches!(c.run(10), Exit::Callout { ea: 0x1000, .. }));
    c.host.stop_requested = true;
    assert!(matches!(c.run(10), Exit::Stopped));
    assert_eq!(c.regs.gpr[3], 0);
    assert!(matches!(c.run(1), Exit::Done));
    assert_eq!((c.regs.gpr[3], c.regs.gpr[4]), (1, 2));
}

#[test]
fn the_budget_is_in_steps() {
    let mut c = cpu_with(&[0x3860_0001, 0x3880_0002, 0x38A0_0003, 0x38C0_0004]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    assert!(matches!(c.run(2), Exit::Done));
    assert_eq!((c.steps, c.regs.gpr[4], c.regs.gpr[5]), (2, 2, 0));
}

/// The thread trace calls out for every instruction whose `r1` is in the segment, from
/// the given step on.
#[test]
fn the_thread_trace_follows_r1() {
    let seg: u64 = 0xe740_882d_d400_0000;
    let mut c = cpu_with(&[0x6000_0000, 0x6000_0000]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    c.regs.gpr[1] = seg | 0x00ff_eae0;
    c.host.trace_r1_seg = seg;
    assert!(matches!(c.run(4), Exit::Callout { ea: 0x1000, .. }));
    let mut c = cpu_with(&[0x6000_0000]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    c.regs.gpr[1] = 0x1234_5678_0000_0000;
    c.host.trace_r1_seg = seg;
    assert!(!matches!(c.run(1), Exit::Callout { .. }), "another segment");
    let mut c = cpu_with(&[0x6000_0000, 0x6000_0000]);
    c.host.delivers_ext = true;
    c.host.delivers_dec = true;
    c.regs.gpr[1] = seg | 0x1000;
    c.host.trace_r1_seg = seg;
    c.host.trace_r1_from = 1000;
    assert!(!matches!(c.run(1), Exit::Callout { .. }), "before the step gate");
    c.steps = 1000;
    assert!(matches!(c.run(1), Exit::Callout { .. }));
}

// ---------------------------------------------------- the effective-address watch

const EAW_PAGE: u64 = 0x0001_0000_1000_0000;
const EAW_FRAME_A: u64 = 0x9_0000;
const EAW_FRAME_B: u64 = 0x8_1000;

fn watched_cpu(words: &[u32]) -> (Cpu, u64) {
    let mut c = translating_cpu(words);
    let pte = map_page(&mut c, EAW_PAGE, EAW_FRAME_A);
    (c, pte)
}

#[test]
fn ea_watch_records_a_load_and_a_store() {
    let (mut c, _) = watched_cpu(&[0xE864_0000, 0xF8A4_0000]); // ld r3,0(r4) ; std r5,0(r4)
    c.mem.write_u64(EAW_FRAME_A + 0x78, 0x1122_3344_5566_7788).unwrap();
    c.probes.ea.add(EAW_PAGE + 0x78, 8, "field".into(), false);
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    c.regs.gpr[5] = 0xDEAD_BEEF;
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.probes.ea.log.len(), 2);
    assert_eq!(c.probes.ea.dropped, 0);
    let e = c.probes.ea.log[0];
    assert_eq!((e.step, e.pc, e.pc_real, e.kind, e.watch), (1, 0x1000, 0x1000, 0, 0));
    assert_eq!((e.ea, e.real, e.size), (EAW_PAGE + 0x78, EAW_FRAME_A + 0x78, 8));
    assert_eq!((e.old, e.new), (0x1122_3344_5566_7788, 0x1122_3344_5566_7788));
    let e = c.probes.ea.log[1];
    assert_eq!((e.step, e.pc, e.kind), (2, 0x1004, 1));
    assert_eq!((e.old, e.new), (0x1122_3344_5566_7788, 0xDEAD_BEEF));
    assert_eq!(c.probes.ea.labels[0], "field");
}

/// The same effective address read twice with the page moved between: the EA-keyed watch
/// sees both and its frame column moves, while a REAL-keyed watch on the first frame sees
/// one.  This is the reason the two keys both exist, as two kinds of range on one watch.
#[test]
fn ea_watch_follows_a_remapped_page_and_a_real_watch_does_not() {
    let (mut c, pte) = watched_cpu(&[0xE864_0000, 0xE864_0000]);
    c.mem.write_u64(EAW_FRAME_A + 0x78, 0xAAAA).unwrap();
    c.mem.write_u64(EAW_FRAME_B + 0x78, 0xBBBB).unwrap();
    c.probes.ea.add(EAW_PAGE + 0x78, 8, "moves".into(), false);
    c.probes.ea.add(EAW_FRAME_A + 0x78, 8, "frame A".into(), true);
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    c.step().unwrap();
    c.mem.write_u64(pte + 8, EAW_FRAME_B & PTE_RPN_MASK).unwrap();
    c.tlb.flush();
    c.step().unwrap();
    assert_eq!(c.regs.gpr[3], 0xBBBB);
    //  Each access is recorded against the FIRST range it overlaps, so the EA range (added
    //  first) claims both -- what matters is that the real-keyed range would have claimed
    //  only the first, which the mirror below shows with the ranges the other way round.
    assert_eq!(c.probes.ea.log.len(), 2);
    assert_eq!(c.probes.ea.log[0].real, EAW_FRAME_A + 0x78);
    assert_eq!(c.probes.ea.log[1].real, EAW_FRAME_B + 0x78);

    let (mut c, pte) = watched_cpu(&[0xE864_0000, 0xE864_0000]);
    c.mem.write_u64(EAW_FRAME_A + 0x78, 0xAAAA).unwrap();
    c.mem.write_u64(EAW_FRAME_B + 0x78, 0xBBBB).unwrap();
    c.probes.ea.add(EAW_FRAME_A + 0x78, 8, "frame A".into(), true);
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    c.step().unwrap();
    c.mem.write_u64(pte + 8, EAW_FRAME_B & PTE_RPN_MASK).unwrap();
    c.tlb.flush();
    c.step().unwrap();
    assert_eq!(c.probes.ea.log.len(), 1, "the datum moved out of the frame the watch names");
    assert_eq!(c.probes.ea.log[0].ea, EAW_PAGE + 0x78, "and the EA is reported either way");
}

#[test]
fn ea_watch_range_boundary_window_and_cap() {
    let (mut c, _) = watched_cpu(&[0xE864_0000; 4]);
    c.probes.ea.add(EAW_PAGE + 0x100, 8, "range".into(), false);
    for ea in [EAW_PAGE + 0xF8, EAW_PAGE + 0x108, EAW_PAGE + 0xFC, EAW_PAGE + 0x100] {
        c.regs.gpr[4] = ea;
        c.step().unwrap();
    }
    let hits: Vec<u64> = c.probes.ea.log.iter().map(|e| e.ea).collect();
    assert_eq!(hits, vec![EAW_PAGE + 0xFC, EAW_PAGE + 0x100]);

    let (mut c, _) = watched_cpu(&[0xE864_0000; 4]);
    c.probes.ea.add(EAW_PAGE + 0x78, 8, "window".into(), false);
    c.probes.ea.from = 2;
    c.probes.ea.to = 3;
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    for _ in 0..4 {
        c.step().unwrap();
    }
    assert_eq!(c.probes.ea.log.iter().map(|e| e.step).collect::<Vec<_>>(), vec![2, 3]);
    assert_eq!(c.probes.ea.dropped, 0);

    let (mut c, _) = watched_cpu(&[0xE864_0000; 4]);
    c.probes.ea.add(EAW_PAGE + 0x78, 8, "cap".into(), false);
    c.probes.ea.cap = 2;
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    for _ in 0..4 {
        c.step().unwrap();
    }
    assert_eq!((c.probes.ea.log.len(), c.probes.ea.dropped), (2, 2));
    c.probes.ea.clear();
    assert!(c.probes.ea.ranges.is_empty() && c.probes.ea.log.is_empty() && c.probes.ea.dropped == 0);
    assert!(c.probes.ea.on_real.is_empty(), "clear() must drop the keys with the ranges");
}

/// Past the cap, each dropped access is charged to the range it would have been recorded
/// against, so an owner of one range can say exactly what it lost.
#[test]
fn ea_watch_charges_each_drop_to_its_range() {
    let (mut c, _) = watched_cpu(&[0xE864_0000; 5]);
    c.probes.ea.add(EAW_PAGE + 0x78, 8, "a".into(), false);
    c.probes.ea.add(EAW_PAGE + 0x200, 8, "b".into(), false);
    c.probes.ea.cap = 1;
    for ea in [0x78, 0x200, 0x200, 0x78, 0x200] {
        c.regs.gpr[4] = EAW_PAGE + ea;
        c.step().unwrap();
    }
    assert_eq!(c.probes.ea.log.len(), 1);
    assert_eq!((c.probes.ea.dropped, c.probes.ea.dropped_by.clone()), (4, vec![1, 3]));
    c.probes.ea.clear();
    assert!(c.probes.ea.dropped_by.is_empty());
}

/// Each range's own filter: a load-only range over the same word as a store-only range takes
/// the loads, the store-only one the stores, and a window shuts a range outside it -- so one
/// owner's accesses do not fill the log another owner's range shares.
#[test]
fn ea_watch_ranges_filter_on_their_own() {
    let (mut c, _) = watched_cpu(&[0xE864_0000, 0xF8A4_0000, 0xE864_0000, 0xF8A4_0000]); // ld ; std ; ld ; std
    c.probes.ea.add_filtered(EAW_PAGE + 0x78, 8, "loads".into(), false, Some(0), 0, u64::MAX);
    c.probes.ea.add_filtered(EAW_PAGE + 0x78, 8, "stores, steps 3..".into(), false, Some(1), 3, u64::MAX);
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    for _ in 0..4 {
        c.step().unwrap();
    }
    let got: Vec<(u64, u8, u32)> = c.probes.ea.log.iter().map(|e| (e.step, e.kind, e.watch)).collect();
    assert_eq!(got, vec![(1, 0, 0), (3, 0, 0), (4, 1, 1)], "the store at step 2 is outside the store range's window");
}

/// The kind filter: with `kind = Some(1)` a load on the watched range is not recorded and
/// does not spend the cap; the store still is.
#[test]
fn ea_watch_records_one_kind_when_asked() {
    let (mut c, _) = watched_cpu(&[0xE864_0000, 0xF8A4_0000, 0xE864_0000]); // ld ; std ; ld
    c.probes.ea.add(EAW_PAGE + 0x78, 8, "writers".into(), false);
    c.probes.ea.kind = Some(1);
    c.probes.ea.cap = 1;
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    c.regs.gpr[5] = 7;
    for _ in 0..3 {
        c.step().unwrap();
    }
    assert_eq!(c.probes.ea.log.len(), 1);
    assert_eq!((c.probes.ea.log[0].kind, c.probes.ea.log[0].new), (1, 7));
    assert_eq!(c.probes.ea.dropped, 0, "the loads did not spend the cap");
}

#[test]
fn an_unwatched_access_is_silent_and_still_happens() {
    let (mut c, _) = watched_cpu(&[0xE864_0000, 0xF8A4_0000]);
    c.probes.ea.add(EAW_PAGE + 0x200, 8, "elsewhere".into(), false);
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    c.regs.gpr[5] = 1;
    c.step().unwrap();
    c.step().unwrap();
    assert!(c.probes.ea.log.is_empty() && c.probes.ea.dropped == 0);
    assert_eq!(c.mem.read_u64(EAW_FRAME_A + 0x78).unwrap(), 1);
}

// ------------------------------------------------------------- the debugger's ranges

fn debug_range(id: u32, lo: u64, len: u64, on_real: bool, kind: Option<u8>, stop: bool) -> crate::probes::DebugRange {
    use crate::probes::OnHit;
    crate::probes::DebugRange { id, lo, hi: lo + len, on_real, kind, icbi: true, on_hit: if stop { OnHit::Stop } else { OnHit::Record { host: true } } }
}

/// A stopping store range: the run returns right after the store, the next instruction not
/// executed, the event carrying the storing instruction, its frame, old and new.
#[test]
fn a_stopping_debug_range_returns_after_the_store() {
    // ld r3,0(r4) ; std r5,0(r4) ; addi r6,r6,1
    let (mut c, _) = watched_cpu(&[0xE864_0000, 0xF8A4_0000, 0x38C6_0001]);
    c.mem.write_u64(EAW_FRAME_A + 0x78, 0x1122_3344_5566_7788).unwrap();
    c.probes.ea.debug_add(debug_range(7, EAW_PAGE + 0x78, 8, false, Some(1), true));
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    c.regs.gpr[5] = 0xAA;
    assert!(matches!(c.run(10), Exit::Stopped), "the load did not stop it; the store did");
    assert_eq!((c.steps, c.regs.pc, c.regs.gpr[6]), (2, 0x1008, 0), "after the store, before the next");
    let (events, dropped) = c.probes.ea.debug_take();
    assert_eq!((events.len(), dropped), (1, 0));
    let e = events[0];
    assert_eq!((e.step, e.pc, e.pc_real, e.kind, e.ea, e.real, e.size, e.watch), (2, 0x1004, 0x1004, 1, EAW_PAGE + 0x78, EAW_FRAME_A + 0x78, 8, 7));
    assert_eq!((e.old, e.new), (0x1122_3344_5566_7788, 0xAA));
    assert!(c.probes.ea.log.is_empty(), "the observers' log does not see the debugger's range");
    assert!(matches!(c.run(1), Exit::Done));
    assert_eq!(c.regs.gpr[6], 1);
}

/// A real-keyed load range stops after a load, an access range after either; a range elsewhere
/// is silent; a retired range is gone; the observers' `clear` keeps the debugger's.
#[test]
fn debug_ranges_filter_by_kind_and_key() {
    let (mut c, _) = watched_cpu(&[0xE864_0000, 0xF8A4_0000, 0xE864_0000]);
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    c.probes.ea.debug_add(debug_range(1, EAW_FRAME_A + 0x78, 4, true, Some(0), true));
    c.probes.ea.debug_add(debug_range(2, EAW_PAGE + 0x100, 8, false, None, true));
    c.probes.ea.add(EAW_PAGE + 0x800, 8, "observer".into(), false);
    c.probes.ea.clear();
    assert!(c.probes.ea.is_armed(), "clear() is the observers'; the debugger's ranges stay");
    assert!(matches!(c.run(10), Exit::Stopped));
    assert_eq!(c.steps, 1);
    assert_eq!(c.probes.ea.debug_take().0.iter().map(|e| (e.watch, e.kind)).collect::<Vec<_>>(), vec![(1, 0)]);
    assert!(matches!(c.run(1), Exit::Done), "a store on a load range does not stop");
    assert!(c.probes.ea.debug_take().0.is_empty());
    assert!(c.probes.ea.debug_remove(1));
    assert!(!c.probes.ea.debug_remove(1));
    assert!(matches!(c.run(1), Exit::Done), "the retired range is silent");
    c.probes.ea.debug_remove(2);
    assert!(!c.probes.ea.is_armed());
}

/// A recording range (no stop) logs without stopping; an `icbi` and a host write landing in a
/// real range are recorded as their own kinds.
#[test]
fn a_recording_debug_range_sees_icbi_and_host_writes() {
    // std r5,0(r4) ; icbi 0,r4
    let (mut c, _) = watched_cpu(&[0xF8A4_0000, 0x7C00_27AC]);
    c.regs.gpr[4] = EAW_PAGE + 0x78;
    c.probes.ea.debug_add(debug_range(3, EAW_FRAME_A, 0x1000, true, None, false));
    assert!(matches!(c.run(2), Exit::Done));
    solstice_processor::Processor::foreign_wrote(&mut c, EAW_FRAME_A + 0x10, 0x20, loss::DMA);
    let kinds: Vec<(u8, u64, u64)> = c.probes.ea.debug_take().0.iter().map(|e| (e.kind, e.pc, e.real)).collect();
    assert_eq!(kinds, vec![(1, 0x1000, EAW_FRAME_A + 0x78), (2, 0x1004, EAW_FRAME_A + 0x78), (3, 0, EAW_FRAME_A + 0x10)]);
}

/// A stopping range takes no host write: a host write is recorded only by a recording range
/// that asks for host writes, and stops nothing.
#[test]
fn a_stopping_debug_range_takes_no_host_write() {
    let (mut c, _) = watched_cpu(&[0x6000_0000]);
    c.probes.ea.debug_add(debug_range(4, EAW_FRAME_A, 0x1000, true, None, true));
    solstice_processor::Processor::foreign_wrote(&mut c, EAW_FRAME_A + 0x10, 0x20, loss::DMA);
    assert!(c.probes.ea.debug_take().0.is_empty() && !c.probes.ea.stop_due);
    c.probes.ea.debug_clear();
    let quiet = crate::probes::DebugRange { on_hit: crate::probes::OnHit::Record { host: false }, ..debug_range(5, EAW_FRAME_A, 0x1000, true, None, false) };
    c.probes.ea.debug_add(quiet);
    solstice_processor::Processor::foreign_wrote(&mut c, EAW_FRAME_A + 0x10, 0x20, loss::DMA);
    assert!(c.probes.ea.debug_take().0.is_empty());
}

/// The debugger's ranges are not in the state file, and the observers' are as before.
#[test]
fn debug_ranges_stay_out_of_the_state_file() {
    use solstice_formats::state::{Reader, State, Writer};
    let mut w0 = Writer::new();
    let mut e = crate::probes::EaWatch::default();
    e.add(0x10, 8, "observer".into(), false);
    e.put(&mut w0);
    e.debug_add(debug_range(1, 0x20, 8, false, None, true));
    let mut w1 = Writer::new();
    e.put(&mut w1);
    let (b0, b1) = (w0.into_bytes(), w1.into_bytes());
    assert_eq!(b0, b1);
    let back = crate::probes::EaWatch::get(&mut Reader::new(&b1, "test")).unwrap();
    assert!(back.debug.is_empty() && back.is_armed() && back.ranges.len() == 1);
}

/// The diagnostic walk names the map, the entry and the answers, writes nothing (no R bit),
/// and misses an unmapped page with no entry.
#[test]
fn the_diagnostic_walk_reads_and_writes_nothing() {
    let (mut c, pte) = watched_cpu(&[]);
    let before = c.mem.read_u64(pte + 8).unwrap();
    let w = mmu::walk(&c.regs, &c.mem, EAW_PAGE + 0x78);
    assert_eq!((w.form, w.fetch_form, w.real), ("hashed", "real mode", Some(EAW_FRAME_A + 0x78)));
    let e = w.entry.unwrap();
    assert_eq!((e.at, e.secondary, e.pte1 & PTE_RPN_MASK), (pte, false, EAW_FRAME_A));
    assert_eq!((w.load, w.store, w.fetch), (None, None, None));
    assert_eq!(c.mem.read_u64(pte + 8).unwrap(), before, "no reference bit");
    let miss = mmu::walk(&c.regs, &c.mem, EAW_PAGE + 0x10_0000);
    assert_eq!((miss.entry, miss.real, miss.load), (None, None, Some("no page-table entry")));
    assert_eq!(c.tlb.cached(&c.regs, EAW_PAGE), None);
    c.translate(0, EAW_PAGE, Access::Load).unwrap();
    assert_eq!(c.tlb.cached(&c.regs, EAW_PAGE + 0x40), Some(EAW_FRAME_A));
}

// ------------------------------------------------------------------ the state file

/// The processor and its memory saved, loaded into a processor built fresh, and saved again:
/// the same bytes, with a callout pending (the instruction not yet executed), a sparse page, a
/// tag, a reservation, an armed site and the clock moved.
#[test]
fn the_processor_state_round_trips_byte_identically() {
    use solstice_formats::state::{Reader, Writer};
    // addi r3,r0,-1 ; settag r3 ; ...
    let mut c = cpu_with(&[0x3860_FFFF, SETTAG, 0x3860_0001, 0x3860_0002]);
    c.host.arm(0x1008);
    c.host.hot_ea.arm_observed(0x100c, 3);
    c.host.deadline = 1_000;
    c.clock.tb_skip = 77;
    c.regs.reservation = Some(crate::regs::Reservation { ea: 0x40, value: 9, len: 8 });
    c.mem.map_page(0x10_0000_0000);
    c.mem.write_u32(0x10_0000_0010, 0xdead_beef).unwrap();
    c.mem.write_u32(0x8000, 0x1234_5678).unwrap();
    let exit = c.run(100);
    assert!(matches!(exit, Exit::Callout { ea: 0x1008, .. }), "{exit:?}");
    let save = |c: &Cpu| {
        let mut w = Writer::new();
        c.save_state(&mut w);
        c.mem.save_state(&mut w);
        w.into_bytes()
    };
    let a = save(&c);
    let mut d = Cpu::new(0x10000);
    let mut r = Reader::new(&a, "test");
    d.load_state(&mut r).unwrap();
    d.mem.load_state(&mut r).unwrap();
    r.finish().unwrap();
    assert_eq!(save(&d), a);
    // and the two run on alike: the pending instruction executes once, uncounted again
    assert!(matches!(c.run(100), Exit::Callout { ea: 0x100c, .. }));
    assert!(matches!(d.run(100), Exit::Callout { ea: 0x100c, .. }));
    assert_eq!((c.steps, c.regs.gpr[3]), (d.steps, d.regs.gpr[3]));
    assert_eq!(save(&c), save(&d));
    assert_eq!(d.mem.read_u32(0x10_0000_0010).unwrap(), 0xdead_beef);
}

/// `lmd` shifts each loaded quadword's tag into TAGR (SPR 281), first quadword most
/// significant -- the bits V4R3's sector-header code reads with `mfspr`.
/// `lmd r16,0(r1) ; mfspr r6,281`
#[test]
fn lmd_accumulates_quadword_tags_into_tagr() {
    let mut c = cpu_with(&[0xEA01_0003, 0x7CD9_42A6]);
    c.regs.gpr[1] = 0x4000;
    for q in [0u64, 3, 7] {
        c.tags.set(0x4000 + 16 * q, true);
    }
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.regs.gpr[6] & 0xff, 0b1001_0001);
}

// ------------------------------------------------- the run loop's fast path

/// The run loop one instruction a call: `run(1)` takes every test before every instruction
/// (a budget of one never reaches the fast path), so it is what the loop did before the fast
/// path, and the reference a long run must agree with.
fn run_by_ones(c: &mut Cpu, max: u64) -> Exit {
    for _ in 0..max {
        match c.run(1) {
            Exit::Done => continue,
            e => return e,
        }
    }
    panic!("no exit in {max} single runs");
}

/// `addi r3,r3,1 ; b .-4` at 0x1000, `attn` at the decrementer's vector (real 0x900).
fn counting_loop() -> Cpu {
    let mut c = cpu_with(&[0x3863_0001, 0x4BFF_FFFC]);
    c.mem.write_u32(0x900, ATTN).unwrap();
    c.host.delivers_ext = true;
    c
}

fn same_end(a: &Cpu, b: &Cpu, what: &str) {
    assert_eq!(
        (a.steps, a.regs.pc, a.regs.gpr[3], a.regs.spr[spr::SRR0 as usize], a.clock.stats.dec_delivered, a.clock.stats.dec_masked),
        (b.steps, b.regs.pc, b.regs.gpr[3], b.regs.spr[spr::SRR0 as usize], b.clock.stats.dec_delivered, b.clock.stats.dec_masked),
        "{what}: a long run and single runs end apart"
    );
}

/// The decrementer interrupt lands on the same step from a long run as from single runs,
/// counting steps or the time base (divided, with a skip), level or edge.
#[test]
fn the_fast_path_takes_the_decrementer_on_the_same_step() {
    for (tb, div, skip, edge, dec) in [(false, 1, 0, false, 1000), (true, 1, 0, true, 777), (true, 3, 7, false, 501), (true, 7, 12_345, true, 333)] {
        let setup = || {
            let mut c = counting_loop();
            c.clock.dec_counts_time_base = tb;
            c.clock.tb_div = div;
            c.clock.tb_skip = skip;
            c.clock.dec_edge_triggered = edge;
            c.regs.msr |= msr::EE;
            c.arm_dec(dec);
            c
        };
        let (mut long, mut ones) = (setup(), setup());
        let a = long.run(1 << 40);
        let b = run_by_ones(&mut ones, 1 << 20);
        assert!(matches!(a, Exit::Trapped(Trap::Attn { .. })), "{a:?}");
        assert!(matches!(b, Exit::Trapped(Trap::Attn { .. })), "{b:?}");
        same_end(&long, &ones, &format!("tb {tb} div {div} skip {skip} edge {edge}"));
        assert!(long.regs.gpr[3] > 10, "the loop ran before the interrupt");
    }
}

/// A masked decrementer is counted every step on both paths, and taken when the guest
/// unmasks: here the host unmasks between runs.
#[test]
fn the_fast_path_counts_a_masked_decrementer_alike() {
    let setup = || {
        let mut c = counting_loop();
        c.arm_dec(50);
        c
    };
    let (mut long, mut ones) = (setup(), setup());
    assert!(matches!(long.run(400), Exit::Done));
    for _ in 0..400 {
        assert!(matches!(ones.run(1), Exit::Done));
    }
    same_end(&long, &ones, "masked");
    assert!(long.clock.stats.dec_masked > 300);
    long.regs.msr |= msr::EE;
    ones.regs.msr |= msr::EE;
    assert!(matches!(long.run(400), Exit::Trapped(Trap::Attn { .. })));
    assert!(matches!(run_by_ones(&mut ones, 400), Exit::Trapped(Trap::Attn { .. })));
    same_end(&long, &ones, "unmasked");
}

/// A device that raises the external wake-up from its handler is seen at the very next
/// instruction, as the full path sees it: a store to device space every loop (`stw`), or a load
/// (`lwz`), the fifth raises it.
#[test]
fn the_fast_path_sees_a_wakeup_raised_by_a_device() {
    // stw r4,0(r5) ; lwz r6,0(r5)
    for access in [0x9085_0000u32, 0x80C5_0000] {
        device_wakeup_on(access);
    }
}

fn device_wakeup_on(access: u32) {
    use std::{cell::Cell, rc::Rc};
    let setup = || {
        // addi r3,r3,1 ; the access ; b .-8
        let mut c = cpu_with(&[0x3863_0001, access, 0x4BFF_FFF8]);
        c.host.delivers_ext = true;
        c.host.delivers_dec = true;
        c.regs.msr |= msr::EE;
        c.regs.gpr[5] = 0x3000;
        c.mmio.ranges.push((0x3000, 0x3010));
        let flag = c.host.ext_armed.clone();
        let n = Rc::new(Cell::new(0u32));
        c.mmio.handler = Some(Box::new(move |_, _, _, _, _, _| {
            n.set(n.get() + 1);
            if n.get() == 5 {
                flag.set(true);
            }
            0
        }));
        c
    };
    let (mut long, mut ones) = (setup(), setup());
    let a = long.run(1 << 20);
    let b = run_by_ones(&mut ones, 1 << 20);
    assert!(matches!(a, Exit::Callout { ea: 0x1008, .. }), "{a:?}");
    assert!(matches!(b, Exit::Callout { ea: 0x1008, .. }), "{b:?}");
    assert_eq!((long.steps, long.regs.gpr[3], long.host.reason), (ones.steps, ones.regs.gpr[3], ones.host.reason));
    assert_eq!((long.regs.gpr[3], long.host.reason), (5, "ext_armed"));
}

/// Sites armed between runs on a page the fast path has already found quiet are honoured
/// at once, by effective and by real address, and a site that never calls out still counts
/// every execution, on both paths.
#[test]
fn the_fast_path_honours_sites_armed_between_runs() {
    let mut c = counting_loop();
    c.host.delivers_dec = true;
    assert!(matches!(c.run(1000), Exit::Done), "the page is decided quiet");
    c.host.hot_ea.insert(0x1004);
    assert!(matches!(c.run(1000), Exit::Callout { ea: 0x1004, .. }), "an EA site armed between runs");
    assert!(c.host.hot_ea.remove(&0x1004));
    assert!(matches!(c.run(1000), Exit::Done), "and retired");
    c.host.arm(0x1000);
    assert!(matches!(c.run(1000), Exit::Callout { ea: 0x1000, .. }), "a real site armed between runs");
    c.host.disarm(0x1000);
    assert!(matches!(c.run(1000), Exit::Done));
    // the public map written directly is seen too
    c.host.hot.insert(0x1004, HotSite { budget: BUDGET_ALWAYS, hits: 0 });
    assert!(matches!(c.run(1000), Exit::Callout { ea: 0x1004, .. }), "a site put in the map directly");

    // a quiet observation site (budget 0) counts each execution and never calls out
    let setup = || {
        let mut c = counting_loop();
        c.host.delivers_dec = true;
        c.host.hot_ea.arm_observed(0x1004, 0);
        c.host.arm_observed(0x1000, 0);
        c
    };
    let (mut long, mut ones) = (setup(), setup());
    assert!(matches!(long.run(10_001), Exit::Done));
    for _ in 0..10_001 {
        assert!(matches!(ones.run(1), Exit::Done));
    }
    assert_eq!(long.host.hot_ea.get(&0x1004).map(|s| s.hits), Some(5000));
    assert_eq!(long.host.hot[&0x1000].hits, 5001);
    assert_eq!(
        (long.host.hot_ea.get(&0x1004).map(|s| s.hits), long.host.hot[&0x1000].hits, long.regs.gpr[3]),
        (ones.host.hot_ea.get(&0x1004).map(|s| s.hits), ones.host.hot[&0x1000].hits, ones.regs.gpr[3])
    );
}

/// A long run ends on its budget, its deadline and its stop exactly where single runs do.
#[test]
fn the_fast_path_ends_on_the_budget_and_the_deadline() {
    let mut c = counting_loop();
    c.host.delivers_dec = true;
    assert!(matches!(c.run(12_345), Exit::Done));
    assert_eq!(c.steps, 12_345);
    c.host.deadline = 20_000;
    assert!(matches!(c.run(1 << 30), Exit::Callout { .. }));
    assert_eq!((c.steps, c.host.reason), (20_000, "deadline"));
}

/// The guest's own `mtspr DEC` inside a long run moves the interrupt to the step it names,
/// though the run began with the decrementer far away.
#[test]
fn the_fast_path_follows_a_decrementer_the_guest_writes() {
    let setup = |tb: bool| {
        // addi r3,r3,1 ; cmpwi r3,500 ; bne .-8 ; mtdec r4 ; addi r6,r6,1 ; b .-4
        let mut c = cpu_with(&[0x3863_0001, 0x2C03_01F4, 0x4082_FFF8, 0x7C96_03A6, 0x38C6_0001, 0x4BFF_FFFC]);
        c.mem.write_u32(0x900, ATTN).unwrap();
        c.host.delivers_ext = true;
        c.clock.dec_counts_time_base = tb;
        c.clock.tb_div = if tb { 3 } else { 1 };
        c.regs.msr |= msr::EE;
        c.regs.gpr[4] = 100;
        c.arm_dec(0x7FFF_FFFF);
        c
    };
    for tb in [false, true] {
        let (mut long, mut ones) = (setup(tb), setup(tb));
        assert!(matches!(long.run(1 << 40), Exit::Trapped(Trap::Attn { .. })));
        assert!(matches!(run_by_ones(&mut ones, 1 << 20), Exit::Trapped(Trap::Attn { .. })));
        same_end(&long, &ones, &format!("mtdec, tb {tb}"));
        assert_eq!((long.regs.gpr[3], long.regs.gpr[6]), (ones.regs.gpr[3], ones.regs.gpr[6]));
        assert!(long.regs.gpr[6] > 10, "the interrupt came from the guest's write, not the first arming");
    }
}

/// An MSR write that turns `EE` on inside a long run, with the external line up, takes the
/// interrupt at the next instruction, as single runs do: `mtmsrd L=1`, `mtmsrd L=0` and `rfid`.
#[test]
fn the_fast_path_takes_an_interrupt_an_msr_write_unmasks() {
    let ee = msr::TAG | msr::EE;
    // addi ; addi ; the write ; addi r3,r3,1 ; b .-4, with r5 = the MSR to write and, for rfid,
    // SRR0/SRR1 naming the loop at 0x100c with EE on
    let cases: [(&str, u32); 3] = [("mtmsrd L=1", 0x7CA1_0164), ("mtmsrd L=0", 0x7CA0_0164), ("rfid", 0x4C00_0024)];
    for (what, word) in cases {
        let make = || {
            let mut c = cpu_with(&[0x3863_0001, 0x3863_0001, word, 0x3863_0001, 0x4BFF_FFFC]);
            c.mem.write_u32(0x500, ATTN).unwrap();
            c.regs.gpr[5] = ee;
            c.regs.spr[spr::SRR0 as usize] = 0x100c;
            c.regs.spr[spr::SRR1 as usize] = ee;
            c.ext_pending = true;
            c
        };
        let mut ones = make();
        assert!(matches!(run_by_ones(&mut ones, 1000), Exit::Trapped(Trap::Attn { .. })), "{what}: single runs take the interrupt");
        let mut long = make();
        assert!(matches!(long.run(1000), Exit::Trapped(Trap::Attn { .. })), "{what}: a long run takes the interrupt");
        same_end(&ones, &long, what);
        // two addi, the write, the interrupt's own step, the attn at its vector
        assert_eq!(long.steps, 5, "{what}: the interrupt is taken at the instruction after the write");
    }
}
