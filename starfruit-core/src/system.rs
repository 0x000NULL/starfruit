//! The system bus: the physical memory map and the RCP's register blocks (n64brew "Memory map",
//! "MIPS Interface", "Video Interface", "Peripheral Interface", "Serial Interface", "RDRAM
//! Interface", "Reality Signal Processor/Interface", "PIF-NUS").
//!
//! M0 scope: MI, VI timing and registers, PI DMA from the cartridge, SI DMA with a minimal
//! joybus, the RI and the RDRAM chips, SP memory, registers and DMA (the RSP itself stays
//! halted), DP registers, ISViewer (the emulator log at 13FF0000h). The AI is inert.

use crate::cart::{Cart, Cic};
use crate::cic6105;
use crate::cpu::{Bus, BusError, Size};
use crate::rdp::unit::RdpUnit;
use crate::rdram::Rdram;
use crate::savedb::{self, SaveType};

/// The CPU clock (PClock), Hz.
pub const CPU_HZ: u64 = 93_750_000;
/// Rough CPU cycles per field, for run limits only (the VI's own timing is exact, below).
pub const CYCLES_PER_FRAME_NTSC: u64 = CPU_HZ / 60;
pub const CYCLES_PER_FRAME_PAL: u64 = CPU_HZ / 50;
/// The VI clock (n64brew "Video Interface": 13.6 VI clocks per NTSC and MPAL chroma period,
/// 11.2 per PAL), from the broadcast chroma subcarriers 3.579545, 3.57561149 and
/// 4.43361875 MHz, in Hz.
pub const VI_HZ_NTSC: u64 = 48_681_812;
pub const VI_HZ_MPAL: u64 = 48_628_316;
pub const VI_HZ_PAL: u64 = 49_656_530;
/// PClocks an uncached read of an RCP register (or DMEM/IMEM) stalls the CPU: calibrated
/// against krom's CPUTest/CPU/TIMINGNTSC loop (27.2 PClocks for four 1-cycle instructions and
/// one VI register read).
pub const RCP_READ_STALL: u32 = 22;

/// MI interrupt bits.
pub mod intr {
    pub const SP: u32 = 1 << 0;
    pub const SI: u32 = 1 << 1;
    pub const AI: u32 = 1 << 2;
    pub const VI: u32 = 1 << 3;
    pub const PI: u32 = 1 << 4;
    pub const DP: u32 = 1 << 5;
}

/// MI_VERSION: RSP 2, RDP 2, RAC 1, IO 2 (n64brew: "most consoles").
pub const MI_VERSION: u32 = 0x0202_0102;

#[derive(Clone, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Mi {
    /// Repeat count (6:0), repeat (7), EBus (8), upper (9).
    pub mode: u32,
    pub intr: u32,
    pub mask: u32,
}

#[derive(Clone, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Vi {
    /// CTRL, ORIGIN, WIDTH, V_INTR, V_CURRENT, BURST, V_SYNC, H_SYNC, H_SYNC_LEAP, H_VIDEO,
    /// V_VIDEO, V_BURST, X_SCALE, Y_SCALE (index = offset / 4).
    pub regs: [u32; 14],
    /// CPU cycle of the next line, and its fraction (1/65536 cycles).
    pub next_line: u64,
    pub line_frac: u32,
    /// The field (0 or 1) an interlaced picture is on.
    pub field: u32,
}

pub mod vi_reg {
    pub const CTRL: usize = 0;
    pub const ORIGIN: usize = 1;
    pub const WIDTH: usize = 2;
    pub const V_INTR: usize = 3;
    pub const V_CURRENT: usize = 4;
    pub const V_SYNC: usize = 6;
    pub const H_VIDEO: usize = 9;
    pub const V_VIDEO: usize = 10;
    pub const X_SCALE: usize = 12;
    pub const Y_SCALE: usize = 13;
}

#[derive(Clone, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Pi {
    pub dram_addr: u32,
    pub cart_addr: u32,
    /// DOM1/DOM2 timing registers (LAT, PWD, PGS, RLS each), stored as written.
    pub dom: [u32; 8],
    /// The DMA in flight ends at this cycle (0: idle).
    pub busy_until: u64,
    /// The bus word of the last CPU write to the PI bus, while it is still on the bus: the next
    /// read of the PI bus returns it (once), until this cycle (PI_STATUS IO busy meanwhile).
    pub latch: Option<(u32, u64)>,
}

/// CPU cycles a write to the PI bus stays on it (nemu64-test's `cart-writing: Temp value decay`:
/// still there after 10 loop iterations, gone after 110, "around 70").
const PI_WRITE_LATCH: u64 = 200;

#[derive(Clone, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Si {
    pub dram_addr: u32,
    pub busy_until: u64,
}

#[derive(Clone, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Ri {
    /// MODE, CONFIG, CURRENT_LOAD, SELECT, REFRESH, LATENCY, ERROR, BANK_STATUS.
    pub regs: [u32; 8],
}

/// One AI DMA buffer: where it was read from, its length in bytes, and the CPU cycle its last
/// sample leaves the DAC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct AiBuf {
    pub addr: u32,
    pub len: u32,
    pub start: u64,
    pub end: u64,
}

/// The Audio Interface (n64brew "Audio Interface"): a DMA straight into the DAC, double
/// buffered: one buffer playing, one pending. The interrupt is raised when a buffer starts.
#[derive(Clone, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Ai {
    /// AI_DRAM_ADDR as written: where the next buffer is read from.
    pub dram_addr: u32,
    /// AI_CONTROL bit 0: the DMA plays queued buffers.
    pub enabled: bool,
    /// AI_DACRATE (13:0): a sample every DACRATE + 1 VI clocks.
    pub dacrate: u32,
    pub bitrate: u32,
    pub playing: Option<AiBuf>,
    pub pending: Option<AiBuf>,
    /// The delayed-carry bug: the last buffer ended on an 8 KiB boundary, so the next one is read
    /// 2000h further on.
    pub carry: bool,
    /// The fraction of a cycle the last buffer's end carried (in 1/vi_hz cycles), so buffers
    /// played back to back never drift from the VI clock.
    pub frac: u64,
    /// The samples played since the frontend last took them (stereo, as the DAC gets them), and
    /// the rate each run of them plays at. Not part of a save state.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub out: Vec<[i16; 2]>,
}

#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Sp {
    /// DMEM (0-FFFh) then IMEM (1000h-1FFFh).
    pub mem: Vec<u8>,
    /// The DMA engine's current addresses: what SP_MEM_ADDR and SP_DRAM_ADDR read back.
    pub mem_addr: u32,
    pub dram_addr: u32,
    /// The addresses written to those registers: the next DMA starts from them, and a write does
    /// not show in a read until a DMA starts (krom's DMAAlignment-SP-TO/FROM). A second length
    /// write with no new addresses repeats the transfer from them.
    pub mem_addr_next: u32,
    pub dram_addr_next: u32,
    /// The last RDLEN/WRLEN value (reads back with COUNT 0 and LEN FF8h after a transfer).
    pub rd_len: u32,
    pub wr_len: u32,
    pub status: u32,
    pub semaphore: bool,
    pub pc: u32,
    /// Set when the CPU writes SP_PC: the RSP drops a pending branch.
    pub pc_written: bool,
    pub busy_until: u64,
    /// False after any write into IMEM: the RSP decodes IMEM again before its next instruction.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub imem_clean: bool,
}

impl Default for Sp {
    fn default() -> Sp {
        Sp {
            mem: vec![0; 0x2000],
            mem_addr: 0,
            mem_addr_next: 0,
            dram_addr_next: 0,
            dram_addr: 0,
            rd_len: 0,
            wr_len: 0,
            status: SP_HALTED,
            semaphore: false,
            pc: 0,
            pc_written: false,
            busy_until: 0,
            imem_clean: false,
        }
    }
}

pub const SP_HALTED: u32 = 1 << 0;
pub const SP_BROKE: u32 = 1 << 1;
pub const SP_DMA_BUSY: u32 = 1 << 2;
pub const SP_INTBREAK: u32 = 1 << 6;

/// DPC_STATUS bits (n64brew "RDP Interface"; nemu64-test's RDP register tests).
pub mod dpc {
    pub const XBUS: u32 = 1 << 0;
    pub const FREEZE: u32 = 1 << 1;
    pub const FLUSH: u32 = 1 << 2;
    pub const GCLK: u32 = 1 << 3;
    pub const PIPE_BUSY: u32 = 1 << 5;
    pub const CBUF_READY: u32 = 1 << 7;
    pub const START_PENDING: u32 = 1 << 10;
}

/// The DP command interface. Transfers run to completion when started (the RDP is not timed).
#[derive(Clone, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Dp {
    pub start: u32,
    pub end: u32,
    pub current: u32,
    /// XBUS, FREEZE, FLUSH, GCLK, PIPE_BUSY, START_PENDING as in DPC_STATUS.
    pub status: u32,
    /// DPC_CLOCK counts from this CPU cycle.
    pub clock_base: u64,
}

/// ISViewer: 64 KB of cartridge-space RAM at 13FF0000h; a write to 13FF0014h flushes that many
/// bytes from 13FF0020h to the log (libdragon `src/debug.c`).
pub const ISV_BASE: u32 = 0x13FF_0000;
pub const ISV_SIZE: u32 = 0x1_0000;

#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct System {
    pub rdram: Rdram,
    /// Not in save states: `N64::load_state` keeps the running cartridge.
    #[cfg_attr(feature = "savestate", serde(skip, default = "Cart::detached"))]
    pub cart: Cart,
    pub mi: Mi,
    pub vi: Vi,
    pub ai: Ai,
    pub pi: Pi,
    pub si: Si,
    pub ri: Ri,
    pub sp: Sp,
    pub dp: Dp,
    /// The RDP, serial or on its worker thread (`rdp::unit`).
    pub rdp: RdpUnit,
    #[cfg_attr(feature = "savestate", serde(with = "crate::byte_array"))]
    pub pif_ram: [u8; 64],
    /// The joybus frame the PIF last parsed: each handshake's channel and the offset of its TX
    /// byte in PIF RAM (`pif_commands`); every SI DMA read executes it (`joybus_execute`).
    pub joybus: Vec<(u8, u8)>,
    pub isviewer: Vec<u8>,
    /// What the guest printed through ISViewer.
    pub tty: String,
    /// CPU cycles since power-on.
    pub cycles: u64,
    /// The next scheduled event (VI line or a DMA's end).
    next_event: u64,
    /// Set when the VI wraps to the top of a field (one frame done).
    pub frame_done: bool,
    /// The four controller ports (`pak`); controller 1 is plugged in at power-on.
    pub ports: [crate::pak::Port; 4],
    /// The cartridge's save chip (`savedb`) and its contents; `save_dirty` is set by every write
    /// (the frontend flushes it to disk). Not part of a save state: the chip lives on disk, and
    /// loading a state keeps it as it is.
    #[cfg_attr(feature = "savestate", serde(skip, default = "SaveType::none"))]
    pub save_type: SaveType,
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub save: Vec<u8>,
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub save_dirty: bool,
    /// The chip was fixed by the probe (`savedb`), not the table: a probed 4 Kbit EEPROM may still
    /// become 16 Kbit.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub save_probed: bool,
    /// The FlashRAM's command state (its array is `save`).
    pub flash: crate::flash::Flash,
    /// Warned once each about hardware not yet emulated.
    pub warned: u32,
    /// PClocks the CPU's accesses stalled it since it last asked.
    pub stall: u32,
}

impl System {
    pub fn new(cart: Cart, expansion_pak: bool) -> System {
        let mut s = System {
            rdram: Rdram::new(if expansion_pak { 8 << 20 } else { 4 << 20 }),
            cart,
            mi: Mi::default(),
            vi: Vi::default(),
            ai: Ai::default(),
            pi: Pi::default(),
            si: Si::default(),
            ri: Ri::default(),
            sp: Sp::default(),
            dp: Dp::default(),
            rdp: RdpUnit::new(if expansion_pak { 8 << 20 } else { 4 << 20 }),
            pif_ram: [0; 64],
            joybus: Vec::new(),
            isviewer: vec![0; ISV_SIZE as usize],
            tty: String::new(),
            cycles: 0,
            next_event: 0,
            frame_done: false,
            ports: std::array::from_fn(|i| crate::pak::Port { connected: i == 0, ..Default::default() }),
            save_type: SaveType::None,
            save: Vec::new(),
            save_dirty: false,
            save_probed: false,
            flash: crate::flash::Flash::default(),
            warned: 0,
            stall: 0,
        };
        s.set_save_type(savedb::lookup(s.cart.header.unique));
        s.advance_line();
        s.reschedule();
        s
    }

    pub fn pal(&self) -> bool {
        matches!(self.cart.header.destination, b'D' | b'F' | b'I' | b'P' | b'S' | b'U' | b'X' | b'Y')
    }

    /// Schedules the next VI line: (H_TOTAL + 1) VI clocks, in CPU cycles with a 16-bit
    /// fraction carried so lines never drift. H_TOTAL 0 (not yet set) counts as the standard
    /// line (3093 NTSC/MPAL, 3177 PAL). The PAL leap lines are M7.
    fn advance_line(&mut self) {
        let tv = crate::boot::tv_type(&self.cart);
        let (vi_hz, default) = match tv {
            0 => (VI_HZ_PAL, 3177),
            2 => (VI_HZ_MPAL, 3093),
            _ => (VI_HZ_NTSC, 3093),
        };
        let h = match self.vi.regs[7] & 0xFFF {
            0 => default,
            n => n as u64,
        };
        let fp = ((CPU_HZ << 16) * (h + 1) / vi_hz) + self.vi.line_frac as u64;
        self.vi.next_line += fp >> 16;
        self.vi.line_frac = (fp & 0xFFFF) as u32;
    }

    /// The cycle at which `tick` next runs the timed events (VI lines, DMA completions).
    pub fn next_event(&self) -> u64 {
        self.next_event
    }

    fn reschedule(&mut self) {
        let mut next = self.vi.next_line;
        let ai = self.ai.playing.map_or(0, |b| b.end);
        for t in [self.pi.busy_until, self.si.busy_until, self.sp.busy_until, ai] {
            if t != 0 && t < next {
                next = t;
            }
        }
        self.next_event = next;
    }

    fn raise(&mut self, bits: u32) {
        self.mi.intr |= bits;
    }

    fn run_events(&mut self) {
        let now = self.cycles;
        if self.pi.busy_until != 0 && now >= self.pi.busy_until {
            self.pi.busy_until = 0;
            self.raise(intr::PI);
        }
        if self.si.busy_until != 0 && now >= self.si.busy_until {
            self.si.busy_until = 0;
            self.raise(intr::SI);
        }
        if self.sp.busy_until != 0 && now >= self.sp.busy_until {
            self.sp.busy_until = 0;
        }
        while let Some(b) = self.ai.playing
            && now >= b.end
        {
            self.ai.playing = None;
            self.ai_next(b.end);
        }
        while now >= self.vi.next_line {
            self.advance_line();
            self.vi_line();
        }
        self.reschedule();
    }

    /// The VI clock of this console (NTSC, PAL or MPAL by the cartridge's region).
    pub fn vi_hz(&self) -> u64 {
        match crate::boot::tv_type(&self.cart) {
            0 => VI_HZ_PAL,
            2 => VI_HZ_MPAL,
            _ => VI_HZ_NTSC,
        }
    }

    /// The rate the AI plays at: the VI clock over DACRATE + 1 (n64brew), in Hz.
    pub fn ai_rate(&self) -> f64 {
        self.vi_hz() as f64 / (self.ai.dacrate + 1) as f64
    }

    /// Starts the pending buffer at `at` (the cycle the last one ended, or now), if the DMA is
    /// on and nothing is playing: its samples go to the DAC (`ai.out`) and the interrupt is
    /// raised, as the AI does when a buffer starts.
    fn ai_next(&mut self, at: u64) {
        if self.ai.playing.is_some() || !self.ai.enabled {
            return;
        }
        let Some(mut b) = self.ai.pending.take() else { return };
        if std::mem::take(&mut self.ai.carry) {
            b.addr = (b.addr + 0x2000) & 0xFF_FFF8;
        }
        let frames = (b.len / 4) as u64;
        for k in 0..frames as u32 {
            let a = b.addr + k * 4;
            let w = [self.dram_byte(a), self.dram_byte(a + 1), self.dram_byte(a + 2), self.dram_byte(a + 3)];
            self.ai.out.push([i16::from_be_bytes([w[0], w[1]]), i16::from_be_bytes([w[2], w[3]])]);
        }
        // frames x (DACRATE + 1) VI clocks, in CPU cycles, the remainder carried
        let vi = self.vi_hz();
        let num = frames * (self.ai.dacrate as u64 + 1) * CPU_HZ + self.ai.frac;
        b.start = at;
        b.end = at + (num / vi).max(1);
        self.ai.frac = num % vi;
        self.ai.carry = (b.addr + b.len) & 0x1FFF == 0;
        self.ai.playing = Some(b);
        self.raise(intr::AI);
    }

    /// AI_LENGTH as read: the bytes of the playing buffer not yet played.
    fn ai_length(&self) -> u32 {
        let Some(b) = self.ai.playing else { return 0 };
        let vi = self.vi_hz() as u128;
        let played = (self.cycles.saturating_sub(b.start) as u128 * vi / ((self.ai.dacrate as u128 + 1) * CPU_HZ as u128)) as u32;
        b.len.saturating_sub(played * 4)
    }

    /// AI_STATUS: FULL (bits 31 and 0) with a buffer pending, BUSY (30) with one playing,
    /// ENABLED (25), and the bits n64brew shows set (24, 20).
    fn ai_status(&self) -> u32 {
        let full = self.ai.pending.is_some() as u32;
        full << 31 | (self.ai.playing.is_some() as u32) << 30 | (self.ai.enabled as u32) << 25 | 1 << 24 | 1 << 20 | full
    }

    /// The VI advances one line (two half-lines); past V_TOTAL it starts the next field
    /// (n64brew: V_CURRENT counts half-lines, bit 0 the field when interlaced (VI_CTRL bit 6)).
    fn vi_line(&mut self) {
        let v_total = match self.vi.regs[vi_reg::V_SYNC] & 0x3FF {
            0 => {
                if self.pal() {
                    625
                } else {
                    525
                }
            }
            n => n,
        };
        let cur = self.vi.regs[vi_reg::V_CURRENT] + 2;
        let cur = if cur > v_total {
            self.frame_done = true;
            self.vi.field = if self.vi.regs[vi_reg::CTRL] & 0x40 != 0 { self.vi.field ^ 1 } else { 0 };
            self.vi.field
        } else {
            cur
        };
        self.vi.regs[vi_reg::V_CURRENT] = cur;
        if cur & !1 == self.vi.regs[vi_reg::V_INTR] & 0x3FE {
            self.raise(intr::VI);
        }
    }

    // ---- RDRAM ---------------------------------------------------------------------------------

    // Every access below first lets the RDP worker finish any draw that may write its bytes
    // (`RdpUnit::guard`; free when nothing is pending).

    fn rdram_read(&mut self, addr: u32, size: Size) -> u64 {
        let n = size as usize;
        if self.rdram.plain {
            let a = addr as usize;
            if a + n <= self.rdram.mem.len() {
                self.rdp.guard(&mut self.rdram.mem, a as u32, (a + n) as u32);
                return self.rdram.mem[a..a + n].iter().fold(0, |v, &x| v << 8 | x as u64);
            }
            return 0;
        }
        if !self.rdram.present(addr) {
            return 0;
        }
        match self.rdram.slot(addr) {
            Some(a) => {
                self.rdp.guard(&mut self.rdram.mem, a as u32, (a + n) as u32);
                self.rdram.mem[a..a + n].iter().fold(0, |v, &x| v << 8 | x as u64)
            }
            None => 0,
        }
    }

    fn rdram_write(&mut self, addr: u32, value: u64, size: Size) {
        if self.mi.mode & 0x80 != 0 {
            return self.rdram_repeat_write(addr, value, size);
        }
        let n = size as usize;
        let slot =
            if self.rdram.plain { ((addr as usize) + n <= self.rdram.mem.len()).then_some(addr as usize) } else { self.rdram.slot(addr) };
        if let Some(a) = slot {
            self.rdp.guard(&mut self.rdram.mem, a as u32, (a + n) as u32);
            for (i, b) in self.rdram.mem[a..a + n].iter_mut().enumerate() {
                *b = (value >> ((n - 1 - i) * 8)) as u8;
            }
        }
    }

    /// The CPU's next RDRAM write in MI repeat mode (MI_MODE bit 7, set by bit 8 with the length
    /// - 1 in bits 0-6; one write, then the mode clears). The store's bus word (32 bits as the
    /// CPU puts it on the bus, the whole register shifted into the byte's or halfword's lane; 64
    /// for SD) fills `[addr, (addr & !7) + length)`, wrapping inside the 2 KiB RDRAM page; bytes
    /// before `addr` keep their value. nemu64-test's `MI Repeat:` tests (SB, SH, SW, SD,
    /// Wrap2KiB) fix these rules.
    fn rdram_repeat_write(&mut self, addr: u32, value: u64, size: Size) {
        self.mi.mode &= !0x80;
        let len = (self.mi.mode & 0x7F) + 1;
        let lane = 8 * (addr & 3);
        let word = match size {
            Size::Byte => (value as u32) << (24 - lane),
            Size::Half => (value as u32) << (16 - lane),
            _ => value as u32,
        };
        let end = (addr & !7) + len;
        let page = addr & !0x7FF;
        for a in addr..end.max(addr) {
            let b = match size {
                Size::Dword => (value >> (56 - 8 * (a & 7))) as u8,
                _ => (word >> (24 - 8 * (a & 3))) as u8,
            };
            self.dram_set(page | (a & 0x7FF), b);
        }
    }

    /// One byte of RDRAM for DMA (zero where no chip answers).
    #[inline]
    fn dram_byte(&mut self, addr: u32) -> u8 {
        let slot = if self.rdram.plain {
            ((addr as usize) < self.rdram.mem.len()).then_some(addr as usize)
        } else if self.rdram.present(addr) {
            self.rdram.slot(addr)
        } else {
            None
        };
        let Some(a) = slot else { return 0 };
        self.rdp.guard(&mut self.rdram.mem, a as u32, a as u32 + 1);
        self.rdram.mem[a]
    }

    #[inline]
    fn dram_set(&mut self, addr: u32, v: u8) {
        let slot = if self.rdram.plain { ((addr as usize) < self.rdram.mem.len()).then_some(addr as usize) } else { self.rdram.slot(addr) };
        if let Some(a) = slot {
            self.rdp.guard(&mut self.rdram.mem, a as u32, a as u32 + 1);
            self.rdram.mem[a] = v;
        }
    }

    /// `dram_set` of `src` to `addr` on (each address masked to 24 bits): with plain RDRAM and
    /// the bytes inside it, one guard for them all and a copy (a guard per byte was most of a
    /// DMA's time while the RDP's marks stood).
    fn dram_write(&mut self, addr: u32, src: &[u8]) {
        let a = (addr & 0xFF_FFFF) as usize;
        if self.rdram.plain && a + src.len() <= self.rdram.mem.len() {
            self.rdp.guard(&mut self.rdram.mem, a as u32, (a + src.len()) as u32);
            self.rdram.mem[a..a + src.len()].copy_from_slice(src);
        } else {
            for (i, &b) in src.iter().enumerate() {
                self.dram_set((addr + i as u32) & 0xFF_FFFF, b);
            }
        }
    }

    // ---- registers -----------------------------------------------------------------------------

    fn read_reg(&mut self, addr: u32) -> u32 {
        let off = addr & 0xF_FFFF;
        match addr >> 20 {
            0x040 if addr < 0x0404_0000 => {
                let a = (addr & 0x1FFC) as usize;
                u32::from_be_bytes(self.sp.mem[a..a + 4].try_into().unwrap())
            }
            0x040 if addr & 0xF_0000 == 0x4_0000 => self.sp_read(off & 0x1F),
            0x040 if addr & 0xF_0000 == 0x8_0000 => self.sp.pc & 0xFFC,
            0x041 => match (off >> 2) & 7 {
                0 => self.dp.start,
                1 => self.dp.end,
                2 => self.dp.current,
                3 => self.dp.status | dpc::CBUF_READY,
                // RCP clock cycles: 62.5 MHz against the CPU's 93.75.
                4 => ((self.cycles - self.dp.clock_base) * 2 / 3) as u32 & 0xFF_FFFF,
                _ => 0,
            },
            0x043 => match off & 0xF {
                0x0 => self.mi.mode & 0x3FF,
                0x4 => MI_VERSION,
                0x8 => self.mi.intr,
                _ => self.mi.mask,
            },
            0x044 => {
                let i = (off >> 2) as usize;
                if i < self.vi.regs.len() { self.vi.regs[i] } else { 0 }
            }
            // Every register but AI_STATUS reads as AI_LENGTH (n64brew).
            0x045 => match off & 0x1F {
                0x0C => self.ai_status(),
                _ => self.ai_length(),
            },
            0x046 => match off {
                0x00 => self.pi.dram_addr,
                0x04 => self.pi.cart_addr,
                0x08 | 0x0C => 0x7F,
                0x10 => {
                    let busy = self.pi.busy_until != 0;
                    let io = self.pi.latch.is_some_and(|(_, until)| self.cycles < until);
                    busy as u32 | (io as u32) << 1 | ((self.mi.intr & intr::PI != 0) as u32) << 3
                }
                0x14..=0x30 => self.pi.dom[((off - 0x14) >> 2) as usize & 7],
                _ => 0,
            },
            0x047 => self.ri.regs[((off >> 2) & 7) as usize],
            0x048 => match off {
                0x00 => self.si.dram_addr,
                0x18 => (self.si.busy_until != 0) as u32 | ((self.mi.intr & intr::SI != 0) as u32) << 12,
                _ => 0,
            },
            _ => 0,
        }
    }

    fn write_reg(&mut self, addr: u32, v: u32) {
        let off = addr & 0xF_FFFF;
        match addr >> 20 {
            0x040 if addr < 0x0404_0000 => {
                let a = (addr & 0x1FFC) as usize;
                self.sp.mem[a..a + 4].copy_from_slice(&v.to_be_bytes());
                if a >= 0x1000 {
                    self.sp.imem_clean = false;
                }
            }
            0x040 if addr & 0xF_0000 == 0x4_0000 => self.sp_write(off & 0x1F, v),
            0x040 if addr & 0xF_0000 == 0x8_0000 => {
                self.sp.pc = v & 0xFFC;
                self.sp.pc_written = true;
            }
            0x041 => match (off >> 2) & 7 {
                0 => {
                    // Ignored while a start is pending (nemu64-test's start-valid test).
                    if self.dp.status & dpc::START_PENDING == 0 {
                        self.dp.start = v & 0xFF_FFF8;
                        self.dp.status |= dpc::START_PENDING;
                    }
                }
                1 => {
                    self.dp.end = v & 0xFF_FFF8;
                    if self.dp.status & dpc::START_PENDING != 0 {
                        self.dp.current = self.dp.start;
                        self.dp.status &= !dpc::START_PENDING;
                    }
                    self.dp.status |= dpc::PIPE_BUSY | dpc::GCLK;
                    self.dp_run();
                }
                3 => self.dp_status(v),
                _ => {}
            },
            0x043 => match off & 0xF {
                0x0 => {
                    let mut m = (self.mi.mode & !0x7F) | (v & 0x7F);
                    let pairs = [(7, 8, 7), (9, 10, 8), (12, 13, 9)];
                    for (clr, set, bit) in pairs {
                        if v & (1 << clr) != 0 {
                            m &= !(1 << bit);
                        }
                        if v & (1 << set) != 0 {
                            m |= 1 << bit;
                        }
                    }
                    if v & (1 << 11) != 0 {
                        self.mi.intr &= !intr::DP;
                    }
                    self.mi.mode = m;
                }
                0xC => {
                    for i in 0..6 {
                        if v & (1 << (2 * i)) != 0 {
                            self.mi.mask &= !(1 << i);
                        }
                        if v & (1 << (2 * i + 1)) != 0 {
                            self.mi.mask |= 1 << i;
                        }
                    }
                }
                _ => {}
            },
            0x044 => {
                let i = (off >> 2) as usize;
                if i == vi_reg::V_CURRENT {
                    self.mi.intr &= !intr::VI;
                } else if i < self.vi.regs.len() {
                    self.vi.regs[i] = v;
                }
            }
            0x045 => match off & 0x1F {
                0x00 => self.ai.dram_addr = v & 0xFF_FFF8,
                // A buffer is queued (dropped while two are queued already) and starts at once
                // if nothing is playing.
                0x04 => {
                    let len = v & 0x3_FFF8;
                    if len != 0 && self.ai.pending.is_none() {
                        self.ai.pending = Some(AiBuf { addr: self.ai.dram_addr, len, start: 0, end: 0 });
                        self.ai_next(self.cycles);
                        self.reschedule();
                    }
                }
                0x08 => {
                    self.ai.enabled = v & 1 != 0;
                    self.ai_next(self.cycles);
                    self.reschedule();
                }
                0x0C => self.mi.intr &= !intr::AI,
                0x10 => self.ai.dacrate = v & 0x3FFF,
                0x14 => self.ai.bitrate = v & 0xF,
                _ => {}
            },
            0x046 => match off {
                0x00 => self.pi.dram_addr = v & 0xFF_FFFE,
                0x04 => self.pi.cart_addr = v & !1,
                0x08 => self.pi_dma(v, false),
                0x0C => self.pi_dma(v, true),
                0x10 => {
                    if v & 2 != 0 {
                        self.mi.intr &= !intr::PI;
                    }
                    if v & 1 != 0 {
                        self.pi.busy_until = 0;
                    }
                }
                0x14..=0x30 => self.pi.dom[((off - 0x14) >> 2) as usize & 7] = v & 0xFF,
                _ => {}
            },
            0x047 => self.ri.regs[((off >> 2) & 7) as usize] = v,
            0x048 => match off {
                0x00 => self.si.dram_addr = v & 0xFF_FFFE,
                0x04 => self.si_dma(true),
                0x10 => self.si_dma(false),
                0x18 => self.mi.intr &= !intr::SI,
                _ => {}
            },
            _ => {}
        }
    }

    // ---- SP ------------------------------------------------------------------------------------

    fn sp_read(&mut self, off: u32) -> u32 {
        match off {
            0x00 => self.sp.mem_addr,
            0x04 => self.sp.dram_addr,
            0x08 => self.sp.rd_len,
            0x0C => self.sp.wr_len,
            0x10 => self.sp.status | if self.sp.busy_until != 0 { SP_DMA_BUSY } else { 0 },
            0x14 => 0,
            0x18 => (self.sp.busy_until != 0) as u32,
            _ => {
                let v = self.sp.semaphore as u32;
                self.sp.semaphore = true;
                v
            }
        }
    }

    fn sp_write(&mut self, off: u32, v: u32) {
        match off {
            0x00 => self.sp.mem_addr_next = v & 0x1FF8,
            0x04 => self.sp.dram_addr_next = v & 0xFF_FFF8,
            0x08 => self.sp_dma(v, false),
            0x0C => self.sp_dma(v, true),
            0x10 => self.sp_status(v),
            0x1C => self.sp.semaphore = false,
            _ => {}
        }
    }

    fn sp_status(&mut self, v: u32) {
        let s = &mut self.sp.status;
        let pair = |s: &mut u32, clr: u32, set: u32, bit: u32| {
            if v & clr != 0 && v & set == 0 {
                *s &= !bit;
            } else if v & set != 0 && v & clr == 0 {
                *s |= bit;
            }
        };
        pair(s, 1 << 0, 1 << 1, SP_HALTED);
        if v & (1 << 2) != 0 {
            *s &= !SP_BROKE;
        }
        pair(s, 1 << 5, 1 << 6, 1 << 5);
        pair(s, 1 << 7, 1 << 8, SP_INTBREAK);
        for i in 0..8 {
            pair(s, 1 << (9 + 2 * i), 1 << (10 + 2 * i), 1 << (7 + i));
        }
        if v & (1 << 3) != 0 && v & (1 << 4) == 0 {
            self.mi.intr &= !intr::SP;
        } else if v & (1 << 4) != 0 && v & (1 << 3) == 0 {
            self.mi.intr |= intr::SP;
        }
    }

    fn dp_status(&mut self, v: u32) {
        let s = &mut self.dp.status;
        for (clr, set, bit) in [(0, 1, dpc::XBUS), (2, 3, dpc::FREEZE), (4, 5, dpc::FLUSH)] {
            if v & (1 << clr) != 0 {
                *s &= !bit;
            }
            if v & (1 << set) != 0 {
                *s |= bit;
            }
        }
        if v & (1 << 9) != 0 {
            self.dp.clock_base = self.cycles;
        }
        if v & (1 << 2) != 0 {
            self.dp_run();
        }
    }

    /// Feeds the RDP the command words from CURRENT to END (RDRAM, or DMEM over the XBUS, which
    /// wraps at 4 KB), unless frozen, batched for the workers (`RdpUnit::flush_lazy`). All of them at once, at the write that moves END: a command
    /// list in DMEM is copied as it is pushed, so DMEM may change right after (the RSP's slices rely
    /// on it, `rsp` module; `xbus_reads_dmem_at_the_push` in lib.rs).
    fn dp_run(&mut self) {
        if self.dp.status & dpc::FREEZE != 0 {
            return;
        }
        while self.dp.current < self.dp.end {
            let a = self.dp.current;
            let w = if self.dp.status & dpc::XBUS != 0 {
                let a = (a & 0xFF8) as usize;
                u64::from_be_bytes(self.sp.mem[a..a + 8].try_into().unwrap())
            } else {
                let a = (a & 0xFF_FFF8) as usize;
                self.rdp.guard(&mut self.rdram.mem, a as u32, a as u32 + 8);
                self.rdram.mem.get(a..a + 8).map_or(0, |b| u64::from_be_bytes(b.try_into().unwrap()))
            };
            self.dp.current += 8;
            if self.rdp.push(w, &mut self.rdram.mem) {
                self.dp.status &= !(dpc::PIPE_BUSY | dpc::GCLK);
                self.raise(intr::DP);
            }
        }
        self.rdp.flush_lazy(&mut self.rdram.mem);
    }

    /// Runs the RDP serially from now on (the reference), or on its worker thread.
    pub fn set_rdp_threaded(&mut self, on: bool) {
        if on {
            self.rdp.threaded = true;
        } else {
            self.rdp.set_serial(&mut self.rdram.mem);
        }
    }

    /// The RSP's BREAK: halted and broke, and the SP interrupt when INTBREAK is set.
    pub(crate) fn rsp_break(&mut self) {
        self.sp.status |= SP_HALTED | SP_BROKE;
        if self.sp.status & SP_INTBREAK != 0 {
            self.mi.intr |= intr::SP;
        }
    }

    /// The RSP's COP0 registers 0-7 are the SP's, 8-15 the DP's (n64brew "RSP Interface").
    pub(crate) fn rsp_cop0_read(&mut self, rd: usize) -> u32 {
        if rd < 8 { self.sp_read((rd as u32) << 2) } else { self.read_reg(0x0410_0000 | ((rd as u32 & 7) << 2)) }
    }

    pub(crate) fn rsp_cop0_write(&mut self, rd: usize, v: u32) {
        if rd < 8 {
            self.sp_write((rd as u32) << 2, v);
        } else {
            self.write_reg(0x0410_0000 | ((rd as u32 & 7) << 2), v);
        }
    }

    /// SP DMA: RDLEN (`to_rdram` false) copies RDRAM into DMEM/IMEM, WRLEN the other way. The
    /// copy is instant, at the register write (the RSP's MTC0 or a CPU store): only the busy bits
    /// are timed (`busy_until`, an event). The RSP's slices rely on it (`rsp` module).
    fn sp_dma(&mut self, len_reg: u32, to_rdram: bool) {
        let len = ((len_reg & 0xFFF) | 7) + 1;
        let count = ((len_reg >> 12) & 0xFF) + 1;
        let skip = (len_reg >> 20) & 0xFF8;
        self.sp.mem_addr = self.sp.mem_addr_next;
        self.sp.dram_addr = self.sp.dram_addr_next;
        let bank = self.sp.mem_addr & 0x1000;
        if bank != 0 && !to_rdram {
            self.sp.imem_clean = false;
        }
        let mut mem = self.sp.mem_addr & 0xFF8;
        let mut dram = self.sp.dram_addr;
        for row in 0..count {
            if row > 0 {
                // The skip goes between rows only (krom's DMAAlignment-SP-TO: the address after
                // the last row is where that row ended).
                dram += skip;
            }
            let d = (dram & 0xFF_FFFF) as usize;
            if self.rdram.plain && d + len as usize <= self.rdram.mem.len() {
                // The row in plain RDRAM: one guard for it (as `dram_set`/`dram_byte` would
                // guard each byte), then the bytes.
                self.rdp.guard(&mut self.rdram.mem, d as u32, d as u32 + len);
                for i in 0..len as usize {
                    let m = (bank | ((mem + i as u32) & 0xFFF)) as usize;
                    if to_rdram {
                        self.rdram.mem[d + i] = self.sp.mem[m];
                    } else {
                        self.sp.mem[m] = self.rdram.mem[d + i];
                    }
                }
                mem = (mem + len) & 0xFFF;
                dram += len;
                continue;
            }
            for _ in 0..len {
                let m = (bank | (mem & 0xFFF)) as usize;
                if to_rdram {
                    let b = self.sp.mem[m];
                    self.dram_set(dram & 0xFF_FFFF, b);
                } else {
                    self.sp.mem[m] = self.dram_byte(dram & 0xFF_FFFF);
                }
                mem = (mem + 1) & 0xFFF;
                dram += 1;
            }
        }
        self.sp.mem_addr = bank | mem;
        self.sp.dram_addr = dram & 0xFF_FFFF;
        let done = 0xFF8 | (len_reg & 0xFFF0_0000);
        // RDLEN and WRLEN read back the same register: the last transfer's, whichever way it went
        // (krom's DMAAlignment-SP-FROM).
        self.sp.wr_len = done;
        self.sp.rd_len = done;
        // About 8 bytes per cycle.
        self.sp.busy_until = self.cycles + (len * count / 8) as u64 + 1;
        self.reschedule();
    }

    // ---- PI ------------------------------------------------------------------------------------

    /// PI DMA: WR_LEN (`to_rdram`) copies cartridge space into RDRAM, RD_LEN the other way.
    fn pi_dma(&mut self, len_reg: u32, to_rdram: bool) {
        let len = (len_reg & 0xFF_FFFF) + 1;
        self.probe_dom2(self.pi.cart_addr, false);
        if to_rdram {
            self.pi_dma_to_rdram(len);
        } else {
            let mut cart = self.pi.cart_addr;
            let mut dram = self.pi.dram_addr;
            for _ in 0..len {
                let b = self.dram_byte(dram);
                self.cart_write_byte(cart, b);
                cart = cart.wrapping_add(1);
                dram = (dram + 1) & 0xFF_FFFF;
            }
            self.pi.cart_addr = cart;
            self.pi.dram_addr = dram;
        }
        // About 4 bytes per 19 cycles from ROM (approximate until M7).
        self.pi.busy_until = self.cycles + (len as u64 * 19 / 4).max(1);
        self.reschedule();
    }

    /// PI DMA from the cartridge into RDRAM as n64brew "Parallel Interface" (Unaligned DMA
    /// transfer) describes it: blocks of at most 128 bytes through an internal buffer, never
    /// crossing a 2 KiB RDRAM page, fetched 16 bits at a time (an odd block fetches and, past the
    /// first block, writes one byte more). The first block is filled from the buffer index of the
    /// RDRAM misalignment but its end is counted from index 0, so it writes `block - mis` bytes
    /// (all `fetch` when it fills its limit) and leaves a hole; the address then rounds up to 8.
    /// When the first block ends inside its first 8 bytes (an RDRAM page end right after a
    /// misaligned address), the next block is still offset by the misalignment: at most
    /// 128 - mis bytes, written from the aligned address. Checked against every case of
    /// nemu64-test's `cart_memory: DMA CART -> RDRAM` tests.
    fn pi_dma_to_rdram(&mut self, len: u32) {
        let mut cart = self.pi.cart_addr;
        let mut dram = self.pi.dram_addr;
        let mut rem = len;
        let mut first = true;
        let mut carry = 0;
        let mut buf = [0u8; 128];
        while rem > 0 {
            let mis = if first { dram & 7 } else { carry };
            let limit = (0x800 - (dram & 0x7FF)).min(128 - mis);
            let block = rem.min(limit);
            let fetch = (block + 1) & !1;
            for i in 0..fetch {
                buf[(mis + i) as usize] = self.cart_byte(cart.wrapping_add(i));
            }
            cart = cart.wrapping_add(fetch);
            if first {
                let end = if fetch >= limit { fetch } else { block };
                let base = dram & !7;
                if end > mis {
                    self.dram_write(base + mis, &buf[mis as usize..end as usize]);
                }
                carry = if mis + block <= 8 && block < rem { mis } else { 0 };
                dram = (base + ((end.max(mis) + 7) & !7)) & 0xFF_FFFF;
                first = false;
            } else {
                self.dram_write(dram, &buf[mis as usize..(mis + fetch) as usize]);
                dram = (dram + ((fetch + 7) & !7)) & 0xFF_FFFF;
                carry = 0;
            }
            rem -= block;
        }
        self.pi.cart_addr = cart;
        self.pi.dram_addr = dram;
    }

    /// Sets the save chip, blank: erased (FFh). The frontend loads the game's saved bytes over it.
    pub fn set_save_type(&mut self, t: SaveType) {
        self.save_type = t;
        self.save = vec![0xFF; t.size()];
        self.flash = crate::flash::Flash::default();
    }

    /// The probe (`savedb`) on PI domain 2: `cir` is a write to the FlashRAM's command register,
    /// otherwise an access at `addr`.
    fn probe_dom2(&mut self, addr: u32, cir: bool) {
        if self.save_type != SaveType::Unknown {
            return;
        }
        let t = if cir {
            SaveType::Flash1m
        } else if (0x0800_0000..0x0800_8000).contains(&addr) {
            SaveType::Sram32k
        } else {
            return;
        };
        self.set_save_type(t);
        self.save_probed = true;
    }

    /// The probe on the joybus EEPROM: a read or write of `block`.
    fn probe_eeprom(&mut self, block: usize) {
        match self.save_type {
            SaveType::Unknown => {
                self.set_save_type(if block >= 64 { SaveType::Eeprom16k } else { SaveType::Eeprom4k });
                self.save_probed = true;
            }
            SaveType::Eeprom4k if self.save_probed && block >= 64 => {
                self.save_type = SaveType::Eeprom16k;
                self.save.resize(SaveType::Eeprom16k.size(), 0xFF);
                self.save_dirty = true;
            }
            _ => {}
        }
    }

    /// A byte of cartridge space as the PI reads it.
    fn cart_byte(&self, addr: u32) -> u8 {
        match addr {
            // The save chip on domain 2: SRAM mirrored every 32 KiB, or the FlashRAM.
            0x0800_0000..=0x0FFF_FFFF => match self.save_type {
                SaveType::Sram32k => self.save[addr as usize & 0x7FFF],
                SaveType::Flash1m => self.flash.read(&self.save, addr & 0x1_FFFF),
                _ => 0,
            },
            ISV_BASE..=0x13FF_FFFF => self.isviewer[(addr - ISV_BASE) as usize],
            0x1000_0000..=0x1FBF_FFFF => self.cart.rom.get((addr - 0x1000_0000) as usize).copied().unwrap_or(0),
            _ => 0,
        }
    }

    fn cart_write_byte(&mut self, addr: u32, v: u8) {
        if (ISV_BASE..ISV_BASE + ISV_SIZE).contains(&addr) {
            self.isviewer[(addr - ISV_BASE) as usize] = v;
        } else if (0x0800_0000..=0x0FFF_FFFF).contains(&addr) {
            match self.save_type {
                SaveType::Sram32k => {
                    self.save[addr as usize & 0x7FFF] = v;
                    self.save_dirty = true;
                }
                SaveType::Flash1m => self.flash.write(addr & 0xFFFF, v),
                _ => {}
            }
        }
    }

    fn cart_read32(&self, addr: u32) -> u32 {
        u32::from_be_bytes([self.cart_byte(addr), self.cart_byte(addr + 1), self.cart_byte(addr + 2), self.cart_byte(addr + 3)])
    }

    fn cart_write32(&mut self, addr: u32, v: u32) {
        if (0x0800_0000..=0x0FFF_FFFF).contains(&addr) {
            self.probe_dom2(addr, addr & 0xF801_0000 == 0x0801_0000);
        }
        if self.save_type == SaveType::Flash1m && addr & 0xF801_0000 == 0x0801_0000 {
            // the FlashRAM's command register
            if self.flash.command(&mut self.save, v) {
                self.save_dirty = true;
            }
            return;
        }
        if (0x0800_0000..=0x0FFF_FFFF).contains(&addr) {
            for (i, b) in v.to_be_bytes().into_iter().enumerate() {
                self.cart_write_byte(addr + i as u32, b);
            }
            return;
        }
        if (ISV_BASE..ISV_BASE + ISV_SIZE).contains(&addr) {
            if addr == ISV_BASE + 0x14 {
                let n = (v as usize).min(ISV_SIZE as usize - 0x20);
                let text = String::from_utf8_lossy(&self.isviewer[0x20..0x20 + n]).into_owned();
                self.tty.push_str(&text);
            }
            for (i, b) in v.to_be_bytes().into_iter().enumerate() {
                self.cart_write_byte(addr + i as u32, b);
            }
        }
    }

    // ---- SI and the PIF ------------------------------------------------------------------------

    /// SI DMA: `to_rdram` (PIF_AD_RD64B) executes the parsed joybus frame, then copies PIF RAM
    /// to RDRAM; otherwise RDRAM to PIF RAM, then the PIF acts on the command byte.
    fn si_dma(&mut self, to_rdram: bool) {
        let base = self.si.dram_addr;
        if to_rdram {
            self.joybus_execute();
            for i in 0..64 {
                let b = self.pif_ram[i];
                self.dram_set(base + i as u32, b);
            }
        } else {
            for i in 0..64 {
                self.pif_ram[i] = self.dram_byte(base + i as u32);
            }
            self.pif_commands();
        }
        // Joybus transfers take a while (~50 us is typical; refined at M5).
        self.si.busy_until = self.cycles + 4_500;
        self.reschedule();
    }

    /// The PIF acting on the command byte (PIF RAM 3Fh) after a write (n64brew "PIF-NUS"): bit 1
    /// is the CIC challenge, bit 0 a new joybus frame, which is parsed here (each handshake's
    /// place recorded, nothing sent yet) and executed by every later SI DMA read
    /// (`joybus_execute`), so a game writes its frame once and reads the controllers each field
    /// with reads alone.
    fn pif_commands(&mut self) {
        if self.pif_ram[63] & 2 != 0 {
            // The CIC challenge: 15 bytes at 30h answered in place (cic6105.rs).
            let c: [u8; 15] = self.pif_ram[0x30..0x3F].try_into().unwrap();
            let r = if self.cart.cic == Cic::C6105 { cic6105::respond(&c) } else { cic6105::respond_dummy(&c) };
            self.pif_ram[0x30..0x3F].copy_from_slice(&r);
            self.pif_ram[63] &= !2;
        }
        if self.pif_ram[63] & 1 == 0 {
            return;
        }
        // Parsing: escape codes 00h (skip a channel), FDh (reset), FEh (end), FFh (nop); anything
        // else is a handshake's TX byte (its top two bits are flags, read when it executes), then
        // RX, then TX bytes out and RX bytes back. Five channels at most.
        self.joybus.clear();
        let mut i = 0usize;
        let mut channel = 0u8;
        while i < 63 && channel < 5 {
            match self.pif_ram[i] {
                0x00 => {
                    channel += 1;
                    i += 1;
                }
                0xFD | 0xFF => i += 1,
                0xFE => break,
                b => {
                    let (tx, rx) = ((b & 0x3F) as usize, (self.pif_ram.get(i + 1).copied().unwrap_or(0) & 0x3F) as usize);
                    if i + 2 + tx + rx > 64 {
                        break;
                    }
                    self.joybus.push((channel, i as u8));
                    i += 2 + tx + rx;
                    channel += 1;
                }
            }
        }
        self.pif_ram[63] &= !1;
    }

    /// Executes the parsed joybus frame (an SI DMA read asked for PIF RAM): the handshakes run
    /// from the last channel to the first, each from PIF RAM as it is now. A TX byte with bit 7
    /// set is skipped and with bit 6 resets its device first; the RX byte's top bits are cleared,
    /// then bit 7 set when no device answers. Channels 0-3 are the controller ports (`pak`), 4 the
    /// cartridge's EEPROM when it has one.
    fn joybus_execute(&mut self) {
        for k in (0..self.joybus.len()).rev() {
            let (channel, at) = self.joybus[k];
            let at = at as usize;
            let txb = self.pif_ram[at];
            if txb & 0x80 != 0 {
                continue;
            }
            let rx_at = at + 1;
            let (tx, rx) = ((txb & 0x3F) as usize, (self.pif_ram[rx_at] & 0x3F) as usize);
            self.pif_ram[rx_at] &= 0x3F;
            let cmd_at = at + 2;
            let resp_at = cmd_at + tx;
            let cmd = self.pif_ram[cmd_at];
            let reply: Option<Vec<u8>> = match (channel, cmd) {
                (0..=3, _) if !self.ports[channel as usize].connected => None,
                (0..=3, 0x00 | 0xFF) => Some(self.ports[channel as usize].info().to_vec()),
                (0..=3, 0x01) => {
                    let p = &self.ports[channel as usize];
                    let b = p.buttons.to_be_bytes();
                    Some(vec![b[0], b[1], p.stick.0 as u8, p.stick.1 as u8])
                }
                (0..=3, 0x02) => {
                    let addr = u16::from_be_bytes([self.pif_ram[(cmd_at + 1) & 63], self.pif_ram[(cmd_at + 2) & 63]]);
                    Some(self.ports[channel as usize].read(addr).to_vec())
                }
                (0..=3, 0x03) => {
                    let addr = u16::from_be_bytes([self.pif_ram[(cmd_at + 1) & 63], self.pif_ram[(cmd_at + 2) & 63]]);
                    let data: [u8; 32] = std::array::from_fn(|j| self.pif_ram[(cmd_at + 3 + j) & 63]);
                    Some(vec![self.ports[channel as usize].write(addr, &data)])
                }
                // Channel 4, the cartridge's EEPROM (n64brew "Joybus Protocol"): Info gives 0080h
                // (4 Kbit) or 00C0h (16 Kbit) and a status byte (bit 7: write in progress; writes
                // complete at once here); 04h reads an 8-byte block, 05h writes one and replies
                // 00h. A 4 Kbit chip ignores the block number's top two bits. An unknown
                // cartridge answers as 4 Kbit until its first read or write fixes the chip.
                (4, 0x00 | 0xFF) if self.save_type.is_eeprom() || self.save_type == SaveType::Unknown => {
                    Some(vec![0x00, if self.save_type == SaveType::Eeprom16k { 0xC0 } else { 0x80 }, 0x00])
                }
                (4, 0x04 | 0x05) if self.save_type.is_eeprom() || self.save_type == SaveType::Unknown => {
                    self.probe_eeprom(self.pif_ram.get(cmd_at + 1).copied().unwrap_or(0) as usize);
                    let blocks = self.save.len() / 8;
                    let block = self.pif_ram.get(cmd_at + 1).copied().unwrap_or(0) as usize % blocks;
                    let a = block * 8;
                    if cmd == 0x04 {
                        Some(self.save[a..a + 8].to_vec())
                    } else {
                        for j in 0..8 {
                            self.save[a + j] = self.pif_ram.get(cmd_at + 2 + j).copied().unwrap_or(0);
                        }
                        self.save_dirty = true;
                        Some(vec![0x00])
                    }
                }
                _ => None,
            };
            match reply {
                Some(r) => {
                    for (j, b) in r.iter().take(rx).enumerate() {
                        self.pif_ram[resp_at + j] = *b;
                    }
                }
                // No device: the receive byte's bit 7 flags it.
                None => self.pif_ram[rx_at] |= 0x80,
            }
        }
    }
}

/// The 32-bit word a store of `size` at `paddr` puts on the RCP bus, which writes whole words:
/// SB and SH send the register shifted to the addressed lane with zeroes elsewhere, SD only its
/// upper word (nemu64-test's PIF RAM and SP memory tests).
#[inline]
fn bus_word(value: u64, paddr: u32, size: Size) -> u32 {
    match size {
        Size::Dword => (value >> 32) as u32,
        _ => (value << ((4 - size as u32 - (paddr & 3)) * 8)) as u32,
    }
}

/// The bytes of a 32-bit bus word that a load of `size` at `paddr` sees; a doubleword gets `low`
/// as its lower word.
#[inline]
fn lane(v: u32, paddr: u32, size: Size, low: u32) -> u64 {
    match size {
        Size::Byte => (v >> (24 - (paddr & 3) * 8)) as u64 & 0xFF,
        Size::Half => (v >> (16 - (paddr & 2) * 8)) as u64 & 0xFFFF,
        Size::Word => v as u64,
        Size::Dword => (v as u64) << 32 | low as u64,
    }
}

impl Bus for System {
    fn read(&mut self, paddr: u32, size: Size) -> Result<u64, BusError> {
        match paddr {
            0x0000_0000..=0x03EF_FFFF => Ok(self.rdram_read(paddr, size)),
            0x03F0_0000..=0x03FF_FFFF => {
                // An LD reads the register into the upper word, zero below (nemu64-test).
                Ok(lane(self.rdram.read_reg(paddr & 0xF_FFFC), paddr, size, 0))
            }
            0x0400_0000..=0x04FF_FFFF => {
                self.stall += RCP_READ_STALL;
                if paddr < 0x0404_0000 && size != Size::Word {
                    // DMEM/IMEM take any size.
                    let a = (paddr & 0x1FFF) as usize;
                    let n = size as usize;
                    let b = &self.sp.mem[a..(a + n).min(0x2000)];
                    return Ok(b.iter().fold(0, |v, &x| v << 8 | x as u64));
                }
                let v = self.read_reg(paddr & !3) as u64;
                Ok(match size {
                    Size::Dword => v << 32 | v,
                    _ => v,
                })
            }
            0x0500_0000..=0x1FBF_FFFF => {
                self.probe_dom2(paddr, false);
                if !(ISV_BASE..=0x13FF_FFFF).contains(&paddr)
                    && let Some((w, until)) = self.pi.latch.take()
                    && self.cycles < until
                {
                    // A write still on the bus answers the next read, whatever its address
                    // (nemu64-test's `cart-writing:` tests): its upper bits for LH/LB.
                    return Ok(match size {
                        Size::Byte => (w >> 24) as u64,
                        Size::Half => (w >> 16) as u64,
                        Size::Word => w as u64,
                        Size::Dword => (w as u64) << 32 | self.cart_read32((paddr & !7) + 4) as u64,
                    });
                }
                if matches!(size, Size::Half | Size::Byte) {
                    // An LH or LB through the PI reaches only the upper halfword of each word:
                    // it reads the halfword at the address rounded up to 4 (nemu64-test's
                    // `cart: Read16`/`Read8`, krom's DMAAlignment-PI-ROM-FROM), and LB takes its
                    // byte of the halfword that LH at the even address reads.
                    let half = self.cart_read32(((paddr & !1) + 3) & !3) >> 16;
                    return Ok(match size {
                        Size::Half => half as u64,
                        _ => (if paddr & 1 == 0 { half >> 8 } else { half & 0xFF }) as u64,
                    });
                }
                let v = self.cart_read32(paddr & !3);
                let low = if size == Size::Dword { self.cart_read32((paddr & !3) + 4) } else { 0 };
                Ok(lane(v, paddr, size, low))
            }
            0x1FC0_07C0..=0x1FC0_07FF => {
                let a = (paddr & 0x3C) as usize;
                let v = u32::from_be_bytes(self.pif_ram[a..a + 4].try_into().unwrap());
                Ok(lane(v, paddr, size, v))
            }
            // The PIF ROM: none, ever.
            _ => Ok(0),
        }
    }

    fn write(&mut self, paddr: u32, value: u64, size: Size) -> Result<(), BusError> {
        match paddr {
            0x0000_0000..=0x03EF_FFFF => self.rdram_write(paddr, value, size),
            0x03F0_0000..=0x03FF_FFFF => self.rdram.write_reg(paddr & 0xF_FFFF, value as u32),
            0x0400_0000..=0x04FF_FFFF => {
                // DMEM/IMEM too: SB/SH/SD act as for PIF RAM (nemu64-test).
                self.write_reg(paddr & !3, bus_word(value, paddr, size));
            }
            0x0500_0000..=0x1FBF_FFFF => {
                // The bus keeps the first write's word for a while; later writes do not replace
                // it (an SD puts its upper word there). ISViewer is Starfruit's log, not a PI
                // device, so it leaves the bus alone.
                if !(ISV_BASE..=0x13FF_FFFF).contains(&paddr) && self.pi.latch.is_none_or(|(_, until)| self.cycles >= until) {
                    self.pi.latch = Some((bus_word(value, paddr, size), self.cycles + PI_WRITE_LATCH));
                }
                if size == Size::Word {
                    self.cart_write32(paddr & !3, value as u32);
                }
            }
            0x1FC0_07C0..=0x1FC0_07FF => {
                let a = (paddr & 0x3C) as usize;
                self.pif_ram[a..a + 4].copy_from_slice(&bus_word(value, paddr, size).to_be_bytes());
                if a == 0x3C {
                    self.pif_commands();
                }
            }
            _ => {}
        }
        Ok(())
    }

    #[inline]
    fn tick(&mut self, cycles: u32) {
        self.cycles += cycles as u64;
        if self.cycles >= self.next_event {
            self.run_events();
        }
    }

    #[inline]
    fn irq(&self) -> bool {
        self.mi.intr & self.mi.mask != 0
    }

    #[inline]
    fn take_stall(&mut self) -> u32 {
        std::mem::take(&mut self.stall)
    }

    #[inline]
    fn ram_bytes(&self, paddr: u32, n: usize) -> Option<&[u8]> {
        let a = paddr as usize;
        if !self.rdram.plain || a + n > self.rdram.mem.len() || !self.rdp.clear_at(paddr, paddr + n as u32) {
            return None;
        }
        Some(&self.rdram.mem[a..a + n])
    }

    #[inline]
    fn ram_mut(&mut self, paddr: u32, n: usize) -> Option<&mut [u8]> {
        let a = paddr as usize;
        // `rdram_write`'s plain case: not in MI repeat mode, the guard, then the bytes.
        if !self.rdram.plain || a + n > self.rdram.mem.len() || self.mi.mode & 0x80 != 0 {
            return None;
        }
        self.rdp.guard(&mut self.rdram.mem, paddr, paddr + n as u32);
        Some(&mut self.rdram.mem[a..a + n])
    }
}

impl Drop for System {
    /// The RDP worker writes RDRAM: it stops before RDRAM is freed.
    fn drop(&mut self) {
        self.rdp.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cartridge whose header's unique code is `unique`.
    fn system(unique: &[u8; 2]) -> System {
        let mut rom = vec![0u8; 0x2000];
        rom[0] = 0x80;
        rom[0x3C..0x3E].copy_from_slice(unique);
        rom[0x3E] = b'E';
        System::new(Cart::new(rom).unwrap(), true)
    }

    /// Runs one joybus command on channel 4 (four skipped channels first) and returns its reply.
    fn eeprom(sys: &mut System, cmd: &[u8], rx: usize) -> Vec<u8> {
        sys.pif_ram = [0; 64];
        let mut at = 4;
        sys.pif_ram[at] = cmd.len() as u8;
        sys.pif_ram[at + 1] = rx as u8;
        sys.pif_ram[at + 2..at + 2 + cmd.len()].copy_from_slice(cmd);
        at += 2 + cmd.len() + rx;
        sys.pif_ram[at] = 0xFE;
        sys.pif_ram[63] = 1;
        sys.pif_commands();
        sys.joybus_execute();
        assert_eq!(sys.pif_ram[5] & 0x80, 0, "no device on channel 4");
        sys.pif_ram[6 + cmd.len()..6 + cmd.len() + rx].to_vec()
    }

    #[test]
    fn eeprom_4k_reads_and_writes_blocks() {
        let mut sys = system(b"SM");
        assert_eq!(sys.save.len(), 512);
        assert_eq!(eeprom(&mut sys, &[0x00], 3), [0x00, 0x80, 0x00]);
        assert_eq!(eeprom(&mut sys, &[0x04, 3], 8), [0xFF; 8]);
        assert!(!sys.save_dirty);
        let data = [1, 2, 3, 4, 5, 6, 7, 8];
        let mut write = vec![0x05, 3];
        write.extend_from_slice(&data);
        assert_eq!(eeprom(&mut sys, &write, 1), [0x00]);
        assert!(sys.save_dirty);
        assert_eq!(&sys.save[24..32], &data);
        assert_eq!(eeprom(&mut sys, &[0x04, 3], 8), data);
        // A 4 Kbit chip ignores the block number's top two bits.
        assert_eq!(eeprom(&mut sys, &[0x04, 0x43], 8), data);
    }

    #[test]
    fn no_eeprom_means_no_device() {
        let mut sys = system(b"ZZ");
        sys.set_save_type(SaveType::None);
        assert!(sys.save.is_empty());
        sys.pif_ram = [0; 64];
        sys.pif_ram[4..8].copy_from_slice(&[1, 3, 0x00, 0]);
        sys.pif_ram[10] = 0xFE;
        sys.pif_ram[63] = 1;
        sys.pif_commands();
        sys.joybus_execute();
        assert_ne!(sys.pif_ram[5] & 0x80, 0);
    }

    /// The probe (`savedb`): an unknown cartridge's EEPROM answers as 4 Kbit, its first read fixes
    /// a 4 Kbit chip and a block past 4 Kbit makes it 16 Kbit, its bytes kept.
    #[test]
    fn an_unknown_cartridge_finds_its_eeprom() {
        let mut sys = system(b"ZZ");
        assert_eq!(sys.save_type, SaveType::Unknown);
        let run = |sys: &mut System, cmd: &[u8], rx: u8| {
            sys.pif_ram = [0; 64];
            sys.pif_ram[4] = 0xFF;
            sys.pif_ram[5] = 0xFF;
            sys.pif_ram[6] = 0xFF;
            sys.pif_ram[7] = cmd.len() as u8;
            sys.pif_ram[8] = rx;
            sys.pif_ram[9..9 + cmd.len()].copy_from_slice(cmd);
            sys.pif_ram[9 + cmd.len() + rx as usize] = 0xFE;
            sys.pif_ram[63] = 1;
            sys.pif_commands();
            sys.joybus_execute();
            sys.pif_ram[9 + cmd.len()..9 + cmd.len() + rx as usize].to_vec()
        };
        assert_eq!(run(&mut sys, &[0x00], 3), [0x00, 0x80, 0x00], "Info: 4 Kbit");
        assert_eq!(sys.save_type, SaveType::Unknown, "Info alone fixes nothing");
        let mut w = vec![0x05, 3];
        w.extend_from_slice(&[0xAB; 8]);
        run(&mut sys, &w, 1);
        assert_eq!((sys.save_type, sys.save.len(), sys.save[24]), (SaveType::Eeprom4k, 512, 0xAB));
        run(&mut sys, &[0x04, 200], 8);
        assert_eq!((sys.save_type, sys.save.len(), sys.save[24]), (SaveType::Eeprom16k, 2048, 0xAB));
        // a table row never changes size
        let mut sm = system(b"SM");
        run(&mut sm, &[0x04, 200], 8);
        assert_eq!(sm.save_type, SaveType::Eeprom4k);
    }

    /// The probe on PI domain 2: the FlashRAM's command register fixes FlashRAM, a plain access
    /// at 0800_0000h SRAM.
    #[test]
    fn an_unknown_cartridge_finds_its_pi_chip() {
        let mut sys = system(b"ZZ");
        sys.write(0x0801_0000, 0xE100_0000, Size::Word).unwrap();
        assert_eq!((sys.save_type, sys.save.len()), (SaveType::Flash1m, 128 << 10));
        // The write is still on the PI bus: the next read sees it, once.
        assert_eq!(sys.read(0x0800_0000, Size::Word).unwrap(), 0xE100_0000);
        assert_eq!(sys.read(0x0800_0000, Size::Word).unwrap(), 0x1111_8001);
        sys.write(0x0801_0000, 0xE100_0000, Size::Word).unwrap();
        sys.cycles += PI_WRITE_LATCH;
        assert_eq!(sys.read(0x0800_0000, Size::Word).unwrap(), 0x1111_8001, "the bus forgets the write");
        let mut sys = system(b"ZZ");
        sys.read(0x0800_0000, Size::Word).unwrap();
        assert_eq!((sys.save_type, sys.save.len()), (SaveType::Sram32k, 32 << 10));
    }

    /// A frame written once runs again on every read (n64brew "PIF-NUS": parsing on the command
    /// byte, execution on each SI DMA read), with the controller as it is at the read.
    #[test]
    fn a_joybus_frame_runs_on_every_read() {
        let mut sys = system(b"ZZ");
        // channel 0: read buttons (01h, 4 bytes back), then the end of the frame
        sys.pif_ram = [0; 64];
        sys.pif_ram[0..8].copy_from_slice(&[0xFF, 0x01, 0x04, 0x01, 0xFF, 0xFF, 0xFF, 0xFF]);
        sys.pif_ram[8] = 0xFE;
        sys.pif_ram[63] = 1;
        sys.pif_commands();
        assert_eq!(sys.pif_ram[63], 0, "parsed");
        assert_eq!(&sys.pif_ram[4..8], &[0xFF; 4], "parsing sends nothing");
        sys.ports[0].buttons = 0x1000;
        sys.ports[0].stick = (10, -5);
        sys.joybus_execute();
        assert_eq!(&sys.pif_ram[4..8], &[0x10, 0x00, 10, 0xFB]);
        sys.ports[0].buttons = 0x8000;
        sys.joybus_execute();
        assert_eq!(&sys.pif_ram[4..6], &[0x80, 0x00], "the same frame, read again");
        // the skip bit leaves the receive space alone
        sys.pif_ram[1] |= 0x80;
        sys.ports[0].buttons = 0;
        sys.joybus_execute();
        assert_eq!(&sys.pif_ram[4..6], &[0x80, 0x00]);
    }
}
