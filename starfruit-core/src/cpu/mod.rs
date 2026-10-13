//! The R3000A interpreter and COP0 (psx-spx "CPU Specifications", the R3000 manuals).
//!
//! Pipeline model: `pc` is the instruction about to run and `next_pc` the one after it, so a
//! branch only rewrites `next_pc` and its delay slot runs next. `delay_slot` / `branch_taken`
//! describe the instruction at `pc` (for CAUSE.BD/BT and TAR). A branch's target is relative to
//! its delay slot's address, which is what makes a branch inside a delay slot jump where the
//! hardware does.
//!
//! The load delay: a load (or MFC0/MFC2/CFC2) leaves its value in `load` and it lands after the
//! next instruction. That instruction reads the old register; if it writes the register itself,
//! its write wins; if it is another load to the same register, the first value is dropped; LWL /
//! LWR merge with the value still in flight. An exception still lets the pending load land.
//!
//! The i-cache is emulated (psx-spx "Memory Map: i-Cache"): 256 lines of 4 words with per-word
//! valid bits, filled from the missed word to the end of the line, untouched by stores, flushed
//! by isolated stores in TAG mode. The BIU/cache control register (FFFE0130h) lives here too.

pub mod cop0;
pub mod disasm;
pub mod gte;
pub mod icache;
#[cfg(test)]
mod tests;

use cop0::{Cop0, Exc};
use gte::Gte;
use icache::ICache;

/// Register numbers by their MIPS ABI names.
pub mod reg {
    pub const V0: usize = 2;
    pub const A0: usize = 4;
    pub const A1: usize = 5;
    pub const A2: usize = 6;
    pub const A3: usize = 7;
    pub const T0: usize = 8;
    pub const T1: usize = 9;
    pub const T2: usize = 10;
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
}

/// A bus error (DBE on data, IBE on fetch): nothing answers at the address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusError;

/// What the CPU sees outside itself. Addresses are the CPU's (segments included); KSEG2's cache
/// control block never reaches the bus.
pub trait Bus {
    /// An instruction word from memory (an uncached fetch, or one word of an i-cache fill).
    fn fetch(&mut self, addr: u32) -> Result<u32, BusError>;
    /// A load: the value in the low `size` bytes.
    fn read(&mut self, addr: u32, size: Size) -> Result<u32, BusError>;
    /// A store. `value` is the whole register: psx-spx, an 8/16-bit store puts all 32 bits on
    /// the bus, and some 32-bit I/O registers take them.
    fn write(&mut self, addr: u32, value: u32, size: Size) -> Result<(), BusError>;
    /// Time passes (CPU cycles).
    fn tick(&mut self, _cycles: u32) {}
    /// CPU cycles since power-on.
    fn now(&self) -> u64 {
        0
    }
    /// The interrupt controller's output, (I_STAT AND I_MASK) != 0, wired to CAUSE bit 10.
    fn irq(&self) -> bool {
        false
    }
    /// An HLE call: the CPU decoded Fig's trap opcode (`HLE_OP`) while executing in the BIOS
    /// window. `code` is its 20-bit field. Returns false if nothing handles it (then it is a
    /// reserved instruction).
    fn hle(&mut self, _cpu: &mut Cpu, _code: u32) -> bool {
        false
    }
}

/// Fig's HLE trap: primary opcode 3Fh (N/A on the R3000A, a reserved instruction everywhere
/// else), with a 20-bit function code in bits 6..25. Only honoured inside the BIOS window.
pub const HLE_OP: u32 = 0x3F;

/// Exception vectors (psx-spx "Exception Vectors").
pub const VEC_GENERAL: u32 = 0x8000_0080;
pub const VEC_GENERAL_BEV: u32 = 0xBFC0_0180;

#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Cpu {
    /// r0-r31; r0 reads as zero.
    pub r: [u32; 32],
    pub hi: u32,
    pub lo: u32,
    /// The instruction about to execute, and the one after it.
    pub pc: u32,
    pub next_pc: u32,
    /// The instruction at `pc` is in a branch delay slot, and that branch was taken.
    pub delay_slot: bool,
    pub branch_taken: bool,
    /// The last branch's target (taken or not).
    pub branch_target: u32,
    /// The load in flight: register (0 = none) and value; it lands after the next instruction.
    pub load: (u8, u32),
    pub cop0: Cop0,
    pub gte: Gte,
    pub icache: ICache,
    /// FFFE0130h, the BIU/cache configuration register.
    pub bcc: u32,
    /// When HI/LO are ready (bus clock), and whether the busy unit is a multiply.
    pub hilo_ready: u64,
    pub hilo_mult: bool,
    /// The last multiply's rs (an aborting MTHI leaves it in LO).
    pub mult_rs: u32,
    /// Instructions retired.
    pub retired: u64,
    // Per-instruction context, for exceptions raised while executing it.
    #[cfg_attr(feature = "savestate", serde(skip))]
    cur: Cur,
}

#[derive(Clone, Copy, Default)]
struct Cur {
    pc: u32,
    delay: bool,
    taken: bool,
    /// The load that was in flight when the instruction started (lands after it).
    delayed: (u8, u32),
}

impl Default for Cpu {
    fn default() -> Cpu {
        Cpu {
            r: [0; 32],
            hi: 0,
            lo: 0,
            pc: 0xBFC0_0000,
            next_pc: 0xBFC0_0004,
            delay_slot: false,
            branch_taken: false,
            branch_target: 0,
            load: (0, 0),
            cop0: Cop0::default(),
            gte: Gte::default(),
            icache: ICache::default(),
            bcc: icache::BCC_DEFAULT,
            hilo_ready: 0,
            hilo_mult: false,
            mult_rs: 0,
            retired: 0,
            cur: Cur::default(),
        }
    }
}

impl std::fmt::Debug for Cpu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cpu").field("pc", &format_args!("{:08x}", self.pc)).field("r", &self.r).finish_non_exhaustive()
    }
}

#[inline]
fn sext16(v: u32) -> u32 {
    v as u16 as i16 as i32 as u32
}

impl Cpu {
    /// The address of the instruction executing now (for HLE functions that re-run themselves).
    pub fn cur_pc(&self) -> u32 {
        self.cur.pc
    }

    /// Sets the PC to `pc`, with no branch pending.
    pub fn jump(&mut self, pc: u32) {
        self.pc = pc;
        self.next_pc = pc.wrapping_add(4);
        self.delay_slot = false;
        self.branch_taken = false;
    }

    /// Writes a register from the instruction now executing: r0 stays zero, and the write
    /// beats a load that was in flight to the same register.
    #[inline]
    fn set(&mut self, r: usize, v: u32) {
        self.r[r] = v;
        self.r[0] = 0;
        if self.cur.delayed.0 as usize == r {
            self.cur.delayed.0 = 0;
        }
    }

    /// Starts a delayed load into `r` (r0 loads are dropped).
    #[inline]
    fn delayed_load(&mut self, r: usize, v: u32) {
        if self.cur.delayed.0 as usize == r {
            self.cur.delayed.0 = 0;
        }
        self.load = if r == 0 { (0, 0) } else { (r as u8, v) };
    }

    /// The value LWL/LWR merge into: the load in flight to `r`, else the register.
    #[inline]
    fn merge_base(&self, r: usize) -> u32 {
        if self.cur.delayed.0 as usize == r && r != 0 { self.cur.delayed.1 } else { self.r[r] }
    }

    #[inline]
    fn branch(&mut self, taken: bool, target: u32) {
        self.delay_slot = true;
        self.branch_target = target;
        if taken {
            self.branch_taken = true;
            self.next_pc = target;
        }
    }

    /// Raises an exception for the instruction now executing.
    fn raise(&mut self, exc: Exc) {
        let Cur { pc, delay, taken, .. } = self.cur;
        // `self.pc` is the instruction after this one: the taken branch's target when this
        // instruction is in a delay slot.
        let target = self.pc;
        let vector = self.cop0.enter(exc, pc, delay, taken, target);
        self.jump(vector);
    }

    /// Executes one instruction (or takes an interrupt).
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        bus.tick(1);
        self.cop0.set_irq_line(bus.irq());
        let pc = self.pc;
        self.cur = Cur { pc, delay: self.delay_slot, taken: self.branch_taken, delayed: std::mem::take(&mut self.load) };
        self.delay_slot = false;
        self.branch_taken = false;
        self.pc = self.next_pc;
        self.next_pc = self.pc.wrapping_add(4);

        if self.cop0.interrupt_pending() {
            // psx-spx: a load in flight completes during IRQ handling.
            self.raise(Exc::Int);
        } else {
            match self.fetch(bus, pc) {
                Ok(op) => self.execute(bus, op),
                Err(exc) => {
                    self.cop0.badvaddr_on(exc, pc);
                    self.raise(exc);
                }
            }
        }
        let (r, v) = self.cur.delayed;
        if r != 0 {
            self.r[r as usize] = v;
        }
        self.retired += 1;
    }

    /// Fetches the instruction at `pc` through the i-cache.
    fn fetch<B: Bus>(&mut self, bus: &mut B, pc: u32) -> Result<u32, Exc> {
        if pc & 3 != 0 || (self.cop0.user_mode() && pc >= 0x8000_0000) {
            return Err(Exc::AdEL);
        }
        let cached = pc < 0xA000_0000 && self.bcc & icache::BCC_IS1 != 0;
        if cached {
            self.icache.fetch(bus, pc, self.bcc).map_err(|_| Exc::Ibe)
        } else {
            // KSEG2 too: the bus answers it with a bus error (nothing executes there).
            bus.fetch(pc).map_err(|_| Exc::Ibe)
        }
    }

    // ---- memory ----------------------------------------------------------------------------

    /// Address checks shared by loads and stores; `Err` is the exception to raise.
    #[inline]
    fn check_addr(&self, addr: u32, align: u32, store: bool) -> Result<(), Exc> {
        if addr & (align - 1) != 0 || (self.cop0.user_mode() && addr >= 0x8000_0000) {
            return Err(if store { Exc::AdES } else { Exc::AdEL });
        }
        Ok(())
    }

    fn load<B: Bus>(&mut self, bus: &mut B, addr: u32, size: Size) -> Result<u32, Exc> {
        self.check_addr(addr, size as u32, false)?;
        if is_cache_control(addr) {
            return Ok(self.cache_control_read(addr));
        }
        if self.cop0.cache_isolated() {
            return Ok(self.icache.isolated_load(addr, self.bcc));
        }
        bus.read(addr, size).map_err(|_| Exc::Dbe)
    }

    fn store<B: Bus>(&mut self, bus: &mut B, addr: u32, value: u32, size: Size) -> Result<(), Exc> {
        self.check_addr(addr, size as u32, true)?;
        if is_cache_control(addr) {
            self.cache_control_write(addr, value);
            return Ok(());
        }
        if self.cop0.cache_isolated() {
            self.icache.isolated_store(addr, value, self.bcc);
            return Ok(());
        }
        bus.write(addr, value, size).map_err(|_| Exc::Dbe)
    }

    fn cache_control_read(&self, addr: u32) -> u32 {
        if addr == 0xFFFE_0130 { self.bcc } else { 0 }
    }

    fn cache_control_write(&mut self, addr: u32, v: u32) {
        if addr == 0xFFFE_0130 {
            // psx-spx: bits 6 and 10 always read 0.
            self.bcc = v & !(1 << 6 | 1 << 10);
        }
    }

    // ---- multiply / divide timing (psx-spx "Multiply/divide") ---------------------------------

    fn start_muldiv<B: Bus>(&mut self, bus: &B, cycles: u32, mult: bool) {
        self.hilo_ready = bus.now() + cycles as u64;
        self.hilo_mult = mult;
    }

    fn wait_hilo<B: Bus>(&mut self, bus: &mut B) {
        let now = bus.now();
        if now < self.hilo_ready {
            bus.tick((self.hilo_ready - now) as u32);
        }
    }

    fn mult_cycles(rs: u32, signed: bool) -> u32 {
        let m = if signed && (rs as i32) < 0 { !rs } else { rs };
        if m < 0x800 {
            6
        } else if m < 0x10_0000 {
            9
        } else {
            13
        }
    }

    // ---- execute ----------------------------------------------------------------------------

    fn execute<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let rs = ((op >> 21) & 31) as usize;
        let rt = ((op >> 16) & 31) as usize;
        let rd = ((op >> 11) & 31) as usize;
        let imm = op & 0xFFFF;
        let simm = sext16(imm);
        let s = self.r[rs];
        let t = self.r[rt];
        match op >> 26 {
            0x00 => self.special(bus, op, rs, rt, rd),
            0x01 => {
                // BcondZ: bit 16 selects GEZ/LTZ; rt = 10000b / 10001b link (r31 always written).
                let ge = rt & 1 != 0;
                let taken = ((s as i32) >= 0) == ge;
                if rt & 0x1E == 0x10 {
                    self.set(reg::RA, self.pc.wrapping_add(4));
                }
                self.branch(taken, self.pc.wrapping_add(simm << 2));
            }
            0x02 => self.branch(true, (self.pc & 0xF000_0000) | ((op & 0x03FF_FFFF) << 2)),
            0x03 => {
                let target = (self.pc & 0xF000_0000) | ((op & 0x03FF_FFFF) << 2);
                self.set(reg::RA, self.pc.wrapping_add(4));
                self.branch(true, target);
            }
            0x04 => self.branch(s == t, self.pc.wrapping_add(simm << 2)),
            0x05 => self.branch(s != t, self.pc.wrapping_add(simm << 2)),
            0x06 => self.branch((s as i32) <= 0, self.pc.wrapping_add(simm << 2)),
            0x07 => self.branch((s as i32) > 0, self.pc.wrapping_add(simm << 2)),
            0x08 => match (s as i32).checked_add(simm as i32) {
                Some(v) => self.set(rt, v as u32),
                None => self.raise(Exc::Ov),
            },
            0x09 => self.set(rt, s.wrapping_add(simm)),
            0x0A => self.set(rt, ((s as i32) < (simm as i32)) as u32),
            0x0B => self.set(rt, (s < simm) as u32),
            0x0C => self.set(rt, s & imm),
            0x0D => self.set(rt, s | imm),
            0x0E => self.set(rt, s ^ imm),
            0x0F => self.set(rt, imm << 16),
            0x10 => self.cop0_op(op, rs, rt, rd),
            0x11 | 0x13 => {
                // COP1/COP3: none fitted. Disabled: CpU; enabled: garbage (reads 0, writes vanish).
                let n = (op >> 26) & 3;
                if !self.cop0.cop_usable(n) {
                    self.raise(Exc::CpU(n));
                } else if rs == 0 || rs == 2 {
                    self.delayed_load(rt, 0);
                } else if rs == 8 {
                    self.branch((rt & 1) == 0, self.pc.wrapping_add(simm << 2));
                }
            }
            0x12 => self.cop2_op(op, rs, rt, rd),
            0x20 => self.do_load(bus, s.wrapping_add(simm), Size::Byte, rt, |v| v as u8 as i8 as i32 as u32),
            0x21 => self.do_load(bus, s.wrapping_add(simm), Size::Half, rt, |v| v as u16 as i16 as i32 as u32),
            0x22 => self.lwl_lwr(bus, s.wrapping_add(simm), rt, true),
            0x23 => self.do_load(bus, s.wrapping_add(simm), Size::Word, rt, |v| v),
            0x24 => self.do_load(bus, s.wrapping_add(simm), Size::Byte, rt, |v| v & 0xFF),
            0x25 => self.do_load(bus, s.wrapping_add(simm), Size::Half, rt, |v| v & 0xFFFF),
            0x26 => self.lwl_lwr(bus, s.wrapping_add(simm), rt, false),
            0x28 => self.do_store(bus, s.wrapping_add(simm), t, Size::Byte),
            0x29 => self.do_store(bus, s.wrapping_add(simm), t, Size::Half),
            0x2A => self.swl_swr(bus, s.wrapping_add(simm), t, true),
            0x2B => self.do_store(bus, s.wrapping_add(simm), t, Size::Word),
            0x2E => self.swl_swr(bus, s.wrapping_add(simm), t, false),
            0x30..=0x33 | 0x38..=0x3B => self.lwc_swc(bus, op, s.wrapping_add(simm), rt),
            HLE_OP if (self.cur.pc & 0x1FF8_0000) == 0x1FC0_0000 => {
                // The kernel reads registers: a load in flight (a caller's delay slot) lands first.
                let (r, v) = std::mem::take(&mut self.cur.delayed);
                if r != 0 {
                    self.r[r as usize] = v;
                }
                if !bus.hle(self, (op >> 6) & 0xF_FFFF) {
                    self.raise(Exc::Ri);
                }
            }
            _ => self.raise(Exc::Ri),
        }
    }

    fn special<B: Bus>(&mut self, bus: &mut B, op: u32, rs: usize, rt: usize, rd: usize) {
        let s = self.r[rs];
        let t = self.r[rt];
        let sa = (op >> 6) & 31;
        match op & 0x3F {
            0x00 => self.set(rd, t << sa),
            0x02 => self.set(rd, t >> sa),
            0x03 => self.set(rd, ((t as i32) >> sa) as u32),
            0x04 => self.set(rd, t << (s & 31)),
            0x06 => self.set(rd, t >> (s & 31)),
            0x07 => self.set(rd, ((t as i32) >> (s & 31)) as u32),
            0x08 => self.branch(true, s),
            0x09 => {
                self.set(rd, self.pc.wrapping_add(4));
                self.branch(true, s);
            }
            0x0C => self.raise(Exc::Syscall),
            0x0D => self.raise(Exc::Break),
            0x10 => {
                self.wait_hilo(bus);
                self.set(rd, self.hi);
            }
            0x11 => self.mt_hilo(bus, s, true),
            0x12 => {
                self.wait_hilo(bus);
                self.set(rd, self.lo);
            }
            0x13 => self.mt_hilo(bus, s, false),
            0x18 => {
                let p = (s as i32 as i64) * (t as i32 as i64);
                self.hi = (p >> 32) as u32;
                self.lo = p as u32;
                self.mult_rs = s;
                self.start_muldiv(bus, Self::mult_cycles(s, true), true);
            }
            0x19 => {
                let p = (s as u64) * (t as u64);
                self.hi = (p >> 32) as u32;
                self.lo = p as u32;
                self.mult_rs = s;
                self.start_muldiv(bus, Self::mult_cycles(s, false), true);
            }
            0x1A => {
                let (n, d) = (s as i32, t as i32);
                (self.hi, self.lo) = if d == 0 {
                    (s, if n >= 0 { 0xFFFF_FFFF } else { 1 })
                } else if n == i32::MIN && d == -1 {
                    (0, 0x8000_0000)
                } else {
                    ((n % d) as u32, (n / d) as u32)
                };
                self.start_muldiv(bus, 36, false);
            }
            0x1B => {
                (self.hi, self.lo) = if t == 0 { (s, 0xFFFF_FFFF) } else { (s % t, s / t) };
                self.start_muldiv(bus, 36, false);
            }
            0x20 => match (s as i32).checked_add(t as i32) {
                Some(v) => self.set(rd, v as u32),
                None => self.raise(Exc::Ov),
            },
            0x21 => self.set(rd, s.wrapping_add(t)),
            0x22 => match (s as i32).checked_sub(t as i32) {
                Some(v) => self.set(rd, v as u32),
                None => self.raise(Exc::Ov),
            },
            0x23 => self.set(rd, s.wrapping_sub(t)),
            0x24 => self.set(rd, s & t),
            0x25 => self.set(rd, s | t),
            0x26 => self.set(rd, s ^ t),
            0x27 => self.set(rd, !(s | t)),
            0x2A => self.set(rd, ((s as i32) < (t as i32)) as u32),
            0x2B => self.set(rd, (s < t) as u32),
            _ => self.raise(Exc::Ri),
        }
    }

    /// MTHI / MTLO. psx-spx: they abort a busy multiply, leaving the other register partial;
    /// the documented case is "mthi directly after mult leaves lo holding rs". (A busy divide's
    /// partial values are not documented; the finished result stays.)
    fn mt_hilo<B: Bus>(&mut self, bus: &B, v: u32, hi: bool) {
        if hi {
            if self.hilo_mult && bus.now() < self.hilo_ready {
                self.lo = self.mult_rs;
            }
            self.hi = v;
        } else {
            self.lo = v;
        }
        self.hilo_ready = 0;
    }

    fn do_load<B: Bus>(&mut self, bus: &mut B, addr: u32, size: Size, rt: usize, ext: impl Fn(u32) -> u32) {
        match self.load(bus, addr, size) {
            Ok(v) => self.delayed_load(rt, ext(v)),
            Err(e) => {
                self.cop0.badvaddr_on(e, addr);
                self.raise(e);
            }
        }
    }

    fn do_store<B: Bus>(&mut self, bus: &mut B, addr: u32, value: u32, size: Size) {
        if let Err(e) = self.store(bus, addr, value, size) {
            self.cop0.badvaddr_on(e, addr);
            self.raise(e);
        }
    }

    /// LWL (`left`) / LWR: one aligned word read, merged into the register (psx-spx "Unaligned
    /// Load/Store (Details)").
    fn lwl_lwr<B: Bus>(&mut self, bus: &mut B, addr: u32, rt: usize, left: bool) {
        let aligned = addr & !3;
        let word = match self.load(bus, aligned, Size::Word) {
            Ok(w) => w,
            Err(e) => {
                self.cop0.badvaddr_on(e, addr);
                return self.raise(e);
            }
        };
        let old = self.merge_base(rt);
        let sh = (addr & 3) * 8;
        let v = if left {
            // [N*4+k]: the upper (k+1) bytes of rt from memory bytes 0..k.
            let keep = 0x00FF_FFFFu32.checked_shr(sh).unwrap_or(0);
            (old & keep) | (word << (24 - sh))
        } else {
            // [N*4+k]: the lower (4-k) bytes of rt from memory bytes k..3.
            let keep = 0xFFFF_FF00u32.checked_shl(24 - sh).unwrap_or(0);
            (old & keep) | (word >> sh)
        };
        self.delayed_load(rt, v);
    }

    /// SWL / SWR: the bytes of rt the aligned word takes, written as one word store with the
    /// untouched bytes read back first (the bus sees the merged word).
    fn swl_swr<B: Bus>(&mut self, bus: &mut B, addr: u32, t: u32, left: bool) {
        let aligned = addr & !3;
        let k = addr & 3;
        // Which bytes of the word change, and their new values.
        let (mask, data) = if left {
            // [N*4+k]: rt's upper (k+1) bytes go to memory bytes 0..k.
            let mask = 0xFFFF_FFFFu32 >> (24 - k * 8);
            (mask, t >> (24 - k * 8))
        } else {
            // [N*4+k]: rt's lower (4-k) bytes go to memory bytes k..3.
            let mask = 0xFFFF_FFFFu32 << (k * 8);
            (mask, t << (k * 8))
        };
        if let Err(e) = self.check_addr(aligned, 4, true) {
            self.cop0.badvaddr_on(e, addr);
            return self.raise(e);
        }
        let res = if is_cache_control(aligned) || self.cop0.cache_isolated() {
            self.store(bus, aligned, data, Size::Word)
        } else {
            // Store the changed bytes in their natural sizes (a byte-enabled word write).
            store_bytes(bus, aligned, data, mask)
        };
        if let Err(e) = res {
            self.cop0.badvaddr_on(e, addr);
            self.raise(e);
        }
    }

    fn lwc_swc<B: Bus>(&mut self, bus: &mut B, op: u32, addr: u32, rt: usize) {
        let n = (op >> 26) & 3;
        let store = op & (1 << 29) != 0;
        // ps1-tests cpu/cop (hardware): SWC0 with CU0 clear raises CpU in kernel mode too.
        if !self.cop0.cu(n) {
            return self.raise(Exc::CpU(n));
        }
        if store {
            let v = if n == 2 { self.gte.read_data(rt) } else { 0 };
            self.do_store(bus, addr, v, Size::Word);
        } else {
            match self.load(bus, addr, Size::Word) {
                Ok(v) if n == 2 => self.gte.write_data(rt, v),
                Ok(_) => {}
                Err(e) => {
                    self.cop0.badvaddr_on(e, addr);
                    self.raise(e);
                }
            }
        }
    }

    fn cop0_op(&mut self, op: u32, rs: usize, rt: usize, rd: usize) {
        if self.cop0.user_mode() && !self.cop0.cop_usable(0) {
            return self.raise(Exc::CpU(0));
        }
        match rs {
            0x00 => match self.cop0.read(rd) {
                Some(v) => self.delayed_load(rt, v),
                None => self.raise(Exc::Ri),
            },
            0x04 => self.cop0.write(rd, self.r[rt]),
            0x08 => {
                // BC0F / BC0T: need CU0 even in kernel mode; the condition input reads false.
                if !self.cop0.cu(0) {
                    return self.raise(Exc::CpU(0));
                }
                self.branch(rt & 1 == 0, self.pc.wrapping_add(sext16(op & 0xFFFF) << 2));
            }
            // COP0 commands: RFE; the TLB commands (01h, 02h, 06h, 08h) are reserved
            // (psx-spx); any other command does nothing (ps1-tests cpu/cop: `cop0 1Fh` on hardware).
            0x10..=0x1F => match op & 0x3F {
                0x10 => self.cop0.rfe(),
                0x01 | 0x02 | 0x06 | 0x08 => self.raise(Exc::Ri),
                _ => {}
            },
            _ => self.raise(Exc::Ri),
        }
    }

    fn cop2_op(&mut self, op: u32, rs: usize, rt: usize, rd: usize) {
        if !self.cop0.cop_usable(2) {
            return self.raise(Exc::CpU(2));
        }
        match rs {
            0x00 => self.delayed_load(rt, self.gte.read_data(rd)),
            0x02 => self.delayed_load(rt, self.gte.read_control(rd)),
            0x04 => self.gte.write_data(rd, self.r[rt]),
            0x06 => self.gte.write_control(rd, self.r[rt]),
            0x08 => self.branch(rt & 1 == 0, self.pc.wrapping_add(sext16(op & 0xFFFF) << 2)),
            0x10..=0x1F => self.gte.command(op & 0x1FF_FFFF),
            _ => self.raise(Exc::Ri),
        }
    }
}

/// FFFE0000h-FFFE01FFh, the cache control block (the rest of KSEG2 is the bus's: bus errors).
#[inline]
fn is_cache_control(addr: u32) -> bool {
    addr & 0xFFFF_FE00 == 0xFFFE_0000
}

/// Writes the bytes of `data` selected by `mask` at aligned `addr`, as halfword and byte stores.
fn store_bytes<B: Bus>(bus: &mut B, addr: u32, data: u32, mask: u32) -> Result<(), Exc> {
    if mask == 0xFFFF_FFFF {
        return bus.write(addr, data, Size::Word).map_err(|_| Exc::Dbe);
    }
    let mut i = 0;
    while i < 4 {
        let m = (mask >> (i * 8)) & 0xFF;
        if m == 0 {
            i += 1;
            continue;
        }
        if i % 2 == 0 && i < 3 && (mask >> (i * 8)) & 0xFFFF == 0xFFFF {
            bus.write(addr + i, data >> (i * 8), Size::Half).map_err(|_| Exc::Dbe)?;
            i += 2;
        } else {
            bus.write(addr + i, data >> (i * 8), Size::Byte).map_err(|_| Exc::Dbe)?;
            i += 1;
        }
    }
    Ok(())
}
