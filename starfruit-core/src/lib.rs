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
        N64 { cpu, rsp, sys, frames: 0, reference }
    }

    /// The machine as a save state: bincode of the CPU, RSP, System and field count (not the
    /// cartridge: a state belongs to its game, and `load_state` keeps the one running).
    #[cfg(feature = "savestate")]
    pub fn save_state(&self) -> Vec<u8> {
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
        self.rsp = rsp;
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
        while !self.sys.frame_done && self.sys.cycles < limit {
            if self.cpu.pc == self.cpu.idle_hint && !self.reference && self.idle(limit) {
                continue;
            }
            self.step();
        }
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

    /// One CPU instruction, then the RSP for the time it took.
    #[inline]
    pub fn step(&mut self) {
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
