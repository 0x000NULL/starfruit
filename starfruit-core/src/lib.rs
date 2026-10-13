//! Starfruit's Nintendo 64 core (n64brew, the NEC VR4300 manual; see docs/CLEAN-ROOM.md).
//!
//! `N64::new` boots a cartridge through the boot HLE (no PIF ROM); `run_frame` runs to the
//! VI's next field and `frame` returns the picture the VI is scanning out.

pub mod boot;
pub mod cart;
pub mod cic6105;
pub mod cpu;
pub mod rdp;
pub mod rdram;
pub mod rsp;
pub mod system;

use cart::Cart;
use cpu::Cpu;
use rsp::Rsp;
use system::{System, vi_reg};

/// A picture: RGBA8, `width` x `height`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct N64 {
    pub cpu: Cpu,
    pub rsp: Rsp,
    pub sys: System,
    /// Fields run since boot.
    pub frames: u64,
}

impl N64 {
    /// Boots `cart` (with the 4 MB Expansion Pak when `expansion_pak`).
    pub fn new(cart: Cart, expansion_pak: bool) -> N64 {
        let mut sys = System::new(cart, expansion_pak);
        let mut cpu = Cpu::default();
        boot::hle(&mut cpu, &mut sys);
        N64 { cpu, rsp: Rsp::default(), sys, frames: 0 }
    }

    /// Runs until the VI starts its next field (bounded by two frames' worth of cycles).
    pub fn run_frame(&mut self) {
        let limit = self.sys.cycles + 2 * system::CYCLES_PER_FRAME_PAL;
        self.sys.frame_done = false;
        while !self.sys.frame_done && self.sys.cycles < limit {
            self.step();
        }
        self.frames += 1;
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
}
