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
//!
//! Slices (M8, `N64::block`): `run_ahead` executes the RSP's next instructions before the CPU
//! runs the time they are due in, as long as each is *local*: it reads and writes only the RSP's
//! own registers, DMEM, its PC, the next DMA's addresses and the semaphore, and reads only SP/DP
//! registers that nothing changes until the RSP's next non-local instruction or a CPU access
//! that `sync` goes before (`local`). Everything else the RSP does that the rest of the machine
//! sees goes through a COP0 write (an SP DMA, which copies at once, SP_STATUS, the DP's
//! registers) or BREAK, and those are never run ahead. So the steps run ahead (`ahead`) cannot be told from steps run on
//! time, and `run` pays for them later instead of executing; if the CPU is about to look at the
//! RSP's state before they are paid for, `sync` goes back to the checkpoint taken where the lead
//! began and replays only the steps due by now.

pub mod vu;

use crate::system::{SP_HALTED, System};
use vu::Vu;

/// Diagnostic (feature `rsp-hist`): every RSP instruction stepped, counted by operation, the
/// vector computes by funct and LWC2/SWC2 by kind (pchist REAL=1). Replays count again.
#[cfg(feature = "rsp-hist")]
pub mod hist {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

    pub static ON: AtomicBool = AtomicBool::new(false);
    static COUNT: [AtomicU64; 160] = [const { AtomicU64::new(0) }; 160];
    /// By IMEM address (word), with the word last seen there.
    static PCS: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];
    static WORDS: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];

    #[inline]
    pub(super) fn count(op: u32, k: super::K, pc: u32) {
        use super::K;
        if ON.load(Relaxed) {
            PCS[(pc >> 2) as usize & 1023].fetch_add(1, Relaxed);
            WORDS[(pc >> 2) as usize & 1023].store(op as u64, Relaxed);
            let i = match k {
                K::Vector => 64 + (op & 63) as usize,
                K::Lwc2 | K::Swc2 => 128 + (k == K::Swc2) as usize * 16 + ((op >> 11) & 15) as usize,
                k => k as usize,
            };
            COUNT[i].fetch_add(1, Relaxed);
        }
    }

    /// `K`'s operations in order.
    const SCALAR: [&str; 49] = [
        "NOP", "SLL", "SRL", "SRA", "SLLV", "SRLV", "SRAV", "JR", "JALR", "BREAK", "ADDU", "SUBU", "AND", "OR", "XOR",
        "NOR", "SLT", "SLTU", "BLTZ", "BGEZ", "BLTZAL", "BGEZAL", "J", "JAL", "BEQ", "BNE", "BLEZ", "BGTZ", "ADDIU",
        "SLTI", "SLTIU", "ANDI", "ORI", "XORI", "LUI", "MFC0", "MTC0", "COP2 move", "COP2 vector", "LB", "LH", "LW",
        "LBU", "LHU", "SB", "SH", "SW", "LWC2", "SWC2",
    ];
    const VU: [&str; 64] = [
        "VMULF", "VMULU", "VRNDP", "VMULQ", "VMUDL", "VMUDM", "VMUDN", "VMUDH", "VMACF", "VMACU", "VRNDN", "VMACQ", "VMADL",
        "VMADM", "VMADN", "VMADH", "VADD", "VSUB", "V12", "VABS", "VADDC", "VSUBC", "V16", "V17", "V18", "V19", "V1A",
        "V1B", "V1C", "VSAR", "V1E", "V1F", "VLT", "VEQ", "VNE", "VGE", "VCL", "VCH", "VCR", "VMRG", "VAND", "VNAND",
        "VOR", "VNOR", "VXOR", "VNXOR", "V2E", "V2F", "VRCP", "VRCPL", "VRCPH", "VMOV", "VRSQ", "VRSQL", "VRSQH",
        "VNOP", "V38", "V39", "V3A", "V3B", "V3C", "V3D", "V3E", "VNULL",
    ];

    /// The PC counts: (count, IMEM address, word).
    pub fn take_pcs() -> Vec<(u64, u32, u32)> {
        (0..1024).map(|i| (PCS[i].swap(0, Relaxed), 4 * i as u32, WORDS[i].load(Relaxed) as u32)).filter(|x| x.0 > 0).collect()
    }

    /// Leads ended by a non-local instruction, by its IMEM address (word).
    static STOPS: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];
    static STOP_WORDS: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];

    #[inline]
    pub(super) fn stop(op: u32, pc: u32) {
        if ON.load(Relaxed) {
            STOPS[(pc >> 2) as usize & 1023].fetch_add(1, Relaxed);
            STOP_WORDS[(pc >> 2) as usize & 1023].store(op as u64, Relaxed);
        }
    }

    /// The stop counts: (count, IMEM address, word).
    pub fn take_stops() -> Vec<(u64, u32, u32)> {
        (0..1024)
            .map(|i| (STOPS[i].swap(0, Relaxed), 4 * i as u32, STOP_WORDS[i].load(Relaxed) as u32))
            .filter(|x| x.0 > 0)
            .collect()
    }

    /// The counts, largest first: (count, name).
    pub fn take() -> Vec<(u64, String)> {
        let mut v: Vec<(u64, String)> = (0..160)
            .map(|i| {
                let name = match i {
                    0..64 => SCALAR.get(i).unwrap_or(&"?").to_string(),
                    64..128 => VU[i - 64].to_string(),
                    128..144 => format!("LWC2.{}", i - 128),
                    _ => format!("SWC2.{}", i - 144),
                };
                (COUNT[i].swap(0, Relaxed), name)
            })
            .filter(|x| x.0 > 0)
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        v
    }
}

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

/// Where a lead began (`Rsp::run_ahead`): everything a local step can change.
#[derive(Clone)]
struct Checkpoint {
    r: [u32; 32],
    branch: Option<u32>,
    vu: Vu,
    retired: u64,
    pc: u32,
    dmem: Box<[u8; 0x1000]>,
    /// What local COP0 writes and reads change: the next DMA's addresses and the semaphore.
    mem_addr_next: u32,
    dram_addr_next: u32,
    semaphore: bool,
}

impl Default for Checkpoint {
    fn default() -> Checkpoint {
        Checkpoint {
            r: [0; 32],
            branch: None,
            vu: Vu::default(),
            retired: 0,
            pc: 0,
            dmem: Box::new([0; 0x1000]),
            mem_addr_next: 0,
            dram_addr_next: 0,
            semaphore: false,
        }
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
    /// Local steps executed ahead of the time that pays for them (`run_ahead`). Zero at every
    /// field's end (`N64::run_frame` syncs), so never in a save state.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub(crate) ahead: u64,
    /// The state where the lead began and the steps executed since (valid while `ahead` > 0).
    #[cfg_attr(feature = "savestate", serde(skip))]
    ckpt: Box<Checkpoint>,
    #[cfg_attr(feature = "savestate", serde(skip))]
    since: u64,
    /// Debug: every lead, once paid for, is replayed one step at a time from its checkpoint and
    /// compared with what ran ahead, each step checked to leave the rest of the machine as it
    /// found it (`STARFRUIT_RSP_CHECK=1`).
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub check: bool,
    /// Leads begun, steps run ahead and syncs that went back (speed reporting).
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub lead_stats: [u64; 3],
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
            ahead: 0,
            ckpt: Box::default(),
            since: 0,
            check: false,
            lead_stats: [0; 3],
        }
    }
}

impl Rsp {
    /// Gives the RSP the time `cpu_cycles` CPU cycles take, and runs it while it is not halted.
    #[inline]
    pub fn run(&mut self, sys: &mut System, cpu_cycles: u32) {
        if sys.sp.status & SP_HALTED != 0 {
            debug_assert_eq!(self.ahead, 0, "halted with a lead");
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
        if self.ahead > 0 {
            // Steps already run ahead are paid for, not executed again.
            let paid = (self.debt / 3).min(self.ahead);
            self.debt -= 3 * paid;
            self.ahead -= paid;
            if self.ahead > 0 {
                return;
            }
            self.lead_paid(sys);
        }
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
            if self.ahead > 0 {
                // run ahead already (local: neither the interrupt line nor an event moves)
                self.ahead -= 1;
                if self.ahead == 0 {
                    self.lead_paid(sys);
                }
                continue;
            }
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

    /// Runs ahead of the CPU (slices, see the module): executes the next instructions while each
    /// is `local`, up to the last one due within `budget` CPU cycles from now, adding them to
    /// `ahead`. Returns how many CPU cycles from now the next one is due, which is not local (the
    /// CPU stops once it has run that long, and `run` executes it after the CPU instruction that
    /// got there, as the per-instruction protocol does), or `u64::MAX` when none is due within
    /// the budget. The RSP is not halted.
    pub fn run_ahead(&mut self, sys: &mut System, budget: u64) -> u64 {
        if std::mem::take(&mut sys.sp.pc_written) {
            self.branch = None;
        }
        if !sys.sp.imem_clean {
            self.predecode(sys);
        }
        // Instruction `ahead + 1` is paid for once the debt reaches 3 (ahead + 1), 2 a cycle, so
        // it is due in ceil((3 (ahead + 1) - debt) / 2) cycles, and within the budget while
        // 3 (ahead + 1) <= debt + 2 budget.
        let due = |ahead: u64, debt: u64| (3 * (ahead + 1) - debt).div_ceil(2);
        let last = self.debt.saturating_add(budget.saturating_mul(2)) / 3;
        if last <= self.ahead {
            return u64::MAX;
        }
        let n = self.run_local(sys, last - self.ahead);
        let stopped = n < last - self.ahead;
        self.ahead += n;
        self.since += n;
        self.lead_stats[1] += n;
        if stopped { due(self.ahead, self.debt) } else { u64::MAX }
    }

    /// `run_ahead`'s loop (direct dispatch): up to `max` steps while each is `local`, checking
    /// only COP0 and BREAK (everything else is), the PC in a register and IMEM clean throughout
    /// (a local step writes only DMEM). Checkpoints before the first when no lead is open.
    /// Returns the steps executed.
    #[inline]
    fn run_local(&mut self, sys: &mut System, max: u64) -> u64 {
        let mut pc = sys.sp.pc & 0xFFC;
        let mut i = 0;
        while i < max {
            let (op, k) = self.code[(pc >> 2) as usize];
            if matches!(k, K::Mfc0 | K::Mtc0 | K::Break) {
                let due = (3 * (self.ahead + i + 1) - self.debt).div_ceil(2);
                if !local(sys, op, k, sys.cycles + due) {
                    #[cfg(feature = "rsp-hist")]
                    hist::stop(op, pc);
                    break;
                }
            }
            if i == 0 && self.ahead == 0 {
                self.checkpoint(sys);
            }
            let next = match self.branch.take() {
                Some(t) => t,
                None => (pc + 4) & 0xFFC,
            };
            sys.sp.pc = next;
            #[cfg(feature = "rsp-hist")]
            hist::count(op, k, pc);
            self.execute(sys, op, k, pc);
            self.r[0] = 0;
            pc = next;
            i += 1;
        }
        debug_assert!(sys.sp.imem_clean, "a local step wrote IMEM");
        self.retired += i;
        i
    }

    /// Back to the state at the time paid for: the checkpoint, then only the steps due by now.
    /// Before the CPU reads DMEM or SP_PC or writes the SP or DP (`N64::step`), and at a field's
    /// end.
    pub fn sync(&mut self, sys: &mut System) {
        if self.ahead == 0 {
            return;
        }
        let replay = self.since - self.ahead;
        self.restore(sys);
        self.ahead = 0;
        self.since = 0;
        self.lead_stats[2] += 1;
        for _ in 0..replay {
            self.step(sys);
        }
    }

    #[cold]
    fn checkpoint(&mut self, sys: &System) {
        let c = &mut *self.ckpt;
        c.r = self.r;
        c.branch = self.branch;
        c.vu.clone_from(&self.vu);
        c.retired = self.retired;
        c.pc = sys.sp.pc;
        c.dmem.copy_from_slice(&sys.sp.mem[..0x1000]);
        c.mem_addr_next = sys.sp.mem_addr_next;
        c.dram_addr_next = sys.sp.dram_addr_next;
        c.semaphore = sys.sp.semaphore;
        self.since = 0;
        self.lead_stats[0] += 1;
    }

    fn restore(&mut self, sys: &mut System) {
        let c = &*self.ckpt;
        self.r = c.r;
        self.branch = c.branch;
        self.vu.clone_from(&c.vu);
        self.retired = c.retired;
        sys.sp.pc = c.pc;
        sys.sp.mem[..0x1000].copy_from_slice(&c.dmem[..]);
        sys.sp.mem_addr_next = c.mem_addr_next;
        sys.sp.dram_addr_next = c.dram_addr_next;
        sys.sp.semaphore = c.semaphore;
    }

    /// The lead is paid for: done with its checkpoint (in `check` mode, after replaying it).
    fn lead_paid(&mut self, sys: &mut System) {
        if self.check {
            self.verify_lead(sys);
        }
        self.since = 0;
    }

    /// `check` mode: the lead replayed one step at a time from its checkpoint must end where it
    /// ended running ahead, each step leaving the interrupt line, the next event, the SP's
    /// status and DMA and the DP's registers as they were.
    #[cold]
    fn verify_lead(&mut self, sys: &mut System) {
        use crate::cpu::Bus;
        let state = |r: &Rsp, sys: &System| {
            let sp = &sys.sp;
            let regs = (sp.pc, sp.mem_addr_next, sp.dram_addr_next, sp.semaphore);
            (r.r, r.branch, r.vu.clone(), r.retired, regs, sp.mem[..0x1000].to_vec())
        };
        let ahead = state(self, sys);
        self.restore(sys);
        let seen = |sys: &System| {
            (Bus::irq(sys), sys.next_event(), sys.sp.status, sys.sp.busy_until, sys.dp.start, sys.dp.end, sys.dp.current, sys.dp.status)
        };
        for i in 0..self.since {
            let before = seen(sys);
            let pc = sys.sp.pc;
            self.step(sys);
            assert!(seen(sys) == before, "STARFRUIT_RSP_CHECK: step {i} of a lead (at {pc:03x}) was not local");
        }
        let replayed = state(self, sys);
        assert!(replayed == ahead, "STARFRUIT_RSP_CHECK: a lead of {} steps replayed differently", self.since);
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
        #[cfg(feature = "rsp-hist")]
        hist::count(op, k, pc);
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

/// Whether the instruction `op` (`k`), due at cycle `due`, is local (`Rsp::run_ahead`). The
/// RSP's only ways out are COP0 and BREAK. BREAK never is. Of the COP0 writes, those that only
/// set the next DMA's addresses (rd 0, 1: latched until a DMA starts, which is never local) or
/// release the semaphore (rd 7), or do nothing (rd 5, 6), are; a DMA (rd 2, 3), SP_STATUS (rd 4)
/// and the DP's registers (rd 8 on) are not. Of the reads, the DP's CLOCK (rd 12, and its alias
/// at rd 4 + 8n for n >= 1: the time) is not. The SP's DMA busy bits (rd 4 STATUS, rd 6
/// DMA_BUSY) are while no SP DMA is in flight (then only a non-local COP0 write or a CPU write,
/// which syncs first, starts one), or while it ends at least `MAX_STEP` cycles after `due`:
/// whatever CPU instruction pays for the read ends before the DMA does, so its completion event
/// runs after the read in any case. Everything else they read (the semaphore, which reading
/// sets; rd 0-3 and 5; the DP's START, END, CURRENT and STATUS; the zeros) changes only through
/// the RSP's own COP0 writes or a CPU access, which syncs first (`Cpu::may_touch_rsp`), so
/// those are local, and the checkpoint keeps what local writes change.
#[inline]
fn local(sys: &System, op: u32, k: K, due: u64) -> bool {
    let rd = (op >> 11) & 31;
    match k {
        K::Break => false,
        K::Mtc0 => matches!(rd, 0 | 1 | 5 | 6 | 7),
        K::Mfc0 => match rd {
            4 | 6 => sys.sp.busy_until == 0 || due + MAX_STEP <= sys.sp.busy_until,
            rd => rd < 8 || rd & 7 != 4,
        },
        _ => true,
    }
}

/// More PClocks than any one CPU instruction takes run by `step` (DDIV's 68 is the most; an RCP
/// read stalls 22).
const MAX_STEP: u64 = 2 * crate::cpu::block::MAX_COST;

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

#[cfg(test)]
mod tests {
    //! The slices' rollback (`Rsp::sync`) fuzzed: random programs run ahead, are paid for in
    //! random pieces up to a random point, and synced back; the state must be what running the
    //! same pieces one step at a time gives, and stay so after more time.

    use super::*;
    use crate::N64;
    use crate::cart::Cart;

    fn next(x: &mut u64) -> u64 {
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        *x
    }

    /// A random instruction, weighted towards what microcode does: scalar ALU, branches and
    /// jumps, DMEM loads and stores, vector computes, COP2 moves, LWC2/SWC2, and COP0 reads and
    /// the local writes (with now and then a DMA or SP_STATUS write or a BREAK, which end a lead;
    /// no DP writes, which would draw random commands).
    fn random_op(x: &mut u64) -> u32 {
        let r = next(x);
        let (rs, rt, rd) = ((r >> 8) as u32 & 31, (r >> 13) as u32 & 31, (r >> 18) as u32 & 31);
        let low = (r >> 23) as u32;
        match r % 20 {
            0..=3 => {
                const F: [u32; 14] = [0x00, 0x02, 0x03, 0x04, 0x06, 0x07, 0x21, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2A, 0x2B];
                rs << 21 | rt << 16 | rd << 11 | (low & 31) << 6 | F[(low >> 5) as usize % F.len()]
            }
            4..=5 => (0x08 + (low & 7)) << 26 | rs << 21 | rt << 16 | (low >> 3 & 0xFFFF),
            6..=7 => {
                // a short branch (BEQ BNE BLEZ BGTZ, or REGIMM's BLTZ BGEZ BLTZAL BGEZAL)
                let off = (low & 15) as i32 - 8;
                let op = match low >> 4 & 7 {
                    0..=3 => (4 + (low >> 4 & 3)) << 26 | rs << 21 | rt << 16,
                    k => 1 << 26 | rs << 21 | [0, 1, 0x10, 0x11][k as usize - 4] << 16,
                };
                op | (off as u32 & 0xFFFF)
            }
            8 => (2 + (low & 1)) << 26 | (low >> 1 & 0x3FF),
            9..=10 => [0x20, 0x21, 0x23, 0x24, 0x25, 0x28, 0x29, 0x2B][(low & 7) as usize] << 26 | rs << 21 | rt << 16 | (low >> 3 & 0xFFFF),
            11..=13 => 0x12 << 26 | 1 << 25 | (r >> 30) as u32 & 0x01FF_FFFF,
            14 => 0x12 << 26 | [0, 2, 4, 6][(low & 3) as usize] << 21 | rt << 16 | rd << 11 | (low >> 2 & 15) << 7,
            15..=17 => {
                let op = if low & 1 == 0 { 0x32 } else { 0x3A };
                op << 26 | rs << 21 | rt << 16 | (low >> 1 & 15) << 11 | (low >> 5 & 15) << 7 | (low >> 9 & 0x7F)
            }
            18 => mfc0(rt, low & 15),
            _ => match low % 16 {
                0 => 0x0D,
                1 => 0x10 << 26 | 4 << 21 | rt << 16 | ([2, 3, 4][(low >> 4) as usize % 3]) << 11,
                _ => 0x10 << 26 | 4 << 21 | rt << 16 | [0, 1, 5, 6, 7][(low >> 4) as usize % 5] << 11,
            },
        }
    }
    fn mfc0(rt: u32, rd: u32) -> u32 {
        0x10 << 26 | rt << 16 | rd << 11
    }

    /// A machine with `seed`'s random program in IMEM and random registers and DMEM, the RSP
    /// running (the CPU never runs: the RSP alone, as `run` gives it time).
    fn machine(seed: u64) -> N64 {
        let mut rom = vec![0u8; 0x2000];
        rom[0] = 0x80;
        let mut n = N64::new(Cart::new(rom).unwrap(), true);
        n.set_serial_rdp(true);
        let mut x = seed | 1;
        for k in 0..1024 {
            let w = random_op(&mut x);
            n.sys.sp.mem[0x1000 + 4 * k..0x1004 + 4 * k].copy_from_slice(&w.to_be_bytes());
        }
        for b in n.sys.sp.mem[..0x1000].iter_mut() {
            *b = next(&mut x) as u8;
        }
        for r in n.rsp.r.iter_mut() {
            *r = next(&mut x) as u32;
        }
        for v in n.rsp.vu.v.iter_mut().flatten() {
            *v = next(&mut x) as u16;
        }
        n.sys.sp.imem_clean = false;
        n.sys.sp.pc = (next(&mut x) as u32 & 0x3FF) << 2;
        n.sys.sp.status &= !SP_HALTED;
        n
    }

    fn state(n: &N64) -> impl PartialEq + std::fmt::Debug {
        let (r, s) = (&n.rsp, &n.sys.sp);
        (
            (r.r, r.branch, r.vu.clone(), r.retired, r.debt),
            (s.pc, s.status, s.mem_addr_next, s.dram_addr_next, s.semaphore, s.busy_until, n.sys.dp.end, n.sys.mi.intr),
            s.mem.clone(),
        )
    }

    #[test]
    fn a_lead_syncs_back_to_any_point() {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let (mut leads, mut long) = (0, 0);
        for case in 0..400 {
            let seed = next(&mut x);
            let (mut a, mut b) = (machine(seed), machine(seed));
            let budget = next(&mut x) % 3000 + 1;
            a.rsp.run_ahead(&mut a.sys, budget);
            let lead = a.rsp.ahead;
            leads += (lead > 0) as u32;
            long += (lead > 100) as u32;
            // pay for part of it (or all, or past it) in random pieces, then sync
            let mut pay = next(&mut x) % (budget + 20);
            while pay > 0 {
                let c = (next(&mut x) % 40 + 1).min(pay);
                a.rsp.run(&mut a.sys, c as u32);
                b.rsp.run(&mut b.sys, c as u32);
                pay -= c;
            }
            a.rsp.sync(&mut a.sys);
            assert_eq!(a.rsp.ahead, 0);
            assert_eq!(state(&a), state(&b), "case {case}: seed {seed:x}, budget {budget}, lead {lead}");
            // and on from there, ahead again
            if a.sys.sp.status & SP_HALTED == 0 {
                a.rsp.run_ahead(&mut a.sys, 500);
            }
            a.rsp.run(&mut a.sys, 333);
            b.rsp.run(&mut b.sys, 333);
            a.rsp.sync(&mut a.sys);
            assert_eq!(state(&a), state(&b), "case {case}, after: seed {seed:x}");
        }
        assert!(leads > 300 && long > 50, "{leads} leads, {long} over 100 steps");
    }
}
