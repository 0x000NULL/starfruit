//! The RSP: its scalar unit (a 32-bit MIPS subset, n64brew "Reality Signal Processor/CPU Core")
//! and the vector unit (`vu`). It fetches from IMEM and reads and writes DMEM, both 4 KB and
//! addressed by the low 12 bits; there are no exceptions, no multiply/divide unit, no 64-bit or
//! likely-branch instructions, and loads and stores may be misaligned. Its COP0 registers are the
//! SP and DP registers. Grown, like the VR4300, from the shape of Fig's R3000A copy
//! (docs/CLEAN-ROOM.md).
//!
//! What the CPU can see (PC, status, the memories) stays in `System`; `Rsp` holds the register
//! files. `run` executes while the SP is not halted.

pub mod vu;

use crate::system::{SP_HALTED, System};
use vu::Vu;

/// DMEM is the first 4 KB of `System::sp.mem`, IMEM the second.
const IMEM: usize = 0x1000;

#[derive(Clone)]
pub struct Rsp {
    pub r: [u32; 32],
    /// The target of a taken branch, applied after the delay slot.
    branch: Option<u32>,
    pub vu: Vu,
    /// RSP cycles owed: the RSP runs at 2/3 of the CPU's clock.
    debt: u64,
    /// Instructions executed (speed reporting).
    pub retired: u64,
}

impl Default for Rsp {
    fn default() -> Rsp {
        Rsp { r: [0; 32], branch: None, vu: Vu::default(), debt: 0, retired: 0 }
    }
}

impl Rsp {
    /// Gives the RSP the time `cpu_cycles` CPU cycles take, and runs it while it is not halted.
    pub fn run(&mut self, sys: &mut System, cpu_cycles: u32) {
        if sys.sp.status & SP_HALTED != 0 {
            self.debt = 0;
            return;
        }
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

    /// One instruction.
    pub fn step(&mut self, sys: &mut System) {
        let pc = sys.sp.pc & 0xFFC;
        let a = IMEM + pc as usize;
        let op = u32::from_be_bytes(sys.sp.mem[a..a + 4].try_into().unwrap());
        let next = match self.branch.take() {
            Some(t) => t,
            None => (pc + 4) & 0xFFC,
        };
        sys.sp.pc = next;
        self.execute(sys, op, pc);
        self.r[0] = 0;
        self.retired += 1;
    }

    fn branch_if(&mut self, cond: bool, pc: u32, simm: u32) {
        if cond {
            self.branch = Some(pc.wrapping_add(4).wrapping_add(simm << 2) & 0xFFC);
        }
    }

    fn execute(&mut self, sys: &mut System, op: u32, pc: u32) {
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
        match op >> 26 {
            0x00 => match op & 0x3F {
                0x00 => self.r[rd] = t << sa,
                0x02 => self.r[rd] = t >> sa,
                0x03 => self.r[rd] = ((t as i32) >> sa) as u32,
                0x04 => self.r[rd] = t << (s & 31),
                0x06 => self.r[rd] = t >> (s & 31),
                0x07 => self.r[rd] = ((t as i32) >> (s & 31)) as u32,
                0x08 => self.branch = Some(s & 0xFFC),
                0x09 => {
                    self.branch = Some(s & 0xFFC);
                    self.r[rd] = (pc + 8) & 0xFFC;
                }
                0x0D => {
                    // BREAK: halts, sets BROKE, and interrupts the CPU when INTBREAK is set.
                    sys.rsp_break();
                }
                // No overflow exceptions: ADD/SUB behave as ADDU/SUBU.
                0x20 | 0x21 => self.r[rd] = s.wrapping_add(t),
                0x22 | 0x23 => self.r[rd] = s.wrapping_sub(t),
                0x24 => self.r[rd] = s & t,
                0x25 => self.r[rd] = s | t,
                0x26 => self.r[rd] = s ^ t,
                0x27 => self.r[rd] = !(s | t),
                0x2A => self.r[rd] = ((s as i32) < (t as i32)) as u32,
                0x2B => self.r[rd] = (s < t) as u32,
                _ => {}
            },
            0x01 => {
                let lt = (s as i32) < 0;
                match rt {
                    0x00 => self.branch_if(lt, pc, simm),
                    0x01 => self.branch_if(!lt, pc, simm),
                    0x10 => {
                        self.branch_if(lt, pc, simm);
                        self.r[31] = (pc + 8) & 0xFFC;
                    }
                    0x11 => {
                        self.branch_if(!lt, pc, simm);
                        self.r[31] = (pc + 8) & 0xFFC;
                    }
                    _ => {}
                }
            }
            0x02 => self.branch = Some((op << 2) & 0xFFC),
            0x03 => {
                self.branch = Some((op << 2) & 0xFFC);
                self.r[31] = (pc + 8) & 0xFFC;
            }
            0x04 => self.branch_if(s == t, pc, simm),
            0x05 => self.branch_if(s != t, pc, simm),
            0x06 => self.branch_if((s as i32) <= 0, pc, simm),
            0x07 => self.branch_if((s as i32) > 0, pc, simm),
            0x08 | 0x09 => self.r[rt] = s.wrapping_add(simm),
            0x0A => self.r[rt] = ((s as i32) < (simm as i32)) as u32,
            0x0B => self.r[rt] = (s < simm) as u32,
            0x0C => self.r[rt] = s & imm,
            0x0D => self.r[rt] = s | imm,
            0x0E => self.r[rt] = s ^ imm,
            0x0F => self.r[rt] = imm << 16,
            0x10 => match rs {
                0x00 => self.r[rt] = sys.rsp_cop0_read(rd),
                0x04 => sys.rsp_cop0_write(rd, t),
                _ => {}
            },
            0x12 => self.vu.cop2(op, &mut self.r, rt),
            0x20 => self.r[rt] = load(mem, addr, 1) as u8 as i8 as i32 as u32,
            0x21 => self.r[rt] = load(mem, addr, 2) as u16 as i16 as i32 as u32,
            // LWU exists and behaves as LW (nemu64-test).
            0x23 | 0x27 => self.r[rt] = load(mem, addr, 4),
            0x24 => self.r[rt] = load(mem, addr, 1),
            0x25 => self.r[rt] = load(mem, addr, 2),
            0x28 => store(mem, addr, t, 1),
            0x29 => store(mem, addr, t, 2),
            0x2B => store(mem, addr, t, 4),
            0x32 => self.vu.load(mem, op, s),
            0x3A => self.vu.store(mem, op, s),
            _ => {}
        }
    }
}

/// `n` bytes of DMEM at `addr`, big-endian, wrapping at 4 KB.
#[inline]
fn load(mem: &[u8], addr: u32, n: u32) -> u32 {
    (0..n).fold(0, |v, i| v << 8 | mem[((addr + i) & 0xFFF) as usize] as u32)
}

#[inline]
fn store(mem: &mut [u8], addr: u32, v: u32, n: u32) {
    for i in 0..n {
        mem[((addr + i) & 0xFFF) as usize] = (v >> ((n - 1 - i) * 8)) as u8;
    }
}
