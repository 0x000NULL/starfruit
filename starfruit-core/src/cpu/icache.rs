//! The 4K instruction cache (psx-spx "Memory Map: i-Cache", "FFFE0130h - BCC").
//!
//! Direct-mapped, 256 lines of 4 words, line index = address bits 11..4. A tag is the physical
//! address bits 31..12 with one valid bit per word. A miss on a line whose tag differs fills from
//! the missed word to the end of the line (IBLKSZ=0 limits a word-0 miss to words 0-1); a miss on
//! a matching tag with the word invalid refills the whole line. Stores never touch it; with
//! SR.IsC set, stores go to the tags (BCC.TAG) or the code words (BCC.IS1 alone).

use super::{Bus, BusError};

pub const BCC_TAG: u32 = 1 << 2;
pub const BCC_IBLKSZ: u32 = 3 << 8;
pub const BCC_IS1: u32 = 1 << 11;
/// BCC as the kernel leaves it: RAM | DS | IBLKSZ=4 words | IS1 | RDPRI | NOPAD | BGNT | LDSCH.
pub const BCC_DEFAULT: u32 = 1 << 3 | 1 << 7 | 1 << 8 | BCC_IS1 | 1 << 13 | 1 << 14 | 1 << 15 | 1 << 16;

#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct ICache {
    tags: Vec<u32>,
    words: Vec<u32>,
}

impl Default for ICache {
    fn default() -> ICache {
        ICache { tags: vec![0; 256], words: vec![0; 1024] }
    }
}

impl ICache {
    /// Fetches through the cache (the caller has checked `pc` is cached and aligned).
    #[inline]
    pub fn fetch<B: Bus>(&mut self, bus: &mut B, pc: u32, bcc: u32) -> Result<u32, BusError> {
        let line = ((pc >> 4) & 0xFF) as usize;
        let w = ((pc >> 2) & 3) as usize;
        let tag = self.tags[line];
        let phys_tag = pc & 0x1FFF_F000;
        if tag & 0xFFFF_F000 == phys_tag && tag & (1 << w) != 0 {
            return Ok(self.words[line * 4 + w]);
        }
        let base = pc & !0xF;
        let (from, to) = if tag & 0xFFFF_F000 == phys_tag {
            (0, 4)
        } else if w == 0 && bcc & BCC_IBLKSZ == 0 {
            (0, 2)
        } else {
            (w, 4)
        };
        // The tag is replaced first: a fill that faults leaves the line invalid.
        self.tags[line] = phys_tag;
        let mut valid = 0;
        for i in from..to {
            self.words[line * 4 + i] = bus.fetch(base + i as u32 * 4)?;
            valid |= 1 << i;
        }
        self.tags[line] = phys_tag | valid;
        Ok(self.words[line * 4 + w])
    }

    /// A store with SR.IsC set.
    pub fn isolated_store(&mut self, addr: u32, v: u32, bcc: u32) {
        if bcc & BCC_TAG != 0 {
            self.tags[((addr >> 4) & 0xFF) as usize] = (v & 0xF) | (addr & 0xFFFF_F000);
        } else if bcc & BCC_IS1 != 0 {
            self.words[((addr >> 2) & 0x3FF) as usize] = v;
        }
    }

    /// A load with SR.IsC set: in TAG mode the valid bits, bit 4 = tag match, code bits above.
    pub fn isolated_load(&self, addr: u32, bcc: u32) -> u32 {
        let word = self.words[((addr >> 2) & 0x3FF) as usize];
        if bcc & BCC_TAG != 0 {
            let tag = self.tags[((addr >> 4) & 0xFF) as usize];
            let hit = (tag & 0xFFFF_F000 == addr & 0x1FFF_F000) as u32;
            (word & !0x1F) | hit << 4 | (tag & 0xF)
        } else {
            word
        }
    }
}
