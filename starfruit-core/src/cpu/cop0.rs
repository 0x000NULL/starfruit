//! COP0, the system control coprocessor (psx-spx "COP0 - Register Summary", "Exception Handling").

/// An exception and its CAUSE.ExcCode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exc {
    Int,
    AdEL,
    AdES,
    Ibe,
    Dbe,
    Syscall,
    Break,
    Ri,
    /// Coprocessor unusable, with the coprocessor number (CAUSE.CE).
    CpU(u32),
    Ov,
}

impl Exc {
    pub fn code(self) -> u32 {
        match self {
            Exc::Int => 0x00,
            Exc::AdEL => 0x04,
            Exc::AdES => 0x05,
            Exc::Ibe => 0x06,
            Exc::Dbe => 0x07,
            Exc::Syscall => 0x08,
            Exc::Break => 0x09,
            Exc::Ri => 0x0A,
            Exc::CpU(_) => 0x0B,
            Exc::Ov => 0x0C,
        }
    }
}

pub const SR_IEC: u32 = 1 << 0;
pub const SR_KUC: u32 = 1 << 1;
pub const SR_ISC: u32 = 1 << 16;
pub const SR_BEV: u32 = 1 << 22;
/// SR bits that read back 0 (6-7, 20-21, 23-27).
const SR_ZERO: u32 = 0xC0 | 0x30_0000 | 0x0F80_0000;
pub const CAUSE_BD: u32 = 1 << 31;
pub const CAUSE_BT: u32 = 1 << 30;
const CAUSE_CE: u32 = 3 << 28;
/// CAUSE bit 10: the interrupt controller's line.
pub const CAUSE_IP2: u32 = 1 << 10;
/// PRID of the CXD8606CQ (psx-spx).
pub const PRID: u32 = 0x0000_0002;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Cop0 {
    pub sr: u32,
    pub cause: u32,
    pub epc: u32,
    pub badvaddr: u32,
    /// cop0r6, the target of the taken branch whose delay slot faulted.
    pub tar: u32,
    pub bpc: u32,
    pub bda: u32,
    pub dcic: u32,
    pub bdam: u32,
    pub bpcm: u32,
}

impl Default for Cop0 {
    fn default() -> Cop0 {
        // Power-on: kernel mode, interrupts off, boot exception vectors.
        Cop0 { sr: SR_BEV, cause: 0, epc: 0, badvaddr: 0, tar: 0, bpc: 0, bda: 0, dcic: 0, bdam: 0, bpcm: 0 }
    }
}

impl Cop0 {
    #[inline]
    pub fn user_mode(&self) -> bool {
        self.sr & SR_KUC != 0
    }

    /// SR.CUn.
    #[inline]
    pub fn cu(&self, n: u32) -> bool {
        self.sr & (1 << (28 + n)) != 0
    }

    /// Coprocessor `n`'s instructions may run (COP0 always in kernel mode).
    #[inline]
    pub fn cop_usable(&self, n: u32) -> bool {
        self.cu(n) || (n == 0 && !self.user_mode())
    }

    #[inline]
    pub fn cache_isolated(&self) -> bool {
        self.sr & SR_ISC != 0
    }

    #[inline]
    pub fn set_irq_line(&mut self, on: bool) {
        if on {
            self.cause |= CAUSE_IP2;
        } else {
            self.cause &= !CAUSE_IP2;
        }
    }

    /// IEc set and a pending CAUSE.IP bit (8-10) unmasked by SR.Im.
    #[inline]
    pub fn interrupt_pending(&self) -> bool {
        self.sr & SR_IEC != 0 && self.sr & self.cause & 0x700 != 0
    }

    /// MFC0. `None` for the registers that raise a reserved instruction (0-2, 4, 10).
    pub fn read(&self, r: usize) -> Option<u32> {
        Some(match r {
            3 => self.bpc,
            5 => self.bda,
            6 => self.tar,
            7 => self.dcic,
            8 => self.badvaddr,
            9 => self.bdam,
            11 => self.bpcm,
            12 => self.sr,
            13 => self.cause,
            14 => self.epc,
            15 => PRID,
            0..=2 | 4 | 10 => return None,
            _ => 0, // r16-r31: "garbage"
        })
    }

    /// MTC0. Read-only registers ignore the write; CAUSE takes only bits 8-9.
    pub fn write(&mut self, r: usize, v: u32) {
        match r {
            3 => self.bpc = v,
            5 => self.bda = v,
            7 => self.dcic = v,
            9 => self.bdam = v,
            11 => self.bpcm = v,
            12 => self.sr = v & !SR_ZERO,
            13 => self.cause = (self.cause & !0x300) | (v & 0x300),
            _ => {}
        }
    }

    /// RFE: IEp/KUp to IEc/KUc, IEo/KUo to IEp/KUp; IEo/KUo stay.
    pub fn rfe(&mut self) {
        self.sr = (self.sr & !0xF) | ((self.sr >> 2) & 0xF);
    }

    /// BadVaddr is updated only by address errors.
    pub fn badvaddr_on(&mut self, exc: Exc, addr: u32) {
        if matches!(exc, Exc::AdEL | Exc::AdES) {
            self.badvaddr = addr;
        }
    }

    /// Enters an exception raised by the instruction at `pc` and returns the vector. CE changes
    /// only for a coprocessor-unusable exception (psx-spx: other exceptions leave it unchanged).
    pub fn enter(&mut self, exc: Exc, pc: u32, delay: bool, taken: bool, target: u32) -> u32 {
        let mut c = (self.cause & !(CAUSE_BD | CAUSE_BT | 0x7C)) | exc.code() << 2;
        if let Exc::CpU(n) = exc {
            c = (c & !CAUSE_CE) | (n & 3) << 28;
        }
        if delay {
            self.epc = pc.wrapping_sub(4);
            c |= CAUSE_BD;
            if taken {
                c |= CAUSE_BT;
                self.tar = target;
            }
        } else {
            self.epc = pc;
        }
        self.cause = c;
        self.sr = (self.sr & !0x3F) | ((self.sr << 2) & 0x3F);
        if self.sr & SR_BEV != 0 { super::VEC_GENERAL_BEV } else { super::VEC_GENERAL }
    }
}
