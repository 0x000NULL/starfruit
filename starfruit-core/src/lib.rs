//! Starfruit's Nintendo 64 core (n64brew, the NEC VR4300 manual; see docs/CLEAN-ROOM.md).
//!
//! `N64::new` boots a cartridge through the boot HLE (no PIF ROM); `run_frame` runs to the
//! VI's next field and `frame` returns the picture the VI is scanning out.

pub mod boot;
pub mod cart;
pub mod cic6105;
pub mod cpu;
pub mod flash;
pub mod pak;
pub mod rdp;
pub mod rdram;
pub mod rsp;
pub mod savedb;
pub mod system;
pub mod vi;

/// serde for byte arrays longer than serde's 32 (save states).
#[cfg(feature = "savestate")]
pub(crate) mod byte_array {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer, const N: usize>(a: &[u8; N], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(a)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, const N: usize>(d: D) -> Result<[u8; N], D::Error> {
        let v = Vec::<u8>::deserialize(d)?;
        v.try_into().map_err(|v: Vec<u8>| serde::de::Error::invalid_length(v.len(), &"the array's length"))
    }
}

use cart::Cart;
use cpu::{Bus, Cpu};
use rsp::Rsp;
use system::{SP_HALTED, System, vi_reg};

/// A picture: RGBA8, `width` x `height`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// A save state that could not be loaded.
#[derive(Debug)]
pub struct StateError(pub String);

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "save state: {}", self.0)
    }
}

impl std::error::Error for StateError {}

pub struct N64 {
    pub cpu: Cpu,
    pub rsp: Rsp,
    pub sys: System,
    /// Fields run since boot.
    pub frames: u64,
    /// The reference interpreter: no fetch-page cache, no idle fast path, the RDP serial. Every
    /// gate holds in both modes with the same hashes (`STARFRUIT_INTERPRETER=reference` at `new`).
    reference: bool,
    /// With the RSP running, the block executor runs it in slices (`block`); false runs it
    /// after each CPU instruction instead, as `step` does (`STARFRUIT_RSP_SLICES=0`).
    slices: bool,
}

impl N64 {
    /// Boots `cart` (with the 4 MB Expansion Pak when `expansion_pak`).
    pub fn new(cart: Cart, expansion_pak: bool) -> N64 {
        let mut sys = System::new(cart, expansion_pak);
        let mut cpu = Cpu::default();
        boot::hle(&mut cpu, &mut sys);
        let reference = std::env::var("STARFRUIT_INTERPRETER").is_ok_and(|v| v == "reference");
        cpu.cached = !reference;
        let serial_rdp = reference || std::env::var("STARFRUIT_RDP").is_ok_and(|v| v == "serial");
        sys.set_rdp_threaded(!serial_rdp);
        let mut rsp = Rsp::default();
        boot::rsp_hle(&mut rsp, &sys.cart);
        rsp.check = std::env::var("STARFRUIT_RSP_CHECK").is_ok_and(|v| v == "1");
        let slices = !std::env::var("STARFRUIT_RSP_SLICES").is_ok_and(|v| v == "0");
        N64 { cpu, rsp, sys, frames: 0, reference, slices }
    }

    /// The machine as a save state: bincode of the CPU, RSP, System and field count (not the
    /// cartridge: a state belongs to its game, and `load_state` keeps the one running).
    #[cfg(feature = "savestate")]
    pub fn save_state(&self) -> Vec<u8> {
        debug_assert_eq!(self.rsp.ahead, 0, "a field ends with the RSP synced");
        bincode::serialize(&(&self.cpu, &self.rsp, &self.sys, self.frames)).expect("serialising the machine")
    }

    /// Restores a state from `save_state`, keeping the running cartridge, the interpreter mode
    /// and where the RDP runs.
    #[cfg(feature = "savestate")]
    pub fn load_state(&mut self, state: &[u8]) -> Result<(), StateError> {
        let (mut cpu, rsp, mut sys, frames): (Cpu, Rsp, System, u64) =
            bincode::deserialize(state).map_err(|e| StateError(e.to_string()))?;
        if sys.rdram.mem.len() != self.sys.rdram.mem.len() {
            return Err(StateError("the state has a different RDRAM size (Expansion Pak)".into()));
        }
        sys.cart = std::mem::replace(&mut self.sys.cart, Cart::detached());
        // The save chip stays as it is: loading a state never rolls a save back.
        sys.save_type = self.sys.save_type;
        sys.save = std::mem::take(&mut self.sys.save);
        sys.save_dirty = self.sys.save_dirty;
        sys.save_probed = self.sys.save_probed;
        // So do the controllers and their paks (a Controller Pak is on disk like the save chip).
        sys.ports = std::mem::take(&mut self.sys.ports);
        cpu.cached = !self.reference;
        sys.set_rdp_threaded(self.sys.rdp.threaded);
        self.cpu = cpu;
        let check = self.rsp.check;
        self.rsp = rsp;
        self.rsp.check = check;
        // The old System drops here, stopping its RDP worker before its RDRAM goes.
        self.sys = sys;
        self.frames = frames;
        Ok(())
    }

    /// The save chip a save file says the cartridge has (`savedb::SaveType::from_file`), for a
    /// cartridge the table does not know: set before the game runs, blank, with the file's bytes
    /// loaded over it by `set_save_ram`.
    pub fn set_save_type(&mut self, t: savedb::SaveType) {
        self.sys.set_save_type(t);
        self.sys.save_probed = true;
    }

    /// The cartridge's save memory (EEPROM, SRAM or FlashRAM), to keep on disk; empty when it has
    /// none or the probe has not found it yet.
    pub fn save_ram(&self) -> &[u8] {
        &self.sys.save
    }

    /// Restores the save memory from disk (before running; a size that does not match the
    /// cartridge's chip is refused).
    pub fn set_save_ram(&mut self, data: &[u8]) -> bool {
        if data.len() != self.sys.save.len() {
            return false;
        }
        self.sys.save.copy_from_slice(data);
        true
    }

    /// Whether the game wrote its save memory since the last call.
    pub fn take_save_dirty(&mut self) -> bool {
        std::mem::take(&mut self.sys.save_dirty)
    }

    /// Controller 1: buttons in the joybus layout (A B Z Start Up Down Left Right, -, -, L R C-Up
    /// C-Down C-Left C-Right from bit 15) and the stick (x right, y up).
    pub fn set_pad(&mut self, buttons: u16, stick: (i8, i8)) {
        self.set_port(0, buttons, stick);
    }

    /// Controller `port` (0-3): its buttons and stick, as `set_pad`.
    pub fn set_port(&mut self, port: usize, buttons: u16, stick: (i8, i8)) {
        let p = &mut self.sys.ports[port];
        p.buttons = buttons;
        p.stick = stick;
    }

    /// Plugs a controller into `port` (0-3) or pulls it out. Controller 1 is plugged in at
    /// power-on, 2-4 are not.
    pub fn connect(&mut self, port: usize, connected: bool) {
        self.sys.ports[port].connected = connected;
    }

    /// Plugs `pak` into controller `port` (replacing what was there).
    pub fn insert_pak(&mut self, port: usize, pak: pak::Pak) {
        self.sys.ports[port].insert(pak);
    }

    /// Whether controller `port`'s Rumble Pak motor is running.
    pub fn rumble(&self, port: usize) -> bool {
        self.sys.ports[port].pak == pak::Pak::Rumble && self.sys.ports[port].rumble
    }

    /// The samples the AI played since the last call, stereo, appended to `out` (at
    /// [`N64::audio_rate`]).
    pub fn drain_audio(&mut self, out: &mut Vec<[i16; 2]>) {
        out.append(&mut self.sys.ai.out);
    }

    /// The AI's sample rate now, in Hz (the VI clock over AI_DACRATE + 1).
    pub fn audio_rate(&self) -> f64 {
        self.sys.ai_rate()
    }

    /// Whether this is the reference interpreter.
    pub fn reference(&self) -> bool {
        self.reference
    }

    /// Switches between the reference interpreter and the fast paths (before running).
    pub fn set_reference(&mut self, on: bool) {
        self.reference = on;
        self.cpu.cached = !on;
        self.sys.set_rdp_threaded(!on);
    }

    /// Runs the RSP in slices with the block executor (true, the default) or after each CPU
    /// instruction (`STARFRUIT_RSP_SLICES=0`), at a field's end.
    pub fn set_rsp_slices(&mut self, on: bool) {
        self.slices = on;
    }

    /// Runs the RDP on the emulation thread (true) or its worker thread, keeping the CPU's mode
    /// (`starfruit --serial`).
    pub fn set_serial_rdp(&mut self, on: bool) {
        self.sys.set_rdp_threaded(!on);
    }

    /// How many worker threads draw (rows split in 8-row bands; every count gives the same
    /// frames). Takes effect when the workers next start: set it before the first field.
    pub fn set_rdp_workers(&mut self, n: u32) {
        self.sys.rdp.workers = n.clamp(1, 8);
    }

    /// Runs until the VI starts its next field (bounded by two frames' worth of cycles).
    pub fn run_frame(&mut self) {
        let limit = self.sys.cycles + 2 * system::CYCLES_PER_FRAME_PAL;
        self.sys.frame_done = false;
        self.cpu.spin_rejects = [u64::MAX; 8];
        while !self.sys.frame_done && self.sys.cycles < limit {
            if self.cpu.pc == self.cpu.idle_hint && !self.reference && self.idle(limit) {
                continue;
            }
            if self.cpu.pc == self.cpu.spin_hint && !self.cpu.spin_tried && !self.reference && self.spin(limit) {
                continue;
            }
            if !self.reference && self.block(limit) {
                continue;
            }
            self.step_one();
        }
        // A field's end is exact: no RSP steps run ahead of their time, and no RDP command waits
        // unsent (`RdpUnit::flush_lazy`), so `frame`, `vi_output` and `save_state` see it all.
        self.rsp.sync(&mut self.sys);
        self.sys.rdp.flush(&mut self.sys.rdram.mem);
        self.frames += 1;
    }

    /// The idle fast path. At the start of an idle loop (`Cpu::idle_loop_at`) nothing changes
    /// but the PC, Random, Count and time until an interrupt is taken, and only a timed event,
    /// Count reaching Compare or the RSP can raise one. So the loop's instructions are accounted
    /// for without fetching or executing them, up to just before the next event or Compare:
    /// all at once while the RSP is halted, else one CPU instruction at a time with the RSP run
    /// after each as `step` does, stopping as soon as the RSP changes the interrupt line, the
    /// next event or its own halt. Returns false when it ran nothing.
    fn idle(&mut self, limit: u64) -> bool {
        let pc = self.cpu.pc;
        if self.cpu.delay_slot || self.cpu.next_pc != pc.wrapping_add(4) || !self.cpu.idle_loop_at(&self.sys, pc) {
            return false;
        }
        self.cpu.cop0.set_ip2(self.sys.irq());
        if self.cpu.cop0.interrupt_pending() {
            return false;
        }
        let now = self.sys.cycles;
        let mut n = (self.sys.next_event().saturating_sub(now + 1))
            .min(limit - now)
            .min(self.cpu.cop0.pclocks_before_compare())
            .min(u32::MAX as u64);
        if self.sys.sp.status & SP_HALTED != 0 {
            n &= !1;
            if n == 0 {
                return false;
            }
            self.sys.cycles += n;
        } else {
            n = self.rsp.run_idle(&mut self.sys, n);
            if n == 0 {
                return false;
            }
        }
        self.cpu.skip_idle(n);
        true
    }

    /// The fixed-point loop fast path (M8), for spins on RDRAM such as Super Mario 64's "wait
    /// N fields" (`while (*count < n);`, which only an interrupt handler's store ends). At the
    /// target `l` of a short backward branch (`Cpu::spin_hint`), with the RSP halted and no
    /// interrupt pending, one iteration is run for real, instruction by instruction, each one
    /// allowed by `Cpu::spin_op_ok` (no stores; loads from plain RDRAM only) and taking one
    /// PClock, until the PC is back at `l` with no branch pending. If the GPRs, HI and LO are then
    /// what they were, the iteration is a fixed point: memory cannot change while the CPU only
    /// loads, the RSP is halted and no timed event runs (`next_event` is the soonest of the VI
    /// line, the PI, SI and SP DMA completions and the AI buffer's end: everything else that
    /// writes RDRAM or MI_INTR), so every later iteration repeats it exactly until an interrupt.
    /// Whole iterations are then accounted for at once, bounded as `idle` bounds the idle loop:
    /// just before the next event, Count reaching Compare, or the frame's limit. A loop that is
    /// not a fixed point (a count, a copy) is marked tried and not looked at again until another
    /// loop moves the hint. Returns false when it ran nothing.
    fn spin(&mut self, limit: u64) -> bool {
        let l = self.cpu.pc;
        if self.cpu.delay_slot || self.cpu.next_pc != l.wrapping_add(4) || self.sys.sp.status & SP_HALTED == 0 {
            return false;
        }
        // The trial iteration runs no event and reaches no Compare, so nothing but the CPU moves.
        let now = self.sys.cycles;
        let max = cpu::SPIN_MAX as u64;
        if now + max >= self.sys.next_event().min(limit) || self.cpu.cop0.pclocks_before_compare() <= max {
            return false;
        }
        self.cpu.cop0.set_ip2(self.sys.irq());
        if self.cpu.cop0.interrupt_pending() {
            return false;
        }
        let (r, hi, lo) = (self.cpu.r, self.cpu.hi, self.cpu.lo);
        let mut k = 0;
        loop {
            let pc = self.cpu.pc;
            if !self.cpu.spin_op_ok(&self.sys, pc) {
                self.cpu.reject_spin();
                return k > 0;
            }
            let before = self.sys.cycles;
            self.cpu.step(&mut self.sys); // the RSP is halted: `step`'s RSP call would do nothing
            k += 1;
            if self.sys.cycles != before + 1 {
                self.cpu.reject_spin();
                return true;
            }
            let pc = self.cpu.pc;
            if pc == l && !self.cpu.delay_slot && self.cpu.next_pc == l.wrapping_add(4) {
                break;
            }
            if pc.wrapping_sub(l) >= 4 * max || k >= max {
                // Left the loop (it ended), or longer than a spin.
                return true;
            }
        }
        if self.cpu.r != r || self.cpu.hi != hi || self.cpu.lo != lo {
            self.cpu.reject_spin();
            return true;
        }
        let now = self.sys.cycles;
        let n = (self.sys.next_event().saturating_sub(now + 1))
            .min(limit.saturating_sub(now))
            .min(self.cpu.cop0.pclocks_before_compare())
            .min(u32::MAX as u64);
        let n = n - n % k;
        if n > 0 {
            self.cpu.skip_spin(n);
            self.sys.cycles += n;
        }
        true
    }

    /// The block executor (M8, `cpu::block`): a straight line of CPU instructions runs in one
    /// call, within the PClocks before the next timed event, Count reaching Compare and the
    /// frame's limit (`next_event` is the soonest of the VI line, the PI, SI and SP DMA
    /// completions and the AI buffer's end: with the RSP halted, everything outside the CPU that
    /// can write RDRAM or change the interrupt line). With the RSP running, it runs after each
    /// instruction as `step` runs it, and the block stops after any RSP step that changed the
    /// interrupt line, the next event (an SP DMA's end, say), started an SP DMA (which writes
    /// RDRAM at once) or moved the DP's command registers (the RDP may write RDRAM): what the CPU
    /// sees next is then up to `step`. Returns false when it ran nothing.
    ///
    /// That is the fallback (`STARFRUIT_RSP_SLICES=0`); by default the RSP runs in slices
    /// instead (`rsp` module). It first runs ahead (`Rsp::run_ahead`) through its local
    /// instructions due within the budget, which no CPU instruction in a block can see or
    /// affect (a block stops before any access but to plain RDRAM; the RSP touches RDRAM only
    /// through an SP DMA, which copies at once when the RSP's COP0 write starts it, and the RDP's
    /// command list over the XBUS is read from DMEM at once when its END is written, both
    /// non-local), and the CPU then runs until its next non-local instruction is due: what the
    /// per-instruction protocol does, in two loops. `run` executes that instruction after the
    /// CPU instruction that reached its time, with the machine's time where `step` would have
    /// it. A block that stops sooner leaves the RSP ahead, which later time pays for; `step`
    /// syncs before a CPU instruction that might see the difference.
    fn block(&mut self, limit: u64) -> bool {
        let now = self.sys.cycles;
        let budget = (self.sys.next_event().saturating_sub(now + 1))
            .min(limit.saturating_sub(now))
            .min(self.cpu.cop0.pclocks_before_compare());
        if self.sys.sp.status & SP_HALTED != 0 {
            return self.cpu.run_block(&mut self.sys, budget, u64::MAX, None) > 0;
        }
        if self.slices {
            // The run ahead is bounded by the budget, so nothing it reads can change before the
            // CPU catches up: the budget stops short of every timed event.
            let target = self.rsp.run_ahead(&mut self.sys, budget);
            let spent = self.cpu.run_block(&mut self.sys, budget, target, None);
            if spent == 0 {
                return false;
            }
            self.rsp.run(&mut self.sys, spent as u32);
            return true;
        }
        let rsp = &mut self.rsp;
        let mut watch = |sys: &mut System, n: u32| {
            let seen = |sys: &System| (sys.irq(), sys.next_event(), sys.sp.busy_until, sys.dp.end, sys.dp.current);
            let before = seen(sys);
            rsp.run(sys, n);
            seen(sys) == before
        };
        self.cpu.run_block(&mut self.sys, budget, u64::MAX, Some(&mut watch)) > 0
    }

    /// One CPU instruction, then the RSP for the time it took. With the RSP ahead of its time
    /// (`block`), it syncs first if the instruction might read what the lead changed or change
    /// what the lead read (`Cpu::may_touch_rsp`). The timed events it may run change nothing a
    /// lead reads (`rsp::local`: the SP's DMA bits are not local while a DMA is in flight).
    pub fn step(&mut self) {
        self.step_one();
        self.sys.rdp.flush(&mut self.sys.rdram.mem);
    }

    /// `step` inside `run_frame`, leaving RDP commands batched (`RdpUnit::flush_lazy`).
    #[inline]
    fn step_one(&mut self) {
        if self.rsp.ahead > 0 && self.cpu.may_touch_rsp(&self.sys) {
            self.rsp.sync(&mut self.sys);
        }
        let before = self.sys.cycles;
        self.cpu.step(&mut self.sys);
        let spent = (self.sys.cycles - before) as u32;
        self.rsp.run(&mut self.sys, spent);
    }

    /// What the guest printed through ISViewer.
    pub fn tty(&self) -> &str {
        &self.sys.tty
    }

    /// The VI's picture: the framebuffer at VI_ORIGIN in its format (16-bit RGBA5551 or 32-bit
    /// RGBA8888), at the size the VI's scale registers and video window give. No filtering,
    /// no resampling to the output raster yet (M7). A blank VI gives 320x240 black.
    pub fn frame(&self) -> Frame {
        let r = &self.sys.vi.regs;
        let kind = r[vi_reg::CTRL] & 3;
        let stride = r[vi_reg::WIDTH] & 0xFFF;
        let (h0, h1) = ((r[vi_reg::H_VIDEO] >> 16) & 0x3FF, r[vi_reg::H_VIDEO] & 0x3FF);
        let (v0, v1) = ((r[vi_reg::V_VIDEO] >> 16) & 0x3FF, r[vi_reg::V_VIDEO] & 0x3FF);
        let xs = r[vi_reg::X_SCALE] & 0xFFF;
        let ys = r[vi_reg::Y_SCALE] & 0xFFF;
        let w = (h1.saturating_sub(h0) * xs) >> 10;
        let h = ((v1.saturating_sub(v0) >> 1) * ys) >> 10;
        if kind < 2 || w == 0 || h == 0 || stride == 0 {
            return Frame { width: 320, height: 240, rgba: [0, 0, 0, 255].repeat(320 * 240) };
        }
        let origin = r[vi_reg::ORIGIN] & 0xFF_FFFF;
        let bpp = if kind == 2 { 2 } else { 4 };
        // The RDP worker may still be drawing into it.
        self.sys.rdp.wait_range(origin, origin + h * stride * bpp + w * bpp);
        let mem = &self.sys.rdram.mem;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let a = (origin + (y * stride + x) * bpp) as usize;
                if kind == 2 {
                    let p = mem.get(a..a + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
                    let c5 = |v: u16| ((v & 31) << 3 | (v & 31) >> 2) as u8;
                    rgba.extend_from_slice(&[c5(p >> 11), c5(p >> 6), c5(p >> 1), 255]);
                } else {
                    let p = mem.get(a..a + 4).map_or([0; 4], |b| [b[0], b[1], b[2], b[3]]);
                    rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
        }
        Frame { width: w, height: h, rgba }
    }

    /// The VI's picture as a TV shows it: the framebuffer placed and scaled by the VI's
    /// registers in the standard's visible area, 640 pixels wide (`vi::output`). `frame` is the
    /// framebuffer window itself, which the goldens use.
    pub fn vi_output(&self) -> Frame {
        vi::output(&self.sys)
    }
    /// `vi_output` by the reference path (`vi::output_reference`), for the comparison test.
    #[doc(hidden)]
    pub fn vi_output_reference(&self) -> Frame {
        vi::output_reference(&self.sys)
    }


    /// `vi_output` with an interlaced picture's other field kept from `prev` (`vi::weave`).
    pub fn vi_output_weave(&self, prev: &Frame) -> Frame {
        vi::weave(vi::output(&self.sys), prev, self.sys.vi.field)
    }
}

#[cfg(test)]
mod spin_tests {
    //! The fixed-point loop fast path (`N64::spin`) against the reference interpreter on
    //! synthetic programs: a spin on an RDRAM word that a Count/Compare interrupt handler bumps
    //! (skipped, and exact), and loops that must never be skipped (a count, a store).

    use super::*;

    const ZERO: u32 = 0;
    const AT: u32 = 1;
    const V0: u32 = 2;
    const A0: u32 = 4;
    const T0: u32 = 8;
    const T1: u32 = 9;
    const T7: u32 = 15;
    const S0: u32 = 16;
    const K0: u32 = 26;
    const K1: u32 = 27;

    fn i(op: u32, rs: u32, rt: u32, imm: i32) -> u32 {
        op << 26 | rs << 21 | rt << 16 | (imm as u32 & 0xFFFF)
    }
    fn r(rs: u32, rt: u32, rd: u32, funct: u32) -> u32 {
        rs << 21 | rt << 16 | rd << 11 | funct
    }
    fn lui(rt: u32, imm: u32) -> u32 {
        i(0x0F, 0, rt, imm as i32)
    }
    fn addiu(rt: u32, rs: u32, imm: i32) -> u32 {
        i(0x09, rs, rt, imm)
    }
    fn lw(rt: u32, off: i32, base: u32) -> u32 {
        i(0x23, base, rt, off)
    }
    fn sw(rt: u32, off: i32, base: u32) -> u32 {
        i(0x2B, base, rt, off)
    }
    const NOP: u32 = 0;
    const ERET: u32 = 0x4200_0018;
    fn j(target: u32) -> u32 {
        2 << 26 | (target >> 2 & 0x03FF_FFFF)
    }
    fn mfc0(rt: u32, rd: u32) -> u32 {
        0x10 << 26 | rt << 16 | rd << 11
    }
    fn mtc0(rt: u32, rd: u32) -> u32 {
        0x10 << 26 | 4 << 21 | rt << 16 | rd << 11
    }

    /// The program's start (KSEG0), the word the handler bumps, and Count increments between
    /// interrupts.
    const START: u32 = 0x8010_0000;
    const PERIOD: i32 = 0x2_0000;

    /// A machine running `body` from START with v0 = the counter's address, a0 = 3, t0 and t1
    /// set, and a Count/Compare interrupt handler that bumps the counter every PERIOD increments.
    fn machine(body: &[u32], reference: bool) -> N64 {
        let mut rom = vec![0u8; 0x2000];
        rom[0] = 0x80;
        let mut n64 = N64::new(Cart::new(rom).unwrap(), true);
        n64.set_reference(reference);
        let handler = [
            lui(K0, 0x8020),
            lw(K1, 0, K0),
            addiu(K1, K1, 1),
            sw(K1, 0, K0),
            mfc0(K1, 9),
            lui(K0, (PERIOD >> 16) as u32),
            r(K1, K0, K1, 0x21), // addu k1, k1, k0
            mtc0(K1, 11),
            ERET,
        ];
        let mut prologue = vec![lui(V0, 0x8020), addiu(A0, ZERO, 3), lui(T0, 0x0004), addiu(T1, ZERO, 7)];
        prologue.extend_from_slice(body);
        let mem = &mut n64.sys.rdram.mem;
        for (at, code) in [(0x180usize, &handler[..]), (0x10_0000, &prologue[..])] {
            for (k, w) in code.iter().enumerate() {
                mem[at + 4 * k..at + 4 * k + 4].copy_from_slice(&w.to_be_bytes());
            }
        }
        mem[0x20_0000..0x20_0004].fill(0);
        n64.sys.rdram.plain = true;
        assert!(n64.sys.sp.status & SP_HALTED != 0);
        n64.cpu.jump(START as i32 as i64 as u64);
        n64.cpu.cop0.cause = 0;
        n64.cpu.cop0.status = 1 << 15 | 1; // IM7, IE; kernel, 32-bit, BEV clear
        n64.cpu.cop0.compare = n64.cpu.cop0.count.wrapping_add(PERIOD as u32);
        n64
    }

    /// Runs `body` fast and under the reference interpreter, field by field: the same CPU state
    /// and time at every field. Returns the fast machine's instructions accounted for without
    /// being executed, and the main loop's laps (s0).
    fn lockstep(body: &[u32], fields: u32) -> (u64, u64) {
        let (mut fast, mut reference) = (machine(body, false), machine(body, true));
        let state = |n: &N64| {
            (n.cpu.r, n.cpu.hi, n.cpu.lo, n.cpu.pc, n.cpu.next_pc, n.cpu.retired, n.cpu.cop0.count, n.cpu.cop0.random, n.cpu.cop0.cause, n.sys.cycles)
        };
        for f in 0..fields {
            fast.run_frame();
            reference.run_frame();
            assert_eq!(state(&fast), state(&reference), "field {f}");
            assert_eq!(fast.sys.rdram.mem[0x20_0000..0x20_0010], reference.sys.rdram.mem[0x20_0000..0x20_0010], "field {f}");
        }
        (fast.cpu.idle_retired, fast.cpu.r[S0 as usize])
    }

    /// The program's words from START: the 4-word prologue, then `body` (index 4 on).
    fn at(k: u32) -> u32 {
        START + 4 * k
    }

    /// `*v0 = 0; while (*v0 < 3);` (Super Mario 64's wait at 80317914h), then s0++ and again.
    #[test]
    fn a_spin_on_rdram_is_skipped_exactly() {
        let body = [
            sw(ZERO, 0, V0),           // 4: the wait
            lw(T7, 0, V0),             // 5
            r(T7, A0, AT, 0x2A),       // 6: L: slt at, t7, a0
            i(0x15, AT, ZERO, -2),     // 7: bnel at, zero, L
            lw(T7, 0, V0),             // 8: (delay slot)
            addiu(S0, S0, 1),          // 9
            j(at(4)),                  // 10
            NOP,                       // 11
        ];
        let (skipped, laps) = lockstep(&body, 12);
        assert!(laps >= 3, "the spin ends at every third interrupt: {laps} laps");
        assert!(skipped > 1_000_000, "the spin was skipped: {skipped}");
    }

    /// The block executor (`cpu::block`) against code that rewrites itself: every lap stores a
    /// new `addiu s0, s0, lap` into the block running (ahead of the PC) and into a later block,
    /// so a stale cached word would show in s0. Exact, field by field, and blocks did run.
    #[test]
    fn blocks_follow_code_that_rewrites_itself() {
        const T0: u32 = 8;
        const T2: u32 = 10;
        const S1: u32 = 17;
        let body = [
            lui(T0, 0x8010),             // 4
            lui(T2, 0x2610),             // 5: addiu s0, s0, 0
            r(T2, S1, T2, 0x25),         // 6: or t2, t2, s1 (the immediate: the lap)
            addiu(S1, S1, 1),            // 7
            sw(T2, 40, T0),              // 8: into word 10, this block
            i(0x0C, S1, S1, 0x7FFF),     // 9: andi s1, s1, 7FFFh (keeps the immediate an immediate)
            addiu(S0, S0, 1),            // 10: rewritten
            sw(T2, 64, T0),              // 11: into word 16, a later block
            i(0x04, ZERO, ZERO, 2),      // 12: beq zero, zero, 15
            NOP,                         // 13
            NOP,                         // 14
            NOP,                         // 15
            addiu(S0, S0, 1),            // 16: rewritten
            j(at(4)),                    // 17
            NOP,                         // 18
        ];
        let (mut fast, mut reference) = (machine(&body, false), machine(&body, true));
        // no interrupts: only the code runs; s0 and s1 from 0
        for m in [&mut fast, &mut reference] {
            m.cpu.cop0.status = 0;
            m.cpu.r[S0 as usize] = 0;
            m.cpu.r[S1 as usize] = 0;
        }
        for f in 0..3 {
            fast.run_frame();
            reference.run_frame();
            assert_eq!(
                (fast.cpu.r, fast.cpu.pc, fast.cpu.retired, fast.cpu.cop0.count, fast.cpu.cop0.random, fast.sys.cycles),
                (reference.cpu.r, reference.cpu.pc, reference.cpu.retired, reference.cpu.cop0.count, reference.cpu.cop0.random, reference.sys.cycles),
                "field {f}"
            );
        }
        // every lap ran its own rewritten words: s0 is not what the original +1s give
        let laps = (fast.cpu.retired / 15) as u32;
        assert!(laps > 10_000 && fast.cpu.r[S0 as usize] as u32 != 2 * laps, "s0 {:x}", fast.cpu.r[S0 as usize]);
        assert!(fast.cpu.block_retired > fast.cpu.retired / 2, "blocks ran {} of {}", fast.cpu.block_retired, fast.cpu.retired);
    }

    /// Paper Mario's idle loop, `j` to itself with a NOP in the slot: the idle fast path takes it
    /// as it takes `beq x,x,-1`, the handler's interrupts landing exactly where the reference
    /// takes them.
    #[test]
    fn a_jump_to_itself_idles_exactly() {
        let body = [
            j(at(4)), // 4: j 4
            NOP,      // 5
        ];
        let (skipped, _) = lockstep(&body, 12);
        assert!(skipped > 10_000_000, "the idle loop was skipped: {skipped}");
    }

    /// A count down is not a fixed point, and a loop that stores is never looked at, even
    /// though its registers repeat: neither is skipped, and both stay exact.
    #[test]
    fn counts_and_stores_are_never_skipped() {
        let count = [
            lui(T0, 0x0004),           // 4
            addiu(T0, T0, -1),         // 5: L
            i(0x05, T0, ZERO, -2),     // 6: bne t0, zero, L
            NOP,                       // 7
            addiu(S0, S0, 1),          // 8
            j(at(4)),                  // 9
            NOP,                       // 10
        ];
        let (skipped, laps) = lockstep(&count, 6);
        assert_eq!(skipped, 0);
        assert!(laps > 0);
        let store = [
            sw(ZERO, 0, V0),           // 4
            sw(T1, 4, V0),             // 5: L
            lw(T7, 0, V0),             // 6
            r(T7, A0, AT, 0x2A),       // 7: slt at, t7, a0
            i(0x05, AT, ZERO, -4),     // 8: bne at, zero, L
            NOP,                       // 9
            addiu(S0, S0, 1),          // 10
            j(at(4)),                  // 11
            NOP,                       // 12
        ];
        let (skipped, laps) = lockstep(&store, 12);
        assert_eq!(skipped, 0);
        assert!(laps >= 3);
    }
}

#[cfg(test)]
mod slice_tests {
    //! The RSP's slices (`N64::block`, the `rsp` module) against the per-instruction protocol
    //! (`STARFRUIT_RSP_SLICES=0`) and the reference interpreter, field by field, on synthetic
    //! programs where the CPU and the RSP meet: an SP DMA while the CPU stores to the RDRAM it
    //! reads, BREAK interrupting the CPU, the CPU writing SP_STATUS (signals, halt) and reading
    //! DMEM and SP_PC (which syncs a lead back), and the semaphore taken in turn by both. The
    //! slices machine runs in `check` mode, every lead replayed and compared.

    use super::*;
    use crate::system::{SP_INTBREAK, intr};
    use std::collections::HashMap;

    const ZERO: u32 = 0;
    const V0: u32 = 2;
    const T0: u32 = 8;
    const T1: u32 = 9;
    const T2: u32 = 10;
    const T3: u32 = 11;
    const T4: u32 = 12;
    const T5: u32 = 13;
    const T6: u32 = 14;
    const T7: u32 = 15;
    const S0: u32 = 16;
    const S1: u32 = 17;
    const S2: u32 = 18;
    const T8: u32 = 24;
    const T9: u32 = 25;
    const K0: u32 = 26;
    const K1: u32 = 27;

    fn i(op: u32, rs: u32, rt: u32, imm: i32) -> u32 {
        op << 26 | rs << 21 | rt << 16 | (imm as u32 & 0xFFFF)
    }
    fn addu(rd: u32, rs: u32, rt: u32) -> u32 {
        rs << 21 | rt << 16 | rd << 11 | 0x21
    }
    fn lui(rt: u32, imm: u32) -> u32 {
        i(0x0F, 0, rt, imm as i32)
    }
    fn addiu(rt: u32, rs: u32, imm: i32) -> u32 {
        i(0x09, rs, rt, imm)
    }
    fn andi(rt: u32, rs: u32, imm: u32) -> u32 {
        i(0x0C, rs, rt, imm as i32)
    }
    fn ori(rt: u32, rs: u32, imm: u32) -> u32 {
        i(0x0D, rs, rt, imm as i32)
    }
    fn lw(rt: u32, off: i32, base: u32) -> u32 {
        i(0x23, base, rt, off)
    }
    fn sw(rt: u32, off: i32, base: u32) -> u32 {
        i(0x2B, base, rt, off)
    }
    fn mfc0(rt: u32, rd: u32) -> u32 {
        0x10 << 26 | rt << 16 | rd << 11
    }
    fn mtc0(rt: u32, rd: u32) -> u32 {
        0x10 << 26 | 4 << 21 | rt << 16 | rd << 11
    }
    /// LQV / SQV vt[0], off(base) (off in bytes, a multiple of 16).
    fn lqv(vt: u32, off: i32, base: u32) -> u32 {
        0x32 << 26 | base << 21 | vt << 16 | 4 << 11 | ((off / 16) as u32 & 0x7F)
    }
    fn sqv(vt: u32, off: i32, base: u32) -> u32 {
        0x3A << 26 | base << 21 | vt << 16 | 4 << 11 | ((off / 16) as u32 & 0x7F)
    }
    /// VADD vd, vs, vt (whole register).
    fn vadd(vd: u32, vs: u32, vt: u32) -> u32 {
        0x12 << 26 | 1 << 25 | vt << 16 | vs << 11 | vd << 6 | 0x10
    }
    const NOP: u32 = 0;
    const BREAK: u32 = 0x0D;
    const ERET: u32 = 0x4200_0018;

    /// A word, a branch to a label (the word without its offset), a jump to a label, or a label.
    enum W {
        Op(u32),
        B(u32, &'static str),
        J(&'static str),
        L(&'static str),
    }
    use W::*;
    fn beq(rs: u32, rt: u32, l: &'static str) -> W {
        B(i(0x04, rs, rt, 0), l)
    }
    fn bne(rs: u32, rt: u32, l: &'static str) -> W {
        B(i(0x05, rs, rt, 0), l)
    }

    /// The words, with branches and jumps resolved (the first word at `base`).
    fn asm(ws: &[W], base: u32) -> Vec<u32> {
        let mut at = HashMap::new();
        let mut n = 0i32;
        for w in ws {
            match w {
                L(l) => {
                    at.insert(*l, n);
                }
                _ => n += 1,
            }
        }
        let mut out = vec![];
        for w in ws {
            let k = out.len() as i32;
            match w {
                Op(x) => out.push(*x),
                B(x, l) => out.push(x | ((at[l] - k - 1) as u32 & 0xFFFF)),
                J(l) => out.push(2 << 26 | ((base + 4 * at[l] as u32) >> 2 & 0x03FF_FFFF)),
                L(_) => {}
            }
        }
        out
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Mode {
        Slices,
        Hook,
        Reference,
    }

    /// The CPU program's start (KSEG0; after the 2-word prologue that sets v0 = 80200000h).
    const START: u32 = 0x8010_0000;

    /// A machine in `mode` running `cpu` from START (interrupts off unless `irq`), the
    /// exception handler `handler` at 80000180h, and `rsp` from IMEM 0, not halted.
    fn machine(cpu: &[W], handler: &[u32], rsp: &[W], irq: bool, mode: Mode) -> N64 {
        let mut rom = vec![0u8; 0x2000];
        rom[0] = 0x80;
        let mut n64 = N64::new(Cart::new(rom).unwrap(), true);
        n64.set_reference(mode == Mode::Reference);
        n64.set_rsp_slices(mode == Mode::Slices);
        n64.rsp.check = mode == Mode::Slices;
        let mut prog = vec![lui(V0, 0x8020), NOP];
        prog.extend(asm(cpu, START + 8));
        let mem = &mut n64.sys.rdram.mem;
        for (at, code) in [(0x180usize, handler), (0x10_0000, &prog[..])] {
            for (k, w) in code.iter().enumerate() {
                mem[at + 4 * k..at + 4 * k + 4].copy_from_slice(&w.to_be_bytes());
            }
        }
        mem[0x20_0000..0x20_0200].fill(0);
        n64.sys.rdram.plain = true;
        for (k, w) in asm(rsp, 0).iter().enumerate() {
            n64.sys.sp.mem[0x1000 + 4 * k..0x1004 + 4 * k].copy_from_slice(&w.to_be_bytes());
        }
        n64.sys.sp.mem[..0x1000].fill(0);
        n64.sys.sp.imem_clean = false;
        n64.sys.sp.pc = 0;
        n64.sys.sp.status &= !SP_HALTED;
        n64.rsp.r = [0; 32];
        n64.cpu.jump(START as i32 as i64 as u64);
        n64.cpu.cop0.cause = 0;
        // IM2 (the MI) and IE, or nothing; kernel, 32-bit, BEV clear
        n64.cpu.cop0.status = if irq { 1 << 10 | 1 } else { 0 };
        n64
    }

    /// The state compared field by field.
    fn state(n: &N64) -> impl PartialEq + std::fmt::Debug {
        let s = &n.sys;
        (
            (n.cpu.r, n.cpu.pc, n.cpu.retired, n.cpu.cop0.count, n.cpu.cop0.cause, s.cycles),
            (n.rsp.r, n.rsp.vu.clone(), n.rsp.retired, s.sp.pc, s.sp.status, s.sp.semaphore, s.mi.intr),
            (s.sp.mem[..0x1000].to_vec(), s.rdram.mem[0x20_0000..0x20_0200].to_vec()),
        )
    }

    /// Runs the three modes `fields` fields and compares them after each; returns the slices
    /// machine.
    fn lockstep(cpu: &[W], handler: &[u32], rsp: &[W], irq: bool, setup: impl Fn(&mut N64), fields: u32) -> N64 {
        let mut m = [Mode::Slices, Mode::Hook, Mode::Reference].map(|mode| {
            let mut n = machine(cpu, handler, rsp, irq, mode);
            setup(&mut n);
            n
        });
        for f in 0..fields {
            for n in m.iter_mut() {
                n.run_frame();
                assert_eq!(n.rsp.ahead, 0);
            }
            assert_eq!(state(&m[0]), state(&m[2]), "slices against the reference, field {f}");
            assert_eq!(state(&m[1]), state(&m[2]), "per-instruction against the reference, field {f}");
        }
        let [slices, ..] = m;
        assert!(slices.rsp.lead_stats[1] > slices.rsp.retired / 4, "steps ran ahead: {:?} of {}", slices.rsp.lead_stats, slices.rsp.retired);
        slices
    }

    /// The CPU stores a count to RDRAM 200000h and adds up RDRAM 200100h without pause, reading
    /// MI_VERSION too (an RCP read: stepped, and 23 PClocks, so it may end past a DMA's end
    /// while the RSP is ahead); the RSP, after a delay that changes every lap, DMAs 200000h into
    /// DMEM, adds its lap and DMAs the sum back to 200100h, polling DMA_BUSY in between. Every
    /// DMA reads what the CPU stored by exactly that time, the CPU sees each write-back from
    /// exactly when it lands, and every poll reads busy exactly until the DMA's end.
    #[test]
    fn a_dma_meets_the_cpu_stores_exactly() {
        let cpu = [
            Op(lui(T6, 0xA430)),
            L("loop"),
            Op(addiu(S0, S0, 1)),
            Op(sw(S0, 0, V0)),
            Op(lw(T7, 0x100, V0)),
            Op(addu(S1, S1, T7)),
            Op(lw(T8, 4, T6)),
            J("loop"),
            Op(NOP),
        ];
        let rsp = [
            L("lap"),
            Op(addiu(5, 5, 1)),
            Op(andi(4, 5, 63)),
            Op(addiu(4, 4, 20)),
            Op(lqv(1, 0, 0)),
            L("delay"),
            Op(vadd(2, 2, 1)),
            Op(addiu(4, 4, -1)),
            bne(4, 0, "delay"),
            Op(addu(6, 6, 5)),
            Op(sqv(2, 0x30, 0)),
            Op(mtc0(0, 0)),
            Op(lui(1, 0x0020)),
            Op(mtc0(1, 1)),
            Op(addiu(2, 0, 7)),
            Op(mtc0(2, 2)), // RD_LEN: RDRAM 200000h -> DMEM 0, 8 bytes
            L("wait1"),
            Op(mfc0(3, 6)),
            bne(3, 0, "wait1"),
            Op(NOP),
            Op(lw(7, 0, 0)),
            Op(addu(7, 7, 5)),
            Op(sw(7, 8, 0)),
            Op(addiu(1, 0, 8)),
            Op(mtc0(1, 0)),
            Op(lui(1, 0x0020)),
            Op(ori(1, 1, 0x100)),
            Op(mtc0(1, 1)),
            Op(mtc0(2, 3)), // WR_LEN: DMEM 8 -> RDRAM 200100h
            L("wait2"),
            Op(mfc0(3, 6)),
            bne(3, 0, "wait2"),
            Op(NOP),
            J("lap"),
            Op(NOP),
        ];
        let n = lockstep(&cpu, &[], &rsp, false, |_| {}, 4);
        assert!(n.rsp.r[5] > 1000 && n.cpu.r[S1 as usize] != 0, "laps {} sum {:x}", n.rsp.r[5], n.cpu.r[S1 as usize]);
    }

    /// The RSP counts down a delay that changes every lap, stores its lap in DMEM and BREAKs
    /// with INTBREAK set: the CPU takes the SP interrupt where the reference does, and its
    /// handler restarts the RSP (clearing halt, broke and the interrupt in one SP_STATUS
    /// write). The CPU's main loop counts and adds up the DMEM word now and then (a read that
    /// syncs a lead).
    #[test]
    fn break_interrupts_the_cpu_exactly() {
        let cpu = [
            Op(lui(T2, 0xA400)),
            L("loop"),
            Op(addiu(T9, ZERO, 37)),
            L("count"),
            Op(addiu(T9, T9, -1)),
            bne(T9, ZERO, "count"),
            Op(addiu(S0, S0, 1)),
            Op(lw(T7, 0, T2)),
            Op(addu(S1, S1, T7)),
            J("loop"),
            Op(NOP),
        ];
        let handler = [
            lui(K0, 0xA404),
            addiu(K1, ZERO, 0x0D), // clear halt, broke, the SP interrupt
            sw(K1, 0x10, K0),
            addiu(S2, S2, 1),
            ERET,
        ];
        let rsp = [
            L("lap"),
            Op(addiu(5, 5, 1)),
            Op(andi(4, 5, 127)),
            Op(addiu(4, 4, 50)),
            L("delay"),
            Op(addiu(4, 4, -1)),
            bne(4, 0, "delay"),
            Op(NOP),
            Op(sw(5, 0, 0)),
            Op(BREAK),
            J("lap"),
            Op(NOP),
        ];
        let setup = |n: &mut N64| {
            n.sys.sp.status |= SP_INTBREAK;
            n.sys.mi.mask = intr::SP;
        };
        let n = lockstep(&cpu, &handler, &rsp, true, setup, 4);
        assert!(n.cpu.r[S2 as usize] > 1000, "interrupts taken: {}", n.cpu.r[S2 as usize]);
    }

    /// The CPU sets and clears signal 0 on alternate laps, halts and restarts the RSP every 32nd,
    /// and adds up a DMEM word and SP_PC (reads that sync a lead back); the RSP adds up signal
    /// 0 from SP_STATUS into DMEM, with vector work in between.
    #[test]
    fn cpu_signals_halts_and_reads_meet_the_rsp_exactly() {
        let cpu = [
            Op(lui(T2, 0xA404)),
            Op(addiu(T3, ZERO, 0x400)), // set signal 0
            Op(addiu(T4, ZERO, 0x200)), // clear signal 0
            Op(lui(T6, 0xA408)),
            L("loop"),
            Op(addiu(S0, S0, 1)),
            Op(andi(T5, S0, 1)),
            beq(T5, ZERO, "even"),
            Op(NOP),
            Op(sw(T3, 0x10, T2)),
            L("even"),
            Op(andi(T5, S0, 2)),
            bne(T5, ZERO, "keep"),
            Op(NOP),
            Op(sw(T4, 0x10, T2)),
            L("keep"),
            Op(andi(T5, S0, 31)),
            bne(T5, ZERO, "run"),
            Op(NOP),
            Op(addiu(T5, ZERO, 2)), // set halt
            Op(sw(T5, 0x10, T2)),
            Op(addiu(T5, ZERO, 1)), // clear halt
            Op(sw(T5, 0x10, T2)),
            L("run"),
            Op(lui(T7, 0xA400)),
            Op(lw(T8, 0x10, T7)),
            Op(addu(S1, S1, T8)),
            Op(lw(T8, 0, T6)), // SP_PC
            Op(addu(S2, S2, T8)),
            Op(addiu(T9, ZERO, 40)),
            L("count"),
            Op(addiu(T9, T9, -1)),
            bne(T9, ZERO, "count"),
            Op(NOP),
            J("loop"),
            Op(NOP),
        ];
        let rsp = [
            L("lap"),
            Op(mfc0(1, 4)),
            Op(andi(1, 1, 0x80)), // signal 0 is SP_STATUS bit 7
            Op(addu(2, 2, 1)),
            Op(sw(2, 0x10, 0)),
            Op(lqv(1, 0, 0)),
            Op(vadd(2, 2, 1)),
            Op(sqv(2, 0x20, 0)),
            Op(addiu(3, 3, 1)),
            J("lap"),
            Op(NOP),
        ];
        let n = lockstep(&cpu, &[], &rsp, false, |_| {}, 4);
        assert!(n.rsp.r[2] != 0 && n.cpu.r[S1 as usize] != 0, "signals seen {:x}", n.rsp.r[2]);
        assert!(n.rsp.lead_stats[2] > 100, "leads synced back: {:?}", n.rsp.lead_stats);
    }

    /// The CPU and the RSP each take the semaphore, add one to the same DMEM word and release
    /// it: no increment is lost, and every acquisition lands where the reference has it.
    #[test]
    fn the_semaphore_is_taken_in_turn_exactly() {
        let cpu = [
            Op(lui(T2, 0xA404)),
            Op(lui(T3, 0xA400)),
            L("acquire"),
            Op(lw(T0, 0x1C, T2)),
            bne(T0, ZERO, "acquire"),
            Op(NOP),
            Op(lw(T1, 0x40, T3)),
            Op(addiu(T1, T1, 1)),
            Op(sw(T1, 0x40, T3)),
            Op(addiu(S0, S0, 1)),
            Op(sw(ZERO, 0x1C, T2)), // release
            Op(addiu(T9, ZERO, 25)),
            L("count"),
            Op(addiu(T9, T9, -1)),
            bne(T9, ZERO, "count"),
            Op(NOP),
            J("acquire"),
            Op(NOP),
        ];
        let rsp = [
            L("acquire"),
            Op(mfc0(1, 7)),
            bne(1, 0, "acquire"),
            Op(NOP),
            Op(lw(2, 0x40, 0)),
            Op(addiu(2, 2, 1)),
            Op(sw(2, 0x40, 0)),
            Op(addiu(3, 3, 1)),
            Op(mtc0(0, 7)), // release
            Op(addiu(4, 0, 30)),
            L("delay"),
            Op(addiu(4, 4, -1)),
            bne(4, 0, "delay"),
            Op(NOP),
            J("acquire"),
            Op(NOP),
        ];
        let n = lockstep(&cpu, &[], &rsp, false, |_| {}, 4);
        let word = u32::from_be_bytes(n.sys.sp.mem[0x40..0x44].try_into().unwrap());
        let (cpu_laps, rsp_laps) = (n.cpu.r[S0 as usize] as u32, n.rsp.r[3]);
        assert!(cpu_laps > 1000 && rsp_laps > 1000, "laps {cpu_laps} {rsp_laps}");
        // a lap may be inside its critical section at the field's end
        assert!(word.wrapping_sub(cpu_laps.wrapping_add(rsp_laps)) <= 1, "{word} against {cpu_laps} + {rsp_laps}");
    }

    /// The RDP reads a command list over the XBUS from DMEM when its END is written, all of it
    /// at once (`System::dp_run`): what DMEM holds after the push does not matter. The slices
    /// rely on it: the DP's END write is the RSP's last word on the list.
    #[test]
    fn xbus_reads_dmem_at_the_push() {
        let mut rom = vec![0u8; 0x2000];
        rom[0] = 0x80;
        let mut n64 = N64::new(Cart::new(rom).unwrap(), true);
        n64.set_serial_rdp(true);
        let sys = &mut n64.sys;
        // Sync Full is 29h: a list of NOPs then one Sync Full, raising the DP interrupt
        sys.sp.mem[..0x100].fill(0);
        sys.sp.mem[0x18] = 0x29;
        sys.mi.intr = 0;
        sys.rsp_cop0_write(11, 1 << 1); // set XBUS
        sys.rsp_cop0_write(8, 0);
        sys.rsp_cop0_write(9, 0x20);
        assert_eq!((sys.dp.current, sys.dp.end), (0x20, 0x20), "the whole list was read at the push");
        assert!(sys.mi.intr & intr::DP != 0, "the Sync Full ran at the push");
        sys.sp.mem[..0x100].fill(0xFF);
        assert_eq!(sys.dp.current, 0x20);
    }
}
