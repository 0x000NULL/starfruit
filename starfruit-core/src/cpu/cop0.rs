//! COP0, the system control coprocessor (VR4300 user's manual chapters 5 and 6).

/// An exception and its Cause.ExcCode (manual Table 6-2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exc {
    Int,
    /// TLB modification: a store through a clean (D = 0) entry.
    Mod,
    /// TLB miss or invalid entry on a load or fetch (`refill`: no entry matched, so with EXL clear
    /// the refill vector is used).
    TlbL {
        refill: bool,
    },
    TlbS {
        refill: bool,
    },
    AdEL,
    AdES,
    Ibe,
    Dbe,
    Syscall,
    Break,
    Ri,
    /// A reserved instruction that still names a coprocessor in Cause.CE (an illegal COP2
    /// instruction while CU2 is set: nemu64-test).
    RiCop(u32),
    /// Coprocessor unusable, with the coprocessor number (Cause.CE).
    CpU(u32),
    Ov,
    Tr,
    Fpe,
    Watch,
}

impl Exc {
    pub fn code(self) -> u64 {
        match self {
            Exc::Int => 0,
            Exc::Mod => 1,
            Exc::TlbL { .. } => 2,
            Exc::TlbS { .. } => 3,
            Exc::AdEL => 4,
            Exc::AdES => 5,
            Exc::Ibe => 6,
            Exc::Dbe => 7,
            Exc::Syscall => 8,
            Exc::Break => 9,
            Exc::Ri | Exc::RiCop(_) => 10,
            Exc::CpU(_) => 11,
            Exc::Ov => 12,
            Exc::Tr => 13,
            Exc::Fpe => 15,
            Exc::Watch => 23,
        }
    }

    /// Exceptions that report the faulting virtual address in BadVAddr (and, for the TLB ones,
    /// Context, XContext and EntryHi).
    pub fn has_badvaddr(self) -> bool {
        matches!(self, Exc::Mod | Exc::TlbL { .. } | Exc::TlbS { .. } | Exc::AdEL | Exc::AdES)
    }

    pub fn is_tlb(self) -> bool {
        matches!(self, Exc::Mod | Exc::TlbL { .. } | Exc::TlbS { .. })
    }
}

// Status (manual Figure 6-5, 6-6).
pub const SR_IE: u64 = 1 << 0;
pub const SR_EXL: u64 = 1 << 1;
pub const SR_ERL: u64 = 1 << 2;
pub const SR_KSU: u64 = 3 << 3;
pub const SR_UX: u64 = 1 << 5;
pub const SR_SX: u64 = 1 << 6;
pub const SR_KX: u64 = 1 << 7;
pub const SR_IM: u64 = 0xFF << 8;
pub const SR_TS: u64 = 1 << 21;
pub const SR_BEV: u64 = 1 << 22;
pub const SR_RE: u64 = 1 << 25;
pub const SR_FR: u64 = 1 << 26;
pub const SR_CU0: u64 = 1 << 28;
/// Bits 23, 21 (TS, read-only) and 19 do not take writes.
const SR_WRITABLE: u64 = 0xFF57_FFFF;

// Cause (manual Figure 6-7).
pub const CAUSE_BD: u64 = 1 << 31;
const CAUSE_CE_SHIFT: u32 = 28;
/// IP2: the RCP's interrupt line (MI_INTR & MI_MASK).
pub const CAUSE_IP2: u64 = 1 << 10;
/// IP7: the timer (Count = Compare).
pub const CAUSE_IP7: u64 = 1 << 15;
/// IP1:IP0, the software interrupts: the only Cause bits software writes.
const CAUSE_WRITABLE: u64 = 3 << 8;

/// PRId: Imp 0Bh (the VR4300 series, manual 5.4.5); revision 2.2.
pub const PRID_VALUE: u64 = 0x0000_0B22;
/// Config (manual 5.4.6): EC = 111b (PClock = MasterClock x 1.5, the N64's 62.5 MHz to
/// 93.75 MHz), EP = 0, bits 23:16 = 00000110b, BE = 1, bits 14:4 = 11001000110b, CU = 0, K0 = 3
/// (K0 and CU are not initialized by reset; 3 is a cacheable kseg0).
pub const CONFIG_RESET: u64 = 0x7006_E463;
/// EP, BE, CU and K0 take writes.
const CONFIG_WRITABLE: u64 = 0x0F00_800F;

/// The register numbers.
pub mod reg {
    pub const INDEX: usize = 0;
    pub const RANDOM: usize = 1;
    pub const ENTRY_LO0: usize = 2;
    pub const ENTRY_LO1: usize = 3;
    pub const CONTEXT: usize = 4;
    pub const PAGE_MASK: usize = 5;
    pub const WIRED: usize = 6;
    pub const BAD_VADDR: usize = 8;
    pub const COUNT: usize = 9;
    pub const ENTRY_HI: usize = 10;
    pub const COMPARE: usize = 11;
    pub const STATUS: usize = 12;
    pub const CAUSE: usize = 13;
    pub const EPC: usize = 14;
    pub const PRID: usize = 15;
    pub const CONFIG: usize = 16;
    pub const LL_ADDR: usize = 17;
    pub const WATCH_LO: usize = 18;
    pub const WATCH_HI: usize = 19;
    pub const X_CONTEXT: usize = 20;
    pub const PARITY_ERROR: usize = 26;
    pub const CACHE_ERROR: usize = 27;
    pub const TAG_LO: usize = 28;
    pub const TAG_HI: usize = 29;
    pub const ERROR_EPC: usize = 30;
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Cop0 {
    pub index: u64,
    pub entry_lo0: u64,
    pub entry_lo1: u64,
    pub context: u64,
    pub page_mask: u64,
    pub wired: u64,
    pub bad_vaddr: u64,
    /// Count is kept as half the CPU cycles since `count_base` (it ticks at PClock / 2).
    pub count: u32,
    /// Half-cycles: the odd PClock not yet counted.
    pub count_half: bool,
    pub entry_hi: u64,
    pub compare: u32,
    pub status: u64,
    pub cause: u64,
    pub epc: u64,
    pub config: u64,
    pub ll_addr: u64,
    pub watch_lo: u64,
    pub watch_hi: u64,
    pub x_context: u64,
    pub parity_error: u64,
    pub tag_lo: u64,
    pub tag_hi: u64,
    pub error_epc: u64,
    /// Random counts down from 31 to Wired, once per instruction.
    pub random: u64,
    /// The last value written to any COP0 register: the reserved registers (7, 21-25, 31) read
    /// it back. To be confirmed against the test ROMs (COMPAT "COP0").
    pub latch: u64,
}

impl Default for Cop0 {
    fn default() -> Cop0 {
        Cop0 {
            index: 0,
            entry_lo0: 0,
            entry_lo1: 0,
            context: 0,
            page_mask: 0,
            wired: 0,
            bad_vaddr: 0,
            count: 0,
            count_half: false,
            entry_hi: 0,
            compare: 0,
            // Cold reset (manual "Status on Reset"): ERL = BEV = 1, TS = RP = SR = 0.
            status: SR_ERL | SR_BEV,
            cause: 0,
            epc: 0,
            config: CONFIG_RESET,
            ll_addr: 0,
            watch_lo: 0,
            watch_hi: 0,
            x_context: 0,
            parity_error: 0,
            tag_lo: 0,
            tag_hi: 0,
            error_epc: 0,
            random: 31,
            latch: 0,
        }
    }
}

impl Cop0 {
    /// Kernel mode: KSU = 00, or EXL, or ERL.
    #[inline]
    pub fn kernel(&self) -> bool {
        self.mode() == 0
    }

    /// KSU as the effective mode: 0 kernel, 1 supervisor, 2 user (EXL/ERL force kernel).
    #[inline]
    pub fn mode(&self) -> u32 {
        if self.status & (SR_EXL | SR_ERL) != 0 { 0 } else { ((self.status & SR_KSU) >> 3) as u32 }
    }

    /// Reverse endian: Status.RE in user mode. Data then reads as little-endian, which on the
    /// big-endian bus is an XOR of the address's low bits; fetch swaps words (nemu64-test).
    #[inline]
    pub fn reverse_endian(&self) -> bool {
        self.status & SR_RE != 0 && self.mode() == 2
    }

    /// Status.CUn.
    #[inline]
    pub fn cu(&self, n: u32) -> bool {
        self.status & (SR_CU0 << n) != 0
    }

    /// Whether coprocessor `n` may be used now: CU0 is implied in kernel mode.
    #[inline]
    pub fn cop_usable(&self, n: u32) -> bool {
        self.cu(n) || (n == 0 && self.mode() == 0)
    }

    #[inline]
    pub fn fr(&self) -> bool {
        self.status & SR_FR != 0
    }

    /// The ASID in EntryHi.
    #[inline]
    pub fn asid(&self) -> u8 {
        self.entry_hi as u8
    }

    /// Drives IP2 from the RCP's interrupt line.
    #[inline]
    pub fn set_ip2(&mut self, on: bool) {
        if on {
            self.cause |= CAUSE_IP2;
        } else {
            self.cause &= !CAUSE_IP2;
        }
    }

    /// An interrupt is taken when IE = 1, EXL = ERL = 0 and a pending IP is unmasked.
    #[inline]
    pub fn interrupt_pending(&self) -> bool {
        self.status & (SR_IE | SR_EXL | SR_ERL) == SR_IE && self.status & self.cause & SR_IM != 0
    }

    /// Advances Count by `cycles` PClocks (Count runs at half PClock); IP7 rises when Count
    /// passes through Compare.
    #[inline]
    pub fn tick(&mut self, cycles: u32) {
        let total = cycles + self.count_half as u32;
        self.count_half = total & 1 != 0;
        let n = total >> 1;
        if n == 0 {
            return;
        }
        let before = self.count;
        self.count = before.wrapping_add(n);
        // Compare is hit when it lies in (before, before + n].
        if self.compare.wrapping_sub(before).wrapping_sub(1) < n {
            self.cause |= CAUSE_IP7;
        }
    }

    /// Random steps down once per instruction, wrapping from Wired to 31.
    #[inline]
    pub fn step_random(&mut self) {
        // A 6-bit down-counter that reloads 31 on reaching Wired; with Wired above 31 it never
        // does, and wraps through 0-63 (nemu64-test).
        self.random = if self.random == self.wired { 31 } else { self.random.wrapping_sub(1) & 63 };
    }

    /// `n` calls of `step_random` at once.
    pub fn advance_random(&mut self, mut n: u64) {
        let w = self.wired;
        // Steps until Random lands on Wired; the step after that reloads 31.
        let to_wired = self.random.wrapping_sub(w) & 63;
        if n <= to_wired {
            self.random = self.random.wrapping_sub(n) & 63;
            return;
        }
        n -= to_wired + 1;
        // From 31 the cycle is 31 down to Wired, then the reload.
        n %= (31u64.wrapping_sub(w) & 63) + 1;
        self.random = 31u64.wrapping_sub(n) & 63;
    }

    /// The most PClocks `tick` can be given without IP7 rising (Count reaching Compare).
    pub fn pclocks_before_compare(&self) -> u64 {
        let increments = self.compare.wrapping_sub(self.count).wrapping_sub(1) as u64;
        2 * increments + 1 - self.count_half as u64
    }

    /// MFC0 / DMFC0.
    pub fn read(&self, r: usize) -> u64 {
        use reg::*;
        match r {
            INDEX => self.index,
            RANDOM => self.random,
            ENTRY_LO0 => self.entry_lo0,
            ENTRY_LO1 => self.entry_lo1,
            CONTEXT => self.context,
            PAGE_MASK => self.page_mask,
            WIRED => self.wired,
            BAD_VADDR => self.bad_vaddr,
            COUNT => self.count as u64,
            ENTRY_HI => self.entry_hi,
            COMPARE => self.compare as u64,
            STATUS => self.status,
            CAUSE => self.cause,
            EPC => self.epc,
            PRID => PRID_VALUE,
            CONFIG => self.config,
            LL_ADDR => self.ll_addr,
            WATCH_LO => self.watch_lo,
            WATCH_HI => self.watch_hi,
            X_CONTEXT => self.x_context,
            PARITY_ERROR => self.parity_error,
            CACHE_ERROR => 0,
            TAG_LO => self.tag_lo,
            TAG_HI => self.tag_hi,
            ERROR_EPC => self.error_epc,
            _ => self.latch,
        }
    }

    /// MTC0 / DMTC0: both transfer the whole 64-bit GPR (nemu64-test: MTC0 sets the upper
    /// bits of EPC, Context, XContext and the reserved registers' latch too).
    pub fn write(&mut self, r: usize, v: u64) {
        use reg::*;
        self.latch = v;
        match r {
            // P (bit 31) takes writes too (nemu64-test).
            INDEX => self.index = v & 0x8000_003F,
            ENTRY_LO0 => self.entry_lo0 = v & 0x3FFF_FFFF,
            ENTRY_LO1 => self.entry_lo1 = v & 0x3FFF_FFFF,
            // PTEBase takes writes; BadVPN2 (22:4) is the hardware's.
            CONTEXT => self.context = (v & !0x7F_FFFF) | (self.context & 0x7F_FFF0),
            PAGE_MASK => self.page_mask = v & 0x01FF_E000,
            WIRED => {
                self.wired = v & 0x3F;
                self.random = 31;
            }
            COUNT => {
                self.count = v as u32;
                self.count_half = false;
            }
            // R (63:62), VPN2 (39:13), ASID (7:0).
            ENTRY_HI => self.entry_hi = v & 0xC000_00FF_FFFF_E0FF,
            COMPARE => {
                self.compare = v as u32;
                self.cause &= !CAUSE_IP7;
            }
            STATUS => self.status = (self.status & !SR_WRITABLE) | (v & SR_WRITABLE),
            CAUSE => self.cause = (self.cause & !CAUSE_WRITABLE) | (v & CAUSE_WRITABLE),
            EPC => self.epc = v,
            CONFIG => self.config = (self.config & !CONFIG_WRITABLE) | (v & CONFIG_WRITABLE),
            LL_ADDR => self.ll_addr = v as u32 as u64,
            WATCH_LO => self.watch_lo = v as u32 as u64 & 0xFFFF_FFFB,
            WATCH_HI => self.watch_hi = v & 0xF,
            // PTEBase (63:33) takes writes; R and BadVPN2 are the hardware's.
            X_CONTEXT => self.x_context = (v & !0x1_FFFF_FFFF) | (self.x_context & 0x1_FFFF_FFF0),
            PARITY_ERROR => self.parity_error = v & 0xFF,
            // TagLo keeps 32 bits; TagHi reads 0 whatever is written (nemu64-test).
            TAG_LO => self.tag_lo = v & 0xFFFF_FFFF,
            TAG_HI => self.tag_hi = 0,
            ERROR_EPC => self.error_epc = v,
            _ => {}
        }
    }

    /// Exception entry for everything but reset and NMI (manual Figures 6-14, 6-15). `pc` is
    /// the faulting instruction (or the branch, when `delay`). Returns the vector.
    pub fn enter(&mut self, exc: Exc, pc: u64, delay: bool) -> u64 {
        let refill = matches!(exc, Exc::TlbL { refill: true } | Exc::TlbS { refill: true });
        let exl = self.status & SR_EXL != 0;
        if !exl {
            if delay {
                self.cause |= CAUSE_BD;
                self.epc = pc.wrapping_sub(4);
            } else {
                self.cause &= !CAUSE_BD;
                self.epc = pc;
            }
        }
        let ce = match exc {
            Exc::CpU(n) | Exc::RiCop(n) => n as u64,
            _ => 0,
        };
        self.cause = (self.cause & !(0x1F << 2) & !(3 << CAUSE_CE_SHIFT)) | (exc.code() << 2) | (ce << CAUSE_CE_SHIFT);
        self.status |= SR_EXL;
        let offset = if refill && !exl {
            // XTLB refill at 080h when the faulting mode has 64-bit addressing.
            if self.addressing_64() { 0x080 } else { 0x000 }
        } else {
            0x180
        };
        let base: u64 = if self.status & SR_BEV != 0 { 0xFFFF_FFFF_BFC0_0200 } else { 0xFFFF_FFFF_8000_0000 };
        base + offset
    }

    /// The faulting mode's 64-bit addressing bit (KX, SX or UX).
    fn addressing_64(&self) -> bool {
        let bit = match (self.status & SR_KSU) >> 3 {
            0 => SR_KX,
            1 => SR_SX,
            _ => SR_UX,
        };
        self.status & bit != 0
    }

    /// Records a faulting virtual address, for TLB exceptions and address errors alike:
    /// BadVAddr, Context and XContext's BadVPN2 (krom's CPUTest/Exceptions/Unaligned), and
    /// EntryHi's VPN2 and R with the current ASID (nemu64-test's 64-bit address errors).
    pub fn set_bad_vaddr(&mut self, vaddr: u64) {
        self.bad_vaddr = vaddr;
        self.context = (self.context & !0x7F_FFF0) | ((vaddr >> 13) & 0x7_FFFF) << 4;
        self.x_context = (self.x_context & !0x1_FFFF_FFF0) | ((vaddr >> 13) & 0x7FF_FFFF) << 4 | ((vaddr >> 62) & 3) << 31;
        self.entry_hi = (vaddr & 0xC000_00FF_FFFF_E000) | (self.entry_hi & 0xFF);
    }

    /// ERET: returns the PC to resume at and leaves the error or exception level.
    pub fn eret(&mut self) -> u64 {
        if self.status & SR_ERL != 0 {
            self.status &= !SR_ERL;
            self.error_epc
        } else {
            self.status &= !SR_EXL;
            self.epc
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_random_matches_stepping() {
        for wired in 0..64 {
            for random in 0..64 {
                for n in [0, 1, 2, 3, 31, 32, 33, 63, 64, 65, 100, 1000, 12345] {
                    let mut a = Cop0 { wired, random, ..Cop0::default() };
                    let mut b = a.clone();
                    for _ in 0..n {
                        a.step_random();
                    }
                    b.advance_random(n);
                    assert_eq!(a.random, b.random, "wired {wired} random {random} n {n}");
                }
            }
        }
    }

    #[test]
    fn pclocks_before_compare_is_exact() {
        for (count, compare, half) in [(0, 1, false), (0, 1, true), (5, 9, false), (5, 9, true), (7, 8, true), (u32::MAX, 3, true)] {
            let c = Cop0 { count, compare, count_half: half, ..Cop0::default() };
            let k = c.pclocks_before_compare();
            let mut a = c.clone();
            a.tick(k as u32);
            assert_eq!(a.cause & CAUSE_IP7, 0, "{count} {compare} {half}");
            let mut b = c.clone();
            b.tick(k as u32 + 1);
            assert_ne!(b.cause & CAUSE_IP7, 0, "{count} {compare} {half}");
        }
    }
}
