//! The block executor (M8's cached interpreter): runs a straight line of instructions from RDRAM
//! without `step`'s per-instruction fetch, interrupt check and time keeping, exactly as `step`
//! would have run them. The plain interpreter stays the reference (`Cpu::cached` false).
//!
//! A block is up to `BLOCK_MAX` words from one physical page, ending after a branch's delay
//! slot, kept in a direct-mapped cache by physical address with its words and each word's kind.
//! Nothing invalidates it: every entry compares the cached words with RDRAM (and checks that no
//! RDP draw is pending there), so any writer (the CPU, a DMA, the RDP) is caught; a store into
//! the block running ends it after the store.
//!
//! The caller gives a budget of PClocks in which nothing outside the CPU happens: no timed event
//! (`System::next_event`), Count does not reach Compare. With the RSP halted, the interrupt line
//! and Cause cannot change except through the CPU, so the per-instruction checks `step` makes
//! are all false and are made once, at entry. With it running, the caller passes a hook that
//! runs it after each instruction, as `N64::step` does, with the machine's time ticked per
//! instruction (so the RSP sees it exact), and stops the block once the RSP changes anything the
//! CPU could see out of order (`N64::block`). Each instruction runs with the PC fields `step`
//! would set; Random, Count and the retired count (and with the RSP halted the machine's time)
//! are advanced once at the end. The block stops before any instruction whose effect could
//! depend on the time or change the interrupt line or the fetch page (COP0 but MFC0 of other
//! than Count and Random, LL/SC, LDL and the like, a load or store that is not to plain RDRAM or
//! would fault), which `step` then runs; and after any exception, a store into the block, or a
//! leave of the straight line (a taken branch, a skipped delay slot).

use super::{Access, Bus, Cpu, Cur, FETCH_BITS, FetchPage, sext16, sx32};

/// The longest block, in instructions.
pub const BLOCK_MAX: usize = 32;
/// Blocks in the cache (direct mapped by physical word address).
const SETS: usize = 1 << 13;
/// The most PClocks one instruction takes inside a block: DDIV's 1 + 67, the FPU's at most 58.
pub const MAX_COST: u64 = 80;

/// A word's kind: the low 4 bits are an access size, with these flags.
const PLAIN: u8 = 0;
const LOAD: u8 = 0x10;
const STORE: u8 = 0x20;
/// LWL/LWR/SWL/SWR: the aligned word around the address.
const WORD_OF: u8 = 0x40;
const STOP: u8 = 0x80;
/// MTC0 to Status: run, then the block ends (it may enable an interrupt that is pending, or
/// change the mode; the next block's entry checks both).
const STATUS: u8 = 0x0F;

/// One block: `n` words from `paddr` (`u32::MAX`: empty), also as the bytes RDRAM holds, each
/// word's kind and the most PClocks it can take (`max_cost`).
#[derive(Clone)]
struct Block {
    paddr: u32,
    n: u8,
    words: [u32; BLOCK_MAX],
    bytes: [u8; 4 * BLOCK_MAX],
    kinds: [u8; BLOCK_MAX],
    costs: [u8; BLOCK_MAX],
}

impl Default for Block {
    fn default() -> Block {
        Block { paddr: u32::MAX, n: 0, words: [0; BLOCK_MAX], bytes: [0; 4 * BLOCK_MAX], kinds: [0; BLOCK_MAX], costs: [0; BLOCK_MAX] }
    }
}

/// The most PClocks `op` (of kind `k`) can take in a block: 1 for what `run_cached` does in
/// place (`simple`, and the loads and stores it completes itself; when `simple` turns down a
/// 64-bit op it is reserved, and raising takes 1 too), `MAX_COST` for what goes to `execute`.
/// A block runs a word only while its cost fits the budget, so it stops exactly where `step`
/// must take over, not `MAX_COST` early: libultra's thread switch, say, runs right after a PI
/// DMA starts, within a few dozen PClocks of the DMA's end.
fn max_cost(op: u32, k: u8) -> u8 {
    let o = op >> 26;
    let cheap = if k & (LOAD | STORE) != 0 {
        matches!(o, 0x20 | 0x21 | 0x23 | 0x24 | 0x25 | 0x27 | 0x37 | 0x28 | 0x29 | 0x2B | 0x3F | 0x31 | 0x35 | 0x39 | 0x3D)
    } else if k != PLAIN {
        false
    } else {
        match o {
            0x00 => matches!(
                op & 0x3F,
                0x00 | 0x02 | 0x03 | 0x04 | 0x06 | 0x07 | 0x08 | 0x09 | 0x10..=0x14 | 0x16 | 0x17 | 0x21 | 0x23..=0x27 | 0x2A | 0x2B | 0x2D | 0x2F | 0x38 | 0x3A..=0x3C | 0x3E | 0x3F
            ),
            0x01 => matches!((op >> 16) & 31, 0x00..=0x03 | 0x10..=0x13),
            0x02..=0x07 | 0x09..=0x0F | 0x14..=0x17 => true,
            _ => false,
        }
    };
    if cheap { 1 } else { MAX_COST as u8 }
}

/// The block cache (allocated on first use).
#[derive(Clone, Default)]
pub struct Blocks {
    sets: Vec<Block>,
}

/// What the block executor makes of `op`.
fn kind(op: u32) -> u8 {
    match op >> 26 {
        // MFC0/DMFC0 of anything but Count and Random read nothing that moves in a block (Cause's
        // IP bits are constant within the budget); the rest of COP0 (MTC0, ERET, TLB ops) can
        // change the interrupt line or the fetch page.
        0x10 if (op >> 21) & 31 <= 1 && !matches!((op >> 11) & 31, 1 | 9) => PLAIN,
        0x10 if (op >> 21) & 31 == 4 && (op >> 11) & 31 == 12 => STATUS,
        // COP0, LDL/LDR/SDL/SDR, LL/LLD/SC/SCD. (CACHE only checks for a fault: plain.)
        0x10 | 0x1A | 0x1B | 0x2C | 0x2D | 0x30 | 0x34 | 0x38 | 0x3C => STOP,
        0x20 | 0x24 => LOAD | 1,
        0x21 | 0x25 => LOAD | 2,
        0x23 | 0x27 | 0x31 => LOAD | 4,
        0x37 | 0x35 => LOAD | 8,
        0x22 | 0x26 => LOAD | WORD_OF | 4,
        0x28 => STORE | 1,
        0x29 => STORE | 2,
        0x2B | 0x39 => STORE | 4,
        0x3F | 0x3D => STORE | 8,
        0x2A | 0x2E => STORE | WORD_OF | 4,
        _ => PLAIN,
    }
}

/// Whether `op` is a branch or jump (its delay slot ends the block).
fn is_branch(op: u32) -> bool {
    match op >> 26 {
        0x00 => matches!(op & 0x3F, 0x08 | 0x09),
        0x01 => matches!((op >> 16) & 31, 0x00..=0x03 | 0x10..=0x13),
        0x02..=0x07 | 0x14..=0x17 => true,
        0x11 => (op >> 21) & 31 == 8,
        _ => false,
    }
}

impl Cpu {
    /// `translate` for a load or store, with KSEG0/KSEG1 in kernel mode done here.
    #[inline(always)]
    fn translate_data(&mut self, va: u64, store: bool) -> Option<u32> {
        if va == sx32(va) && (va as u32) >> 30 == 2 && self.cop0.mode() == 0 {
            return Some(va as u32 & 0x1FFF_FFFF);
        }
        self.translate(va, if store { Access::Store } else { Access::Load }).ok()
    }

    /// Runs blocks from `pc` within `budget` PClocks (see the module), one after another while
    /// control stays on the fetch page and no fast path's hint is reached (`N64::idle`,
    /// `N64::spin`), stopping too as soon as `target` PClocks have run (the RSP's next non-local
    /// instruction is due: `N64::block`). Returns the PClocks run, already added to the machine's
    /// time; 0 when it ran nothing (`step` runs the instruction).
    pub fn run_block<B: Bus>(
        &mut self,
        bus: &mut B,
        budget: u64,
        target: u64,
        mut hook: Option<&mut dyn FnMut(&mut B, u32) -> bool>,
    ) -> u64 {
        let mut f = self.fetch_page;
        if !(self.cached
            && self.cop0.status & FETCH_BITS == f.status
            && self.cop0.asid() == f.asid
            && self.tlb.generation == f.tlb
            && !self.cop0.reverse_endian()
            && budget > 0)
        {
            return 0;
        }
        self.cop0.set_ip2(bus.irq());
        if self.cop0.interrupt_pending() {
            return 0;
        }
        if self.blocks.sets.is_empty() {
            self.blocks.sets = vec![Block::default(); SETS];
        }
        // The cache is out of `self` while blocks run (`execute` never looks at it).
        let mut sets = std::mem::take(&mut self.blocks.sets);
        let (mut k, mut spent) = (0u64, 0u64);
        loop {
            let pc = self.pc;
            // Status, the ASID and the TLB are as at entry (no COP0 instruction runs here, and
            // an exception ends the chain), so the fetch page still holds while pc is on it.
            // Onto another page: translated here and the fetch page set as `fetch` sets it
            // (KSEG0/KSEG1 in kernel mode directly, else `translate`, which has no side effects
            // when the address maps; when it does not, `step` takes the exception). GoldenEye
            // runs from mapped KUSEG: every jump to another page went through `step`.
            if pc >> 12 != f.vpage && pc & 3 == 0 {
                let paddr = if pc == sx32(pc) && (pc as u32) >> 30 == 2 && self.cop0.mode() == 0 {
                    Some(pc as u32 & 0x1FFF_FFFF)
                } else {
                    self.translate(pc, Access::Fetch).ok()
                };
                if let Some(p) = paddr {
                    f = FetchPage { vpage: pc >> 12, ppage: p & !0xFFF, ..f };
                    self.fetch_page = f;
                }
            }
            if self.delay_slot
                || self.next_pc != pc.wrapping_add(4)
                || pc & 3 != 0
                || pc >> 12 != f.vpage
                || (k > 0 && (pc == self.idle_hint || (pc == self.spin_hint && !self.spin_tried)))
                || spent >= budget
                || spent >= target
            {
                break;
            }
            let paddr = f.ppage | (pc as u32 & 0xFFF);
            let set = (paddr >> 2) as usize & (SETS - 1);
            let b = &sets[set];
            let len = 4 * b.n as usize;
            let valid = b.paddr == paddr && bus.ram_bytes(paddr, len).is_some_and(|w| same(w, &b.bytes[..len]));
            if !valid {
                sets[set] = build(bus, paddr);
            }
            let before = k;
            let go_on = self.run_cached(bus, &sets[set], budget, target, &mut k, &mut spent, &mut hook);
            if !go_on || k == before {
                break;
            }
        }
        self.blocks.sets = sets;
        if k > 0 {
            self.cop0.advance_random(k);
            self.cop0.tick(spent as u32);
            self.retired += k;
            self.block_retired += k;
            if hook.is_none() {
                bus.tick(spent as u32);
            }
        }
        spent
    }

    /// Runs block `b` from its first word, adding to `k` instructions and `spent` PClocks.
    /// Returns whether the chain may go on (the block ran to its end or control left its
    /// straight line) rather than stopping (an exception, a store into the block, a word for
    /// `step`, the budget).
    #[inline(always)]
    fn run_cached<B: Bus>(
        &mut self,
        bus: &mut B,
        b: &Block,
        budget: u64,
        target: u64,
        k: &mut u64,
        spent: &mut u64,
        hook: &mut Option<&mut dyn FnMut(&mut B, u32) -> bool>,
    ) -> bool {
        let (pc, paddr) = (self.pc, b.paddr);
        let n = b.n as usize;
        let end = paddr + 4 * n as u32;
        for i in 0..n {
            if self.pc != pc.wrapping_add(4 * i as u64) {
                return true;
            }
            if *spent + b.costs[i] as u64 > budget || *spent >= target {
                return false;
            }
            let op = b.words[i];
            let kind = b.kinds[i];
            let mut last = false;
            let mut done = false;
            if kind == STATUS {
                last = true;
            } else if kind != PLAIN {
                if kind == STOP {
                    return false;
                }
                // A load or store: only to plain RDRAM, and only one that will not fault. The
                // common ones are done here (what `execute`, `load`/`store` and the bus's plain
                // RDRAM path do, without translating twice); the rest go through `execute`.
                let size = (kind & 0x0F) as usize;
                let va = self.r[((op >> 21) & 31) as usize].wrapping_add(sext16(op & 0xFFFF));
                let va = if kind & WORD_OF != 0 { va & !3 } else { va };
                if va & (size as u64 - 1) != 0 {
                    return false;
                }
                let store = kind & STORE != 0;
                let Some(p) = self.translate_data(va, store) else { return false };
                let rt = ((op >> 16) & 31) as usize;
                let o = op >> 26;
                if matches!(o, 0x27 | 0x37 | 0x3F) && !self.ops64() {
                    return false;
                }
                // LWC1/LDC1/SWC1/SDC1 (an unusable FPU raises in `step`): the FPR as `fpu_mem`
                // reads and writes it.
                let fpu = matches!(o, 0x31 | 0x35 | 0x39 | 0x3D);
                if fpu && !self.cop0.cop_usable(1) {
                    return false;
                }
                if store {
                    last = p < end && p + size as u32 > paddr;
                    if matches!(o, 0x28 | 0x29 | 0x2B | 0x3F | 0x39 | 0x3D) {
                        let Some(m) = bus.ram_mut(p, size) else { return false };
                        let v = match o {
                            0x39 => self.fpu.get32(rt, self.cop0.fr()) as u64,
                            0x3D => self.fpu.get64(rt, self.cop0.fr()),
                            _ => self.r[rt],
                        };
                        for (i, x) in m.iter_mut().enumerate() {
                            *x = (v >> ((size - 1 - i) * 8)) as u8;
                        }
                        done = true;
                    } else if bus.ram_bytes(p, size).is_none() {
                        return false;
                    }
                } else {
                    let Some(m) = bus.ram_bytes(p, size) else { return false };
                    if matches!(o, 0x20 | 0x21 | 0x23 | 0x24 | 0x25 | 0x27 | 0x37) {
                        let v = m.iter().fold(0u64, |v, &x| v << 8 | x as u64);
                        let v = match o {
                            0x20 => v as u8 as i8 as i64 as u64,
                            0x21 => v as u16 as i16 as i64 as u64,
                            0x23 => sx32(v),
                            _ => v,
                        };
                        if rt != 0 {
                            self.r[rt] = v;
                        }
                        done = true;
                    } else if fpu {
                        let v = m.iter().fold(0u64, |v, &x| v << 8 | x as u64);
                        if o == 0x31 {
                            self.fpu.set32(rt, self.cop0.fr(), v as u32);
                        } else {
                            self.fpu.set64(rt, self.cop0.fr(), v);
                        }
                        done = true;
                    }
                }
            }
            // What `step` does around `execute`, but the fetch, the interrupt check and the time.
            self.cur = Cur { pc: self.pc, delay: self.delay_slot };
            self.delay_slot = false;
            self.pc = self.next_pc;
            self.next_pc = self.pc.wrapping_add(4);
            *k += 1;
            let cost;
            let mut stop = false;
            if done || self.simple(op) {
                // a plain RDRAM access or a simple instruction: one PClock, no stall
                cost = 1;
            } else {
                let raised = self.raised;
                if op >> 26 == 0x11 {
                    // COP1 straight to its handler, as `execute` would
                    let btarget = self.pc.wrapping_add(sext16(op & 0xFFFF) << 2);
                    self.cop1_op(op, ((op >> 21) & 31) as usize, ((op >> 16) & 31) as usize, btarget);
                } else {
                    self.execute(bus, op);
                }
                cost = 1 + std::mem::take(&mut self.stall) + bus.take_stall();
                stop = self.raised != raised;
            }
            *spent += cost as u64;
            if let Some(h) = hook.as_mut() {
                bus.tick(cost);
                if !h(bus, cost) {
                    stop = true;
                }
            }
            if stop {
                return false;
            }
            if last {
                return false;
            }
        }
        true
    }
}

impl Cpu {
    /// The commonest integer instructions, exactly as `execute` runs them (none of them can raise
    /// an exception or stall): true when `op` was one. The PC fields are already advanced. The
    /// jumps and branches, the HI/LO moves and the 64-bit ALU ops are here too: `execute` is one
    /// large function, and calling it costs more than these do.
    #[inline(always)]
    fn simple(&mut self, op: u32) -> bool {
        let rs = ((op >> 21) & 31) as usize;
        let rt = ((op >> 16) & 31) as usize;
        let imm = op & 0xFFFF;
        let simm = sext16(imm);
        let s = self.r[rs];
        let t = self.r[rt];
        match op >> 26 {
            0x00 => {
                let rd = ((op >> 11) & 31) as usize;
                let sa = (op >> 6) & 31;
                match op & 0x3F {
                    0x00 => self.set32(rd, (t as u32) << sa),
                    0x02 => self.set32(rd, (t as u32) >> sa),
                    0x03 => self.set32(rd, ((t as i64) >> sa) as u32),
                    0x04 => self.set32(rd, (t as u32) << (s & 31)),
                    0x06 => self.set32(rd, (t as u32) >> (s & 31)),
                    0x07 => self.set32(rd, ((t as i64) >> (s & 31)) as u32),
                    0x21 => self.set32(rd, (s as u32).wrapping_add(t as u32)),
                    0x23 => self.set32(rd, (s as u32).wrapping_sub(t as u32)),
                    0x24 => self.set(rd, s & t),
                    0x25 => self.set(rd, s | t),
                    0x26 => self.set(rd, s ^ t),
                    0x27 => self.set(rd, !(s | t)),
                    0x2A => self.set(rd, ((s as i64) < (t as i64)) as u64),
                    0x2B => self.set(rd, (s < t) as u64),
                    0x08 => self.branch(true, s),
                    0x09 => {
                        self.set(rd, self.pc.wrapping_add(4));
                        self.branch(true, s);
                    }
                    0x10 => self.set(rd, self.hi),
                    0x11 => self.hi = s,
                    0x12 => self.set(rd, self.lo),
                    0x13 => self.lo = s,
                    // The 64-bit ones, which are reserved in 32-bit user and supervisor modes.
                    0x14 | 0x16 | 0x17 | 0x2D | 0x2F | 0x38 | 0x3A | 0x3B | 0x3C | 0x3E | 0x3F if !self.ops64() => {
                        return false;
                    }
                    0x14 => self.set(rd, t << (s & 63)),
                    0x16 => self.set(rd, t >> (s & 63)),
                    0x17 => self.set(rd, ((t as i64) >> (s & 63)) as u64),
                    0x2D => self.set(rd, s.wrapping_add(t)),
                    0x2F => self.set(rd, s.wrapping_sub(t)),
                    0x38 => self.set(rd, t << sa),
                    0x3A => self.set(rd, t >> sa),
                    0x3B => self.set(rd, ((t as i64) >> sa) as u64),
                    0x3C => self.set(rd, t << (sa + 32)),
                    0x3E => self.set(rd, t >> (sa + 32)),
                    0x3F => self.set(rd, ((t as i64) >> (sa + 32)) as u64),
                    _ => return false,
                }
            }
            0x01 => {
                let btarget = self.pc.wrapping_add(simm << 2);
                let si = s as i64;
                match rt {
                    0x00 => self.branch(si < 0, btarget),
                    0x01 => self.branch(si >= 0, btarget),
                    0x02 => self.branch_likely(si < 0, btarget),
                    0x03 => self.branch_likely(si >= 0, btarget),
                    0x10..=0x13 => {
                        // r31 is written either way
                        let taken = if rt & 1 == 0 { si < 0 } else { si >= 0 };
                        self.set(super::reg::RA, self.pc.wrapping_add(4));
                        if rt & 2 == 0 { self.branch(taken, btarget) } else { self.branch_likely(taken, btarget) }
                    }
                    _ => return false,
                }
            }
            0x02 | 0x03 => {
                if op >> 26 == 0x03 {
                    self.set(super::reg::RA, self.pc.wrapping_add(4));
                }
                let target = (self.pc & !0x0FFF_FFFF) | ((op as u64 & 0x03FF_FFFF) << 2);
                if target == self.cur.pc && op >> 26 == 0x02 {
                    self.idle_hint = target;
                }
                self.branch(true, target);
            }
            0x16 => self.branch_likely((s as i64) <= 0, self.pc.wrapping_add(simm << 2)),
            0x17 => self.branch_likely((s as i64) > 0, self.pc.wrapping_add(simm << 2)),
            0x04 | 0x05 | 0x14 | 0x15 => {
                let btarget = self.pc.wrapping_add(simm << 2);
                match op >> 26 {
                    0x04 => {
                        if rs == rt && imm == 0xFFFF {
                            self.idle_hint = self.cur.pc;
                        }
                        self.branch(s == t, btarget)
                    }
                    0x05 => self.branch(s != t, btarget),
                    0x14 => self.branch_likely(s == t, btarget),
                    _ => self.branch_likely(s != t, btarget),
                }
            }
            0x06 => self.branch((s as i64) <= 0, self.pc.wrapping_add(simm << 2)),
            0x07 => self.branch((s as i64) > 0, self.pc.wrapping_add(simm << 2)),
            0x09 => self.set32(rt, (s as u32).wrapping_add(simm as u32)),
            0x0A => self.set(rt, ((s as i64) < (simm as i64)) as u64),
            0x0B => self.set(rt, (s < simm) as u64),
            0x0C => self.set(rt, s & imm as u64),
            0x0D => self.set(rt, s | imm as u64),
            0x0E => self.set(rt, s ^ imm as u64),
            0x0F => self.set32(rt, imm << 16),
            _ => return false,
        }
        true
    }
}

/// `a == b` for a block's bytes, a word at a time (inlined; a block is a few words).
#[inline(always)]
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.chunks_exact(4).zip(b.chunks_exact(4)).all(|(x, y)| x == y)
}

/// Reads the block at `paddr`: words up to a branch's delay slot, the page's end or `BLOCK_MAX`,
/// stopping at a STOP word unless it is the first (then the block is that word alone, so it is
/// cached and validated like any other but runs nothing).
fn build<B: Bus>(bus: &B, paddr: u32) -> Block {
    let mut b = Block { paddr, ..Block::default() };
    let room = ((0x1000 - (paddr & 0xFFF)) / 4) as usize;
    let mut i = 0;
    while i < BLOCK_MAX.min(room) {
        let Some(w) = bus.ram_bytes(paddr + 4 * i as u32, 4) else { break };
        let op = u32::from_be_bytes(w.try_into().unwrap());
        let k = kind(op);
        if k == STOP && i > 0 {
            break;
        }
        b.words[i] = op;
        b.bytes[4 * i..4 * i + 4].copy_from_slice(&op.to_be_bytes());
        b.kinds[i] = k;
        b.costs[i] = max_cost(op, k);
        i += 1;
        if k == STOP {
            break;
        }
        if is_branch(op) {
            // and its delay slot, when it is on this page
            if i < BLOCK_MAX.min(room)
                && let Some(w) = bus.ram_bytes(paddr + 4 * i as u32, 4)
            {
                let op = u32::from_be_bytes(w.try_into().unwrap());
                b.words[i] = op;
                b.bytes[4 * i..4 * i + 4].copy_from_slice(&op.to_be_bytes());
                b.kinds[i] = kind(op);
                b.costs[i] = max_cost(op, b.kinds[i]);
                i += 1;
            }
            break;
        }
    }
    b.n = i as u8;
    b
}
