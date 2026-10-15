//! The VR4300 interpreter (NEC VR4300 user's manual; MIPS III). Grown from Fig's R3000A
//! interpreter (docs/CLEAN-ROOM.md "The copy of Fig's CPU").
//!
//! Pipeline model, as in Fig: `pc` is the instruction about to run and `next_pc` the one after
//! it, so a branch only rewrites `next_pc` and its delay slot runs next; `delay_slot` says the
//! instruction at `pc` is in one (for Cause.BD and EPC). A branch-likely that is not taken skips
//! its delay slot. Unlike the R3000A there is no load delay slot.
//!
//! Registers are 64 bits. 32-bit operations sign-extend their results. Addresses are translated
//! in 32-bit mode only: the low 32 bits of the effective address, sign-extended, select the
//! segment (kuseg, kseg0, kseg1, ksseg, kseg3). 64-bit addressing (KX/SX/UX) is not implemented
//! (COMPAT "VR4300").
//!
//! Time: each instruction costs one PClock (93.75 MHz) plus whatever the bus adds; Count runs
//! at half that rate.

pub mod block;
pub mod cop0;
pub mod cop1;
pub mod disasm;
pub mod tlb;

use cop0::{Cop0, Exc};
use cop1::{Fpu, FpuResult};
use tlb::{Lookup, Tlb};

/// Register numbers by their MIPS ABI names.
pub mod reg {
    pub const AT: usize = 1;
    pub const V0: usize = 2;
    pub const A0: usize = 4;
    pub const A1: usize = 5;
    pub const A2: usize = 6;
    pub const A3: usize = 7;
    pub const T0: usize = 8;
    pub const S3: usize = 19;
    pub const S4: usize = 20;
    pub const S5: usize = 21;
    pub const S6: usize = 22;
    pub const S7: usize = 23;
    pub const K0: usize = 26;
    pub const K1: usize = 27;
    pub const GP: usize = 28;
    pub const SP: usize = 29;
    pub const FP: usize = 30;
    pub const RA: usize = 31;
}

/// An access size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Byte = 1,
    Half = 2,
    Word = 4,
    Dword = 8,
}

/// A bus error (DBE on data, IBE on fetch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusError;

/// What the CPU sees outside itself, by physical address (bits 31:0 of the 32-bit physical
/// space; the VR4300 drives 32 address bits).
pub trait Bus {
    /// A load: the value in the low `size` bytes, from an address aligned to `size`.
    fn read(&mut self, paddr: u32, size: Size) -> Result<u64, BusError>;
    /// A store of the low `size` bytes of `value` to an address aligned to `size`.
    fn write(&mut self, paddr: u32, value: u64, size: Size) -> Result<(), BusError>;
    /// An instruction word.
    fn fetch(&mut self, paddr: u32) -> Result<u32, BusError> {
        self.read(paddr, Size::Word).map(|v| v as u32)
    }
    /// Time passes (PClocks).
    fn tick(&mut self, _cycles: u32) {}
    /// The RCP's interrupt line (MI_INTR & MI_MASK != 0), wired to Cause.IP2.
    fn irq(&self) -> bool {
        false
    }
    /// PClocks the accesses since the last call stalled the CPU (uncached I/O waits).
    fn take_stall(&mut self) -> u32 {
        0
    }
    /// `n` bytes of RDRAM at `paddr` as plain bytes, when reading them is exactly a read of these
    /// bytes with no side effects, stall or wait: instruction fetches then read them directly.
    fn ram_bytes(&self, _paddr: u32, _n: usize) -> Option<&[u8]> {
        None
    }
    /// `n` bytes of RDRAM at `paddr` to store into, when a store there is exactly a write of
    /// these bytes with no other effect (after waiting for whatever may still write them).
    fn ram_mut(&mut self, _paddr: u32, _n: usize) -> Option<&mut [u8]> {
        None
    }
}

/// The last instruction page translated: valid while Status's translation bits, the ASID and
/// the TLB are what they were when it was filled (every input of `translate` for a fetch).
#[derive(Clone, Copy)]
struct FetchPage {
    vpage: u64,
    ppage: u32,
    /// Status's `FETCH_BITS` when it was filled.
    status: u64,
    asid: u8,
    tlb: u32,
}

/// What of Status a fetch's translation reads: the mode (EXL, ERL, KSU), the 64-bit addressing
/// bits (KX, SX, UX) and RE. The interrupt bits (IE, IM), which libultra flips around every
/// critical section, leave the fetch page as it is.
const FETCH_BITS: u64 = cop0::SR_EXL | cop0::SR_ERL | cop0::SR_KSU | cop0::SR_UX | cop0::SR_SX | cop0::SR_KX | cop0::SR_RE;

impl Default for FetchPage {
    fn default() -> FetchPage {
        // Never matches: no fetch address has these bits (fetches are 4-aligned, vpage is >> 12).
        FetchPage { vpage: u64::MAX, ppage: 0, status: 0, asid: 0, tlb: 0 }
    }
}

/// What an access is for (selects the exception codes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Fetch,
    Load,
    Store,
}

#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Cpu {
    /// r0-r31; r0 reads as zero.
    pub r: [u64; 32],
    pub hi: u64,
    pub lo: u64,
    /// The instruction about to execute, and the one after it.
    pub pc: u64,
    pub next_pc: u64,
    /// The instruction at `pc` is in a branch delay slot.
    pub delay_slot: bool,
    /// LL/SC's link bit.
    pub ll_bit: bool,
    /// COP2's one 64-bit latch: every COP2 move reads and writes it (nemu64-test).
    pub cop2_latch: u64,
    pub cop0: Cop0,
    pub tlb: Tlb,
    pub fpu: Fpu,
    /// Instructions retired.
    pub retired: u64,
    /// Of those, the idle loop's accounted for by `skip_idle` (the bench's profile).
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub idle_retired: u64,
    #[cfg_attr(feature = "savestate", serde(skip))]
    cur: Cur,
    /// PClocks the instruction now executing stalls the pipeline beyond its one cycle.
    #[cfg_attr(feature = "savestate", serde(skip))]
    stall: u32,
    #[cfg_attr(feature = "savestate", serde(skip))]
    fetch_page: FetchPage,
    /// False for the reference interpreter: no fetch-page cache (`N64::reference`).
    #[cfg_attr(feature = "savestate", serde(skip, default = "yes"))]
    pub cached: bool,
    /// The address of the last `beq x,x,-1` executed: a candidate idle loop (`N64::idle`).
    #[cfg_attr(feature = "savestate", serde(skip, default = "never"))]
    pub idle_hint: u64,
    /// The target of the last short backward branch taken: a candidate fixed-point loop
    /// (`N64::spin`), and whether it was tried and found not to be one (not tried again until
    /// another loop's branch moves the hint).
    #[cfg_attr(feature = "savestate", serde(skip, default = "never"))]
    pub spin_hint: u64,
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub spin_tried: bool,
    /// Loop starts found not to be fixed-point loops this field: the hint skips them, so nested
    /// loops that take turns do not each get tried again at every turn (`N64::run_frame` clears
    /// it every field, so code loaded over them is looked at again).
    #[cfg_attr(feature = "savestate", serde(skip, default = "no_rejects"))]
    pub spin_rejects: [u64; 8],
    /// Of `retired`, those the block executor ran (the bench's profile).
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub block_retired: u64,

    /// Exceptions raised so far (the block executor stops at one).
    #[cfg_attr(feature = "savestate", serde(skip))]
    raised: u64,
    /// The block executor's cache (`block`).
    #[cfg_attr(feature = "savestate", serde(skip))]
    blocks: block::Blocks,
}

/// The longest fixed-point loop `N64::spin` looks at, in instructions (the branch's delay slot
/// included).
pub const SPIN_MAX: u32 = 16;

#[cfg(feature = "savestate")]
fn yes() -> bool {
    true
}

#[cfg(feature = "savestate")]
fn never() -> u64 {
    u64::MAX
}

fn no_rejects() -> [u64; 8] {
    [u64::MAX; 8]
}

/// The instruction now executing, for exceptions raised by it.
#[derive(Clone, Copy, Default)]
struct Cur {
    pc: u64,
    delay: bool,
}

/// The reset vector, sign-extended.
pub const RESET_VECTOR: u64 = 0xFFFF_FFFF_BFC0_0000;

impl Default for Cpu {
    fn default() -> Cpu {
        Cpu {
            r: [0; 32],
            hi: 0,
            lo: 0,
            pc: RESET_VECTOR,
            next_pc: RESET_VECTOR + 4,
            delay_slot: false,
            ll_bit: false,
            cop2_latch: 0,
            cop0: Cop0::default(),
            tlb: Tlb::default(),
            fpu: Fpu::default(),
            retired: 0,
            idle_retired: 0,
            cur: Cur::default(),
            stall: 0,
            fetch_page: FetchPage::default(),
            cached: true,
            idle_hint: u64::MAX,
            spin_hint: u64::MAX,
            spin_tried: false,
            spin_rejects: no_rejects(),
            block_retired: 0,
            raised: 0,
            blocks: block::Blocks::default(),
        }
    }
}

impl std::fmt::Debug for Cpu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cpu").field("pc", &format_args!("{:016x}", self.pc)).field("r", &self.r).finish_non_exhaustive()
    }
}

/// Sign-extends the low 32 bits.
#[inline(always)]
pub fn sx32(v: u64) -> u64 {
    v as u32 as i32 as i64 as u64
}

#[inline(always)]
fn sext16(v: u32) -> u64 {
    v as u16 as i16 as i64 as u64
}

impl Cpu {
    /// The address of the instruction executing now.
    pub fn cur_pc(&self) -> u64 {
        self.cur.pc
    }

    /// Sets the PC (sign-extended from 32 bits), with no branch pending.
    pub fn jump(&mut self, pc: u64) {
        self.pc = pc;
        self.next_pc = pc.wrapping_add(4);
        self.delay_slot = false;
    }

    #[inline(always)]
    fn set(&mut self, r: usize, v: u64) {
        self.r[r] = v;
        self.r[0] = 0;
    }

    #[inline(always)]
    fn set32(&mut self, r: usize, v: u32) {
        self.set(r, v as i32 as i64 as u64);
    }

    #[inline]
    fn branch(&mut self, taken: bool, target: u64) {
        self.delay_slot = true;
        if taken {
            self.next_pc = target;
            self.hint_spin(target);
        }
    }

    /// A taken branch to `target`: a short backward one moves the fixed-point loop hint.
    #[inline(always)]
    fn hint_spin(&mut self, target: u64) {
        if target != self.spin_hint && self.cur.pc.wrapping_sub(target) < 4 * SPIN_MAX as u64 && !self.spin_rejects.contains(&target) {
            self.spin_hint = target;
            self.spin_tried = false;
        }
    }

    /// The loop at the spin hint is not a fixed-point loop: not tried again this field.
    pub fn reject_spin(&mut self) {
        self.spin_tried = true;
        self.spin_rejects.rotate_right(1);
        self.spin_rejects[0] = self.spin_hint;
    }

    /// A branch-likely: when not taken, the delay slot is skipped.
    #[inline]
    fn branch_likely(&mut self, taken: bool, target: u64) {
        if taken {
            self.delay_slot = true;
            self.next_pc = target;
            self.hint_spin(target);
        } else {
            self.pc = self.next_pc;
            self.next_pc = self.pc.wrapping_add(4);
        }
    }

    /// Raises an exception for the instruction now executing.
    fn raise(&mut self, exc: Exc) {
        self.raised += 1;
        let Cur { pc, delay } = self.cur;
        let vector = self.cop0.enter(exc, pc, delay);
        self.jump(vector);
    }

    /// Raises an addressing exception, recording the faulting address.
    fn fault(&mut self, exc: Exc, vaddr: u64) {
        if exc.has_badvaddr() {
            self.cop0.set_bad_vaddr(vaddr);
        }
        self.raise(exc);
    }

    /// Whether 64-bit operations are allowed now: always in kernel mode, else per SX/UX.
    #[inline]
    fn ops64(&self) -> bool {
        match self.cop0.mode() {
            0 => true,
            1 => self.cop0.status & cop0::SR_SX != 0,
            _ => self.cop0.status & cop0::SR_UX != 0,
        }
    }

    /// Executes one instruction (or takes an interrupt).
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        self.cop0.step_random();
        self.cop0.set_ip2(bus.irq());
        let pc = self.pc;
        self.cur = Cur { pc, delay: self.delay_slot };
        self.delay_slot = false;
        self.pc = self.next_pc;
        self.next_pc = self.pc.wrapping_add(4);

        if self.cop0.interrupt_pending() {
            self.raise(Exc::Int);
        } else {
            match self.fetch(bus, pc) {
                Ok(op) => self.execute(bus, op),
                Err(exc) => self.fault(exc, pc),
            }
        }
        self.retired += 1;
        // One PCycle, plus the pipeline stalls (multiply/divide, FPU, uncached I/O).
        let n = 1 + std::mem::take(&mut self.stall) + bus.take_stall();
        self.cop0.tick(n);
        bus.tick(n);
    }

    /// Whether `pc` starts an idle loop: `beq x,x,-1` or `j` to itself (Paper Mario's idle
    /// thread) with a NOP in its delay slot, both words in plain RDRAM on the page the last
    /// fetch translated (the branch just ran from there). Either is two instructions of one
    /// PClock each that change nothing but the PC.
    pub fn idle_loop_at<B: Bus>(&self, bus: &B, pc: u64) -> bool {
        let f = self.fetch_page;
        if !(self.cached
            && pc >> 12 == f.vpage
            && (pc + 4) >> 12 == f.vpage
            && self.cop0.status & FETCH_BITS == f.status
            && self.cop0.asid() == f.asid
            && self.tlb.generation == f.tlb
            && !self.cop0.reverse_endian())
        {
            return false;
        }
        let p = (f.ppage | (pc as u32 & 0xFFF)) as usize;
        let Some(w) = bus.ram_bytes(p as u32, 8) else { return false };
        let op = u32::from_be_bytes(w[..4].try_into().unwrap());
        let slot = u32::from_be_bytes(w[4..].try_into().unwrap());
        let beq_self = op & 0xFC00_FFFF == 0x1000_FFFF && (op >> 21) & 31 == (op >> 16) & 31;
        // J's target keeps the delay slot's top 4 bits.
        let j_self = op >> 26 == 0x02 && (pc.wrapping_add(4) & !0x0FFF_FFFF) | ((op as u64 & 0x03FF_FFFF) << 2) == pc;
        p + 8 <= 0x03F0_0000 && (beq_self || j_self) && slot == 0
    }

    /// Whether the next instruction might read DMEM, IMEM or SP_PC, or write anything of the SP's
    /// or the DP's: before `N64::step` runs it while the RSP is ahead (`Rsp::sync`). True when
    /// that cannot be told cheaply (the word not in plain RDRAM, an address the TLB does not map
    /// now). It reads the semaphore (and DMA_BUSY beside it) too; reads of the SP's other
    /// registers and the DP's are fine (`rsp::local`).
    pub fn may_touch_rsp<B: Bus>(&self, bus: &B) -> bool {
        let pc = self.pc;
        if pc & 3 != 0 || self.cop0.reverse_endian() {
            return true;
        }
        let Some(p) = self.peek_paddr(pc, false) else { return true };
        let Some(w) = bus.ram_bytes(p, 4) else { return true };
        let op = u32::from_be_bytes(w.try_into().unwrap());
        let o = op >> 26;
        // loads 20h-27h, 30h-37h; stores 28h-2Eh, 38h-3Fh; CACHE (2Fh) reaches no device
        if o < 0x20 || o == 0x2F {
            return false;
        }
        let va = self.r[((op >> 21) & 31) as usize].wrapping_add(sext16(op & 0xFFFF));
        let store = matches!(o, 0x28..=0x2E | 0x38..=0x3F);
        let Some(a) = self.peek_paddr(va, store) else { return true };
        let a = a & !7;
        if store {
            (0x0400_0000..0x0410_0020).contains(&a)
        } else {
            (0x0400_0000..0x0404_0000).contains(&a) || a == 0x0404_0018 || (0x0408_0000..0x0410_0000).contains(&a)
        }
    }

    /// The physical address `va` translates to now, without side effects, for a 32-bit
    /// (sign-extended) address: KSEG0/KSEG1 in kernel mode, else the TLB. None when it would not
    /// translate (a miss, an invalid or clean page, an address error) or is not 32-bit.
    fn peek_paddr(&self, va: u64, store: bool) -> Option<u32> {
        if va != sx32(va) {
            return None;
        }
        let mode = self.cop0.mode();
        let v = va as u32;
        if mode == 0 && v >> 30 == 2 {
            return Some(v & 0x1FFF_FFFF);
        }
        if mode != 0 && v >= 0x8000_0000 {
            return None;
        }
        match self.tlb.translate(va, self.cop0.asid(), store) {
            Lookup::Hit { paddr, .. } => Some(paddr),
            _ => None,
        }
    }

    /// Whether the instruction at `pc` may be part of a fixed-point loop (`N64::spin`): fetched
    /// from plain RDRAM through the cached fetch page, and one of the integer ALU, compare,
    /// LUI and branch instructions (never a branch-and-link, a trap-on-overflow or a jump), or a
    /// load whose address, from the registers now, is unmapped (KSEG0/KSEG1) and in plain RDRAM
    /// proper (not the RDRAM registers, the cartridge, the RCP, the PIF or ISViewer). Everything
    /// else (stores, COP0/COP1/COP2, multiply/divide, LL/SC, CACHE, SYNC, syscalls) disqualifies.
    /// These read only GPRs, HI/LO and RDRAM, write only GPRs, and take one PClock.
    pub fn spin_op_ok<B: Bus>(&self, bus: &B, pc: u64) -> bool {
        let f = self.fetch_page;
        if !(self.cached
            && pc >> 12 == f.vpage
            && self.cop0.status & FETCH_BITS == f.status
            && self.cop0.asid() == f.asid
            && self.tlb.generation == f.tlb
            && !self.cop0.reverse_endian())
        {
            return false;
        }
        let p = f.ppage | (pc as u32 & 0xFFF);
        let Some(w) = bus.ram_bytes(p, 4) else { return false };
        let op = u32::from_be_bytes(w.try_into().unwrap());
        let load = |size: usize| {
            let base = self.r[((op >> 21) & 31) as usize];
            let va = base.wrapping_add(sext16(op));
            // 32-bit KSEG0/KSEG1: sign-extended 8000_0000h-BFFF_FFFFh.
            va == sx32(va) && (va as u32) >> 30 == 2 && bus.ram_bytes(va as u32 & 0x1FFF_FFFF, size).is_some()
        };
        match op >> 26 {
            0x00 => matches!(
                op & 63,
                0x00 | 0x02 | 0x03 | 0x04 | 0x06 | 0x07 | 0x10 | 0x12 | 0x14 | 0x16 | 0x17 | 0x21 | 0x23 | 0x24 | 0x25 | 0x26 | 0x27 | 0x2A | 0x2B | 0x2D | 0x2F | 0x38 | 0x3A | 0x3B | 0x3C | 0x3E | 0x3F
            ),
            0x01 => matches!((op >> 16) & 31, 0x00..=0x03),
            0x04..=0x07 | 0x09..=0x0F | 0x14..=0x17 | 0x19 => true,
            0x20 | 0x24 => load(1),
            0x21 | 0x25 => load(2),
            0x23 | 0x27 => load(4),
            0x37 => load(8),
            _ => false,
        }
    }

    /// Accounts for `n` instructions of a fixed-point loop (`N64::spin`) that came back to its
    /// start with nothing changed: exactly as `step` would have run them, one PClock each, with
    /// no interrupt taken (the caller checked); the registers, PC and the last instruction stay.
    pub fn skip_spin(&mut self, n: u64) {
        self.cop0.advance_random(n);
        self.cop0.tick(n as u32);
        self.retired += n;
        self.idle_retired += n;
    }

    /// Accounts for `n` instructions of the idle loop at `pc` (with no branch pending), exactly
    /// as `step` would have run them: one PClock each, no interrupt taken (the caller checked).
    pub fn skip_idle(&mut self, n: u64) {
        let p = self.pc;
        self.cop0.advance_random(n);
        self.cop0.tick(n as u32);
        self.retired += n;
        self.idle_retired += n;
        if n & 1 == 0 {
            self.cur = Cur { pc: p.wrapping_add(4), delay: true };
        } else {
            self.cur = Cur { pc: p, delay: false };
            self.pc = p.wrapping_add(4);
            self.next_pc = p;
            self.delay_slot = true;
        }
    }

    // ---- address translation -----------------------------------------------------------------

    /// Translates a virtual address (manual 5.2). In 32-bit addressing (KX/SX/UX clear for
    /// the mode) the address must be a sign-extended 32-bit value, else an address error; in
    /// 64-bit addressing the 64-bit segments apply. Returns the physical address.
    #[inline]
    fn translate(&mut self, vaddr: u64, access: Access) -> Result<u32, Exc> {
        let mode = self.cop0.mode();
        let adr = || if access == Access::Store { Exc::AdES } else { Exc::AdEL };
        let a64 = match mode {
            0 => self.cop0.status & cop0::SR_KX != 0,
            1 => self.cop0.status & cop0::SR_SX != 0,
            _ => self.cop0.status & cop0::SR_UX != 0,
        };
        if !a64 || vaddr == sx32(vaddr) {
            if vaddr != sx32(vaddr) {
                return Err(adr());
            }
            let v = vaddr as u32;
            return match v >> 29 {
                // kseg0 / kseg1 (ckseg0 / ckseg1): unmapped, kernel only.
                4 | 5 if mode == 0 => Ok(v & 0x1FFF_FFFF),
                4 | 5 => Err(adr()),
                // ksseg: supervisor or kernel.
                6 if mode == 2 => Err(adr()),
                // kseg3: kernel only.
                7 if mode != 0 => Err(adr()),
                // A user or supervisor access above kuseg in 32-bit mode.
                _ if v >= 0x8000_0000 && mode == 2 => Err(adr()),
                _ => self.tlb_lookup(vaddr, access),
            };
        }
        // 64-bit segments (the compatibility ones were handled above).
        match vaddr >> 62 {
            // xkuseg / xsuseg / xuseg: 40 bits.
            0 if vaddr < 1 << 40 => self.tlb_lookup(vaddr, access),
            // xksseg / xsseg.
            1 if mode != 2 && vaddr & 0x3FFF_FFFF_FFFF_FFFF < 1 << 40 => self.tlb_lookup(vaddr, access),
            // xkphys: unmapped; bits 58:32 must be clear.
            2 if mode == 0 && vaddr & 0x07FF_FFFF_0000_0000 == 0 => Ok(vaddr as u32),
            // xkseg.
            3 if mode == 0 && vaddr & 0x3FFF_FFFF_FFFF_FFFF <= 0x00FF_7FFF_FFFF => self.tlb_lookup(vaddr, access),
            _ => Err(adr()),
        }
    }

    #[inline]
    fn tlb_lookup(&mut self, vaddr: u64, access: Access) -> Result<u32, Exc> {
        let store = access == Access::Store;
        match self.tlb.translate(vaddr, self.cop0.asid(), store) {
            Lookup::Hit { paddr, .. } => Ok(paddr),
            Lookup::Miss => Err(if store { Exc::TlbS { refill: true } } else { Exc::TlbL { refill: true } }),
            Lookup::Invalid => Err(if store { Exc::TlbS { refill: false } } else { Exc::TlbL { refill: false } }),
            Lookup::Modified => Err(Exc::Mod),
        }
    }

    /// Fetches the instruction at `pc`.
    #[inline]
    fn fetch<B: Bus>(&mut self, bus: &mut B, pc: u64) -> Result<u32, Exc> {
        if pc & 3 != 0 {
            return Err(Exc::AdEL);
        }
        let f = self.fetch_page;
        let paddr = if self.cached
            && pc >> 12 == f.vpage
            && self.cop0.status & FETCH_BITS == f.status
            && self.cop0.asid() == f.asid
            && self.tlb.generation == f.tlb
        {
            f.ppage | (pc as u32 & 0xFFF)
        } else {
            let paddr = self.translate(pc, Access::Fetch)?;
            self.fetch_page = FetchPage {
                vpage: pc >> 12,
                ppage: paddr & !0xFFF,
                status: self.cop0.status & FETCH_BITS,
                asid: self.cop0.asid(),
                tlb: self.tlb.generation,
            };
            paddr
        };
        let paddr = if self.cop0.reverse_endian() { paddr ^ 4 } else { paddr };
        if paddr < 0x03F0_0000
            && let Some(w) = bus.ram_bytes(paddr, 4)
        {
            return Ok(u32::from_be_bytes(w.try_into().unwrap()));
        }
        bus.fetch(paddr).map_err(|_| Exc::Ibe)
    }

    /// The physical address bits a reverse-endian access of `size` flips (none otherwise).
    #[inline]
    fn re_xor(&self, size: Size) -> u32 {
        if self.cop0.reverse_endian() { 8 - size as u32 } else { 0 }
    }

    /// A load of `size` bytes from an aligned address.
    #[inline]
    fn load<B: Bus>(&mut self, bus: &mut B, vaddr: u64, size: Size) -> Result<u64, Exc> {
        if vaddr & (size as u64 - 1) != 0 {
            return Err(Exc::AdEL);
        }
        let paddr = self.translate(vaddr, Access::Load)? ^ self.re_xor(size);
        bus.read(paddr, size).map_err(|_| Exc::Dbe)
    }

    #[inline]
    fn store<B: Bus>(&mut self, bus: &mut B, vaddr: u64, value: u64, size: Size) -> Result<(), Exc> {
        if vaddr & (size as u64 - 1) != 0 {
            return Err(Exc::AdES);
        }
        let paddr = self.translate(vaddr, Access::Store)? ^ self.re_xor(size);
        bus.write(paddr, value, size).map_err(|_| Exc::Dbe)
    }

    /// Loads into `rt`, extended by `ext`, or faults.
    #[inline]
    fn do_load<B: Bus>(&mut self, bus: &mut B, vaddr: u64, size: Size, rt: usize, ext: impl Fn(u64) -> u64) {
        match self.load(bus, vaddr, size) {
            Ok(v) => self.set(rt, ext(v)),
            Err(e) => self.fault(e, vaddr),
        }
    }

    #[inline]
    fn do_store<B: Bus>(&mut self, bus: &mut B, vaddr: u64, value: u64, size: Size) {
        if let Err(e) = self.store(bus, vaddr, value, size) {
            self.fault(e, vaddr);
        }
    }

    // ---- execute -----------------------------------------------------------------------------

    fn execute<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let rs = ((op >> 21) & 31) as usize;
        let rt = ((op >> 16) & 31) as usize;
        let imm = op & 0xFFFF;
        let simm = sext16(imm);
        let s = self.r[rs];
        let t = self.r[rt];
        let addr = s.wrapping_add(simm);
        let btarget = self.pc.wrapping_add(simm << 2);
        match op >> 26 {
            0x00 => self.special(op),
            0x01 => self.regimm(rt, s, simm, btarget),
            0x02 | 0x03 => {
                if op >> 26 == 0x03 {
                    self.set(reg::RA, self.pc.wrapping_add(4));
                }
                let target = (self.pc & !0x0FFF_FFFF) | ((op as u64 & 0x03FF_FFFF) << 2);
                if target == self.cur.pc && op >> 26 == 0x02 {
                    self.idle_hint = target;
                }
                self.branch(true, target);
            }
            0x04 => {
                if rs == rt && imm == 0xFFFF {
                    self.idle_hint = self.cur.pc;
                }
                self.branch(s == t, btarget)
            }
            0x05 => self.branch(s != t, btarget),
            0x06 => self.branch((s as i64) <= 0, btarget),
            0x07 => self.branch((s as i64) > 0, btarget),
            0x08 => match (s as i32).checked_add(simm as i32) {
                Some(v) => self.set32(rt, v as u32),
                None => self.raise(Exc::Ov),
            },
            0x09 => self.set32(rt, (s as u32).wrapping_add(simm as u32)),
            0x0A => self.set(rt, ((s as i64) < (simm as i64)) as u64),
            0x0B => self.set(rt, (s < simm) as u64),
            0x0C => self.set(rt, s & imm as u64),
            0x0D => self.set(rt, s | imm as u64),
            0x0E => self.set(rt, s ^ imm as u64),
            0x0F => self.set32(rt, imm << 16),
            0x10 => self.cop0_op(op, rs, rt),
            0x11 => self.cop1_op(op, rs, rt, btarget),
            0x12 => self.cop2_op(op, rs, rt),
            // COP3 does not exist: every COP3 instruction is reserved, usable or not (nemu64-test).
            0x13 => self.raise(Exc::Ri),
            0x14 => self.branch_likely(s == t, btarget),
            0x15 => self.branch_likely(s != t, btarget),
            0x16 => self.branch_likely((s as i64) <= 0, btarget),
            0x17 => self.branch_likely((s as i64) > 0, btarget),
            0x18 | 0x19 if !self.ops64() => self.raise(Exc::Ri),
            0x18 => match (s as i64).checked_add(simm as i64) {
                Some(v) => self.set(rt, v as u64),
                None => self.raise(Exc::Ov),
            },
            0x19 => self.set(rt, s.wrapping_add(simm)),
            0x1A | 0x1B if !self.ops64() => self.raise(Exc::Ri),
            0x1A => self.ldl_ldr(bus, addr, rt, true),
            0x1B => self.ldl_ldr(bus, addr, rt, false),
            0x20 => self.do_load(bus, addr, Size::Byte, rt, |v| v as u8 as i8 as i64 as u64),
            0x21 => self.do_load(bus, addr, Size::Half, rt, |v| v as u16 as i16 as i64 as u64),
            0x22 => self.lwl_lwr(bus, addr, rt, true),
            0x23 => self.do_load(bus, addr, Size::Word, rt, sx32),
            0x24 => self.do_load(bus, addr, Size::Byte, rt, |v| v & 0xFF),
            0x25 => self.do_load(bus, addr, Size::Half, rt, |v| v & 0xFFFF),
            0x26 => self.lwl_lwr(bus, addr, rt, false),
            0x27 if !self.ops64() => self.raise(Exc::Ri),
            0x27 => self.do_load(bus, addr, Size::Word, rt, |v| v & 0xFFFF_FFFF),
            0x28 => self.do_store(bus, addr, t, Size::Byte),
            0x29 => self.do_store(bus, addr, t, Size::Half),
            0x2A => self.swl_swr(bus, addr, t, true),
            0x2B => self.do_store(bus, addr, t, Size::Word),
            0x2C | 0x2D if !self.ops64() => self.raise(Exc::Ri),
            0x2C => self.sdl_sdr(bus, addr, t, true),
            0x2D => self.sdl_sdr(bus, addr, t, false),
            0x2E => self.swl_swr(bus, addr, t, false),
            0x2F => self.cache_op(addr),
            0x30 => self.ll(bus, addr, rt, Size::Word),
            0x34 | 0x37 | 0x3C | 0x3F if !self.ops64() => self.raise(Exc::Ri),
            0x34 => self.ll(bus, addr, rt, Size::Dword),
            0x37 => self.do_load(bus, addr, Size::Dword, rt, |v| v),
            0x38 => self.sc(bus, addr, rt, Size::Word),
            0x3C => self.sc(bus, addr, rt, Size::Dword),
            0x3F => self.do_store(bus, addr, t, Size::Dword),
            0x31 | 0x35 | 0x39 | 0x3D => self.fpu_mem(bus, op, addr, rt),
            0x32 | 0x36 | 0x3A | 0x3E => {
                // LWC2/LDC2/SWC2/SDC2: unusable without CU2, otherwise reserved.
                if !self.cop0.cop_usable(2) { self.raise(Exc::CpU(2)) } else { self.raise(Exc::RiCop(2)) }
            }
            0x33 | 0x3B => self.raise(Exc::Ri),
            _ => self.raise(Exc::Ri),
        }
    }

    fn regimm(&mut self, rt: usize, s: u64, simm: u64, btarget: u64) {
        let si = s as i64;
        let ii = simm as i64;
        match rt {
            0x00 => self.branch(si < 0, btarget),
            0x01 => self.branch(si >= 0, btarget),
            0x02 => self.branch_likely(si < 0, btarget),
            0x03 => self.branch_likely(si >= 0, btarget),
            0x08 => self.trap(si >= ii),
            0x09 => self.trap(s >= simm),
            0x0A => self.trap(si < ii),
            0x0B => self.trap(s < simm),
            0x0C => self.trap(si == ii),
            0x0E => self.trap(si != ii),
            0x10..=0x13 => {
                // BLTZAL / BGEZAL / BLTZALL / BGEZALL: r31 is written either way.
                let taken = if rt & 1 == 0 { si < 0 } else { si >= 0 };
                self.set(reg::RA, self.pc.wrapping_add(4));
                if rt & 2 == 0 { self.branch(taken, btarget) } else { self.branch_likely(taken, btarget) }
            }
            _ => self.raise(Exc::Ri),
        }
    }

    #[inline]
    fn trap(&mut self, cond: bool) {
        if cond {
            self.raise(Exc::Tr);
        }
    }

    fn special(&mut self, op: u32) {
        let rs = ((op >> 21) & 31) as usize;
        let rt = ((op >> 16) & 31) as usize;
        let rd = ((op >> 11) & 31) as usize;
        let s = self.r[rs];
        let t = self.r[rt];
        let sa = (op >> 6) & 31;
        let f = op & 0x3F;
        if matches!(f, 0x14 | 0x16 | 0x17 | 0x1C..=0x1F | 0x2C..=0x2F | 0x38 | 0x3A..=0x3C | 0x3E | 0x3F) && !self.ops64() {
            return self.raise(Exc::Ri);
        }
        // The whole pipeline stalls for a multiply or divide (manual Table 3-12: MULT 5, DMULT 8,
        // DIV 37, DDIV 69 PCycles). The extra cycles are as measured by krom's
        // CPUTest/CPU/TIMINGNTSC: a multiply overlaps about one more cycle than a divide.
        self.stall += match f {
            0x18 | 0x19 => 3,
            0x1C | 0x1D => 6,
            0x1A | 0x1B => 36,
            0x1E | 0x1F => 67,
            _ => 0,
        };
        match f {
            0x00 => self.set32(rd, (t as u32) << sa),
            0x02 => self.set32(rd, (t as u32) >> sa),
            // SRA shifts the 64-bit register, then keeps the low word (MIPS III).
            0x03 => self.set32(rd, ((t as i64) >> sa) as u32),
            0x04 => self.set32(rd, (t as u32) << (s & 31)),
            0x06 => self.set32(rd, (t as u32) >> (s & 31)),
            0x07 => self.set32(rd, ((t as i64) >> (s & 31)) as u32),
            0x08 => self.branch(true, s),
            0x09 => {
                self.set(rd, self.pc.wrapping_add(4));
                self.branch(true, s);
            }
            0x0C => self.raise(Exc::Syscall),
            0x0D => self.raise(Exc::Break),
            0x0F => {} // SYNC
            0x10 => self.set(rd, self.hi),
            0x11 => self.hi = s,
            0x12 => self.set(rd, self.lo),
            0x13 => self.lo = s,
            0x14 => self.set(rd, t << (s & 63)),
            0x16 => self.set(rd, t >> (s & 63)),
            0x17 => self.set(rd, ((t as i64) >> (s & 63)) as u64),
            0x18 => {
                // The multiplier takes all 64 bits of rs and the low 35 bits of rt, both signed;
                // only operands that are not sign-extended words can tell the difference.
                let p = (s as i64).wrapping_mul(((t << 29) as i64) >> 29);
                self.lo = sx32(p as u64);
                self.hi = sx32((p >> 32) as u64);
            }
            0x19 => {
                let p = (s as u32 as u64) * (t as u32 as u64);
                self.lo = sx32(p);
                self.hi = sx32(p >> 32);
            }
            0x1A => {
                let (n, d) = (s as i32, t as i32);
                let (q, r) = if d == 0 {
                    (if n >= 0 { -1 } else { 1 }, n)
                } else if n == i32::MIN && d == -1 {
                    (i32::MIN, 0)
                } else {
                    (n / d, n % d)
                };
                self.lo = q as i64 as u64;
                self.hi = r as i64 as u64;
            }
            0x1B => {
                let (n, d) = (s as u32, t as u32);
                let (q, r) = if d == 0 { (u32::MAX, n) } else { (n / d, n % d) };
                self.lo = sx32(q as u64);
                self.hi = sx32(r as u64);
            }
            0x1C => {
                let p = (s as i64 as i128) * (t as i64 as i128);
                self.lo = p as u64;
                self.hi = (p >> 64) as u64;
            }
            0x1D => {
                let p = (s as u128) * (t as u128);
                self.lo = p as u64;
                self.hi = (p >> 64) as u64;
            }
            0x1E => {
                let (n, d) = (s as i64, t as i64);
                let (q, r) = if d == 0 {
                    (if n >= 0 { -1 } else { 1 }, n)
                } else if n == i64::MIN && d == -1 {
                    (i64::MIN, 0)
                } else {
                    (n / d, n % d)
                };
                self.lo = q as u64;
                self.hi = r as u64;
            }
            0x1F => {
                let (q, r) = if t == 0 { (u64::MAX, s) } else { (s / t, s % t) };
                self.lo = q;
                self.hi = r;
            }
            0x20 => match (s as i32).checked_add(t as i32) {
                Some(v) => self.set32(rd, v as u32),
                None => self.raise(Exc::Ov),
            },
            0x21 => self.set32(rd, (s as u32).wrapping_add(t as u32)),
            0x22 => match (s as i32).checked_sub(t as i32) {
                Some(v) => self.set32(rd, v as u32),
                None => self.raise(Exc::Ov),
            },
            0x23 => self.set32(rd, (s as u32).wrapping_sub(t as u32)),
            0x24 => self.set(rd, s & t),
            0x25 => self.set(rd, s | t),
            0x26 => self.set(rd, s ^ t),
            0x27 => self.set(rd, !(s | t)),
            0x2A => self.set(rd, ((s as i64) < (t as i64)) as u64),
            0x2B => self.set(rd, (s < t) as u64),
            0x2C => match (s as i64).checked_add(t as i64) {
                Some(v) => self.set(rd, v as u64),
                None => self.raise(Exc::Ov),
            },
            0x2D => self.set(rd, s.wrapping_add(t)),
            0x2E => match (s as i64).checked_sub(t as i64) {
                Some(v) => self.set(rd, v as u64),
                None => self.raise(Exc::Ov),
            },
            0x2F => self.set(rd, s.wrapping_sub(t)),
            0x30 => self.trap((s as i64) >= (t as i64)),
            0x31 => self.trap(s >= t),
            0x32 => self.trap((s as i64) < (t as i64)),
            0x33 => self.trap(s < t),
            0x34 => self.trap(s == t),
            0x36 => self.trap(s != t),
            0x38 => self.set(rd, t << sa),
            0x3A => self.set(rd, t >> sa),
            0x3B => self.set(rd, ((t as i64) >> sa) as u64),
            0x3C => self.set(rd, t << (sa + 32)),
            0x3E => self.set(rd, t >> (sa + 32)),
            0x3F => self.set(rd, ((t as i64) >> (sa + 32)) as u64),
            _ => self.raise(Exc::Ri),
        }
    }

    // ---- unaligned and linked memory ops -----------------------------------------------------

    /// The byte offset of a partial access within its unit (`last` = width - 1). Reverse endian
    /// mirrors it: the access then behaves as at vaddr ^ 7, whose unit `load`/`store` select.
    #[inline]
    fn partial_offset(&self, vaddr: u64, last: u64) -> u32 {
        let k = vaddr & last;
        (if self.cop0.reverse_endian() { last - k } else { k }) as u32
    }

    /// LWL (`left`) / LWR: one aligned word read, merged into the register (big-endian), and the
    /// result sign-extended from 32 bits.
    fn lwl_lwr<B: Bus>(&mut self, bus: &mut B, vaddr: u64, rt: usize, left: bool) {
        let word = match self.load(bus, vaddr & !3, Size::Word) {
            Ok(w) => w as u32,
            Err(e) => return self.fault(e, vaddr),
        };
        let old = self.r[rt] as u32;
        let k = self.partial_offset(vaddr, 3);
        let v = if left {
            // Memory bytes k..3 go to the register's top (4-k) bytes.
            let sh = k * 8;
            let keep = (1u32 << sh).wrapping_sub(1);
            (old & keep) | (word << sh)
        } else {
            // Memory bytes 0..k go to the register's low (k+1) bytes.
            let sh = (3 - k) * 8;
            let v = (old & !(u32::MAX >> sh)) | (word >> sh);
            if k != 3 {
                // A partial LWR leaves the register's upper 32 bits alone (Thar0's hardware data;
                // MIPS III calls them unpredictable).
                return self.set(rt, (self.r[rt] & !0xFFFF_FFFF) | v as u64);
            }
            v
        };
        self.set32(rt, v);
    }

    /// SWL / SWR: the register's bytes written over the aligned word (big-endian), as byte and
    /// halfword stores of just the changed bytes.
    fn swl_swr<B: Bus>(&mut self, bus: &mut B, vaddr: u64, t: u64, left: bool) {
        let k = self.partial_offset(vaddr, 3);
        let t = t as u32;
        // In memory byte order (byte 0 = bits 31:24): which bytes change, and their values.
        let (mask, data) = if left {
            // rt's top (4-k) bytes go to memory bytes k..3.
            (u32::MAX >> (k * 8), t >> (k * 8))
        } else {
            // rt's low (k+1) bytes go to memory bytes 0..k.
            let sh = (3 - k) * 8;
            (u32::MAX << sh, t << sh)
        };
        self.store_masked(bus, vaddr, vaddr & !3, data as u64, mask as u64, 4);
    }

    /// LDL / LDR: the doubleword forms.
    fn ldl_ldr<B: Bus>(&mut self, bus: &mut B, vaddr: u64, rt: usize, left: bool) {
        let dword = match self.load(bus, vaddr & !7, Size::Dword) {
            Ok(w) => w,
            Err(e) => return self.fault(e, vaddr),
        };
        let old = self.r[rt];
        let k = self.partial_offset(vaddr, 7);
        let v = if left {
            let sh = k * 8;
            let keep = if sh == 0 { 0 } else { (1u64 << sh) - 1 };
            (old & keep) | (dword << sh)
        } else {
            let sh = (7 - k) * 8;
            (old & !(u64::MAX >> sh)) | (dword >> sh)
        };
        self.set(rt, v);
    }

    fn sdl_sdr<B: Bus>(&mut self, bus: &mut B, vaddr: u64, t: u64, left: bool) {
        let k = self.partial_offset(vaddr, 7);
        let (mask, data) = if left {
            (u64::MAX >> (k * 8), t >> (k * 8))
        } else {
            let sh = (7 - k) * 8;
            (u64::MAX << sh, t << sh)
        };
        self.store_masked(bus, vaddr, vaddr & !7, data, mask, 8);
    }

    /// Stores the bytes of `data` selected by `mask` into the `width`-byte unit at `aligned`
    /// (big-endian: the unit's byte 0 is the most significant). Full units go as one store.
    fn store_masked<B: Bus>(&mut self, bus: &mut B, vaddr: u64, aligned: u64, data: u64, mask: u64, width: u32) {
        let full = if width == 8 { u64::MAX } else { 0xFFFF_FFFF };
        let size = if width == 8 { Size::Dword } else { Size::Word };
        if mask == full {
            // One store, but a fault still reports the instruction's own address.
            if let Err(e) = self.store(bus, aligned, data, size) {
                self.fault(e, vaddr);
            }
            return;
        }
        // Translate once (raising the store's exception for the whole unit).
        let paddr = match self.translate(aligned, Access::Store) {
            Ok(p) => p ^ self.re_xor(size),
            Err(e) => return self.fault(e, vaddr),
        };
        for i in 0..width {
            let sh = (width - 1 - i) * 8;
            if (mask >> sh) & 0xFF != 0 && bus.write(paddr + i, (data >> sh) & 0xFF, Size::Byte).is_err() {
                return self.fault(Exc::Dbe, vaddr);
            }
        }
    }

    fn ll<B: Bus>(&mut self, bus: &mut B, vaddr: u64, rt: usize, size: Size) {
        if vaddr & (size as u64 - 1) != 0 {
            return self.fault(Exc::AdEL, vaddr);
        }
        let paddr = match self.translate(vaddr, Access::Load) {
            Ok(p) => p,
            Err(e) => return self.fault(e, vaddr),
        };
        match bus.read(paddr ^ self.re_xor(size), size) {
            Ok(v) => {
                self.set(rt, if size == Size::Word { sx32(v) } else { v });
                self.cop0.ll_addr = (paddr >> 4) as u64;
                self.ll_bit = true;
            }
            Err(_) => self.fault(Exc::Dbe, vaddr),
        }
    }

    fn sc<B: Bus>(&mut self, bus: &mut B, vaddr: u64, rt: usize, size: Size) {
        if vaddr & (size as u64 - 1) != 0 {
            return self.fault(Exc::AdES, vaddr);
        }
        if self.ll_bit {
            let t = self.r[rt];
            match self.store(bus, vaddr, t, size) {
                Ok(()) => self.set(rt, 1),
                Err(e) => self.fault(e, vaddr),
            }
        } else {
            // A failed SC still translates (and may fault) on hardware; the store is dropped.
            match self.translate(vaddr, Access::Store) {
                Ok(_) => self.set(rt, 0),
                Err(e) => self.fault(e, vaddr),
            }
        }
    }

    /// CACHE: privileged; its address must be word aligned (nemu64-test). The caches are not
    /// modelled yet (COMPAT "VR4300").
    fn cache_op(&mut self, vaddr: u64) {
        if !self.cop0.cop_usable(0) {
            return self.raise(Exc::CpU(0));
        }
        if vaddr & 3 != 0 {
            self.fault(Exc::AdEL, vaddr);
        }
    }

    // ---- coprocessors ------------------------------------------------------------------------

    fn cop0_op(&mut self, op: u32, rs: usize, rt: usize) {
        if !self.cop0.cop_usable(0) {
            return self.raise(Exc::CpU(0));
        }
        let rd = ((op >> 11) & 31) as usize;
        match rs {
            0x00 => self.set(rt, sx32(self.cop0.read(rd))),
            0x01 => self.set(rt, self.cop0.read(rd)),
            0x04 | 0x05 => self.cop0.write(rd, self.r[rt]),
            // CFC0, CTC0 and BC0 decode but do nothing: there are no COP0 control registers,
            // and BC0's condition is never true (nemu64-test).
            0x02 | 0x06 | 0x08 => {}
            // With CO set the operand bits are ignored. RFE (0x10) is reserved; the other
            // undefined functions are no-ops (nemu64-test).
            0x10..=0x1F => match op & 0x3F {
                0x01 => {
                    let (pm, hi, lo0, lo1) = self.tlb.read(self.cop0.index as usize);
                    self.cop0.page_mask = pm;
                    self.cop0.entry_hi = hi;
                    self.cop0.entry_lo0 = lo0;
                    self.cop0.entry_lo1 = lo1;
                }
                0x02 | 0x06 => {
                    let i = if op & 0x3F == 0x02 { self.cop0.index } else { self.cop0.random } as usize;
                    let c = &self.cop0;
                    self.tlb.write(i, c.page_mask, c.entry_hi, c.entry_lo0, c.entry_lo1);
                }
                0x08 => {
                    self.cop0.index = match self.tlb.probe(self.cop0.entry_hi) {
                        Some(i) => i as u64,
                        None => 0x8000_0000,
                    };
                }
                0x18 => {
                    // ERET: no delay slot.
                    let target = self.cop0.eret();
                    self.ll_bit = false;
                    self.jump(target);
                }
                0x10 => self.raise(Exc::Ri),
                _ => {}
            },
            _ => self.raise(Exc::Ri),
        }
    }

    /// COP2: no coprocessor is fitted, but with CU2 set its moves (MFC2, DMFC2, CFC2, MTC2,
    /// DMTC2, CTC2) go through one 64-bit latch; anything else, DCFC2 and DCTC2 included, is
    /// reserved, naming COP2 in Cause.CE (nemu64-test).
    fn cop2_op(&mut self, _op: u32, rs: usize, rt: usize) {
        if !self.cop0.cop_usable(2) {
            return self.raise(Exc::CpU(2));
        }
        match rs {
            0x00 | 0x02 => self.set(rt, sx32(self.cop2_latch)),
            0x01 => self.set(rt, self.cop2_latch),
            0x04..=0x06 => self.cop2_latch = self.r[rt],
            _ => self.raise(Exc::RiCop(2)),
        }
    }

    fn cop1_op(&mut self, op: u32, rs: usize, rt: usize, btarget: u64) {
        if !self.cop0.cop_usable(1) {
            return self.raise(Exc::CpU(1));
        }
        let fs = ((op >> 11) & 31) as usize;
        let fr = self.cop0.fr();
        match rs {
            0x00 => self.set32(rt, self.fpu.get32(fs, fr)),
            0x01 => self.set(rt, self.fpu.get64(fs, fr)),
            0x02 => self.set32(rt, self.fpu.read_control(fs)),
            0x04 => self.fpu.set32(fs, fr, self.r[rt] as u32),
            0x05 => self.fpu.set64(fs, fr, self.r[rt]),
            0x06 => {
                if self.fpu.write_control(fs, self.r[rt] as u32) {
                    self.raise(Exc::Fpe);
                }
            }
            0x08 if rt < 4 => {
                let c = self.fpu.condition();
                match rt {
                    0 => self.branch(!c, btarget),
                    1 => self.branch(c, btarget),
                    2 => self.branch_likely(!c, btarget),
                    _ => self.branch_likely(c, btarget),
                }
            }
            0x10..=0x1F => {
                self.stall += self.fpu.cycles(op, fr).saturating_sub(2);
                if self.fpu.arith(op, fr) == FpuResult::Exception {
                    self.raise(Exc::Fpe);
                }
            }
            _ => {
                // An unimplemented format, transfer or BC1 condition: the unimplemented
                // operation exception.
                self.fpu.arith(op | (31 << 21), fr);
                self.raise(Exc::Fpe);
            }
        }
    }

    /// LWC1 / LDC1 / SWC1 / SDC1.
    fn fpu_mem<B: Bus>(&mut self, bus: &mut B, op: u32, vaddr: u64, ft: usize) {
        if !self.cop0.cop_usable(1) {
            return self.raise(Exc::CpU(1));
        }
        let fr = self.cop0.fr();
        match op >> 26 {
            0x31 => match self.load(bus, vaddr, Size::Word) {
                Ok(v) => self.fpu.set32(ft, fr, v as u32),
                Err(e) => self.fault(e, vaddr),
            },
            0x35 => match self.load(bus, vaddr, Size::Dword) {
                Ok(v) => self.fpu.set64(ft, fr, v),
                Err(e) => self.fault(e, vaddr),
            },
            0x39 => {
                let v = self.fpu.get32(ft, fr) as u64;
                self.do_store(bus, vaddr, v, Size::Word);
            }
            _ => {
                let v = self.fpu.get64(ft, fr);
                self.do_store(bus, vaddr, v, Size::Dword);
            }
        }
    }
}

#[cfg(test)]
mod tests;
