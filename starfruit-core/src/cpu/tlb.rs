//! The 32-entry joint TLB (VR4300 manual 5.2-5.4): each entry maps an even/odd pair of pages of
//! 4 KB to 16 MB.

/// One entry, as TLBWI/TLBWR wrote it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Entry {
    /// PageMask (24:13).
    pub page_mask: u64,
    /// EntryHi without the ASID: R (63:62), VPN2 (39:13).
    pub hi: u64,
    pub asid: u8,
    pub global: bool,
    /// EntryLo0/1 without G: PFN (25:6), C (5:3), D (2), V (1).
    pub lo: [u64; 2],
}

/// EntryLo fields.
pub const LO_V: u64 = 1 << 1;
pub const LO_D: u64 = 1 << 2;
pub const LO_G: u64 = 1 << 0;

/// A translation's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// The physical address, and whether the page is uncached (C = 2).
    Hit { paddr: u32, uncached: bool },
    /// No entry matched.
    Miss,
    /// The matching page's V bit is clear.
    Invalid,
    /// A store to a page whose D bit is clear.
    Modified,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Tlb {
    pub entries: [Entry; 32],
    /// Bumped by every write, so cached translations (the CPU's fetch page) can tell they are
    /// stale.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub generation: u32,
}

impl Default for Tlb {
    fn default() -> Tlb {
        Tlb { entries: [Entry::default(); 32], generation: 0 }
    }
}

impl Entry {
    /// The VPN2 bits this entry compares: above its page pair, up to bit 39, plus R.
    #[inline]
    fn vpn_mask(&self) -> u64 {
        0xC000_00FF_FFFF_E000 & !self.page_mask
    }

    #[inline]
    fn matches(&self, vaddr: u64, asid: u8) -> bool {
        let m = self.vpn_mask();
        (vaddr & m) == (self.hi & m) && (self.global || self.asid == asid)
    }
}

impl Tlb {
    /// Translates `vaddr` (a mapped address). `store` checks the D bit.
    pub fn translate(&self, vaddr: u64, asid: u8, store: bool) -> Lookup {
        for e in &self.entries {
            if !e.matches(vaddr, asid) {
                continue;
            }
            // The bit that picks the odd page: just above one page's offset.
            let odd_bit = (e.page_mask | 0x1FFF).wrapping_add(1) >> 1;
            let lo = e.lo[(vaddr & odd_bit != 0) as usize];
            if lo & LO_V == 0 {
                return Lookup::Invalid;
            }
            if store && lo & LO_D == 0 {
                return Lookup::Modified;
            }
            let pfn = (lo >> 6) & 0xF_FFFF;
            let paddr = ((pfn << 12) & !(odd_bit - 1)) | (vaddr & (odd_bit - 1));
            return Lookup::Hit { paddr: paddr as u32, uncached: (lo >> 3) & 7 == 2 };
        }
        Lookup::Miss
    }

    /// TLBP: the index of the entry matching EntryHi, if any.
    pub fn probe(&self, entry_hi: u64) -> Option<usize> {
        self.entries.iter().position(|e| e.matches(entry_hi, entry_hi as u8))
    }

    /// TLBWI / TLBWR. The mask is kept per bit pair: a pair whose upper bit is set counts as
    /// both set, otherwise as clear (nemu64-test).
    pub fn write(&mut self, i: usize, page_mask: u64, entry_hi: u64, lo0: u64, lo1: u64) {
        self.generation = self.generation.wrapping_add(1);
        let upper = page_mask & 0x0155_4000;
        let page_mask = upper | upper >> 1;
        self.entries[i & 31] = Entry {
            page_mask,
            hi: entry_hi & 0xC000_00FF_FFFF_E000 & !page_mask,
            asid: entry_hi as u8,
            global: lo0 & lo1 & LO_G != 0,
            lo: [lo0 & 0x03FF_FFFE, lo1 & 0x03FF_FFFE],
        };
    }

    /// TLBR: (PageMask, EntryHi, EntryLo0, EntryLo1).
    pub fn read(&self, i: usize) -> (u64, u64, u64, u64) {
        let e = &self.entries[i & 31];
        let g = e.global as u64;
        (e.page_mask, e.hi | e.asid as u64, e.lo[0] | g, e.lo[1] | g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_k_pair() {
        let mut tlb = Tlb::default();
        // VPN2 0x00400000 (pair 0x00400000-0x00401FFF), ASID 5; even page -> PFN 0x100, odd -> 0x200.
        let lo0 = (0x100 << 6) | LO_V | LO_D | (3 << 3);
        let lo1 = (0x200 << 6) | LO_V | (2 << 3);
        tlb.write(3, 0, 0x0040_0005, lo0, lo1);
        assert_eq!(tlb.translate(0x0040_0123, 5, false), Lookup::Hit { paddr: 0x0010_0123, uncached: false });
        assert_eq!(tlb.translate(0x0040_1123, 5, false), Lookup::Hit { paddr: 0x0020_0123, uncached: true });
        assert_eq!(tlb.translate(0x0040_1123, 5, true), Lookup::Modified);
        assert_eq!(tlb.translate(0x0040_0123, 6, false), Lookup::Miss);
        assert_eq!(tlb.probe(0x0040_0005), Some(3));
        assert_eq!(tlb.probe(0x0040_0006), None);
        assert_eq!(tlb.read(3), (0, 0x0040_0005, lo0, lo1));
    }

    #[test]
    fn global_and_large_pages() {
        let mut tlb = Tlb::default();
        // 16 KB pages (mask 0x6000): the pair covers 0x0080_0000-0x0080_7FFF.
        let lo0 = (0x400 << 6) | LO_V | LO_G;
        let lo1 = (0x404 << 6) | LO_V | LO_G;
        tlb.write(0, 0x6000, 0x0080_0001, lo0, lo1);
        assert_eq!(tlb.translate(0x0080_3FFC, 9, false), Lookup::Hit { paddr: 0x0040_3FFC, uncached: false });
        assert_eq!(tlb.translate(0x0080_4000, 9, false), Lookup::Hit { paddr: 0x0040_4000, uncached: false });
        let lo0_invalid = 0x400 << 6 | LO_G;
        tlb.write(0, 0x6000, 0x0080_0001, lo0_invalid, lo1);
        assert_eq!(tlb.translate(0x0080_0000, 1, false), Lookup::Invalid);
    }
}
