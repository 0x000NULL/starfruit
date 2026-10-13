//! How `starfruit_core` plugs into the generic frontend traits: [`Console`] (the machine plus
//! the host's controller, the picture and the AI's sound at `config::AUDIO_RATE`, `sound`), the slot and
//! save traits through [`Machine`], and the library's [`N64Platform`].
//!
//! The N64's frame has the VI's size (320x237, 640x480 and so on). The game window stretches it
//! to 4:3, whatever its size (CORE-ABI v1.3's picture rule); everything else (slot pictures,
//! thumbnails, the library) works on a fixed 4:3 copy, 256x192 BGR555, [`Console::picture`]:
//! each of its dots is the average of the frame's dots under it.
//!
//! The cartridge's save (EEPROM; SRAM and FlashRAM with M5) is a raw file per game
//! (`<data dir>/starfruit/saves/<rom stem>.eep`, never beside the cartridge), the `SaveRam` of
//! [`Machine`]. A state keeps the live save (`N64::load_state`): loading a slot never rolls a save
//! back.

use crate::library::{Art, Platform, RomInfo};
use crate::saves::SaveRam;
use crate::slots::{SlotFormat, Snapshot};
use anyhow::{Context, Result};
use starfruit_core::N64;
pub use starfruit_core::savedb::SaveType;
use std::path::{Path, PathBuf};

/// The fixed picture of the frontend (slots, library art, thumbnails): 4:3.
pub const PIC_W: usize = 256;
pub const PIC_H: usize = 192;

/// starfruit-core's save-state format. `N64::save_state` is bincode of the machine with no
/// version field of its own, so the frontend's slot header carries this number: raise it whenever
/// the core's state layout changes, so older slots are listed as an older version, not loaded.
/// 2: the AI became a real double-buffered DMA (M4).
pub const STATE_VERSION: u32 = 2;

/// Starfruit's slot files: `STFR`, [`STATE_VERSION`], a 256x192 BGR555 picture (the frame).
pub const N64_SLOTS: SlotFormat =
    SlotFormat { magic: *b"STFR", core_version: STATE_VERSION, emulator: env!("CARGO_PKG_VERSION"), frame_w: PIC_W, frame_h: PIC_H };

/// Where a session that quits mid-game keeps its place (`<rom>.s9.state`): past the eight
/// slots, so the slot lists never show it.
pub const RESUME_SLOT: u8 = 9;

/// The library's only system tag.
pub const SYSTEM_N64: &str = "n64";

/// The cartridge save of `rom`'s game in `saves_dir`: `<rom stem>.eep`. `Session::new` swaps the
/// extension for the chip's once the cartridge is open (`.sra` SRAM, `.fla` FlashRAM).
pub fn save_path(saves_dir: &Path, rom: &Path) -> PathBuf {
    let stem = rom.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "game".into());
    saves_dir.join(format!("{stem}.eep"))
}

/// 0RGB -> BGR555 (the top 5 of each 8 bits).
pub fn bgr555(p: u32) -> u16 {
    (((p >> 19) & 31) | ((p >> 11) & 31) << 5 | ((p >> 3) & 31) << 10) as u16
}

/// A game in the frontend: the machine, the cartridge image it plays, the host's controller
/// (re-applied after every reset and state load, CORE-ABI's rule (d)) and its last picture.
pub struct Console {
    pub n64: N64,
    /// The cartridge image.
    pub image: PathBuf,
    buttons: u16,
    stick: (i8, i8),
    /// The last frame, 0RGB, `frame_w` x `frame_h`.
    frame: Vec<u32>,
    frame_w: usize,
    frame_h: usize,
    /// The AI's sound read out at `config::AUDIO_RATE`, and what is ready for `drain_audio`.
    sound: crate::sound::Sound,
    audio: Vec<[i16; 2]>,
    played: Vec<[i16; 2]>,
    /// The machine's cycle count when the sound was last read out.
    sound_at: u64,
}

impl Console {
    pub fn new(n64: N64, image: &Path) -> Console {
        let mut c = Console {
            n64,
            image: image.to_path_buf(),
            buttons: 0,
            stick: (0, 0),
            frame: Vec::new(),
            frame_w: 0,
            frame_h: 0,
            sound: crate::sound::Sound::default(),
            audio: Vec::new(),
            played: Vec::new(),
            sound_at: 0,
        };
        c.refresh_frame();
        c
    }

    /// Opens a cartridge image (.z64, .n64, .v64, or one inside a .zip) and boots it.
    pub fn open(image: &Path) -> Result<Console> {
        let cart = starfruit_test::open(image)?;
        Ok(Console::new(N64::new(cart, true), image))
    }

    /// Runs one field and takes its picture.
    pub fn run_frame(&mut self) {
        self.n64.run_frame();
        self.read_sound();
        self.refresh_frame();
    }

    /// A PAL cartridge (50 fields a second).
    pub fn pal(&self) -> bool {
        self.n64.sys.pal()
    }

    /// Hands the host's controller to the machine.
    fn apply_pad(&mut self) {
        self.n64.set_pad(self.buttons, self.stick);
    }

    /// Controller 1: the buttons (`input::N64_BUTTONS`) and the stick (x right, y up).
    pub fn set_input(&mut self, buttons: u16, stick: (i8, i8)) {
        self.buttons = buttons & crate::input::ALL;
        self.stick = stick;
        self.apply_pad();
    }

    /// The buttons held.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn input(&self) -> (u16, (i8, i8)) {
        (self.buttons, self.stick)
    }

    /// Take the VI's picture.
    pub fn refresh_frame(&mut self) {
        let f = self.n64.frame();
        self.frame_w = f.width as usize;
        self.frame_h = f.height as usize;
        self.frame.clear();
        self.frame.extend(f.rgba.as_chunks::<4>().0.iter().map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32));
    }

    /// Audio made since the last call, stereo frames at `config::AUDIO_RATE`, appended to `out`:
    /// exactly as many as the emulated time that passed (`sound`).
    pub fn drain_audio(&mut self, out: &mut Vec<[i16; 2]>) {
        out.append(&mut self.audio);
    }

    /// What the AI played since the last read-out, as `config::AUDIO_RATE` frames for the
    /// emulated time since.
    fn read_sound(&mut self) {
        self.played.clear();
        self.n64.drain_audio(&mut self.played);
        let now = self.n64.sys.cycles;
        let secs = now.saturating_sub(self.sound_at) as f64 / starfruit_core::system::CPU_HZ as f64;
        self.sound_at = now;
        let rate = self.n64.audio_rate();
        self.sound.run(&self.played, rate, secs, crate::config::AUDIO_RATE as f64, &mut self.audio);
    }

    /// Output frames the sound repeated because the AI had nothing queued (before a game starts
    /// its audio, or while it stops the AI), and AI frames dropped because too many were queued.
    pub fn sound_gaps(&self) -> (u64, u64) {
        (self.sound.dry, self.sound.dropped)
    }

    /// The sound starts over with the machine (a reset, a state load).
    fn restart_sound(&mut self) {
        self.sound.clear();
        self.audio.clear();
        self.sound_at = self.n64.sys.cycles;
    }

    /// Power cycle: the same cartridge booted afresh; the save (contents and dirty flag) and the
    /// host's controller stay.
    pub fn reset(&mut self) -> Result<()> {
        let mut n64 = N64::new(starfruit_test::open(&self.image)?, true);
        n64.set_reference(self.n64.reference());
        n64.set_save_ram(self.n64.save_ram());
        n64.sys.save_dirty = self.n64.sys.save_dirty;
        self.n64 = n64;
        self.restart_sound();
        self.apply_pad();
        self.refresh_frame();
        Ok(())
    }

    pub fn frame_count(&self) -> u64 {
        self.n64.frames
    }

    pub fn save_state(&self) -> Vec<u8> {
        self.n64.save_state()
    }

    /// Load a state (the machine is untouched on failure); the live save stays (the core keeps
    /// it), the host's controller is re-applied and the picture is the state's.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), String> {
        self.n64.load_state(data).map_err(|e| e.0)?;
        self.restart_sound();
        self.apply_pad();
        self.refresh_frame();
        Ok(())
    }

    /// The last frame as the console shows it: 0RGB, at its own size.
    pub fn frame(&self) -> (&[u32], usize, usize) {
        (&self.frame, self.frame_w, self.frame_h)
    }

    /// The frontend's picture: the frame filled into 256x192 (each dot the average of the
    /// frame's dots it covers), 0RGB.
    pub fn picture_0rgb(&self) -> Vec<u32> {
        fit_4_3(&self.frame, self.frame_w, self.frame_h)
    }

    /// The frontend's picture as BGR555 (slot files).
    pub fn picture(&self) -> Vec<u16> {
        self.picture_0rgb().into_iter().map(bgr555).collect()
    }

    /// The frontend's picture as packed RGB8 (the launcher's slot `.png`, title captures).
    pub fn picture_rgb(&self) -> Vec<u8> {
        self.picture_0rgb().into_iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, p as u8]).collect()
    }

    /// The header's game code (`NSME`).
    pub fn code(&self) -> String {
        self.n64.sys.cart.header.game_code()
    }

    /// The save file's extension for the chip as it stands (empty while the probe has not found
    /// one).
    pub fn save_ext(&self) -> &'static str {
        self.n64.sys.save_type.extension()
    }

    /// The save changed since the last call.
    pub fn save_dirty(&mut self) -> bool {
        self.n64.take_save_dirty()
    }

    /// The save's contents, when the cartridge has one.
    pub fn save_data(&self) -> Option<Vec<u8>> {
        let s = self.n64.save_ram();
        (!s.is_empty()).then(|| s.to_vec())
    }

    /// The save's file into the cartridge (a file of another size is refused: the chip stays
    /// blank and the file is kept until the game writes the chip).
    pub fn load_save(&mut self, data: &[u8]) {
        if !self.n64.set_save_ram(data) {
            eprintln!("warning: a {}-byte save is not this cartridge's {} bytes; not loaded", data.len(), self.n64.save_ram().len());
        }
    }
}

/// `fw` x `fh` 0RGB -> 256x192 0RGB, each dot the box average of the source dots under it.
pub fn fit_4_3(src: &[u32], fw: usize, fh: usize) -> Vec<u32> {
    let mut out = vec![0u32; PIC_W * PIC_H];
    if fw == 0 || fh == 0 || src.len() < fw * fh {
        return out;
    }
    for y in 0..PIC_H {
        let (y0, y1) = (y * fh / PIC_H, ((y + 1) * fh / PIC_H).max(y * fh / PIC_H + 1));
        for x in 0..PIC_W {
            let (x0, x1) = (x * fw / PIC_W, ((x + 1) * fw / PIC_W).max(x * fw / PIC_W + 1));
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for sy in y0..y1.min(fh) {
                for &p in &src[sy * fw + x0..sy * fw + x1.min(fw)] {
                    r += p >> 16 & 0xFF;
                    g += p >> 8 & 0xFF;
                    b += p & 0xFF;
                    n += 1;
                }
            }
            let n = n.max(1);
            out[y * PIC_W + x] = ((r + n / 2) / n) << 16 | ((g + n / 2) / n) << 8 | ((b + n / 2) / n);
        }
    }
    out
}

/// A running machine as the generic save and slot code sees it (the traits are foreign, so a
/// local wrapper carries the impls).
pub struct Machine<'a> {
    pub c: &'a mut Console,
    /// The picture as BGR555, made when `Snapshot::picture` first asks for it.
    picture: std::cell::OnceCell<Vec<u16>>,
}

impl<'a> Machine<'a> {
    pub fn new(c: &'a mut Console) -> Self {
        Machine { c, picture: std::cell::OnceCell::new() }
    }
}

impl Snapshot for Machine<'_> {
    fn save_state(&self) -> Vec<u8> {
        self.c.save_state()
    }
    fn load_state(&mut self, body: &[u8]) -> Result<(), String> {
        self.c.load_state(body)
    }
    fn frame_count(&self) -> u64 {
        self.c.frame_count()
    }
    fn picture(&self) -> &[u16] {
        self.picture.get_or_init(|| self.c.picture())
    }
    /// The slot's `.png` for the Fruit Basket launcher: the 4:3 picture.
    fn picture_rgb(&self) -> Option<Vec<u8>> {
        Some(self.c.picture_rgb())
    }
}

impl SaveRam for Machine<'_> {
    fn save_dirty(&mut self) -> bool {
        self.c.save_dirty()
    }
    fn save_data(&self) -> Option<Vec<u8>> {
        self.c.save_data()
    }
    fn load_save(&mut self, data: &[u8]) {
        self.c.load_save(data);
    }
}

/// The slots of `rom`.
pub fn scan_slots(rom: &Path) -> crate::slots::SlotSet {
    N64_SLOTS.scan(rom)
}

/// The library's save id for a cartridge's chip.
pub fn save_kind(t: SaveType) -> String {
    match t {
        SaveType::None => "none",
        SaveType::Unknown => "unknown",
        SaveType::Eeprom4k => "eeprom4k",
        SaveType::Eeprom16k => "eeprom16k",
        SaveType::Sram32k => "sram32k",
        SaveType::Flash1m => "flash1m",
    }
    .to_string()
}

/// Longer save name for the library details row.
pub fn save_name(save: &str) -> &'static str {
    match save {
        "eeprom4k" => "4 Kbit EEPROM",
        "eeprom16k" => "16 Kbit EEPROM",
        "sram32k" => "256 Kbit SRAM",
        "flash1m" => "1 Mbit FlashRAM",
        "unknown" => "found when played",
        _ => "no save",
    }
}

/// The system on a case's label.
pub fn system_tag() -> &'static str {
    "N64"
}

/// Fields a title capture runs (20 s of game time: past the logos most cartridges open with,
/// before most attract modes).
pub const CAPTURE_FRAMES: u32 = 1200;

/// The library's view of the N64: `.z64`, `.n64`, `.v64` and `.zip` cartridge images, the
/// header's game code and save chip, slot pictures, and title captures run headless.
pub struct N64Platform;

/// A 256x192 BGR555 picture as art.
pub fn art_from_frame(fb: &[u16]) -> Art {
    Art::new(PIC_W, PIC_H, crate::pixels::bgr555_frame_rgb(&fb[..PIC_W * PIC_H]))
}

impl Platform for N64Platform {
    fn extensions(&self) -> &'static [&'static str] {
        &["z64", "n64", "v64", "zip"]
    }

    fn probe(&self, path: &Path) -> RomInfo {
        self.probe_system(path).0
    }

    /// The cartridge's header, tagged [`SYSTEM_N64`]; an image that does not load has no tag.
    fn probe_system(&self, path: &Path) -> (RomInfo, String) {
        let rom_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        match starfruit_test::open(path) {
            Ok(cart) => {
                let save = save_kind(starfruit_core::savedb::lookup(cart.header.unique));
                let info = RomInfo {
                    rom_len,
                    code: cart.header.game_code(),
                    version: cart.header.version,
                    save,
                    header_title: cart.header.title.clone(),
                    unreadable: None,
                };
                (info, SYSTEM_N64.to_string())
            }
            Err(e) => (RomInfo { rom_len, unreadable: Some(format!("{e:#}")), ..RomInfo::default() }, String::new()),
        }
    }

    fn slot_art(&self, rom: &Path) -> Option<Art> {
        N64_SLOTS.scan(rom).latest().map(|m| art_from_frame(&m.frame_full[..]))
    }

    /// Run `rom` for [`CAPTURE_FRAMES`] and write the picture to `out` (temp file + rename).
    fn capture_title(&self, rom: &Path, out: &Path) -> Result<Art> {
        let mut c = Console::open(rom)?;
        for _ in 0..CAPTURE_FRAMES {
            c.n64.run_frame();
        }
        c.refresh_frame();
        let rgb = c.picture_rgb();
        if let Some(dir) = out.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let tmp = out.with_extension("png.tmp");
        std::fs::write(&tmp, crate::slots::encode_png(PIC_W, PIC_H, &rgb)?).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, out).with_context(|| format!("renaming {}", tmp.display()))?;
        Ok(Art::new(PIC_W, PIC_H, rgb))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::library::capture::read_png;
    use crate::library::scan::scan_collect;
    use crate::saves::SaveManager;
    use crate::slots::slot_path;
    use std::fs;

    /// Starfruit's own "hello world" ROM (tests/roms, MIT): it clears the screen to Paper and
    /// prints in Ink. Its header names no game.
    pub const HELLO: &[u8] = include_bytes!("../../tests/roms/bin/hello.z64");

    pub fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("starfruit-frontend-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// `hello.z64` written as `<dir>/<name>`.
    pub fn hello_in(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, HELLO).unwrap();
        p
    }

    /// `hello.z64` with Super Mario 64's unique code in its header, so the save database gives it
    /// a 4 Kbit EEPROM (the header is outside the IPL3's checksum).
    pub fn hello_eeprom_in(dir: &Path, name: &str) -> PathBuf {
        let mut rom = HELLO.to_vec();
        rom[0x3B..0x3F].copy_from_slice(b"NSME");
        let p = dir.join(name);
        fs::write(&p, rom).unwrap();
        p
    }

    pub fn console() -> Console {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = temp_dir(&format!("console-{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        Console::open(&hello_in(&dir, "hello.z64")).unwrap()
    }

    pub fn eeprom_console() -> Console {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = temp_dir(&format!("eeprom-{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        Console::open(&hello_eeprom_in(&dir, "hello.z64")).unwrap()
    }

    /// What a game's save leaves on the chip: a block written (the joybus path is the core's
    /// own tests'; here the bytes go in directly).
    pub fn write_block(c: &mut Console, block: usize, byte: u8) {
        c.n64.sys.save[block * 8..block * 8 + 8].fill(byte);
        c.n64.sys.save_dirty = true;
    }

    #[test]
    fn hello_shows_paper_after_a_while() {
        let mut c = console();
        for _ in 0..60 {
            c.run_frame();
        }
        let (f, w, h) = c.frame();
        assert!(w >= 256 && h >= 200, "{w}x{h}");
        let paper = f.iter().filter(|&&p| p >> 16 > 0xE0).count();
        assert!(paper > f.len() / 2, "mostly Paper");
        let pic = c.picture_0rgb();
        assert_eq!(pic.len(), PIC_W * PIC_H);
    }

    #[test]
    fn fit_4_3_averages_and_fills() {
        // 512x240: pairs across average, lines double up
        let src: Vec<u32> = (0..512 * 240).map(|i| if i % 2 == 0 { 0xFF0000 } else { 0x000000 }).collect();
        let out = fit_4_3(&src, 512, 240);
        assert_eq!(out.len(), 256 * 192);
        assert_eq!(out[0], 0x800000, "two dots, one red one black");
        let one = fit_4_3(&[0x123456], 1, 1);
        assert!(one.iter().all(|&p| p == 0x123456), "a single dot fills the picture");
        assert!(fit_4_3(&[], 0, 0).iter().all(|&p| p == 0));
    }

    #[test]
    fn probes_good_and_broken_images() {
        let dir = temp_dir("probe");
        hello_in(&dir, "Hello Test (World).z64");
        hello_eeprom_in(&dir, "Mario Test (USA).n64");
        fs::write(dir.join("Tiny.v64"), [0u8; 16]).unwrap();
        fs::write(dir.join("notes.txt"), "not a game").unwrap();
        let got = scan_collect(std::slice::from_ref(&dir), &[], &N64Platform);
        assert_eq!(got.len(), 3, "{got:?}");
        let good = got.iter().find(|e| e.title == "Hello Test").expect("the hello ROM");
        assert_eq!((good.subtitle.as_str(), good.save.as_str()), ("World", "unknown"), "not in the table: the probe finds it");
        let mario = got.iter().find(|e| e.title == "Mario Test").expect("the EEPROM ROM");
        assert_eq!((mario.code.as_str(), mario.save.as_str()), ("NSME", "eeprom4k"));
        assert!(got.iter().find(|e| e.path.ends_with("Tiny.v64")).unwrap().unreadable.is_some());
        assert_eq!(N64Platform.probe_system(&dir.join("Tiny.v64")).1, "", "an unreadable image has no tag");
        assert_eq!(N64Platform.probe_system(&dir.join("Mario Test (USA).n64")).1, "n64");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_eeprom_round_trips_through_its_file() {
        let d = temp_dir("eep");
        let eep = d.join("Hello.eep");
        let mut c = eeprom_console();
        let mut mgr = SaveManager::new(eep.clone());
        assert!(!mgr.load(&mut Machine::new(&mut c)).unwrap(), "no save file yet");
        assert_eq!(c.save_data().map(|d| d.len()), Some(512), "4 Kbit");
        write_block(&mut c, 5, 0x42);
        mgr.poll(&mut Machine::new(&mut c));
        assert!(mgr.is_pending());
        assert!(!c.n64.sys.save_dirty, "the flag is the manager's now");
        assert!(mgr.flush(&mut Machine::new(&mut c)).unwrap());
        let on_disk = fs::read(&eep).unwrap();
        assert_eq!((on_disk.len(), on_disk[5 * 8]), (512, 0x42));
        let mut fresh = eeprom_console();
        assert!(SaveManager::new(eep.clone()).load(&mut Machine::new(&mut fresh)).unwrap());
        assert!(!fresh.save_dirty(), "loading does not dirty the save");
        assert_eq!(fresh.save_data().unwrap()[5 * 8], 0x42);
        // a cartridge without a chip has nothing to keep
        assert_eq!(console().save_data(), None);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn slots_round_trip_a_real_machine_and_keep_the_save() {
        use crate::slots::SlotError;
        let rom = temp_dir("slots-rt").join("game.z64");
        let mut c = eeprom_console();
        for _ in 0..3 {
            c.run_frame();
        }
        let frame = c.frame_count();
        let meta = N64_SLOTS.save(&Machine::new(&mut c), &rom, 2, 458).unwrap();
        assert_eq!((meta.slot, meta.frame, meta.play_secs), (2, frame, 458));
        assert!(meta.broken.is_none());
        assert_eq!(meta.frame_full, c.picture(), "the thumbnail is the frame, 4:3, in BGR555");
        let pic = read_png(&rom.with_file_name("game.s2.png")).expect("slot picture");
        assert_eq!((pic.w, pic.h), (PIC_W, PIC_H));
        assert_eq!(pic.rgb, c.picture_rgb());
        assert_eq!(&fs::read(slot_path(&rom, 2)).unwrap()[..4], b"STFR", "the slot magic");
        // a save made after the state survives loading it
        write_block(&mut c, 9, 7);
        for _ in 0..5 {
            c.run_frame();
        }
        let m2 = N64_SLOTS.load(&mut Machine::new(&mut c), &rom, 2).unwrap();
        assert_eq!((c.frame_count(), m2.frame), (frame, frame));
        assert_eq!(c.n64.save_ram()[9 * 8], 7, "the live save stays");
        // a future state version is listed, not loaded
        let mut bytes = N64_SLOTS.encode(10, 0, 1, &vec![0u16; PIC_W * PIC_H], &c.save_state());
        bytes[32..36].copy_from_slice(&(STATE_VERSION + 1).to_le_bytes());
        fs::write(slot_path(&rom, 3), &bytes).unwrap();
        assert!(N64_SLOTS.read_meta(&rom, 3).unwrap().broken.unwrap().contains("state format"));
        fs::write(slot_path(&rom, 4), b"nonsense").unwrap();
        assert!(matches!(N64_SLOTS.load(&mut Machine::new(&mut c), &rom, 4), Err(SlotError::Corrupt(_))));
    }

    #[test]
    fn the_controller_and_the_save_survive_reset_and_load() {
        let mut c = eeprom_console();
        c.set_input(crate::input::A, (10, -20));
        c.run_frame();
        let s = c.save_state();
        c.n64.set_pad(0, (0, 0));
        c.load_state(&s).unwrap();
        assert_eq!(
            (c.n64.sys.ports[0].buttons, c.n64.sys.ports[0].stick),
            (crate::input::A, (10, -20)),
            "the controller as the host holds it"
        );
        write_block(&mut c, 1, 9);
        c.reset().unwrap();
        assert_eq!(c.frame_count(), 0, "a fresh boot");
        assert_eq!(c.n64.sys.ports[0].buttons, crate::input::A);
        assert_eq!(c.n64.save_ram()[8], 9, "the save stays across a power cycle");
        assert!(c.n64.sys.save_dirty, "and is still owed to its file");
    }

    #[test]
    fn audio_has_the_emulated_length() {
        // hello.z64 never starts the AI: silence, as long as the emulated time
        let mut c = console();
        let mut out = Vec::new();
        for _ in 0..60 {
            c.run_frame();
            c.drain_audio(&mut out);
        }
        let want = c.n64.sys.cycles as f64 * crate::config::AUDIO_RATE as f64 / starfruit_core::system::CPU_HZ as f64;
        assert!((out.len() as f64 - want).abs() <= 1.0, "{} vs {want}", out.len());
        assert!(out.iter().all(|s| *s == [0, 0]));
    }

    /// Starfruit's audiotest.z64 (tests/roms) plays a sawtooth through the AI: the frontend's
    /// sound is that stream at 44.1 kHz, as long as the emulated time over a long run, with the
    /// FIFO never more than about a buffer behind (no drift). 1800 fields in release, 600 under
    /// debug assertions (`long_run`).
    #[test]
    fn the_ai_stream_keeps_the_emulated_time() {
        let dir = temp_dir("audiotest");
        let rom = dir.join("audiotest.z64");
        fs::write(&rom, include_bytes!("../../tests/roms/bin/audiotest.z64")).unwrap();
        let mut c = Console::open(&rom).unwrap();
        let mut out = Vec::new();
        for field in 1..=starfruit_test::long_run(1800) {
            c.run_frame();
            c.drain_audio(&mut out);
            assert!(c.sound.behind() <= 2 * 1272 + 2, "field {field}: {} AI frames behind", c.sound.behind());
        }
        let want = c.n64.sys.cycles as f64 * crate::config::AUDIO_RATE as f64 / starfruit_core::system::CPU_HZ as f64;
        assert!((out.len() as f64 - want).abs() <= 1.0, "{} vs {want}", out.len());
        assert_eq!(c.sound.dropped, 0);
        // the sawtooth rises 1021 a frame at 32006 Hz: at 44.1 kHz about 741 a frame, wrapping
        let steps: Vec<i32> = out[out.len() - 1000..].windows(2).map(|w| (w[1][0] as i32 - w[0][0] as i32).rem_euclid(65536)).collect();
        let rising = steps.iter().filter(|&&d| (700..=780).contains(&d)).count();
        assert!(rising > 950, "{rising} of 999 steps are the sawtooth's");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn colours_and_names() {
        assert_eq!(bgr555(0xFF0000), 0x001F);
        assert_eq!(bgr555(0x0000FF), 0x7C00);
        assert_eq!((save_name("eeprom4k"), save_name("none")), ("4 Kbit EEPROM", "no save"));
        assert_eq!((save_kind(SaveType::Sram32k), save_name("flash1m")), ("sram32k".to_string(), "1 Mbit FlashRAM"));
        assert_eq!(
            save_path(Path::new("D:/saves"), Path::new("E:/n64/Super Mario 64 (USA).z64")),
            PathBuf::from("D:/saves/Super Mario 64 (USA).eep")
        );
    }

    #[test]
    fn slot_format_is_stfr_and_resume_is_slot_9() {
        assert_eq!(&N64_SLOTS.magic, b"STFR");
        assert_eq!((N64_SLOTS.frame_w, N64_SLOTS.frame_h), (256, 192));
        assert!(RESUME_SLOT as usize > crate::slots::SLOTS, "outside the eight slots");
        let p = slot_path(Path::new("C:/Games/Super Mario 64 (USA).z64"), RESUME_SLOT);
        assert_eq!(p, PathBuf::from("C:/Games/Super Mario 64 (USA).s9.state"));
    }

    #[test]
    fn title_capture_and_cover_are_named_by_the_stem() {
        let dir = temp_dir("capture");
        let rom = hello_in(&dir, "Hello Test (World).z64");
        let captures = dir.join("cache").join("captures");
        let capture = captures.join("title.png");
        let art = N64Platform.capture_title(&rom, &capture).expect("title capture");
        assert_eq!((art.w, art.h), (PIC_W, PIC_H));
        crate::library::capture::write_cover(&captures, &rom, &capture);
        assert!(crate::library::capture::cover_path(&captures, &rom).is_file(), "the cover");
        let _ = fs::remove_dir_all(&dir);
    }
}
