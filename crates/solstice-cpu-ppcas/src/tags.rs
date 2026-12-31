//! The tag store: one tag bit per quadword of real memory.
//!
//! PowerPC AS keeps a tag bit with every 16-byte quadword of storage.
//! `stq` writes `XER[43]` as the tag of the quadword it stores; `lq` loads the tag back
//! into `XER[43]`; every other store to any byte of a quadword clears its tag, and so
//! does any write made by a mechanism that does not maintain tags, such as an I/O device
//! writing directly into storage.  That is what makes a tag unforgeable: only a quadword
//! store issued with the tag bit set can create one.
//!
//! The store is a bitmap over the RAM at real address 0.  Quadwords outside it have no
//! tag: they read as untagged and cannot be tagged.
//!
//! It is not optional.  The architecture keeps a tag with every quadword, so a machine
//! with no tag store is not a PowerPC AS machine and cannot answer `sel`/`txer` on
//! `XER[43]` or `lq`'s pointer-type bits at all.  [`TagStore::resize`] follows the RAM
//! the machine attaches, and that is the only control there is.
//!
//! Besides the bits, the store keeps a small ledger for diagnosis: how many tags were
//! cleared and by what, and optionally which quadword lost its tag to what, when.  The
//! counts are always kept; the per-quadword ledger is opt-in because it grows with the
//! number of tagged quadwords ever overwritten.

use std::collections::HashMap;

/// Why a quadword lost its tag: the processor-generic causes (`solstice_processor::loss`), and
/// this processor's name for the untagged quadword store.
pub mod loss {
    pub use solstice_processor::loss::{DMA, HOST, PLACER, STORE};
    /// A quadword store with `XER[43] = 0`.
    pub const STQ_UNTAGGED: u8 = solstice_processor::loss::UNTAGGED_QUADWORD;
}

/// Why a quadword lost its tag, when, and from where: `(cause, step, storing instruction's
/// real address or 0)`.
pub use solstice_processor::Loss;

/// The tag store.
pub struct TagStore {
    bits: Vec<u64>,
    /// The extent of real memory the bitmap covers.
    cover: u64,
    /// Whether the per-quadword loss ledger is kept.
    provenance_enabled: bool,
    /// The last loss of each quadword's tag, by quadword index.
    loss: HashMap<u64, Loss>,
    /// The most recent loss as `(quadword index, cause, step)`, kept regardless of the
    /// ledger so a quadword store can correct the loss its own halves just recorded.
    last_loss: (u64, u8, u64),
    /// Tag losses by cause (index = cause code).
    pub loss_counts: [u64; 8],
    /// The last host write to each 4 KB page as `(step, source)`.
    page_foreign: Vec<(u64, u8)>,
    /// The cause code the host's next writes carry.
    pub foreign_source: u8,
    /// Whether a tagged quadword store also sets the page-table entry's Tag Set bit
    /// (the architecture allows the hardware to record it; the default leaves it to software).
    pub record_tag_set: bool,
    /// How many Tag Set bits the store set that were clear.
    pub tag_set_recorded: u64,
    /// `settag` executions.
    pub settag_count: u64,
    /// `stq` executions.
    pub stq_count: u64,
    /// `stq` executions with `XER[43]` set.
    pub stq_tagged_count: u64,
}

impl Default for TagStore {
    fn default() -> Self {
        TagStore {
            bits: Vec::new(),
            cover: 0,
            provenance_enabled: false,
            loss: HashMap::new(),
            last_loss: (u64::MAX, 0, u64::MAX),
            loss_counts: [0; 8],
            page_foreign: Vec::new(),
            foreign_source: loss::HOST,
            record_tag_set: false,
            tag_set_recorded: 0,
            settag_count: 0,
            stq_count: 0,
            stq_tagged_count: 0,
        }
    }
}

impl TagStore {
    /// Cover `ram_size` bytes of real memory.  The bits already held are kept: the RAM a
    /// machine runs on is attached before it executes anything, but re-attaching the same
    /// extent must not be a way to silently lose every tag.
    pub fn resize(&mut self, ram_size: u64) {
        if ram_size == self.cover {
            return;
        }
        self.cover = ram_size;
        let quadwords = (self.cover / 16) as usize;
        self.bits.resize((quadwords + 63) / 64, 0);
        self.page_foreign.resize((self.cover / 4096) as usize + 1, (0u64, 0u8));
    }

    /// The extent of real memory the bitmap covers (0 when off).
    pub fn cover(&self) -> u64 {
        self.cover
    }

    /// Keep or drop the per-quadword loss ledger.
    pub fn set_provenance(&mut self, on: bool) {
        self.provenance_enabled = on;
        if !on {
            self.loss = HashMap::new();
        }
    }

    /// Whether the per-quadword loss ledger is kept.
    pub fn provenance_enabled(&self) -> bool {
        self.provenance_enabled
    }

    /// How many quadwords the ledger holds.
    pub fn provenance_len(&self) -> usize {
        self.loss.len()
    }

    /// The tag of the quadword holding `real`.
    #[inline(always)]
    pub fn get(&self, real: u64) -> bool {
        if real >= self.cover {
            return false;
        }
        let q = (real >> 4) as usize;
        self.bits[q >> 6] >> (q & 63) & 1 != 0
    }

    /// Set or clear the tag of the quadword holding `real`, without recording a loss.
    #[inline(always)]
    pub fn set(&mut self, real: u64, on: bool) {
        if real >= self.cover {
            return;
        }
        let q = (real >> 4) as usize;
        let (i, b) = (q >> 6, 1u64 << (q & 63));
        if on {
            self.bits[i] |= b;
        } else {
            self.bits[i] &= !b;
        }
    }

    /// Clear the tag of every quadword `[real, real + len)` touches, recording each
    /// tagged one that loses its tag.  `site` is the storing instruction's real address
    /// for a guest store, 0 for a host write.
    ///
    /// Every guest store comes through here, and nearly all of them find no tag: the test is
    /// inlined into the store, and only a tag's loss is a call.
    #[inline(always)]
    pub fn clear_range(&mut self, real: u64, len: u64, cause: u8, step: u64, site: u64) {
        if real >= self.cover || len == 0 {
            return;
        }
        let last = (real + len - 1).min(self.cover - 1);
        let (mut q, q_last) = ((real >> 4) as usize, (last >> 4) as usize);
        while q <= q_last {
            if self.bits[q >> 6] >> (q & 63) & 1 != 0 {
                self.lose(q, cause, step, site);
            }
            q += 1;
        }
    }

    /// Clear the tag of the tagged quadword `q` and record the loss.
    #[cold]
    fn lose(&mut self, q: usize, cause: u8, step: u64, site: u64) {
        self.bits[q >> 6] &= !(1u64 << (q & 63));
        self.last_loss = (q as u64, cause, step);
        if self.provenance_enabled {
            self.loss.insert(q as u64, (cause, step, site));
        }
        self.loss_counts[cause as usize & 7] += 1;
    }

    /// A host write into `[real, real + len)`: clears the tags it covers under the
    /// current host source and remembers the page's writer.  Returns how many tagged
    /// quadwords were cleared.
    pub fn note_foreign_write(&mut self, real: u64, len: u64, step: u64) -> u64 {
        let src = self.foreign_source;
        let before = self.loss_counts[src as usize & 7];
        self.clear_range(real, len, src, step, 0);
        let cleared = self.loss_counts[src as usize & 7] - before;
        if len > 0 && real < self.cover {
            let last = (real + len - 1).min(self.cover - 1);
            for p in (real >> 12)..=(last >> 12) {
                self.page_foreign[p as usize] = (step, src);
            }
        }
        cleared
    }

    /// Settle the tag of the quadword at `real` after `stq` stored both halves through
    /// the ordinary store path.  Those halves cleared the tag and, if it was set, recorded
    /// a `STORE` loss; the quadword store's own verdict replaces that: re-tagged, the loss
    /// never happened; stored untagged, the cause is `STQ_UNTAGGED`.
    pub fn finish_stq(&mut self, real: u64, tagged: bool, step: u64, site: u64) {
        self.set(real, tagged);
        let q = real >> 4;
        let (lq, cause, at) = self.last_loss;
        if lq == q && at == step && cause == loss::STORE {
            self.loss_counts[loss::STORE as usize] -= 1;
            if tagged {
                self.last_loss = (u64::MAX, 0, u64::MAX);
                if self.provenance_enabled {
                    self.loss.remove(&q);
                }
            } else {
                self.last_loss = (q, loss::STQ_UNTAGGED, step);
                if self.provenance_enabled {
                    self.loss.insert(q, (loss::STQ_UNTAGGED, step, site));
                }
                self.loss_counts[loss::STQ_UNTAGGED as usize] += 1;
            }
        }
    }

    /// `(quadwords covered, quadwords currently tagged)`.
    pub fn census(&self) -> (u64, u64) {
        (self.cover / 16, self.bits.iter().map(|w| w.count_ones() as u64).sum())
    }

    /// The provenance of the quadword at `real`: whether it is tagged now, the last loss
    /// of its tag, and the last host write to its page as `(step, source)`.
    pub fn provenance(&self, real: u64) -> (bool, Option<Loss>, Option<(u64, u8)>) {
        let tagged = self.get(real);
        let last = self.loss.get(&(real >> 4)).copied();
        let page = if real < self.cover {
            let r = self.page_foreign[(real >> 12) as usize];
            if r.1 == 0 {
                None
            } else {
                Some(r)
            }
        } else {
            None
        };
        (tagged, last, page)
    }

    /// The bitmap as little-endian words, for a snapshot.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(self.bits.len() * 8);
        for w in &self.bits {
            v.extend_from_slice(&w.to_le_bytes());
        }
        v
    }

    /// Restore the bitmap from [`TagStore::to_bytes`] output.  The store must already be
    /// enabled over the same RAM; bytes past its extent are ignored.
    pub fn load_bytes(&mut self, data: &[u8]) {
        let n = self.bits.len().min(data.len() / 8);
        for i in 0..n {
            self.bits[i] = u64::from_le_bytes(data[i * 8..i * 8 + 8].try_into().unwrap());
        }
    }
}

// -- the state file (`solstice_formats::state`)
solstice_formats::state_struct!(TagStore {
    bits, cover, provenance_enabled, loss, last_loss, loss_counts, page_foreign, foreign_source,
    record_tag_set, tag_set_recorded, settag_count, stq_count, stq_tagged_count
});
