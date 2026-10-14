//! Starfruit's C ABI for the Fruit Basket mobile apps: `fb_starfruit_*`, as specified by
//! fruit-basket-ios `docs/CORE-ABI.md`: all of v1.0 and v1.1, of v1.3 the 4:3 flag, input bits
//! 12-16, `set_pad`, `set_axes`, `pad_analog`, `rumble` and the `card_*` calls (each controller's
//! Controller Pak), and all of v1.5 (the C buttons on bits 17-20, `set_pak`, `set_expansion`,
//! `game_id`). Nothing of v1.2 (one screen, no touch, no lid) or v1.4 (a cartridge is one file).
//! How each call maps onto the N64 is `docs/ffi-v1.5.md` (frozen 2026-10-14). This crate is an rlib; each app's one native library links it.
//! Never add frontend dependencies here: it must build for aarch64-apple-ios(-sim) and
//! aarch64-linux-android.
//!
//! Every function accepts a NULL core and returns an error or zero. No panic crosses the
//! boundary: each body runs under `catch_unwind`, and a panic poisons the core, so every later
//! call returns `FB_ERR_PANIC` or zero until `fb_starfruit_destroy`.
//!
//! The frame is the VI's window (256-640 by 1-576), converted here once per frame into a 640 x 576
//! RGBA buffer whose pointer never moves, tightly packed at its current size. Buttons, axes, pad
//! kinds and Controller Pak insertion are host inputs: the core keeps the last values the app set
//! and re-applies them after a reset and a state load.
//!
//! Sound: the AI's output at whatever rate the game set, resampled linearly to 48 kHz and paced by
//! emulated time: exactly 48000 stereo frames per emulated second.
//!
//! # Safety
//!
//! The functions are `unsafe` because they take raw pointers. Every pointer must be NULL or valid
//! for the documented length for the duration of the call; a core must come from
//! `fb_starfruit_create`, not yet destroyed, and be used from one thread at a time. A state buffer
//! goes back through `fb_starfruit_buffer_free` with the length it was returned with.

#![allow(clippy::missing_safety_doc)] // the shared contract above covers every function

use std::cell::Cell;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};

use starfruit_core::N64;
use starfruit_core::cart::Cart;
use starfruit_core::pak::{CPAK_SIZE, Pak};
use starfruit_core::savedb::SaveType;
use starfruit_core::system::CPU_HZ;

pub const ABI_VERSION: u32 = 1;
/// The minor CORE-ABI version: the newest revision whose calls Starfruit carries (v1.5,
/// docs/ffi-v1.5.md; Durian's precedent).
pub const ABI_MINOR: u32 = 5;
/// The core's version string, for the apps' about screens.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// What `fb_starfruit_audio_read` produces.
pub const SAMPLE_RATE: u32 = 48_000;
/// The audio ring keeps at most this many stereo frames (200 ms); older ones are dropped.
pub const AUDIO_CAP: usize = SAMPLE_RATE as usize / 5;
/// AI frames the resampler holds before it drops the oldest (a quarter second at 32 kHz).
const AI_CAP: usize = 8192;
/// The largest frame: the VI's widest window, 640 x 480 interlaced NTSC, 576 PAL.
pub const MAX_WIDTH: u32 = 640;
pub const MAX_HEIGHT: u32 = 576;
pub const MAX_FRAME_BYTES: usize = (MAX_WIDTH * MAX_HEIGHT * 4) as usize;
/// The base picture the app scales: 320 x 240 NTSC, 320 x 288 PAL.
pub const BASE_WIDTH: u32 = 320;
pub const BASE_HEIGHT_NTSC: u32 = 240;
pub const BASE_HEIGHT_PAL: u32 = 288;
/// The VI clock over 3094 x 262.5 per field, reduced (NTSC 48681812 Hz, PAL 49656530 Hz over
/// 3178 x 312.5, MPAL 48628316 Hz over 3094 x 262.5).
pub const FPS_NTSC: (u32, u32) = (2_863_636, 47_775);
pub const FPS_PAL: (u32, u32) = (1_418_758, 28_375);
pub const FPS_MPAL: (u32, u32) = (48_628_316, 812_175);
/// The four controller ports.
pub const PORTS: usize = 4;
/// Starfruit's state format: magic, version, the cartridge's identity, the RDRAM size, the
/// machine. Raise the version whenever the machine's serialized layout changes.
pub const STATE_MAGIC: [u8; 4] = *b"STFR";
pub const STATE_VERSION: u32 = 4;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FbStatus {
    Ok = 0,
    ErrArg = 1,
    ErrRom = 2,
    ErrBios = 3,
    ErrState = 4,
    ErrSave = 5,
    ErrPanic = 6,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FbInfo {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub sample_rate: u32,
    pub ports: u32,
}

/// CORE-ABI v1.1 `FbDisplayFlags`, unchanged (fbcore's `assert_v1_1_types!`). The 4:3 bit is the
/// v1.3 constant [`FB_DISPLAY_ASPECT_4_3`], not a variant here.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FbDisplayFlags {
    DisplayVariableSize = 1 << 0,
}

/// v1.3. In `FbDisplay.flags`: every frame fills a 4:3 picture, whatever its size.
pub const FB_DISPLAY_ASPECT_4_3: u32 = 2; // 1 << 1

/// CORE-ABI v1.1 `FbDisplay`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FbDisplay {
    pub base_width: u32,
    pub base_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub tv_par_num: u32,
    pub tv_par_den: u32,
    pub flags: u32,
}

/// v1.3: what is plugged into a port. On the N64 any kind but none is a standard controller.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FbPadKind {
    PadNone = 0,
    PadDigital = 1,
    PadDualshock = 2,
}

/// A CORE-ABI mask bit (by position: B = south, Y = west; v1.5's C buttons on 17-20) and the N64
/// button it drives (joybus order: A B Z START UP DOWN LEFT RIGHT from bit 15, two unused bits, L R
/// C-Up C-Down C-Left C-Right).
const MASK_TO_PAD: [(u32, u16); 14] = [
    (1, 1 << 15),  // B (south): A
    (11, 1 << 14), // Y (west): B
    (12, 1 << 13), // L2: Z
    (3, 1 << 12),  // Start
    (6, 1 << 11),  // Up
    (7, 1 << 10),  // Down
    (5, 1 << 9),   // Left
    (4, 1 << 8),   // Right
    (9, 1 << 5),   // L
    (8, 1 << 4),   // R
    (17, 1 << 3),  // C-Up
    (18, 1 << 2),  // C-Down
    (19, 1 << 1),  // C-Left
    (20, 1 << 0),  // C-Right
];
const C_UP: u16 = 1 << 3;
const C_DOWN: u16 = 1 << 2;
const C_LEFT: u16 = 1 << 1;
const C_RIGHT: u16 = 1 << 0;
/// How far the right stick must lean to press a C button (half way).
const C_THRESHOLD: i32 = 16_384;
/// The controller's stick reaches about +-80 counts.
const STICK_RANGE: i32 = 80;

/// The controller's buttons for a CORE-ABI mask and the right stick (RX, RY: C buttons, OR'd with
/// mask bits 17-20).
pub fn pad_buttons(mask: u32, rx: i16, ry: i16) -> u16 {
    let mut b = MASK_TO_PAD.iter().filter(|(bit, _)| mask & (1 << bit) != 0).fold(0, |p, &(_, pad)| p | pad);
    let (rx, ry) = (rx as i32, ry as i32);
    if rx >= C_THRESHOLD {
        b |= C_RIGHT;
    } else if rx <= -C_THRESHOLD {
        b |= C_LEFT;
    }
    if ry >= C_THRESHOLD {
        b |= C_DOWN;
    } else if ry <= -C_THRESHOLD {
        b |= C_UP;
    }
    b
}

/// The stick (x right, y up, +-80) for the left axes (-32768..32767, Y positive down).
pub fn stick(lx: i16, ly: i16) -> (i8, i8) {
    let scale = |v: i16| ((v as i32 * STICK_RANGE + if v < 0 { -16_383 } else { 16_383 }) / 32_767).clamp(-STICK_RANGE, STICK_RANGE);
    (scale(lx) as i8, (-scale(ly)) as i8)
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// The AI's frames, resampled to 48 kHz by emulated time (the desktop's `sound.rs`): a FIFO read
/// with linear interpolation; dry, it repeats its last frame; it never banks more than `AI_CAP`.
#[derive(Default)]
struct Resampler {
    fifo: VecDeque<[i16; 2]>,
    pos: f64,
    owed: f64,
    last: [i16; 2],
}

impl Resampler {
    fn run(&mut self, played: &[[i16; 2]], ai_rate: f64, secs: f64, out: &mut VecDeque<[i16; 2]>) {
        self.fifo.extend(played.iter().copied());
        if self.fifo.len() > AI_CAP {
            let n = self.fifo.len() - AI_CAP;
            self.fifo.drain(..n);
        }
        self.owed += secs * SAMPLE_RATE as f64;
        let n = self.owed.floor();
        self.owed -= n;
        let step = ai_rate / SAMPLE_RATE as f64;
        for _ in 0..n as usize {
            if self.fifo.len() < 2 {
                out.push_back(self.last);
                continue;
            }
            let (a, b) = (self.fifo[0], self.fifo[1]);
            let t = self.pos;
            let s = [0, 1].map(|c| (a[c] as f64 + (b[c] as f64 - a[c] as f64) * t).round() as i16);
            out.push_back(s);
            self.last = s;
            self.pos += step;
            while self.pos >= 1.0 && self.fifo.len() >= 2 {
                self.fifo.pop_front();
                self.pos -= 1.0;
            }
        }
    }

    fn clear(&mut self) {
        self.fifo.clear();
        self.pos = 0.0;
    }
}

/// One emulated Nintendo 64 behind an opaque `FbCore*`.
pub struct FbCore {
    n64: N64,
    poisoned: Cell<bool>,
    /// The cartridge image, for reset, and its FNV-1a 64.
    rom: Vec<u8>,
    rom_hash: u64,
    /// v1.5's `game_id`, from the header.
    game_id: String,
    tv: u8,
    /// RGBA8888, allocated once at 640 x 576; the frame at `frame` size, tightly packed.
    rgba: Vec<u8>,
    frame: (u32, u32),
    audio: VecDeque<[i16; 2]>,
    sound: Resampler,
    played: Vec<[i16; 2]>,
    sound_at: u64,
    /// The first frame has run (a save restore must come before it).
    ran: bool,
    /// The game wrote the save chip / a Controller Pak since the app last read it.
    sram_dirty: Cell<bool>,
    card_dirty: [Cell<bool>; PORTS],
    // Host inputs, re-applied after reset and state load.
    masks: [u32; PORTS],
    axes: [[i16; 4]; PORTS],
    kinds: [FbPadKind; PORTS],
    /// v1.5's power-on setting: the Expansion Pak at the next power-on (create's, until the first
    /// frame, then `reset`'s).
    expansion: bool,
}

impl FbCore {
    fn new(rom: Vec<u8>) -> Option<FbCore> {
        let cart = Cart::new(rom.clone()).ok()?;
        let tv = starfruit_core::boot::tv_type(&cart) as u8;
        let game_id = cart.game_id();
        let n64 = N64::new(cart, true);
        let mut core = FbCore {
            n64,
            poisoned: Cell::new(false),
            rom_hash: fnv1a(&rom),
            game_id,
            rom,
            tv,
            rgba: vec![0; MAX_FRAME_BYTES],
            frame: (0, 0),
            audio: VecDeque::with_capacity(AUDIO_CAP),
            sound: Resampler::default(),
            played: Vec::with_capacity(4096),
            sound_at: 0,
            ran: false,
            sram_dirty: Cell::new(false),
            card_dirty: Default::default(),
            masks: [0; PORTS],
            axes: [[0; 4]; PORTS],
            kinds: [FbPadKind::PadDualshock, FbPadKind::PadNone, FbPadKind::PadNone, FbPadKind::PadNone],
            expansion: true,
        };
        // v1.5 (b): every controller's Controller Pak exists, plugged in or not.
        for p in core.n64.sys.ports.iter_mut() {
            if p.cpak.len() != CPAK_SIZE {
                p.cpak = vec![0; CPAK_SIZE];
            }
        }
        core.apply_host_inputs();
        core.convert_frame();
        Some(core)
    }

    fn pal(&self) -> bool {
        self.tv == 0
    }

    /// Hands the app's controllers, buttons and axes to the machine.
    fn apply_host_inputs(&mut self) {
        for p in 0..PORTS {
            let [lx, ly, rx, ry] = self.axes[p];
            self.n64.connect(p, self.kinds[p] != FbPadKind::PadNone);
            self.n64.set_port(p, pad_buttons(self.masks[p], rx, ry), stick(lx, ly));
        }
    }

    /// The identity a state records: the FNV-1a 64 of the whole cartridge image (homebrew can
    /// share header CRC words and an empty game code), its size, and the RDRAM size (which a load
    /// does not require to match: v1.5).
    fn identity(&self) -> [u8; 16] {
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&self.rom_hash.to_le_bytes());
        id[8..12].copy_from_slice(&(self.rom.len() as u32).to_le_bytes());
        id[12..].copy_from_slice(&(self.n64.sys.rdram.mem.len() as u32).to_le_bytes());
        id
    }

    /// A powered-on machine with this cartridge and RDRAM size, holding copies of the live save
    /// chip and ports (paks re-inserted, so they read as new).
    fn fresh(&self, expansion: bool) -> Option<N64> {
        let cart = Cart::new(self.rom.clone()).ok()?;
        let mut fresh = N64::new(cart, expansion);
        let old = &self.n64.sys;
        fresh.sys.save_type = old.save_type;
        fresh.sys.save = old.save.clone();
        fresh.sys.save_probed = old.save_probed;
        fresh.sys.ports = old.ports.clone();
        for p in fresh.sys.ports.iter_mut() {
            let pak = p.pak;
            p.insert(pak);
        }
        Some(fresh)
    }

    /// Power cycle with the same cartridge: the save chip, the paks and the host inputs stay; the
    /// Expansion Pak setting takes effect.
    fn reset(&mut self) {
        let Some(fresh) = self.fresh(self.expansion) else { return };
        self.n64 = fresh;
        self.restart_sound();
        self.apply_host_inputs();
        self.convert_frame();
    }

    fn restart_sound(&mut self) {
        self.audio.clear();
        self.sound.clear();
        self.played.clear();
        self.sound_at = self.n64.sys.cycles;
    }

    fn state_save(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 << 20);
        out.extend_from_slice(&STATE_MAGIC);
        out.extend_from_slice(&STATE_VERSION.to_le_bytes());
        out.extend_from_slice(&self.identity());
        out.extend_from_slice(&self.n64.save_state());
        out
    }

    fn load_state(&mut self, data: &[u8]) -> FbStatus {
        let want = self.identity();
        let Some((rdram, machine)) = parse_state(data, &want) else { return FbStatus::ErrState };
        // v1.5: a state of the other RDRAM size runs at its own size until the next reset. That
        // machine replaces this one only once the state has loaded, so a bad state changes nothing.
        if rdram as usize != self.n64.sys.rdram.mem.len() {
            let Some(mut other) = self.fresh(rdram > 4 << 20) else { return FbStatus::ErrState };
            if other.sys.rdram.mem.len() != rdram as usize || other.load_state(machine).is_err() {
                return FbStatus::ErrState;
            }
            // As N64::load_state does: the ports and paks stay exactly as they are (no swap).
            other.sys.ports = std::mem::take(&mut self.n64.sys.ports);
            self.n64 = other;
        } else if self.n64.load_state(machine).is_err() {
            // N64::load_state keeps the save chip, the ports and their paks as they are.
            return FbStatus::ErrState;
        }
        self.restart_sound();
        self.apply_host_inputs();
        self.convert_frame();
        FbStatus::Ok
    }

    fn convert_frame(&mut self) {
        let f = self.n64.frame();
        let (w, h) = (f.width.min(MAX_WIDTH), f.height.min(MAX_HEIGHT));
        for y in 0..h as usize {
            let src = &f.rgba[y * f.width as usize * 4..][..w as usize * 4];
            self.rgba[y * w as usize * 4..][..w as usize * 4].copy_from_slice(src);
        }
        self.frame = (w, h);
    }

    fn run_frame(&mut self) {
        self.n64.run_frame();
        self.ran = true;
        if self.n64.take_save_dirty() {
            self.sram_dirty.set(true);
        }
        for (cell, port) in self.card_dirty.iter().zip(self.n64.sys.ports.iter_mut()) {
            if std::mem::take(&mut port.cpak_dirty) {
                cell.set(true);
            }
        }
        self.played.clear();
        self.n64.drain_audio(&mut self.played);
        let now = self.n64.sys.cycles;
        let secs = now.saturating_sub(self.sound_at) as f64 / CPU_HZ as f64;
        self.sound_at = now;
        let rate = self.n64.audio_rate();
        self.sound.run(&self.played, rate, secs, &mut self.audio);
        let excess = self.audio.len().saturating_sub(AUDIO_CAP);
        self.audio.drain(..excess);
        self.convert_frame();
    }

    fn info(&self) -> FbInfo {
        let (fps_num, fps_den) = match self.tv {
            0 => FPS_PAL,
            2 => FPS_MPAL,
            _ => FPS_NTSC,
        };
        let height = if self.pal() { BASE_HEIGHT_PAL } else { BASE_HEIGHT_NTSC };
        FbInfo { width: BASE_WIDTH, height, fps_num, fps_den, sample_rate: SAMPLE_RATE, ports: PORTS as u32 }
    }

    fn display(&self) -> FbDisplay {
        FbDisplay {
            base_width: BASE_WIDTH,
            base_height: if self.pal() { BASE_HEIGHT_PAL } else { BASE_HEIGHT_NTSC },
            max_width: MAX_WIDTH,
            max_height: MAX_HEIGHT,
            tv_par_num: 1,
            tv_par_den: 1,
            flags: FbDisplayFlags::DisplayVariableSize as u32 | FB_DISPLAY_ASPECT_4_3,
        }
    }

    /// Controller `slot`'s Controller Pak, plugged in or not (v1.5 (b)).
    fn cpak(&self, slot: u32) -> Option<&[u8]> {
        let p = self.n64.sys.ports.get(slot as usize)?;
        (p.cpak.len() == CPAK_SIZE).then_some(&p.cpak[..])
    }

    /// `sram_write`: restores the save chip (docs/ffi-v1.5.md: Pear's rules (a) and (b)).
    fn sram_write(&mut self, data: &[u8]) -> FbStatus {
        let sys = &mut self.n64.sys;
        if sys.save_type == SaveType::Unknown {
            let t = match data.len() {
                512 => SaveType::Eeprom4k,
                2048 => SaveType::Eeprom16k,
                0x8000 => SaveType::Sram32k,
                0x2_0000 => SaveType::Flash1m,
                _ => return FbStatus::ErrArg,
            };
            self.n64.set_save_type(t);
        } else if data.len() != self.n64.save_ram().len() || self.n64.save_ram().is_empty() {
            return FbStatus::ErrSave;
        }
        self.n64.set_save_ram(data);
        self.n64.take_save_dirty();
        self.sram_dirty.set(false);
        FbStatus::Ok
    }
}

/// Splits a state into its RDRAM size and machine bytes, if its magic, version and cartridge
/// match and the RDRAM size is 4 or 8 MiB.
fn parse_state<'a>(data: &'a [u8], want: &[u8; 16]) -> Option<(u32, &'a [u8])> {
    let (head, machine) = (data.len() >= 24).then(|| data.split_at(24))?;
    let rdram = u32::from_le_bytes(head[20..24].try_into().ok()?);
    let ok = head[..4] == STATE_MAGIC
        && u32::from_le_bytes(head[4..8].try_into().ok()?) == STATE_VERSION
        && head[8..20] == want[..12]
        && (rdram == 4 << 20 || rdram == 8 << 20);
    ok.then_some((rdram, machine))
}

/// The machine behind a core, for this crate's tests (not part of the C ABI).
#[doc(hidden)]
pub fn machine(core: &FbCore) -> &N64 {
    &core.n64
}

/// The machine behind a core, mutable, for this crate's tests (not part of the C ABI).
#[doc(hidden)]
pub fn machine_mut(core: &mut FbCore) -> &mut N64 {
    &mut core.n64
}

/// The FNV-1a 64 of a frame's bytes (the goldens).
#[doc(hidden)]
pub fn frame_fnv(bytes: &[u8]) -> u64 {
    fnv1a(bytes)
}

/// Run `f` on a live core: `dead` for NULL or a poisoned core, and on a panic (which poisons it).
unsafe fn with_ref<T>(core: *const FbCore, dead: T, f: impl FnOnce(&FbCore) -> T) -> T {
    let Some(c) = (unsafe { core.as_ref() }) else { return dead };
    if c.poisoned.get() {
        return dead;
    }
    match catch_unwind(AssertUnwindSafe(|| f(c))) {
        Ok(v) => v,
        Err(_) => {
            c.poisoned.set(true);
            dead
        }
    }
}

unsafe fn with_mut<T>(core: *mut FbCore, dead: T, f: impl FnOnce(&mut FbCore) -> T) -> T {
    let Some(c) = (unsafe { core.as_mut() }) else { return dead };
    if c.poisoned.get() {
        return dead;
    }
    match catch_unwind(AssertUnwindSafe(|| f(&mut *c))) {
        Ok(v) => v,
        Err(_) => {
            c.poisoned.set(true);
            dead
        }
    }
}

/// The status for a call on `core` that cannot run: NULL is a bad argument, poisoned a panic.
unsafe fn dead_status(core: *const FbCore) -> FbStatus {
    if core.is_null() { FbStatus::ErrArg } else { FbStatus::ErrPanic }
}

/// The status for a bad argument: `FB_ERR_ARG`, or `FB_ERR_PANIC` if the core is poisoned.
unsafe fn bad_arg(core: *const FbCore) -> FbStatus {
    match unsafe { core.as_ref() } {
        Some(c) if c.poisoned.get() => FbStatus::ErrPanic,
        _ => FbStatus::ErrArg,
    }
}

unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if ptr.is_null() || len == 0 { None } else { Some(unsafe { std::slice::from_raw_parts(ptr, len) }) }
}

fn give(core: Option<FbCore>, status: FbStatus, out: *mut FbStatus) -> *mut FbCore {
    let (ptr, status) = match core {
        Some(c) => (Box::into_raw(Box::new(c)), FbStatus::Ok),
        None => (std::ptr::null_mut(), status),
    };
    if let Some(out) = unsafe { out.as_mut() } {
        *out = status;
    }
    ptr
}

#[unsafe(no_mangle)]
pub extern "C" fn fb_starfruit_abi_version() -> u32 {
    ABI_VERSION
}

/// v1.1+: 5 (v1.5).
#[unsafe(no_mangle)]
pub extern "C" fn fb_starfruit_abi_minor() -> u32 {
    ABI_MINOR
}

/// The core's version as a NUL-terminated string.
#[unsafe(no_mangle)]
pub extern "C" fn fb_starfruit_version() -> *const std::ffi::c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

/// Create a core from a cartridge image in memory (.z64, .v64 or .n64; the byte order from the
/// first word), booted by the HLE boot (no PIF ROM), with the Expansion Pak. `bios` is ignored.
/// Anything that is not a cartridge image is `FB_ERR_ROM`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_create(
    rom: *const u8,
    rom_len: usize,
    _bios: *const u8,
    _bios_len: usize,
    out: *mut FbStatus,
) -> *mut FbCore {
    let Some(rom) = (unsafe { bytes(rom, rom_len) }) else { return give(None, FbStatus::ErrArg, out) };
    let core = catch_unwind(|| FbCore::new(rom.to_vec()));
    give(core.ok().flatten(), FbStatus::ErrRom, out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_destroy(core: *mut FbCore) {
    if !core.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(core) })));
    }
}

/// 320 x 240 (PAL 288), NTSC 2863636/47775 fps (PAL 1418758/28375, MPAL 48628316/812175), 48 kHz,
/// four ports.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_info(core: *const FbCore) -> FbInfo {
    unsafe { with_ref(core, FbInfo::default(), FbCore::info) }
}

/// v1.1. Constant: base 320 x 240 (PAL 288), max 640 x 576, pixel aspect 1/1, variable size and
/// always 4:3 (`FB_DISPLAY_ASPECT_4_3`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_display(core: *const FbCore) -> FbDisplay {
    unsafe { with_ref(core, FbDisplay::default(), FbCore::display) }
}

/// v1.1. The frame `fb_starfruit_framebuffer` holds now; a NULL or poisoned core writes 0 x 0.
/// NULL pointers are skipped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_frame_size(core: *const FbCore, width: *mut u32, height: *mut u32) {
    let (w, h) = unsafe { with_ref(core, (0, 0), |c| c.frame) };
    if let Some(p) = unsafe { width.as_mut() } {
        *p = w;
    }
    if let Some(p) = unsafe { height.as_mut() } {
        *p = h;
    }
}

/// Power cycle with the same cartridge. The save chip, the paks and the host inputs stay.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_reset(core: *mut FbCore) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    unsafe {
        with_mut(core, dead, |c| {
            c.reset();
            FbStatus::Ok
        })
    }
}

/// Runs to the next VI field.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_run_frame(core: *mut FbCore) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    unsafe {
        with_mut(core, dead, |c| {
            c.run_frame();
            FbStatus::Ok
        })
    }
}

/// The frame, RGBA8888, `frame_size` pixels, row stride width * 4. The pointer is the same for
/// the core's lifetime (a 640 x 576 buffer).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_framebuffer(core: *const FbCore) -> *const u8 {
    unsafe { with_ref(core, std::ptr::null(), |c| c.rgba.as_ptr()) }
}

/// Stereo frames at 48 kHz, interleaved L, R.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_audio_read(core: *mut FbCore, out: *mut i16, max_frames: usize) -> usize {
    if out.is_null() || max_frames == 0 {
        return 0;
    }
    unsafe {
        with_mut(core, 0, |c| {
            let n = max_frames.min(c.audio.len());
            let dst = std::slice::from_raw_parts_mut(out.cast::<[i16; 2]>(), n);
            for (d, s) in dst.iter_mut().zip(c.audio.drain(..n)) {
                *d = s;
            }
            n
        })
    }
}

/// Ports 0-3, by position: B (south) = A, Y (west) = B, L2 (bit 12) = Z, Start, the D-pad, L, R;
/// v1.5: bits 17-20 C-Up, C-Down, C-Left, C-Right (OR'd with RX/RY). Other bits are ignored. A host input: kept across reset and state load.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_set_input(core: *mut FbCore, port: u32, mask: u32) {
    if port as usize >= PORTS {
        return;
    }
    unsafe {
        with_mut(core, (), |c| {
            c.masks[port as usize] = mask;
            c.apply_host_inputs();
        })
    }
}

/// v1.3. Plugs a controller into `port` (any kind but `FB_PAD_NONE`) or pulls it out. Defaults:
/// port 0 in, 1-3 out. A host input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_set_pad(core: *mut FbCore, port: u32, kind: u32) {
    let kind = match kind {
        0 => FbPadKind::PadNone,
        1 => FbPadKind::PadDigital,
        2 => FbPadKind::PadDualshock,
        _ => return,
    };
    if port as usize >= PORTS {
        return;
    }
    unsafe {
        with_mut(core, (), |c| {
            c.kinds[port as usize] = kind;
            c.apply_host_inputs();
        })
    }
}

/// v1.3. `count` axes for a port: left X, left Y (the stick), right X, right Y (the C buttons past
/// half deflection); -32768..32767, 0 = centre, Y positive down. Values past `count` are left as
/// they were. A host input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_set_axes(core: *mut FbCore, port: u32, axes: *const i16, count: u32) {
    if port as usize >= PORTS || axes.is_null() || count == 0 {
        return;
    }
    let values = unsafe { std::slice::from_raw_parts(axes, count.min(4) as usize) };
    unsafe {
        with_mut(core, (), |c| {
            c.axes[port as usize][..values.len()].copy_from_slice(values);
            c.apply_host_inputs();
        })
    }
}

/// v1.3. True while a controller is plugged into `port`: the N64's stick is always analog.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_pad_analog(core: *const FbCore, port: u32) -> bool {
    if port as usize >= PORTS {
        return false;
    }
    unsafe { with_ref(core, false, |c| c.kinds[port as usize] != FbPadKind::PadNone) }
}

/// v1.3. The Rumble Pak's motor after the last frame: [255 while it runs, else 0; 0]. The N64's
/// motor is on or off. Zero unless `port` holds a Rumble Pak.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_rumble(core: *const FbCore, port: u32, out: *mut u8) {
    if out.is_null() {
        return;
    }
    let v = unsafe { with_ref(core, [0u8; 2], |c| if (port as usize) < PORTS && c.n64.rumble(port as usize) { [255, 0] } else { [0, 0] }) };
    unsafe { std::slice::from_raw_parts_mut(out, 2).copy_from_slice(&v) };
}

/// v1.3. 32768 for controller `slot` (0-3): v1.5 (b), its Controller Pak plugged in or not. 0 for
/// another slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_card_size(core: *const FbCore, slot: u32) -> usize {
    unsafe { with_ref(core, 0, |c| c.cpak(slot).map_or(0, <[u8]>::len)) }
}

/// v1.3. Copies controller `slot`'s Controller Pak (up to `cap` bytes; plugged in or not) and
/// clears its dirty flag.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_card_read(core: *const FbCore, slot: u32, out: *mut u8, cap: usize) -> usize {
    if out.is_null() || cap == 0 {
        return 0;
    }
    unsafe {
        with_ref(core, 0, |c| {
            let Some(pak) = c.cpak(slot) else { return 0 };
            let n = cap.min(pak.len());
            std::slice::from_raw_parts_mut(out, n).copy_from_slice(&pak[..n]);
            c.card_dirty[slot as usize].set(false);
            n
        })
    }
}

/// v1.3. Replaces controller `slot`'s Controller Pak contents with exactly 32768 bytes
/// (`FB_ERR_SAVE` otherwise), plugged in or not (v1.5 (b)). When it is plugged in after the first
/// frame, the game sees it as a newly inserted pak.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_card_write(core: *mut FbCore, slot: u32, data: *const u8, len: usize) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    if data.is_null() || slot as usize >= PORTS {
        return unsafe { bad_arg(core) };
    }
    let data = unsafe { std::slice::from_raw_parts(data, len) };
    unsafe {
        with_mut(core, dead, |c| {
            if len != CPAK_SIZE || c.cpak(slot).is_none() {
                return FbStatus::ErrSave;
            }
            let ran = c.ran;
            let port = &mut c.n64.sys.ports[slot as usize];
            port.cpak.copy_from_slice(data);
            port.cpak_dirty = false;
            if ran && port.pak == Pak::Controller {
                port.insert(Pak::Controller);
            }
            c.card_dirty[slot as usize].set(false);
            FbStatus::Ok
        })
    }
}

/// v1.3. True if the game wrote the Controller Pak in `slot` since the app last read it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_card_dirty(core: *const FbCore, slot: u32) -> bool {
    if slot as usize >= PORTS {
        return false;
    }
    unsafe { with_ref(core, false, |c| c.card_dirty[slot as usize].get()) }
}

/// v1.3. Puts a Controller Pak into controller `slot` (the game sees a new pak, holding what
/// `card_write` or the game left in it) or takes it out: v1.5 (a), `false` over a Rumble Pak does
/// nothing. A host input: kept across reset and state load.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_card_insert(core: *mut FbCore, slot: u32, inserted: bool) {
    if slot as usize >= PORTS {
        return;
    }
    unsafe {
        with_mut(core, (), |c| {
            let port = &mut c.n64.sys.ports[slot as usize];
            match (inserted, port.pak) {
                (true, Pak::Controller) => {}
                (true, _) => port.insert(Pak::Controller),
                (false, Pak::Controller) => port.insert(Pak::None),
                (false, _) => {}
            }
        })
    }
}

/// The cartridge's save chip: 512 or 2048 (EEPROM), 32768 (SRAM), 131072 (FlashRAM); 0 for none,
/// and for a cartridge Starfruit does not know until the game uses its chip.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_sram_size(core: *const FbCore) -> usize {
    unsafe { with_ref(core, 0, |c| c.n64.save_ram().len()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_sram_read(core: *const FbCore, out: *mut u8, cap: usize) -> usize {
    if out.is_null() || cap == 0 {
        return 0;
    }
    unsafe {
        with_ref(core, 0, |c| {
            let save = c.n64.save_ram();
            let n = cap.min(save.len());
            std::slice::from_raw_parts_mut(out, n).copy_from_slice(&save[..n]);
            c.sram_dirty.set(false);
            n
        })
    }
}

/// Restores the save chip, after create and before the first frame. A cartridge in Starfruit's
/// table takes exactly its chip's size (`FB_ERR_SAVE` otherwise); one it does not know takes 512,
/// 2048, 32768 or 131072 bytes and is fixed at that chip (any other size is `FB_ERR_ARG`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_sram_write(core: *mut FbCore, data: *const u8, len: usize) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    let Some(data) = (unsafe { bytes(data, len) }) else {
        return unsafe { bad_arg(core) };
    };
    unsafe { with_mut(core, dead, |c| c.sram_write(data)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_sram_dirty(core: *const FbCore) -> bool {
    unsafe { with_ref(core, false, |c| c.sram_dirty.get()) }
}

/// Starfruit's own versioned state (magic `STFR`, version, the cartridge's identity and RDRAM
/// size, the machine): no save chip and no Controller Paks. Free it with
/// `fb_starfruit_buffer_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_state_save(core: *mut FbCore, out: *mut *mut u8, out_len: *mut usize) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    if out.is_null() || out_len.is_null() {
        return unsafe { bad_arg(core) };
    }
    unsafe {
        with_mut(core, dead, |c| {
            let buf = c.state_save().into_boxed_slice();
            *out_len = buf.len();
            *out = Box::into_raw(buf).cast::<u8>();
            FbStatus::Ok
        })
    }
}

/// See `fb_starfruit_state_save`. A state from another game or another version, or garbage, is
/// `FB_ERR_STATE` and changes nothing; one of the other RDRAM size runs at its own size until the
/// next reset (v1.5). The save chip and the paks stay; the
/// host inputs are re-applied.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_state_load(core: *mut FbCore, data: *const u8, len: usize) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    let Some(data) = (unsafe { bytes(data, len) }) else {
        return unsafe { bad_arg(core) };
    };
    unsafe { with_mut(core, dead, |c| c.load_state(data)) }
}

/// v1.5. The pak in controller `port`: 0 none, 1 Controller Pak, 2 Rumble Pak (one at a time). A
/// change reads to the game as a pak swap. A host input; default none. A port above 3 or another
/// kind does nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_set_pak(core: *mut FbCore, port: u32, kind: u32) {
    let pak = match kind {
        0 => Pak::None,
        1 => Pak::Controller,
        2 => Pak::Rumble,
        _ => return,
    };
    if port as usize >= PORTS {
        return;
    }
    unsafe {
        with_mut(core, (), |c| {
            let p = &mut c.n64.sys.ports[port as usize];
            if p.pak != pak {
                p.insert(pak);
            }
        })
    }
}

/// v1.5. The Expansion Pak (8 MiB RDRAM; default on), a power-on setting: before the first
/// `run_frame` it applies at once, after that at the next reset. It survives `reset` and
/// `state_load`; a loaded state runs at its own RDRAM size until the next reset.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_set_expansion(core: *mut FbCore, on: bool) -> FbStatus {
    let dead = unsafe { dead_status(core) };
    unsafe {
        with_mut(core, dead, |c| {
            c.expansion = on;
            if !c.ran && (c.n64.sys.rdram.mem.len() > 4 << 20) != on {
                c.reset();
            }
            FbStatus::Ok
        })
    }
}

/// v1.5. What the apps key saves and states on: the desktop's save stem (docs/ffi-v1.5.md part 2
/// item 4, `Header::game_id`), ASCII [a-z0-9-], at most 32 bytes. snprintf style: returns the full
/// length whatever `cap`, writes at most `cap - 1` bytes and a NUL when `cap > 0`; 0 for a NULL or
/// poisoned core.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_game_id(core: *const FbCore, out: *mut std::ffi::c_char, cap: usize) -> usize {
    let id = unsafe { with_ref(core, String::new(), |c| c.game_id.clone()) };
    if !out.is_null() && cap > 0 {
        let n = id.len().min(cap - 1);
        let dst = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
        dst[..n].copy_from_slice(&id.as_bytes()[..n]);
        dst[n] = 0;
    }
    id.len()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fb_starfruit_buffer_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_match_core_abi() {
        use std::mem::{align_of, size_of};
        assert_eq!((size_of::<FbInfo>(), align_of::<FbInfo>()), (24, 4));
        assert_eq!((size_of::<FbDisplay>(), align_of::<FbDisplay>()), (28, 4));
        assert_eq!(size_of::<FbStatus>(), 4);
        assert_eq!(size_of::<FbPadKind>(), 4);
        assert_eq!(FbDisplayFlags::DisplayVariableSize as u32, 1);
        assert_eq!(FB_DISPLAY_ASPECT_4_3, 1 << 1);
        assert_eq!((FbPadKind::PadNone as u32, FbPadKind::PadDigital as u32, FbPadKind::PadDualshock as u32), (0, 1, 2));
    }

    #[test]
    fn fps_is_the_reduced_vi_clock_over_a_field() {
        // NTSC/MPAL: 3094 VI clocks a line, 262.5 lines; PAL: 3178, 312.5.
        let check = |(n, d): (u32, u32), hz: u64, line: u64, half_lines: u64| assert_eq!(n as u64 * line * half_lines, d as u64 * hz * 2);
        check(FPS_NTSC, 48_681_812, 3094, 525);
        check(FPS_PAL, 49_656_530, 3178, 625);
        check(FPS_MPAL, 48_628_316, 3094, 525);
    }

    #[test]
    fn masks_map_by_position() {
        assert_eq!(pad_buttons(1 << 1, 0, 0), 1 << 15, "south: A");
        assert_eq!(pad_buttons(1 << 11, 0, 0), 1 << 14, "west: B");
        assert_eq!(pad_buttons(1 << 12, 0, 0), 1 << 13, "L2: Z");
        assert_eq!(pad_buttons(1 << 3 | 1 << 8 | 1 << 9, 0, 0), 1 << 12 | 1 << 4 | 1 << 5);
        assert_eq!(pad_buttons(1 << 4 | 1 << 5 | 1 << 6 | 1 << 7, 0, 0), 0x0F00);
        assert_eq!(pad_buttons(1 << 0 | 1 << 2 | 1 << 10 | 0x1_E000 | 0xFFE0_0000, 0, 0), 0, "A, Select, X, bits 13-16 and 21+ do nothing");
        // v1.5: the C buttons on bits 17-20, OR'd with the right stick
        assert_eq!(pad_buttons(1 << 17, 0, 0), C_UP);
        assert_eq!(pad_buttons(1 << 18, 0, 0), C_DOWN);
        assert_eq!(pad_buttons(1 << 19, 0, 0), C_LEFT);
        assert_eq!(pad_buttons(1 << 20, 0, 0), C_RIGHT);
        assert_eq!(pad_buttons(1 << 17, 20_000, 0), C_UP | C_RIGHT, "either one presses");
        assert_eq!(pad_buttons(1 << 20, 20_000, 0), C_RIGHT);
        // the right stick: C buttons past half
        assert_eq!(pad_buttons(0, 20_000, 0), C_RIGHT);
        assert_eq!(pad_buttons(0, -20_000, 20_000), C_LEFT | C_DOWN);
        assert_eq!(pad_buttons(0, 0, -32_768), C_UP);
        assert_eq!(pad_buttons(0, 16_000, -16_000), 0, "under half: nothing");
    }

    #[test]
    fn the_stick_scales_to_80_counts() {
        assert_eq!(stick(0, 0), (0, 0));
        assert_eq!(stick(32_767, -32_768), (80, 80), "right and up");
        assert_eq!(stick(-32_768, 32_767), (-80, -80));
        assert_eq!(stick(16_384, 0).0, 40);
    }
}
