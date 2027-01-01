//! The segment lookaside buffer: the effective-to-virtual map for every translated address in
//! tags inactive mode and for PLS addresses (`EA[0:15] = 0`) in tags active mode.
//!
//! Book III 4.4.1.1 defines an entry (Figure 15): ESID (36 bits), V, VSID (52 bits), the storage
//! keys `Ks` and `Kp`, no-execute `N`, large page `L` and class `C`.  An entry is held here in the
//! two register images `slbmte` installs it from (Figure 27), so the move instructions are exact
//! round trips and nothing is re-encoded:
//!
//! * `rs`: `VSID || Ks || Kp || N || L || C || 0b000_0000` (`RS[57:63]` are ignored, kept zero);
//! * `rb`: `ESID || V || 0...` (the index field is not part of the entry).
//!
//! A search tests every entry for `V = 1` and `ESID = EA[0:35]` (4.4.1.2); the virtual address is
//! `VSID || EA[36:63]`.  Software must keep at most one entry per ESID; should two match, the lowest
//! index answers.
//!
//! The architecture guarantees at least 32 entries and leaves the number to the implementation;
//! this model has [`SLB_ENTRIES`].  An index beyond it is an invalid form (the architecture
//! requires those index bits to be zero).
//!
//! The large-page size an `L = 1` entry selects is implementation-dependent (8 KB to 256 MB).  This
//! model does not choose one: an entry with `L = 1` is installed and read back like any other, but
//! translating through it stops the run (`Translation::Slb`) instead of guessing a page size.
//!
//! **The segment table.**  Book III 11.1.1: on the earlier PowerPC AS implementations the Address
//! Space Register's bits 0:51 hold the real address of a segment table the processor searches
//! during translation.  This model is such an implementation: an SLB miss searches the table
//! ([`table_search`]) before it is a segment fault, and translates through the entry it finds.
//! DECLARED: the architecture adds that `ASR[63]` says whether the table is searched; this model
//! does not consult it, and searches the table `ASR[0:51]` names on every miss (the system names
//! its tags-inactive tables with `ASR[63] = 0` and translates through them).  An ASR of zero
//! names no table: real page 0 holds the interrupt vectors.  The table is the hardware-accessed segment
//! table of the 64-bit PowerPC architecture the bridge (11.1) names: 4 KB, 32 groups of eight
//! 16-byte entries; the primary group is `EA[31:35]`, the secondary its complement; an entry is
//! `ESID (0:35) || V (56) || T (57) || Ks (58) || Kp (59) || N (60)` in its first doubleword and
//! `VSID (0:51)` in its second.  The entry found is not written into the SLB: the SLB entries
//! software installs are the only ones `slbmfev` / `slbmfee` read, and every SLB instruction and
//! every write to the ASR flushes the translations made through either.  An entry with `T = 1`
//! (a direct-store segment, phased out of this architecture) stops the run.

/// The number of entries this model's SLB has.
pub const SLB_ENTRIES: usize = 64;

/// `RS` / `RT` image (`slbmte`, `slbmfev`), IBM bits 0:51: the VSID.
pub const VSID_SHIFT: u32 = 12;
/// IBM bit 52: the privileged-state storage key.
pub const KS: u64 = 1 << 11;
/// IBM bit 53: the problem-state storage key.
pub const KP: u64 = 1 << 10;
/// IBM bit 54: the no-execute segment bit.
pub const N: u64 = 1 << 9;
/// IBM bit 55: virtual pages are large.
pub const L: u64 = 1 << 8;
/// IBM bit 56: the class.
pub const C: u64 = 1 << 7;
/// The `RS` bits an entry keeps: IBM 0:56.
pub const RS_FIELDS: u64 = !0x7F;

/// `RB` / `RT` image (`slbmte`, `slbmfee`, `slbie`), IBM bits 0:35: the ESID.
pub const ESID_SHIFT: u32 = 28;
/// IBM bit 36 of `slbmte`'s and `slbmfee`'s `RB` / `RT`: valid.  Also `slbie`'s class bit.
pub const V: u64 = 1 << 27;
/// IBM bit 36 of `slbie`'s `RB`: the class to invalidate.
pub const SLBIE_CLASS: u64 = 1 << 27;
/// The `RB` bits an entry keeps: the ESID and V.
pub const RB_FIELDS: u64 = !((1 << 27) - 1);
/// IBM bits 52:63 of `RB`: the entry index.
pub const INDEX: u64 = 0xFFF;

/// One SLB entry, in its `slbmte` register images.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlbEntry {
    /// `VSID || Ks || Kp || N || L || C || 0s`.
    pub rs: u64,
    /// `ESID || V || 0s`.
    pub rb: u64,
}

impl SlbEntry {
    #[inline(always)]
    pub fn valid(&self) -> bool {
        self.rb & V != 0
    }

    /// The effective segment ID, `EA[0:35]` of the addresses it maps.
    #[inline(always)]
    pub fn esid(&self) -> u64 {
        self.rb >> ESID_SHIFT
    }

    /// The 52-bit virtual segment ID.
    #[inline(always)]
    pub fn vsid(&self) -> u64 {
        self.rs >> VSID_SHIFT
    }

    #[inline(always)]
    pub fn ks(&self) -> bool {
        self.rs & KS != 0
    }

    #[inline(always)]
    pub fn kp(&self) -> bool {
        self.rs & KP != 0
    }

    #[inline(always)]
    pub fn no_execute(&self) -> bool {
        self.rs & N != 0
    }

    #[inline(always)]
    pub fn large(&self) -> bool {
        self.rs & L != 0
    }

    #[inline(always)]
    pub fn class(&self) -> bool {
        self.rs & C != 0
    }
}

/// The SLB's counts: what the guest did to it and what translation asked of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlbStats {
    /// `slbmte` executions.
    pub slbmte: u64,
    /// `slbie` executions that invalidated an entry.
    pub slbie_hit: u64,
    /// `slbie` executions that found no valid entry for the ESID.
    pub slbie_miss: u64,
    /// `slbie` executions whose class differed from the entry's: the entry is left valid.
    pub slbie_class_mismatch: u64,
    /// `slbia` executions.
    pub slbia: u64,
    /// `mtsr` / `mtsrin` executions.
    pub mtsr: u64,
    /// Searches that found no entry: segment faults.
    pub segment_faults: u64,
    /// Writes to the ASR.
    pub asr_writes: u64,
}

/// The segment lookaside buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slb {
    pub entries: Box<[SlbEntry; SLB_ENTRIES]>,
    pub stats: SlbStats,
}

impl Default for Slb {
    fn default() -> Self {
        Slb { entries: Box::new([SlbEntry::default(); SLB_ENTRIES]), stats: SlbStats::default() }
    }
}

/// An index that names no entry of this SLB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoSuchEntry;

/// Where a segment's entry came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The SLB entry of this index.
    Slb(u8),
    /// The segment table entry at this real address.
    Table(u64),
}

/// What a search found for an effective address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub origin: Origin,
    /// The entry, in the SLB's form.
    pub entry: SlbEntry,
}

/// `ASR[0:51]`: the segment table's real address, 60 bits as [`crate::mmu::page_table`]'s is.
pub const ASR_STABORG: u64 = 0x0FFF_FFFF_FFFF_F000;
/// A segment table entry's first doubleword: IBM bit 56, valid.
pub const STE_V: u64 = 1 << 7;
/// IBM bit 57: a direct-store segment.
pub const STE_T: u64 = 1 << 6;
/// IBM bits 58:60: `Ks`, `Kp`, `N`.
pub const STE_KS: u64 = 1 << 5;
pub const STE_KP: u64 = 1 << 4;
pub const STE_N: u64 = 1 << 3;

/// Search the segment table at `asr[0:51]` for `ea`'s ESID: the primary group, then the
/// secondary.  `Ok(None)` when the ASR names no table or no valid entry has the ESID; `Err` for an
/// entry this model cannot translate through.  Reads real storage through `read` (a doubleword,
/// `None` where no storage answers: no entry there), and writes nothing.
pub fn table_search(asr: u64, ea: u64, read: impl Fn(u64) -> Option<u64>) -> Result<Option<Segment>, &'static str> {
    if asr & ASR_STABORG == 0 {
        return Ok(None);
    }
    let esid = ea >> ESID_SHIFT;
    let hash = esid & 0x1F;
    for h in [hash, !hash & 0x1F] {
        let group = (asr & ASR_STABORG) | (h << 7);
        for i in 0..8 {
            let at = group + i * 16;
            let Some(d0) = read(at) else { continue };
            if d0 & STE_V == 0 || d0 >> ESID_SHIFT != esid {
                continue;
            }
            if d0 & STE_T != 0 {
                return Err("a segment table entry with T = 1: direct-store segments are not modelled");
            }
            let Some(d1) = read(at + 8) else { continue };
            let vsid = d1 >> VSID_SHIFT;
            let flags = if d0 & STE_KS != 0 { KS } else { 0 } | if d0 & STE_KP != 0 { KP } else { 0 } | if d0 & STE_N != 0 { N } else { 0 };
            let entry = SlbEntry { rs: (vsid << VSID_SHIFT) | flags, rb: (esid << ESID_SHIFT) | V };
            return Ok(Some(Segment { origin: Origin::Table(at), entry }));
        }
    }
    Ok(None)
}

impl Slb {
    /// The valid entry whose ESID is `ea[0:35]`, lowest index first.
    #[inline]
    pub fn search(&self, ea: u64) -> Option<Segment> {
        let esid_v = (ea >> ESID_SHIFT << ESID_SHIFT) | V;
        self.entries
            .iter()
            .position(|e| e.rb == esid_v)
            .map(|i| Segment { origin: Origin::Slb(i as u8), entry: self.entries[i] })
    }

    /// `slbmte`: install entry `rb[52:63]` from `rs` and `rb`.  `Err` when the index names an
    /// entry this SLB does not have.
    pub fn move_to_entry(&mut self, rs: u64, rb: u64) -> Result<(), NoSuchEntry> {
        let i = (rb & INDEX) as usize;
        if i >= SLB_ENTRIES {
            return Err(NoSuchEntry);
        }
        self.entries[i] = SlbEntry { rs: rs & RS_FIELDS, rb: rb & RB_FIELDS };
        self.stats.slbmte += 1;
        Ok(())
    }

    /// `slbmfev`: entry `rb[52:63]`'s VSID side.  An invalid entry's contents are undefined in the
    /// architecture; this model returns what the entry still holds.
    pub fn move_from_vsid(&self, rb: u64) -> Result<u64, NoSuchEntry> {
        self.entries.get((rb & INDEX) as usize).map(|e| e.rs).ok_or(NoSuchEntry)
    }

    /// `slbmfee`: entry `rb[52:63]`'s ESID and V.  An invalid entry reads V = 0 and, for the
    /// undefined rest, the ESID it still holds.
    pub fn move_from_esid(&self, rb: u64) -> Result<u64, NoSuchEntry> {
        self.entries.get((rb & INDEX) as usize).map(|e| e.rb).ok_or(NoSuchEntry)
    }

    /// `slbie`: invalidate the entry translating `rb[0:35]` when its class is `rb[36]`.  The
    /// other fields are kept (the architecture leaves them undefined).  A class that differs from
    /// the entry's makes the segment's translation undefined; this model leaves the entry valid.
    pub fn invalidate_entry(&mut self, rb: u64) {
        let class = rb & SLBIE_CLASS != 0;
        match self.search(rb).map(|s| (s.origin, s.entry)) {
            Some((Origin::Slb(i), e)) if e.class() == class => {
                self.entries[i as usize].rb &= !V;
                self.stats.slbie_hit += 1;
            }
            Some(_) => self.stats.slbie_class_mismatch += 1,
            None => self.stats.slbie_miss += 1,
        }
    }

    /// `slbia`: invalidate every entry but entry 0.
    pub fn invalidate_all(&mut self) {
        for e in self.entries.iter_mut().skip(1) {
            e.rb &= !V;
        }
        self.stats.slbia += 1;
    }

    /// `mtsr` / `mtsrin` (Book III 11.1.2): entry `sr` (0..16) becomes ESID `sr`, valid, VSID
    /// `rs[37:63]`, keys and N from `rs[33:35]`, L from `rs[36]`, class 0.
    pub fn move_to_segment_register(&mut self, sr: u32, rs: u64) {
        let sr = (sr & 0xF) as usize;
        let vsid = rs & 0x7FF_FFFF;
        let ks_kp_n = (rs >> 28) & 0b111;
        let l = (rs >> 27) & 1;
        self.entries[sr] = SlbEntry {
            rs: (vsid << VSID_SHIFT) | (ks_kp_n << 9) | (l << 8),
            rb: ((sr as u64) << ESID_SHIFT) | V,
        };
        self.stats.mtsr += 1;
    }

    /// `mfsr` / `mfsrin`: entry `sr`'s low 27 VSID bits in `rt[37:63]`, `Ks Kp N` in `rt[33:35]`,
    /// L in `rt[36]`; `rt[32]` is 0 and this model also returns `rt[0:31]` as 0.
    pub fn move_from_segment_register(&self, sr: u32) -> u64 {
        let e = self.entries[(sr & 0xF) as usize];
        (e.vsid() & 0x7FF_FFFF) | (((e.rs >> 9) & 0b111) << 28) | (((e.rs >> 8) & 1) << 27)
    }

    /// How many entries are valid.
    pub fn valid_entries(&self) -> usize {
        self.entries.iter().filter(|e| e.valid()).count()
    }
}

// -- the state file (`solstice_formats::state`)
solstice_formats::state_struct!(SlbEntry { rs, rb });
solstice_formats::state_struct!(SlbStats {
    slbmte, slbie_hit, slbie_miss, slbie_class_mismatch, slbia, mtsr, segment_faults, asr_writes
});

impl solstice_formats::state::State for Slb {
    fn put(&self, w: &mut solstice_formats::state::Writer) {
        let entries: Vec<SlbEntry> = self.entries.to_vec();
        solstice_formats::state::State::put(&entries, w);
        solstice_formats::state::State::put(&self.stats, w);
    }
    fn get(r: &mut solstice_formats::state::Reader) -> Result<Self, solstice_formats::state::StateError> {
        let entries: Vec<SlbEntry> = r.get()?;
        let entries: Box<[SlbEntry; SLB_ENTRIES]> = entries
            .into_boxed_slice()
            .try_into()
            .map_err(|_| r.error(&format!("the SLB does not hold {SLB_ENTRIES} entries")))?;
        Ok(Slb { entries, stats: r.get()? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ESID: u64 = 0x0_1234_5678;

    fn rb(esid: u64, valid: bool, index: u64) -> u64 {
        (esid << ESID_SHIFT) | if valid { V } else { 0 } | index
    }

    #[test]
    fn slbmte_and_the_moves_from_are_exact_round_trips() {
        let mut s = Slb::default();
        let rs = (0xF_EDCB_A987_6543u64 << VSID_SHIFT) | KS | KP | N | C | 0x7F;
        s.move_to_entry(rs, rb(ESID, true, 5) | (0x7FFF << 12) & !INDEX & ((1 << 27) - 1)).unwrap();
        assert_eq!(s.move_from_vsid(5).unwrap(), rs & RS_FIELDS, "RT[57:63] read as zero");
        assert_eq!(s.move_from_esid(5).unwrap(), rb(ESID, true, 0), "RT[37:63] read as zero");
        let e = s.entries[5];
        assert_eq!((e.esid(), e.vsid()), (ESID, 0xF_EDCB_A987_6543));
        assert!(e.valid() && e.ks() && e.kp() && e.no_execute() && !e.large() && e.class());
        assert_eq!(s.stats.slbmte, 1);
    }

    #[test]
    fn an_index_beyond_the_slb_is_refused_and_installs_nothing() {
        let mut s = Slb::default();
        assert!(s.move_to_entry(0, rb(1, true, SLB_ENTRIES as u64)).is_err());
        assert!(s.move_from_vsid(SLB_ENTRIES as u64).is_err());
        assert!(s.move_from_esid(0xFFF).is_err());
        assert_eq!(s.valid_entries(), 0);
        assert!(s.move_to_entry(0, rb(1, true, SLB_ENTRIES as u64 - 1)).is_ok());
    }

    #[test]
    fn a_search_matches_valid_entries_by_esid_only() {
        let mut s = Slb::default();
        s.move_to_entry(7 << VSID_SHIFT, rb(ESID, false, 1)).unwrap();
        assert_eq!(s.search(ESID << ESID_SHIFT), None, "an invalid entry never matches");
        s.move_to_entry(9 << VSID_SHIFT, rb(ESID, true, 3)).unwrap();
        let hit = s.search((ESID << ESID_SHIFT) | 0xFFF_FFFF).unwrap();
        assert_eq!((hit.origin, hit.entry.vsid()), (Origin::Slb(3), 9));
        assert_eq!(s.search((ESID + 1) << ESID_SHIFT), None);
        s.move_to_entry(8 << VSID_SHIFT, rb(ESID, true, 2)).unwrap();
        assert_eq!(s.search(ESID << ESID_SHIFT).unwrap().origin, Origin::Slb(2), "a duplicate: the lowest index answers");
    }

    #[test]
    fn slbie_invalidates_only_its_class_and_keeps_the_rest_of_the_entry() {
        let mut s = Slb::default();
        s.move_to_entry((7 << VSID_SHIFT) | C, rb(ESID, true, 4)).unwrap();
        s.invalidate_entry(ESID << ESID_SHIFT);
        assert!(s.entries[4].valid(), "class 0 does not invalidate a class 1 entry");
        assert_eq!(s.stats.slbie_class_mismatch, 1);
        s.invalidate_entry((ESID << ESID_SHIFT) | SLBIE_CLASS | 0x7FF_FFFF);
        assert!(!s.entries[4].valid(), "RB[37:63] are ignored");
        assert_eq!((s.entries[4].esid(), s.entries[4].vsid()), (ESID, 7));
        assert_eq!(s.move_from_esid(4).unwrap(), ESID << ESID_SHIFT, "slbmfee reads V = 0");
        s.invalidate_entry(ESID << ESID_SHIFT | SLBIE_CLASS);
        assert_eq!((s.stats.slbie_hit, s.stats.slbie_miss), (1, 1));
    }

    #[test]
    fn slbia_preserves_entry_zero() {
        let mut s = Slb::default();
        for i in 0..SLB_ENTRIES as u64 {
            s.move_to_entry(i << VSID_SHIFT, rb(i, true, i)).unwrap();
        }
        s.invalidate_all();
        assert_eq!(s.valid_entries(), 1);
        assert!(s.entries[0].valid());
        assert_eq!(s.search(0).unwrap().origin, Origin::Slb(0));
        assert_eq!(s.search(1 << ESID_SHIFT), None);
    }

    #[test]
    fn the_segment_register_bridge_uses_entries_0_to_15() {
        let mut s = Slb::default();
        // T = 1 (bit 32) is ignored; Ks = 1, Kp = 0, N = 1; VSID 0x123_4567.
        let rs = 0xFFFF_FFFF_0000_0000 | (1 << 31) | (0b101 << 28) | 0x123_4567;
        s.move_to_segment_register(13, rs);
        let e = s.entries[13];
        assert_eq!((e.esid(), e.vsid()), (13, 0x123_4567));
        assert!(e.valid() && e.ks() && !e.kp() && e.no_execute() && !e.large() && !e.class());
        assert_eq!(s.move_from_segment_register(13), (0b101 << 28) | 0x123_4567, "RT[0:32] read as zero");
        assert_eq!(s.search(0xD000_0000).unwrap().origin, Origin::Slb(13));
        // the VSID's high 25 bits are zero for a bridge entry, so a wider one reads back truncated
        s.move_to_entry((0x1_0000_0000_0001 << VSID_SHIFT) | L, rb(2, true, 2)).unwrap();
        assert_eq!(s.move_from_segment_register(2), (1 << 27) | 1);
    }

    #[test]
    fn the_segment_table_is_searched_primary_then_secondary() {
        use std::collections::HashMap;
        let stab = 0x7_3000u64;
        let mut m: HashMap<u64, u64> = HashMap::new();
        let ste = |esid: u64, flags: u64| (esid << ESID_SHIFT) | STE_V | flags;
        // ESID 0x1_2345: primary group 5, secondary 26
        let esid = 0x1_2345u64;
        m.insert(stab | (5 << 7), ste(0x9_9945, 0)); // another ESID in the same group
        m.insert(stab | (5 << 7) | 0x10, ste(esid, 0) & !STE_V); // invalid
        m.insert(stab | (26 << 7) | 0x70, ste(esid, STE_KP | STE_N));
        m.insert(stab | (26 << 7) | 0x78, (0xA_BCDE_F012_3456 << VSID_SHIFT) | 0xFFF);
        let read = |a: u64| Some(m.get(&a).copied().unwrap_or(0));
        let ea = (esid << ESID_SHIFT) | 0x123_4567;
        assert_eq!(table_search(stab | 1, ea, read), table_search(stab, ea, read), "ASR[63] is not consulted");
        let s = table_search(stab, ea, read).unwrap().unwrap();
        assert_eq!(s.origin, Origin::Table(stab | (26 << 7) | 0x70));
        assert_eq!((s.entry.esid(), s.entry.vsid()), (esid, 0xA_BCDE_F012_3456));
        assert!(s.entry.valid() && !s.entry.ks() && s.entry.kp() && s.entry.no_execute() && !s.entry.large() && !s.entry.class());
        assert_eq!(table_search(stab, 0x9_9945 << ESID_SHIFT, read).unwrap().unwrap().origin, Origin::Table(stab | (5 << 7)));
        assert_eq!(table_search(stab, 0x5 << ESID_SHIFT, read), Ok(None));
        assert_eq!(table_search(0, 0, |_| Some(STE_V)), Ok(None), "an ASR of zero names no table");
        // an unreadable primary group still leaves the secondary to search
        let read = |a: u64| if a & !0x7F == stab | (5 << 7) { None } else { Some(m.get(&a).copied().unwrap_or(0)) };
        assert_eq!(table_search(stab, ea, read).unwrap().unwrap().origin, Origin::Table(stab | (26 << 7) | 0x70));
        m.insert(stab | (26 << 7) | 0x70, ste(esid, STE_T));
        let read = |a: u64| Some(m.get(&a).copied().unwrap_or(0));
        assert!(table_search(stab, ea, read).is_err(), "T = 1 is refused, not guessed");
        assert_eq!(table_search(stab, ea, |_| None), Ok(None), "no storage, no entry");
    }

    #[test]
    fn the_slb_survives_the_state_file() {
        use solstice_formats::state::{Reader, Writer};
        let mut s = Slb::default();
        s.move_to_entry((0xABCDEu64 << VSID_SHIFT) | KP, rb(ESID, true, 63)).unwrap();
        s.invalidate_all();
        let mut w = Writer::new();
        w.put(&s);
        let bytes = w.into_bytes();
        let mut r = Reader::new(&bytes, "SLB");
        let back: Slb = r.get().unwrap();
        r.finish().unwrap();
        assert_eq!(back, s);
    }
}
