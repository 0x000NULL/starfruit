//! The RSP: its scalar unit (a 32-bit MIPS subset, n64brew "Reality Signal Processor/CPU Core")
//! and the vector unit (`vu`). It fetches from IMEM and reads and writes DMEM, both 4 KB and
//! addressed by the low 12 bits; there are no exceptions, no multiply/divide unit, no 64-bit or
//! likely-branch instructions, and loads and stores may be misaligned. Its COP0 registers are the
//! SP and DP registers. Grown, like the VR4300, from the shape of Fig's R3000A copy
//! (docs/CLEAN-ROOM.md).
//!
//! What the CPU can see (PC, status, the memories) stays in `System`; `Rsp` holds the register
//! files and IMEM predecoded (`code`), decoded again whenever `Sp::imem_clean` is false (any
//! CPU store or DMA into IMEM clears it). `run` executes while the SP is not halted.

pub mod vu;

use crate::system::{SP_HALTED, System};
use vu::Vu;

/// DMEM is the first 4 KB of `System::sp.mem`, IMEM the second.
const IMEM: usize = 0x1000;

/// An instruction's operation, decoded once per IMEM upload so `execute` is one flat dispatch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum K {
    Nop,
    Sll,
    Srl,
    Sra,
    Sllv,
    Srlv,
    Srav,
    Jr,
    Jalr,
    Break,
    Addu,
    Subu,
    And,
    Or,
    Xor,
    Nor,
    Slt,
    Sltu,
    Bltz,
    Bgez,
    Bltzal,
    Bgezal,
    J,
    Jal,
    Beq,
    Bne,
    Blez,
    Bgtz,
    Addiu,
    Slti,
    Sltiu,
    Andi,
    Ori,
    Xori,
    Lui,
    Mfc0,
    Mtc0,
    Cop2Move,
    Vector,
    Lb,
    Lh,
    Lw,
    Lbu,
    Lhu,
    Sb,
    Sh,
    Sw,
    Lwc2,
    Swc2,
}

fn decode(op: u32) -> K {
    let rs = (op >> 21) & 31;
    let rt = (op >> 16) & 31;
    match op >> 26 {
        0x00 => match op & 0x3F {
            0x00 => K::Sll,
            0x02 => K::Srl,
            0x03 => K::Sra,
            0x04 => K::Sllv,
            0x06 => K::Srlv,
            0x07 => K::Srav,
            0x08 => K::Jr,
            0x09 => K::Jalr,
            0x0D => K::Break,
            // No overflow exceptions: ADD/SUB behave as ADDU/SUBU.
            0x20 | 0x21 => K::Addu,
            0x22 | 0x23 => K::Subu,
            0x24 => K::And,
            0x25 => K::Or,
            0x26 => K::Xor,
            0x27 => K::Nor,
            0x2A => K::Slt,
            0x2B => K::Sltu,
            _ => K::Nop,
        },
        0x01 => match rt {
            0x00 => K::Bltz,
            0x01 => K::Bgez,
            0x10 => K::Bltzal,
            0x11 => K::Bgezal,
            _ => K::Nop,
        },
        0x02 => K::J,
        0x03 => K::Jal,
        0x04 => K::Beq,
        0x05 => K::Bne,
        0x06 => K::Blez,
        0x07 => K::Bgtz,
        0x08 | 0x09 => K::Addiu,
        0x0A => K::Slti,
        0x0B => K::Sltiu,
        0x0C => K::Andi,
        0x0D => K::Ori,
        0x0E => K::Xori,
        0x0F => K::Lui,
        0x10 => match rs {
            0x00 => K::Mfc0,
            0x04 => K::Mtc0,
            _ => K::Nop,
        },
        0x12 if rs & 0x10 != 0 => K::Vector,
        0x12 => K::Cop2Move,
        0x20 => K::Lb,
        0x21 => K::Lh,
        // LWU exists and behaves as LW (nemu64-test).
        0x23 | 0x27 => K::Lw,
        0x24 => K::Lbu,
        0x25 => K::Lhu,
        0x28 => K::Sb,
        0x29 => K::Sh,
        0x2B => K::Sw,
        0x32 => K::Lwc2,
        0x3A => K::Swc2,
        _ => K::Nop,
    }
}

#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Rsp {
    pub r: [u32; 32],
    /// The target of a taken branch, applied after the delay slot.
    branch: Option<u32>,
    pub vu: Vu,
    /// RSP cycles owed: the RSP runs at 2/3 of the CPU's clock.
    debt: u64,
    /// Instructions executed (speed reporting).
    pub retired: u64,
    /// IMEM as words and their decoded operations, valid while `Sp::imem_clean` (which a loaded
    /// state starts false, so this is rebuilt).
    #[cfg_attr(feature = "savestate", serde(skip, default = "blank_code"))]
    code: Box<[(u32, K); 1024]>,
}

fn blank_code() -> Box<[(u32, K); 1024]> {
    Box::new([(0, K::Sll); 1024])
}

impl Default for Rsp {
    fn default() -> Rsp {
        Rsp {
            r: [0; 32],
            branch: None,
            vu: Vu::default(),
            debt: 0,
            retired: 0,
            code: blank_code(),
        }
    }
}

impl Rsp {
    /// Gives the RSP the time `cpu_cycles` CPU cycles take, and runs it while it is not halted.
    #[inline]
    pub fn run(&mut self, sys: &mut System, cpu_cycles: u32) {
        if sys.sp.status & SP_HALTED != 0 {
            self.debt = 0;
            return;
        }
        self.run_awake(sys, cpu_cycles);
    }

    fn run_awake(&mut self, sys: &mut System, cpu_cycles: u32) {
        if std::mem::take(&mut sys.sp.pc_written) {
            self.branch = None;
        }
        // 62.5 MHz against 93.75 MHz.
        self.debt += cpu_cycles as u64 * 2;
        while self.debt >= 3 {
            self.debt -= 3;
            self.step(sys);
            if sys.sp.status & SP_HALTED != 0 {
                self.debt = 0;
                break;
            }
        }
    }

    /// While the CPU idles (`N64::idle`): up to `cycles` CPU cycles, each advancing the clock and
    /// then running the RSP as `run(sys, 1)` would, stopping after the cycle in which the RSP
    /// halts or changes the interrupt line or the next timed event. The caller has checked that
    /// no event falls inside. Returns the cycles run.
    pub fn run_idle(&mut self, sys: &mut System, cycles: u64) -> u64 {
        use crate::cpu::Bus;
        if std::mem::take(&mut sys.sp.pc_written) {
            self.branch = None;
        }
        let (irq, event) = (sys.irq(), sys.next_event());
        // Each cycle adds 2 to the debt and an instruction runs when it reaches 3, so the debt
        // is below 3 between cycles and the next instruction is 2 cycles away from debt 0, 1
        // from 1 or 2: step from instruction to instruction, the clock exact at each.
        let mut i = 0;
        loop {
            let k = if self.debt == 0 { 2 } else { 1 };
            if i + k > cycles {
                self.debt += 2 * (cycles - i);
                sys.cycles += cycles - i;
                return cycles;
            }
            i += k;
            sys.cycles += k;
            self.debt = self.debt + 2 * k - 3;
            self.step(sys);
            if sys.sp.status & SP_HALTED != 0 {
                self.debt = 0;
                return i;
            }
            if sys.irq() != irq || sys.next_event() != event {
                return i;
            }
        }
    }

    /// Decodes IMEM again after a write into it.
    #[cold]
    fn predecode(&mut self, sys: &mut System) {
        for (i, c) in self.code.iter_mut().enumerate() {
            let a = IMEM + i * 4;
            let op = u32::from_be_bytes(sys.sp.mem[a..a + 4].try_into().unwrap());
            *c = (op, decode(op));
        }
        sys.sp.imem_clean = true;
    }

    /// One instruction.
    #[inline]
    pub fn step(&mut self, sys: &mut System) {
        if !sys.sp.imem_clean {
            self.predecode(sys);
        }
        let pc = sys.sp.pc & 0xFFC;
        let (op, k) = self.code[(pc >> 2) as usize];
        let next = match self.branch.take() {
            Some(t) => t,
            None => (pc + 4) & 0xFFC,
        };
        sys.sp.pc = next;
        self.execute(sys, op, k, pc);
        self.r[0] = 0;
        self.retired += 1;
    }

    #[inline]
    fn branch_if(&mut self, cond: bool, pc: u32, simm: u32) {
        if cond {
            self.branch = Some(pc.wrapping_add(4).wrapping_add(simm << 2) & 0xFFC);
        }
    }

    #[inline]
    fn execute(&mut self, sys: &mut System, op: u32, k: K, pc: u32) {
        let rs = ((op >> 21) & 31) as usize;
        let rt = ((op >> 16) & 31) as usize;
        let rd = ((op >> 11) & 31) as usize;
        let sa = (op >> 6) & 31;
        let imm = op & 0xFFFF;
        let simm = imm as i16 as i32 as u32;
        let s = self.r[rs];
        let t = self.r[rt];
        let addr = s.wrapping_add(simm);
        let mem = &mut sys.sp.mem;
        match k {
            K::Nop => {}
            K::Sll => self.r[rd] = t << sa,
            K::Srl => self.r[rd] = t >> sa,
            K::Sra => self.r[rd] = ((t as i32) >> sa) as u32,
            K::Sllv => self.r[rd] = t << (s & 31),
            K::Srlv => self.r[rd] = t >> (s & 31),
            K::Srav => self.r[rd] = ((t as i32) >> (s & 31)) as u32,
            K::Jr => self.branch = Some(s & 0xFFC),
            K::Jalr => {
                self.branch = Some(s & 0xFFC);
                self.r[rd] = (pc + 8) & 0xFFC;
            }
            // BREAK: halts, sets BROKE, and interrupts the CPU when INTBREAK is set.
            K::Break => sys.rsp_break(),
            K::Addu => self.r[rd] = s.wrapping_add(t),
            K::Subu => self.r[rd] = s.wrapping_sub(t),
            K::And => self.r[rd] = s & t,
            K::Or => self.r[rd] = s | t,
            K::Xor => self.r[rd] = s ^ t,
            K::Nor => self.r[rd] = !(s | t),
            K::Slt => self.r[rd] = ((s as i32) < (t as i32)) as u32,
            K::Sltu => self.r[rd] = (s < t) as u32,
            K::Bltz => self.branch_if((s as i32) < 0, pc, simm),
            K::Bgez => self.branch_if((s as i32) >= 0, pc, simm),
            K::Bltzal => {
                self.branch_if((s as i32) < 0, pc, simm);
                self.r[31] = (pc + 8) & 0xFFC;
            }
            K::Bgezal => {
                self.branch_if((s as i32) >= 0, pc, simm);
                self.r[31] = (pc + 8) & 0xFFC;
            }
            K::J => self.branch = Some((op << 2) & 0xFFC),
            K::Jal => {
                self.branch = Some((op << 2) & 0xFFC);
                self.r[31] = (pc + 8) & 0xFFC;
            }
            K::Beq => self.branch_if(s == t, pc, simm),
            K::Bne => self.branch_if(s != t, pc, simm),
            K::Blez => self.branch_if((s as i32) <= 0, pc, simm),
            K::Bgtz => self.branch_if((s as i32) > 0, pc, simm),
            K::Addiu => self.r[rt] = s.wrapping_add(simm),
            K::Slti => self.r[rt] = ((s as i32) < (simm as i32)) as u32,
            K::Sltiu => self.r[rt] = (s < simm) as u32,
            K::Andi => self.r[rt] = s & imm,
            K::Ori => self.r[rt] = s | imm,
            K::Xori => self.r[rt] = s ^ imm,
            K::Lui => self.r[rt] = imm << 16,
            K::Mfc0 => self.r[rt] = sys.rsp_cop0_read(rd),
            // A COP0 write may start a DMA into IMEM; `step` decodes again if it did.
            K::Mtc0 => sys.rsp_cop0_write(rd, t),
            K::Cop2Move => self.vu.cop2(op, &mut self.r, rt),
            K::Vector => self.vu.compute(op),
            K::Lb => self.r[rt] = load(mem, addr, 1) as u8 as i8 as i32 as u32,
            K::Lh => self.r[rt] = load(mem, addr, 2) as u16 as i16 as i32 as u32,
            K::Lw => self.r[rt] = load(mem, addr, 4),
            K::Lbu => self.r[rt] = load(mem, addr, 1),
            K::Lhu => self.r[rt] = load(mem, addr, 2),
            K::Sb => store(mem, addr, t, 1),
            K::Sh => store(mem, addr, t, 2),
            K::Sw => store(mem, addr, t, 4),
            K::Lwc2 => self.vu.load(mem, op, s),
            K::Swc2 => self.vu.store(mem, op, s),
        }
    }
}

/// `n` bytes of DMEM at `addr`, big-endian, wrapping at 4 KB.
#[inline]
fn load(mem: &[u8], addr: u32, n: u32) -> u32 {
    let a = (addr & 0xFFF) as usize;
    if a + n as usize <= 0x1000 {
        mem[a..a + n as usize].iter().fold(0, |v, &b| v << 8 | b as u32)
    } else {
        (0..n).fold(0, |v, i| v << 8 | mem[((addr + i) & 0xFFF) as usize] as u32)
    }
}

#[inline]
fn store(mem: &mut [u8], addr: u32, v: u32, n: u32) {
    let a = (addr & 0xFFF) as usize;
    if a + n as usize <= 0x1000 {
        let b = v.to_be_bytes();
        mem[a..a + n as usize].copy_from_slice(&b[4 - n as usize..]);
    } else {
        for i in 0..n {
            mem[((addr + i) & 0xFFF) as usize] = (v >> ((n - 1 - i) * 8)) as u8;
        }
    }
}
