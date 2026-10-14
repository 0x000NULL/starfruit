//! Application state machine: which screen is up, the running game session, and the per-frame
//! update/render split that `main.rs` drives.
//!
//! Screens: Library (01), the game window with its pause panel (`screens::game`), Save states
//! (03), Settings (04). Only the game window, playing, advances the emulator.
//!
//! Each pass of the main loop is one refresh: the session presents one field (`Session::step`:
//! the oldest one the frame queue finished, `runner`), then `pace` sleeps to the next refresh.
//!
//! Files: save states and the resume point beside the cartridge (`<stem>.sN.state`, the launcher
//! contract's names); the cartridge save in `<data dir>/starfruit/saves/<game_id>.eep`
//! (`glue::save_path`; CORE-ABI v1.5's `game_id`, so the apps' saves are the same files; saves
//! named for the cartridge file before v1.5 are moved on opening, `glue::migrate_saves`) and the
//! Controller Paks beside it (`<game_id>.mpk`, `<game_id>.p2.mpk` .. `.p4.mpk`,
//! `glue::cpak_path`), both written on the same clock; screenshots in
//! `<pictures>/Starfruit`; the library index, captures and covers in `<cache>/starfruit`.

use crate::audio::AudioOut;
use crate::config::{self, AUDIO_PACE_MAX_ADJUST, Cli, FAST_FORWARD_PRESENT, TITLE_REFRESH};
use crate::debug_ui::{self, Hotkey, HotkeyMap, TitleInfo};
use crate::glue::{Console, CpakRam, Hardware, Machine, N64_SLOTS};
use crate::input::{Controllers, PORTS};
use crate::library::Library;
use crate::pacing::{FpsCounter, Pacer, paced_period};
use crate::runner::{DEPTH, Field, Runner};
use crate::saves::{SaveManager, SaveRam};
use crate::screens::game::{GameScreen, Mode, Outcome, View};
use crate::screens::library::{LibraryOutcome, LibraryScreen};
use crate::screens::settings::{SettingsCtx, SettingsOutcome, SettingsScreen};
use crate::screens::states::{StatesCtx, StatesOutcome, StatesScreen};
use crate::settings::{AudioMode, PictureSize, ResumeMode, Settings};
use crate::slots::{self, SlotSet};
use crate::ui::fmt::frames_to_secs;
use crate::ui::input::{KeyMap, PadMap, UiInput};
use crate::ui::{self, Canvas, Fonts};
use crate::window::Video;
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    Library,
    Game,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Library,
    Game,
    SaveStates { back: Back },
    Settings { back: Back },
}

pub const TOAST_TIME: Duration = Duration::from_millis(1500);

/// A slot error or `broken` reason that means "written by another state version": basket-app
/// words it "state format N, this build reads M".
fn old_version(why: &str) -> bool {
    why.contains("state format") || why.contains("save state version")
}

/// A state the core refused because it was made with the other Expansion Pak setting (its RDRAM
/// is the other size: `N64::load_state`).
fn other_expansion_pak(why: &str) -> bool {
    why.contains("Expansion Pak")
}

/// The title a cartridge file gives the game: the library's display name of its file name, else
/// the file stem.
pub fn game_title(rom: &Path) -> String {
    let file = rom.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match crate::library::names::from_file_name(&file) {
        Some(n) => n.title,
        None => rom.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Nintendo 64".into()),
    }
}

/// For a cartridge the save table does not know: the save file it wrote before, beside `save`
/// with the chip's extension (`.eep`, `.sra`, `.fla`), and the chip the file is.
fn find_probed_save(save: &Path) -> Option<(PathBuf, crate::glue::SaveType)> {
    ["eep", "sra", "fla"].into_iter().find_map(|ext| {
        let p = save.with_extension(ext);
        let len = std::fs::metadata(&p).ok()?.len() as usize;
        crate::glue::SaveType::from_file(ext, len).map(|t| (p, t))
    })
}

/// The cartridge save as the frame queue last reported it: the main thread's copy for the save
/// file (`SaveManager`), fed by the fields that wrote the chip (`Field::save`).
#[derive(Debug, Default)]
pub struct SaveMirror {
    data: Option<Vec<u8>>,
    dirty: bool,
}

impl SaveRam for SaveMirror {
    fn save_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
    fn save_data(&self) -> Option<Vec<u8>> {
        self.data.clone()
    }
    fn load_save(&mut self, data: &[u8]) {
        self.data = Some(data.to_vec());
    }
}

/// One controller's Controller Pak file (`glue::cpak_path`), kept as the cartridge save is: the
/// main thread's copy, fed by the fields that wrote the pak (`Field::cpak`).
pub struct PakFile {
    pub saves: SaveManager,
    mirror: SaveMirror,
}

/// A loaded game and everything that runs it.
pub struct Session {
    /// The console and its frame queue.
    pub runner: Runner,
    pub rom: PathBuf,
    pub game: String,
    pub pal: bool,
    /// The cartridge save's file, and the save as the last field left it.
    pub saves: SaveManager,
    mirror: SaveMirror,
    /// The four Controller Paks' files.
    pub paks: [PakFile; PORTS],
    pub slots: SlotSet,
    pub audio: Option<AudioOut>,
    pub pacer: Pacer,
    pub fps: FpsCounter,
    pub paused: bool,
    /// Fast-forward is switched on (Tab); it runs only while not paused.
    pub ff_on: bool,
    pub fast: bool,
    was_fast: bool,
    /// Fields shown in this session (also the autosave clock).
    pub frames: u64,
    /// The field on screen.
    pub field: Field,
    last_present: Instant,
    last_title: Instant,
    pub started: Instant,
    pub toast: Option<(String, Instant)>,
    /// Wall time between the last two fields shown.
    pub paced_ms: f64,
    last_step: Option<Instant>,
    /// Fields between writes of the save file (Settings › Saves).
    pub autosave_frames: u64,
    /// The resume question is up, over this picture (0RGB, the 4:3 picture where the last
    /// session quit).
    pub resume_prompt: Option<Vec<u32>>,
    /// When the save file was last written (the file's time at start).
    pub save_written: Option<SystemTime>,
}

/// Where a session's cartridge save lives.
pub enum SaveAt {
    /// The desktop's saves folder: `<game_id>.eep` (v1.5), after moving the files a pre-v1.5
    /// desktop named for the cartridge file (`glue::migrate_saves`).
    Folder(PathBuf),
    /// This exact file (tests).
    #[cfg_attr(not(test), allow(dead_code))]
    File(PathBuf),
}

impl Session {
    /// Boot `rom` with its cartridge save from `save` (created on the first write), with a frame
    /// queue of `depth` fields (0 or `runner::DEPTH`), on the default hardware (a Rumble Pak,
    /// the Expansion Pak).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(rom: &Path, save: PathBuf, audio_mode: AudioMode, device: Option<&str>, volume: u8, depth: usize) -> Result<Self> {
        Self::with_hardware(rom, SaveAt::File(save), audio_mode, device, volume, depth, Hardware::default())
    }

    /// [`Session::new`] on `hw`, the save at `save`. The Controller Paks' files are beside the
    /// save, with its stem (`glue::cpak_path`), loaded before the game runs.
    pub fn with_hardware(
        rom: &Path,
        save: SaveAt,
        audio_mode: AudioMode,
        device: Option<&str>,
        volume: u8,
        depth: usize,
        hw: Hardware,
    ) -> Result<Self> {
        let mut console = Console::open_with(rom, hw)?;
        let save = match save {
            SaveAt::File(p) => p,
            SaveAt::Folder(dir) => {
                let id = console.n64.sys.cart.game_id();
                if let Some(old) = rom.file_stem() {
                    for line in crate::glue::migrate_saves(&dir, &old.to_string_lossy(), &id) {
                        println!("{line}");
                    }
                }
                crate::glue::save_path(&dir, &id)
            }
        };
        let saves_dir = save.parent().map(Path::to_path_buf).unwrap_or_default();
        let stem = save.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "game".into());
        let game = match game_title(rom) {
            t if t.is_empty() => console.code(),
            t => t,
        };
        println!("cartridge: {game} [{}]", console.code());
        // the file is named for the chip: .eep, .sra or .fla; a cartridge the table does not know
        // takes the chip from the file it saved before, and until then from the probe (`savedb`)
        let save = match console.save_ext() {
            "" => match find_probed_save(&save) {
                Some((path, t)) => {
                    console.n64.set_save_type(t);
                    path
                }
                None => save,
            },
            ext => save.with_extension(ext),
        };
        if let Some(dir) = save.parent()
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            eprintln!("warning: {}: {e}", dir.display());
        }
        let saves = SaveManager::new(save);
        match saves.load(&mut Machine::new(&mut console)) {
            Ok(true) => println!("save {}", saves.path().display()),
            Ok(false) => {}
            Err(e) => eprintln!("warning: {e:#}"),
        }
        let mirror = SaveMirror { data: console.save_data(), dirty: false };
        let paks = std::array::from_fn(|port| {
            let saves = SaveManager::new(crate::glue::cpak_path(&saves_dir, &stem, port));
            match saves.load(&mut CpakRam { c: &mut console, port }) {
                Ok(true) => println!("controller pak {}: {}", port + 1, saves.path().display()),
                Ok(false) => {}
                Err(e) => eprintln!("warning: {e:#}"),
            }
            PakFile { saves, mirror: SaveMirror { data: console.cpak(port), dirty: false } }
        });
        let save_written = std::fs::metadata(saves.path()).and_then(|m| m.modified()).ok();
        let slots = crate::glue::scan_slots(rom);
        let audio = if audio_mode == AudioMode::Off {
            None
        } else {
            match AudioOut::open_on(config::AUDIO_RATE as f64, audio_mode == AudioMode::Muted, device, config::AUDIO_BUFFERING) {
                Ok(a) => {
                    a.set_gain(crate::audio::volume_gain(volume));
                    Some(a)
                }
                Err(e) => {
                    eprintln!("warning: audio unavailable ({e:#}); running without sound");
                    None
                }
            }
        };
        let pal = console.pal();
        let field = shown_field(&console);
        let now = Instant::now();
        Ok(Session {
            runner: Runner::new(console, depth),
            rom: rom.to_path_buf(),
            game,
            pal,
            saves,
            mirror,
            paks,
            slots,
            audio,
            pacer: Pacer::new(),
            fps: FpsCounter::new(),
            paused: false,
            ff_on: false,
            fast: false,
            was_fast: false,
            frames: 0,
            field,
            last_present: now,
            last_title: now,
            started: now,
            toast: None,
            paced_ms: 0.0,
            last_step: None,
            autosave_frames: 60,
            resume_prompt: None,
            save_written,
        })
    }

    /// Show the next field: the oldest one the queue finished (a frame step while paused), with
    /// its sound and save. False when none was ready (the last one stays up).
    pub fn step(&mut self) -> bool {
        let field = if self.paused {
            self.runner.step_field()
        } else {
            // fast forward waits for the next field instead of spinning
            let wait = if self.fast { config::frame_period(self.pal) } else { Duration::ZERO };
            match self.runner.next_field(wait) {
                Some(f) => f,
                None => return false,
            }
        };
        let t0 = Instant::now();
        if let Some(last) = self.last_step {
            self.paced_ms = t0.duration_since(last).as_secs_f64() * 1000.0;
        }
        self.last_step = Some(t0);
        self.present(field);
        true
    }

    fn present(&mut self, mut field: Field) {
        self.frames += 1;
        if let Some(a) = &mut self.audio
            && !self.fast
        {
            a.push(&field.audio);
        }
        self.take_saves(&mut field);
        if self.frames.is_multiple_of(self.autosave_frames.max(1)) {
            self.flush_save();
        }
        self.field = field;
        self.fps.tick();
    }

    /// The cartridge save and the Controller Paks a field carries, into their files' mirrors.
    fn take_saves(&mut self, field: &mut Field) {
        if let Some(save) = field.save.take() {
            // the probe found the chip: the file takes its extension
            let path = self.saves.path();
            if !field.save_ext.is_empty() && path.extension().is_none_or(|e| e != field.save_ext) {
                self.saves = SaveManager::new(path.with_extension(field.save_ext));
            }
            self.mirror.data = Some(save);
            self.mirror.dirty = true;
        }
        self.saves.poll(&mut self.mirror);
        for (pak, data) in self.paks.iter_mut().zip(field.cpak.iter_mut()) {
            if let Some(data) = data.take() {
                pak.mirror.data = Some(data);
                pak.mirror.dirty = true;
            }
            pak.saves.poll(&mut pak.mirror);
        }
    }

    /// Write the cartridge save and the Controller Paks the game changed since their last write.
    pub fn flush_save(&mut self) {
        match self.saves.flush(&mut self.mirror) {
            Ok(true) => {
                self.save_written = Some(SystemTime::now());
                println!("save written: {}", self.saves.path().display());
            }
            Ok(false) => {}
            Err(e) => eprintln!("save failed: {e:#}"),
        }
        self.flush_paks();
    }

    fn flush_paks(&mut self) {
        for pak in &mut self.paks {
            match pak.saves.flush(&mut pak.mirror) {
                Ok(true) => println!("controller pak written: {}", pak.saves.path().display()),
                Ok(false) => {}
                Err(e) => eprintln!("controller pak save failed: {e:#}"),
            }
        }
    }

    /// Write the save file now (F6), and the Controller Paks the game changed. Returns whether
    /// the cartridge has a save.
    pub fn write_save_now(&mut self) -> Result<bool> {
        let r = self.saves.force_write(&mut self.mirror);
        if matches!(r, Ok(true)) {
            self.save_written = Some(SystemTime::now());
        }
        self.flush_paks();
        r
    }

    /// Audio queue reset after a state load or a fast-forward edge.
    pub fn resync(&mut self) {
        if let Some(a) = &mut self.audio {
            a.flush();
        }
        self.pacer.reset();
        self.fps.reset();
    }

    /// Apply the fast-forward switch: it runs while switched on and not paused.
    pub fn update_fast(&mut self) {
        self.fast = self.ff_on && !self.paused;
        if self.fast != self.was_fast {
            self.resync();
            self.was_fast = self.fast;
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        if self.paused != paused {
            self.paused = paused;
            if !paused {
                self.pacer.reset();
                self.fps.reset();
            }
        }
        self.runner.set_running(!paused);
        self.update_fast();
    }

    /// The picture: the VI's TV output (true) or the framebuffer.
    pub fn set_tv(&mut self, on: bool) {
        self.runner.with(|c| c.set_tv(on));
    }

    /// The frame queue on or off.
    pub fn set_queue(&mut self, on: bool) {
        self.runner.set_depth(if on { DEPTH } else { 0 });
        self.runner.set_running(!self.paused);
    }

    /// Controller 1 for the fields that start from now on.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_input(&mut self, buttons: u16, stick: (i8, i8)) {
        self.runner.set_input(buttons, stick);
    }

    /// The four controllers (and which are plugged in) for the fields that start from now on.
    pub fn set_controllers(&mut self, c: Controllers) {
        self.runner.set_controllers(c);
    }

    /// The pak in every connected controller (Settings › Controls), swapped between fields.
    pub fn set_pak(&mut self, pak: starfruit_core::pak::Pak) {
        self.runner.with(|c| c.set_pak(pak));
    }

    /// The Rumble Pak motors as the field on screen left them; all off while paused.
    pub fn rumble(&self) -> [bool; PORTS] {
        if self.paused { [false; PORTS] } else { self.field.rumble }
    }

    /// The machine changed under the queue (a state, a reset): the fields queued from before are
    /// dropped and the picture is the machine's.
    fn machine_changed(&mut self) {
        // what the dropped fields wrote is in the machine still, and owed to the files
        for mut f in self.runner.clear() {
            self.take_saves(&mut f);
        }
        self.field = self.runner.with(|c| shown_field(c));
        self.resync();
    }

    /// Power-cycle (the cartridge save stays).
    pub fn reset(&mut self) {
        self.flush_save();
        if let Err(e) = self.runner.with(|c| c.reset()) {
            eprintln!("reset: {e:#}");
        }
        self.machine_changed();
    }

    pub fn show_toast(&mut self, text: impl Into<String>) {
        let text = text.into();
        println!("{text}");
        self.toast = Some((text, Instant::now()));
    }

    /// The toast still showing at `now`.
    pub fn toast_at(&mut self, now: Instant) -> Option<&str> {
        if let Some((_, t)) = &self.toast
            && now.duration_since(*t) >= TOAST_TIME
        {
            self.toast = None;
        }
        self.toast.as_ref().map(|(s, _)| s.as_str())
    }

    /// Save the machine into `slot` (the machine as the queue has it: up to two fields past the
    /// picture on screen; the slot's thumbnail is its own frame).
    pub fn save_slot(&mut self, slot: u8) -> Result<()> {
        let rom = self.rom.clone();
        let meta = self.runner.with(|c| {
            let play = frames_to_secs(c.frame_count(), config::fps(c.pal()));
            N64_SLOTS.save(&Machine::new(c), &rom, slot, play)
        })?;
        self.slots.set(meta);
        Ok(())
    }

    /// `--slot N`: load `slot` into the freshly booted machine. A failed load leaves the boot
    /// untouched (the core swaps in the decoded state only on success), so play goes on from it.
    pub fn load_start_slot(&mut self, slot: u8) -> bool {
        match self.load_slot(slot) {
            Ok(()) => {
                println!("loaded slot {slot}");
                true
            }
            Err(e) => {
                eprintln!("error: slot {slot}: {e}; starting from a fresh boot");
                // Not blocking: the game boots fresh and says why in the status line.
                let why = match &e {
                    slots::SlotError::Missing => format!("Slot {slot} is empty"),
                    _ if old_version(&e.to_string()) => format!("Slot {slot} is from an older version of Starfruit; started fresh"),
                    _ if other_expansion_pak(&e.to_string()) => {
                        format!("Slot {slot} was saved with the other Expansion Pak setting; started fresh")
                    }
                    _ => format!("Couldn't load slot {slot}; started fresh"),
                };
                self.show_toast(why);
                false
            }
        }
    }

    pub fn load_slot(&mut self, slot: u8) -> Result<(), slots::SlotError> {
        let rom = self.rom.clone();
        let meta = self.runner.with(|c| N64_SLOTS.load(&mut Machine::new(c), &rom, slot))?;
        self.slots.set(meta);
        self.machine_changed();
        Ok(())
    }

    /// Keep the place on quitting (`RESUME_SLOT`, never one of the eight).
    pub fn save_resume(&mut self) -> Result<()> {
        let rom = self.rom.clone();
        self.runner.with(|c| {
            let play = frames_to_secs(c.frame_count(), config::fps(c.pal()));
            N64_SLOTS.save(&Machine::new(c), &rom, crate::glue::RESUME_SLOT, play)
        })?;
        Ok(())
    }

    /// The picture of a loadable resume state, if there is one (0RGB).
    pub fn resume_picture(&self) -> Option<Vec<u32>> {
        match N64_SLOTS.read_meta(&self.rom, crate::glue::RESUME_SLOT) {
            Ok(m) if m.broken.is_none() => Some(crate::pixels::bgr555_frame_0rgb(&m.frame_full)),
            Ok(m) => {
                let why = m.broken.unwrap_or_default();
                eprintln!("resume: {why}");
                None
            }
            Err(_) => None,
        }
    }

    /// Go back to where the last session quit.
    pub fn load_resume(&mut self) -> Result<(), slots::SlotError> {
        let rom = self.rom.clone();
        self.runner.with(|c| N64_SLOTS.load(&mut Machine::new(c), &rom, crate::glue::RESUME_SLOT))?;
        self.machine_changed();
        Ok(())
    }

    /// At the start of a game: resume straight away, or ask, when there is a place to resume.
    pub fn offer_resume(&mut self, mode: ResumeMode) {
        if mode == ResumeMode::Off {
            return;
        }
        let Some(picture) = self.resume_picture() else {
            // A resume point this build cannot load (an older state format, or damaged): the
            // game starts fresh and says so, without asking or stopping.
            if let Ok(m) = N64_SLOTS.read_meta(&self.rom, crate::glue::RESUME_SLOT)
                && let Some(why) = m.broken
            {
                self.show_toast(if old_version(&why) {
                    "Couldn't resume: the save state is from an older version of Starfruit"
                } else {
                    "Couldn't resume: the save state is damaged"
                });
            }
            return;
        };
        if mode == ResumeMode::Always {
            self.answer_resume(true);
        } else {
            self.set_paused(true);
            self.resume_prompt = Some(picture);
        }
    }

    /// The answer: resume (true) or start over; play starts either way.
    pub fn answer_resume(&mut self, resume: bool) {
        self.resume_prompt = None;
        if resume {
            match self.load_resume() {
                Ok(()) => self.show_toast("Resumed where you left off"),
                Err(e) => {
                    eprintln!("resume: {e}");
                    self.show_toast(if other_expansion_pak(&e.to_string()) {
                        "Couldn't resume: the save state was made with the other Expansion Pak setting"
                    } else {
                        "Couldn't resume"
                    });
                }
            }
        }
        self.set_paused(false);
    }

    pub fn title(&self) -> String {
        debug_ui::format_title(&TitleInfo { game: &self.game, fps: self.fps.fps, paused: self.paused, fast_forward: self.fast })
    }
}

/// The console's current picture as a field (a new session, a state just loaded).
fn shown_field(c: &Console) -> Field {
    let (f, w, h) = c.frame();
    Field {
        frame: f.to_vec(),
        w,
        h,
        audio: Vec::new(),
        frames: c.frame_count(),
        save: None,
        save_ext: c.save_ext(),
        cpak: Default::default(),
        rumble: c.rumble(),
    }
}

/// Run-time options: the command line plus what the settings file resolved to.
#[derive(Clone, Debug)]
pub struct RunOptions {
    pub fullspeed: bool,
    pub exit_after: Option<u64>,
    /// Fixed picture scale (`--scale N` or Settings › Picture size); None = largest that fits.
    pub scale: Option<u32>,
    /// `--scale N` was given: the window opens at exactly the picture's size (plus the chrome).
    pub exact_window: bool,
    /// `--fullscreen`: borderless at the display size for this run (the window size isn't saved).
    pub fullscreen: bool,
    /// `--exit-on-quit`: Quit to library ends the program instead of opening the library.
    pub exit_on_quit: bool,
}

pub struct App {
    pub screen: Screen,
    pub session: Option<Session>,
    pub keymap: KeyMap,
    pub padmap: PadMap,
    pub hotkeys: HotkeyMap,
    pub opts: RunOptions,
    pub canvas: Canvas,
    pub quit: bool,
    /// Per port, the gamepads' sticks after this pass's poll (`Gamepads::axes`) and their button
    /// mask (`PadPoll::mask`), and the ports that have a pad (`input::PadWatch`), for the
    /// controllers.
    pub pad_axes: [[i16; 4]; PORTS],
    pub pad_masks: [u16; PORTS],
    pub pad_connected: u8,
    /// Current slot (1..=8): what in-game F5/F7 act on; the last slot used in any menu.
    pub slot_cursor: u8,
    pub library: Library,
    library_screen: LibraryScreen,
    pub game_screen: GameScreen,
    /// The window title names the game; in the library it is set once.
    title_is_library: bool,
    pub settings: Settings,
    settings_path: Option<PathBuf>,
    settings_screen: SettingsScreen,
    audio_devices: Vec<String>,
    /// Settings changed: re-apply to the video/audio/session on the next loop iteration.
    pub settings_dirty: bool,
    /// Fast-forward speed limit as a multiple of real time (None = as fast as the host allows).
    pub ff_limit: Option<u32>,
    /// The save-states screen while it is open, and (without a session) the game it shows.
    states: Option<StatesScreen>,
    states_rom: Option<(PathBuf, String, SlotSet)>,
    /// Frame step requested while paused (N).
    step: bool,
    pad_pause: crate::input::PadPause,
    /// Full screen on/off was asked for (F11, the head's button); `main` reopens the window.
    pub fullscreen_request: bool,
    /// The picture the window shows (the field, or the resume point's picture).
    pic: Vec<u32>,
    /// Where cartridge save files go (`<data dir>/starfruit/saves`).
    saves_dir: PathBuf,
}

/// The folder name under the user's config, data and cache dirs.
pub const APP_DIR: &str = "starfruit";

impl App {
    pub fn new(cli: &Cli) -> Result<Self> {
        let settings_path = Settings::default_path();
        let settings = settings_path.as_deref().map(Settings::load).unwrap_or_default();
        Self::with_settings(cli, settings, settings_path)
    }

    /// An app over `settings` (`settings_path` None: nothing is written, for tests).
    pub fn with_settings(cli: &Cli, mut settings: Settings, settings_path: Option<PathBuf>) -> Result<Self> {
        settings.apply_cli(cli);
        let scale = match (cli.scale, settings.picture) {
            (Some(n), _) => Some(n),
            (None, PictureSize::Fixed(n)) => Some(n),
            (None, PictureSize::Largest) => None,
        };
        let opts = RunOptions {
            fullspeed: cli.fullspeed,
            exit_after: cli.exit_after,
            scale,
            exact_window: cli.scale.is_some(),
            fullscreen: cli.fullscreen,
            exit_on_quit: cli.exit_on_quit,
        };
        let keymap = settings.to_keymap();
        let padmap = settings.to_padmap();
        let hotkeys = settings.to_hotkeys();
        let ff_limit = settings.ff_limit.factor();
        let folders = Self::library_folders(&settings, cli.rom.as_deref());
        let cache = if settings_path.is_some() { Self::cache_dir() } else { None };
        let library = Library::new(folders, cache, std::sync::Arc::new(crate::glue::N64Platform));
        // tests (no settings file) keep their saves in a folder of their own
        let saves_dir = match (&settings_path, Self::saves_dir()) {
            (Some(_), Some(d)) => d,
            _ => std::env::temp_dir().join(format!("starfruit-saves-{}", std::process::id())),
        };
        let mut app = App {
            screen: Screen::Library,
            session: None,
            keymap,
            padmap,
            hotkeys,
            opts,
            canvas: Canvas::new(ui::tokens::layout::DESIGN_W, ui::tokens::layout::DESIGN_H, Fonts::new()),
            quit: false,
            pad_axes: [[0; 4]; PORTS],
            pad_masks: [0; PORTS],
            pad_connected: 1,
            slot_cursor: 1,
            library,
            library_screen: LibraryScreen::new(),
            game_screen: GameScreen::new(),
            title_is_library: false,
            settings,
            settings_path,
            settings_screen: SettingsScreen::new(),
            audio_devices: AudioOut::list_devices(),
            settings_dirty: false,
            ff_limit,
            states: None,
            states_rom: None,
            step: false,
            pad_pause: crate::input::PadPause::default(),
            fullscreen_request: false,
            pic: Vec::new(),
            saves_dir,
        };
        app.library_screen.set_tab(app.settings.library_tab);
        if let Some(rom) = &cli.rom {
            app.start_game(rom, cli.offers_resume())?;
            app.library_screen.select(rom);
            if let Some(n) = cli.slot {
                app.slot_cursor = n;
                if let Some(s) = app.session.as_mut() {
                    s.load_start_slot(n);
                }
            }
        }
        Ok(app)
    }

    /// `<cache dir>/starfruit`: the library index, title captures, covers and the window icon.
    pub fn cache_dir() -> Option<PathBuf> {
        dirs::cache_dir().map(|d| d.join(APP_DIR))
    }

    /// `<data dir>/starfruit/saves`: the cartridge save files, one per game.
    pub fn saves_dir() -> Option<PathBuf> {
        dirs::data_dir().map(|d| d.join(APP_DIR).join("saves"))
    }

    /// `<pictures>/Starfruit` (else `<cache>/starfruit/screenshots`): F12's screenshots.
    pub fn screenshots_dir() -> PathBuf {
        dirs::picture_dir()
            .map(|d| d.join(config::APP_NAME))
            .or_else(|| Self::cache_dir().map(|d| d.join("screenshots")))
            .unwrap_or_else(|| PathBuf::from("screenshots"))
    }

    /// Settings folders, then the command-line cartridge's folder, else `./Games` when it exists.
    fn library_folders(settings: &Settings, rom: Option<&Path>) -> Vec<PathBuf> {
        let mut folders: Vec<PathBuf> = settings.library_folders.clone();
        if let Some(parent) = rom.and_then(|r| r.parent()) {
            let p = if parent.as_os_str().is_empty() { PathBuf::from(".") } else { parent.to_path_buf() };
            if !folders.contains(&p) {
                folders.push(p);
            }
        }
        if folders.is_empty() {
            let games = PathBuf::from("Games");
            if games.is_dir() {
                folders.push(games);
            }
        }
        folders
    }

    fn update_library(&mut self, input: &UiInput) -> Result<()> {
        self.library.poll();
        match self.library_screen.update(input, &self.library) {
            LibraryOutcome::None => {}
            LibraryOutcome::Quit => self.quit = true,
            LibraryOutcome::Play(p) => {
                if let Err(e) = self.start_game(&p, true) {
                    eprintln!("cannot start {}: {e:#}", p.display());
                }
            }
            LibraryOutcome::ResumeLatest(p) => match self.start_game(&p, false) {
                Ok(()) => {
                    let latest = self.session.as_ref().and_then(|s| s.slots.latest().map(|m| m.slot));
                    if let (Some(n), Some(s)) = (latest, self.session.as_mut()) {
                        self.slot_cursor = n;
                        match s.load_slot(n) {
                            Ok(()) => println!("resumed slot {n}"),
                            Err(e) => eprintln!("state load failed: {e}"),
                        }
                    }
                }
                Err(e) => eprintln!("cannot start {}: {e:#}", p.display()),
            },
            LibraryOutcome::OpenStates(p) => self.open_states(Back::Library, Some(&p)),
            LibraryOutcome::TabChanged(t) => {
                self.settings.library_tab = t;
                self.save_settings();
            }
            LibraryOutcome::OpenFolder(p) => Self::open_folder(&p),
            LibraryOutcome::OpenSettings => {
                self.open_settings(Back::Library);
                // folders are added on the System spread
                self.settings_screen.show_spread(1);
            }
        }
        Ok(())
    }

    /// Show a folder in the desktop's file manager (explorer / open / xdg-open).
    fn open_folder(p: &Path) {
        if !p.is_dir() {
            eprintln!("open folder: {} does not exist", p.display());
            return;
        }
        let program = if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        if let Err(e) = std::process::Command::new(program).arg(p).spawn() {
            eprintln!("open folder: {e}");
        }
    }

    /// Boot `rom` and switch to the game window. `offer_resume`: a plain start (not one that
    /// loads a slot straight away) picks up where the last session quit, per Settings › Resume.
    pub fn start_game(&mut self, rom: &Path, offer_resume: bool) -> Result<()> {
        let save = SaveAt::Folder(self.saves_dir.clone());
        let depth = if self.settings.frame_queue { DEPTH } else { 0 };
        let hw = Hardware { pak: self.settings.pak.pak(), expansion_pak: self.settings.expansion_pak };
        let mut s =
            Session::with_hardware(rom, save, self.settings.audio, self.settings.audio_device.as_deref(), self.settings.volume, depth, hw)?;
        s.autosave_frames = self.settings.autosave_frames;
        self.game_screen = GameScreen::new();
        if offer_resume {
            s.offer_resume(self.settings.resume);
            if s.resume_prompt.is_some() {
                self.game_screen.mode = Mode::Resume;
            }
        }
        s.set_paused(s.resume_prompt.is_some());
        self.title_is_library = false;
        self.slot_cursor = s.slots.latest().map(|m| m.slot).unwrap_or(1);
        self.session = Some(s);
        self.screen = Screen::Game;
        Ok(())
    }

    /// Flush saves and drop the session (Quit to library); back to the library.
    pub fn end_game(&mut self) {
        if let Some(mut s) = self.session.take() {
            self.finish_session(&mut s);
            self.library_screen.select(&s.rom);
            self.library_screen.refresh_slots();
        }
        self.title_is_library = false;
        self.screen = Screen::Library;
    }

    /// A session ends (Quit, or the window closing): keep the place for Resume, write the
    /// save file, count the play time.
    fn finish_session(&mut self, s: &mut Session) {
        s.set_paused(true);
        // a session still at the question has not played: keep the place it would resume
        if self.settings.resume != ResumeMode::Off
            && s.frames > 0
            && s.resume_prompt.is_none()
            && let Err(e) = s.save_resume()
        {
            eprintln!("resume state: {e:#}");
        }
        s.flush_save();
        self.library.record_played(&s.rom, frames_to_secs(s.frames, config::fps(s.pal)));
    }

    /// Initial window size: `--scale N` means a 320x240 picture at N plus the head and the foot,
    /// else the remembered size, else the 1280x800 design size.
    pub fn initial_window_size(&self) -> (usize, usize) {
        use crate::screens::game::{FOOT_H, HEAD_H};
        match (self.opts.exact_window, self.opts.scale, self.settings.window) {
            (true, Some(s), _) => {
                let (w, h) = (320, 240);
                ((w * s).max(640) as usize, (h * s + (HEAD_H + FOOT_H) as u32) as usize)
            }
            (_, _, Some((w, h))) if w >= 480 && h >= 400 => (w as usize, h as usize),
            _ => (ui::tokens::layout::DESIGN_W as usize, ui::tokens::layout::DESIGN_H as usize),
        }
    }

    /// Push the current settings into the audio and the session; persist them.
    pub fn apply_settings(&mut self) {
        self.settings_dirty = false;
        self.opts.scale = match self.settings.picture {
            PictureSize::Fixed(n) => Some(n),
            PictureSize::Largest => None,
        };
        self.ff_limit = self.settings.ff_limit.factor();
        if let Some(s) = self.session.as_mut() {
            s.autosave_frames = self.settings.autosave_frames;
            s.set_queue(self.settings.frame_queue);
            s.set_tv(self.settings.tv_picture);
            // the pak swaps now; the Expansion Pak waits for the next game
            s.set_pak(self.settings.pak.pak());
            let gain = crate::audio::volume_gain(self.settings.volume);
            match self.settings.audio {
                AudioMode::Off => {
                    s.audio = None;
                }
                mode => {
                    let want_device = self.settings.audio_device.clone();
                    let reopen = s.audio.is_none()
                        || s.audio.as_ref().map(|a| a.device_name() != want_device.as_deref().unwrap_or("")).unwrap_or(false)
                            && want_device.is_some();
                    if reopen {
                        match AudioOut::open_on(
                            config::AUDIO_RATE as f64,
                            mode == AudioMode::Muted,
                            want_device.as_deref(),
                            config::AUDIO_BUFFERING,
                        ) {
                            Ok(a) => s.audio = Some(a),
                            Err(e) => eprintln!("warning: audio unavailable ({e:#})"),
                        }
                        s.resync();
                    }
                    if let Some(a) = s.audio.as_mut() {
                        a.set_muted(mode == AudioMode::Muted);
                        a.set_gain(gain);
                    }
                }
            }
        }
        self.keymap = self.settings.to_keymap();
        self.padmap = self.settings.to_padmap();
        self.hotkeys = self.settings.to_hotkeys();
        let rom = self.session.as_ref().map(|s| s.rom.clone());
        let folders = Self::library_folders(&self.settings, rom.as_deref());
        if folders != self.library.folders() {
            self.library = Library::new(folders, Self::cache_dir(), std::sync::Arc::new(crate::glue::N64Platform));
            self.library_screen = LibraryScreen::new();
        }
        self.save_settings();
    }

    fn save_settings(&self) {
        if let Some(p) = &self.settings_path
            && let Err(e) = self.settings.save(p)
        {
            eprintln!("warning: settings not saved: {e:#}");
        }
    }

    /// Open the settings manual from the game or the library.
    pub fn open_settings(&mut self, back: Back) {
        if let Some(s) = self.session.as_mut() {
            s.set_paused(true);
        }
        self.settings_screen.reset();
        let dir = self.session.as_ref().and_then(|s| s.rom.parent().map(|p| p.to_path_buf()));
        self.settings_screen.set_game_dir(dir);
        self.screen = Screen::Settings { back };
    }

    fn update_settings(&mut self, input: &UiInput, back: Back) {
        let outcome = {
            let mut ctx = SettingsCtx {
                settings: &mut self.settings,
                keymap: &mut self.keymap,
                padmap: &mut self.padmap,
                hotkeys: &mut self.hotkeys,
                audio_devices: &self.audio_devices,
                rebinding: false,
            };
            self.settings_screen.update(input, &mut ctx)
        };
        match outcome {
            SettingsOutcome::None => {}
            SettingsOutcome::Changed => {
                self.settings.from_keymap(&self.keymap);
                self.settings.from_padmap(&self.padmap);
                self.settings.from_hotkeys(&self.hotkeys);
                self.settings_dirty = true;
            }
            SettingsOutcome::Back => {
                self.settings_screen.reset();
                self.go_back(back);
            }
            SettingsOutcome::OpenFolder(p) => Self::open_folder(&p),
        }
    }

    /// One iteration: react to input, advance the emulator if it is running.
    pub fn update(&mut self, input: &UiInput, video: &Video) -> Result<()> {
        self.step = false;
        // full screen works on every screen but Settings (where keys may be being rebound);
        // the game window handles its own
        if matches!(self.screen, Screen::Library | Screen::SaveStates { .. }) && self.hotkeys.pressed(input).contains(&Hotkey::FullScreen) {
            self.fullscreen_request = true;
        }
        match self.screen {
            Screen::Game => self.update_game(input, video.is_fullscreen())?,
            Screen::Library => self.update_library(input)?,
            Screen::SaveStates { back } => self.update_states(input, back)?,
            Screen::Settings { back } => self.update_settings(input, back),
        }
        Ok(())
    }

    /// The Rumble Pak motors the pads should run now: the shown field's while the game is
    /// played; none while it is paused, on another screen or closed.
    pub fn rumble(&self) -> [bool; PORTS] {
        match &self.session {
            Some(s) if self.screen == Screen::Game && self.game_screen.mode == Mode::Playing => s.rumble(),
            _ => [false; PORTS],
        }
    }

    /// Open the save-states screen for the running game (or for `rom` from the library).
    pub fn open_states(&mut self, back: Back, rom: Option<&Path>) {
        if let Some(s) = self.session.as_mut() {
            s.set_paused(true);
            self.states_rom = None;
        } else if let Some(rom) = rom {
            self.states_rom = Some((rom.to_path_buf(), game_title(rom), N64_SLOTS.scan(rom)));
        } else {
            return;
        }
        self.states = Some(StatesScreen::new(self.slot_cursor));
        self.screen = Screen::SaveStates { back };
    }

    fn update_states(&mut self, input: &UiInput, back: Back) -> Result<()> {
        let Some(mut screen) = self.states.take() else {
            self.go_back(back);
            return Ok(());
        };
        let outcome = {
            let (slots, game, running) = match (&self.session, &self.states_rom) {
                (Some(s), _) => (&s.slots, s.game.as_str(), true),
                (None, Some((_, name, slots))) => (slots, name.as_str(), false),
                (None, None) => {
                    self.go_back(back);
                    return Ok(());
                }
            };
            let ctx = StatesCtx { slots, game, running };
            let mut o = screen.update(input, &ctx);
            if o == StatesOutcome::None && !screen.dialog_open() && input.pressed(minifb::Key::Escape) {
                o = StatesOutcome::Back;
            }
            o
        };
        self.slot_cursor = screen.selected().clamp(1, 8);
        let mut keep = true;
        match outcome {
            StatesOutcome::None => {}
            StatesOutcome::Back => {
                keep = false;
                self.go_back(back);
            }
            StatesOutcome::Load(n) => {
                self.slot_cursor = n;
                if self.session.is_none()
                    && let Some((rom, _, _)) = self.states_rom.take()
                {
                    self.start_game(&rom, false)?;
                }
                if let Some(s) = self.session.as_mut() {
                    match s.load_slot(n) {
                        Ok(()) => {
                            println!("state loaded from slot {n}");
                            s.set_paused(false);
                            self.game_screen.play();
                            keep = false;
                            self.screen = Screen::Game;
                        }
                        Err(e) => eprintln!("state load failed: {e}"),
                    }
                }
            }
            StatesOutcome::SaveOver(n) => {
                self.slot_cursor = n;
                if let Some(s) = self.session.as_mut() {
                    match s.save_slot(n) {
                        Ok(()) => println!("state saved to slot {n}"),
                        Err(e) => eprintln!("state save failed: {e:#}"),
                    }
                }
            }
            StatesOutcome::Delete(n) => {
                let rom = self.session.as_ref().map(|s| s.rom.clone()).or_else(|| self.states_rom.as_ref().map(|(r, _, _)| r.clone()));
                if let Some(rom) = rom {
                    match slots::delete(&rom, n) {
                        Ok(()) => {
                            println!("deleted slot {n}");
                            if let Some(s) = self.session.as_mut() {
                                s.slots.clear(n);
                            }
                            if let Some((_, _, set)) = self.states_rom.as_mut() {
                                set.clear(n);
                            }
                        }
                        Err(e) => eprintln!("{e:#}"),
                    }
                }
            }
        }
        self.states = if keep { Some(screen) } else { None };
        Ok(())
    }

    /// Back to where a screen was opened from: the game (paused if its pause panel is up) or
    /// the library.
    fn go_back(&mut self, back: Back) {
        self.screen = match back {
            Back::Game if self.session.is_some() => {
                let playing = self.game_screen.mode == Mode::Playing;
                if let Some(s) = self.session.as_mut() {
                    s.set_paused(!playing);
                }
                Screen::Game
            }
            _ => Screen::Library,
        };
    }

    /// Quit to library (or out of the program with `--exit-on-quit`).
    fn quit_to_library(&mut self) {
        self.end_game();
        if self.opts.exit_on_quit {
            self.quit = true;
        }
    }

    /// What the game window shows, into `self.pic`: the resume point's picture while the
    /// question is up, else the field on screen. Returns its size.
    fn compose(&mut self) -> (usize, usize) {
        let Some(s) = self.session.as_ref() else { return (0, 0) };
        self.pic.clear();
        if let Some(p) = &s.resume_prompt {
            self.pic.extend_from_slice(p);
            return (config::SCREEN_W, config::SCREEN_H);
        }
        self.pic.extend_from_slice(&s.field.frame);
        (s.field.w, s.field.h)
    }

    /// The game window's view of the session (`compose` has filled `self.pic`).
    fn view<'a>(
        pic: &'a [u32],
        (pic_w, pic_h): (usize, usize),
        s: &'a Session,
        toast: Option<&'a str>,
        slot: u8,
        settings: &Settings,
        opts: &RunOptions,
        fullscreen: bool,
    ) -> View<'a> {
        View {
            pic,
            pic_w,
            pic_h,
            game: &s.game,
            fps: s.fps.fps,
            queue: s.runner.depth() > 0,
            tv: settings.tv_picture,
            slots: &s.slots,
            slot,
            fast: s.fast,
            ff_label: settings.ff_limit.label(),
            fit: settings.screen,
            fixed_scale: opts.scale,
            save_written: s.save_written,
            toast,
            fullscreen,
        }
    }

    /// The game window's frame: `fullscreen` for the head's button.
    fn update_game(&mut self, input: &UiInput, fullscreen: bool) -> Result<()> {
        let mut hotkeys: Vec<Hotkey> = self.hotkeys.pressed(input);
        let now = Instant::now();
        // the controller route to the pause panel: Guide, or Z+START held 1 s
        if self.pad_pause.update(&input.pad_buttons, input.game_mask, now) && !hotkeys.contains(&Hotkey::Pause) {
            hotkeys.push(Hotkey::Pause);
        }
        let ff_pressed = input.pressed(self.hotkeys.fast_forward);
        let slot = self.slot_cursor;
        if self.session.is_none() {
            return Ok(());
        }
        let mode = self.game_screen.mode.clone();
        let size = self.compose();

        // --- what the panels and the head's buttons ask for ---------------------------------
        let outcome = {
            let s = self.session.as_mut().expect("session");
            let toast = s.toast_at(now).map(str::to_string);
            let s = self.session.as_ref().expect("session");
            let view = Self::view(&self.pic, size, s, toast.as_deref(), slot, &self.settings, &self.opts, fullscreen);
            self.game_screen.update(input, &view)
        };
        let mut outcomes = vec![outcome];

        // --- hotkeys --------------------------------------------------------------------------
        match mode {
            Mode::Playing | Mode::Paused => {
                let paused = mode == Mode::Paused;
                for hk in &hotkeys {
                    outcomes.push(match hk {
                        Hotkey::Pause if paused => Outcome::Resume,
                        Hotkey::Pause => Outcome::Pause,
                        Hotkey::SaveState => Outcome::SaveState,
                        Hotkey::LoadState | Hotkey::SaveStates if paused => Outcome::LoadStates,
                        Hotkey::FullScreen => Outcome::FullScreen,
                        Hotkey::FrameStep if paused => {
                            self.step = true;
                            Outcome::None
                        }
                        _ => Outcome::None,
                    });
                }
                if ff_pressed {
                    outcomes.push(Outcome::ToggleFast);
                }
            }
            Mode::Resume => {}
        }
        for o in outcomes {
            if self.handle_outcome(o, now) {
                return Ok(());
            }
        }

        // --- the hotkeys that act on the running game -------------------------------------------
        let mut states = false;
        let shots = Self::screenshots_dir();
        let Some(s) = self.session.as_mut() else { return Ok(()) };
        if self.game_screen.mode == Mode::Playing {
            for hk in &hotkeys {
                match hk {
                    Hotkey::DumpIo => s.runner.with(|c| debug_ui::dump_io(c)),
                    Hotkey::Screenshot => match s.runner.with(|c| debug_ui::screenshot(c, &shots)) {
                        Ok(p) => {
                            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            s.show_toast(format!("Screenshot {name}"));
                        }
                        Err(e) => eprintln!("screenshot failed: {e:#}"),
                    },
                    Hotkey::SaveNow => match s.write_save_now() {
                        Ok(true) => s.show_toast("Save written"),
                        Ok(false) => s.show_toast("This cartridge has no save"),
                        Err(e) => eprintln!("save failed: {e:#}"),
                    },
                    Hotkey::LoadState => match s.load_slot(slot) {
                        Ok(()) => s.show_toast(format!("Loaded slot {slot}")),
                        Err(e) => {
                            eprintln!("state load failed: {e}");
                            s.show_toast(format!("Slot {slot}: {e}"));
                        }
                    },
                    Hotkey::Reset => {
                        s.reset();
                        s.show_toast("Reset");
                    }
                    Hotkey::SaveStates => states = true,
                    _ => {}
                }
            }
        }
        if states {
            self.open_states(Back::Game, None);
            return Ok(());
        }
        let Some(s) = self.session.as_mut() else { return Ok(()) };
        let playing = self.game_screen.mode == Mode::Playing;
        s.set_paused(!playing);
        let keys = self.keymap.mask(|k| input.down.contains(&k));
        let held =
            crate::input::controllers(keys, input.is_down(minifb::Key::LeftShift), self.pad_masks, self.pad_axes, self.pad_connected);
        // paused, nothing is held, but nothing is unplugged either
        s.set_controllers(if playing { held } else { held.released() });
        if (!s.paused || self.step) && s.step() && self.opts.exit_after.is_some_and(|n| s.frames >= n) {
            self.quit = true;
        }
        Ok(())
    }

    /// Act on what the game window asked for. True when the screen changed (stop this frame).
    fn handle_outcome(&mut self, o: Outcome, now: Instant) -> bool {
        let slot = self.slot_cursor;
        let Some(s) = self.session.as_mut() else { return true };
        match o {
            Outcome::None => {}
            Outcome::Pause => {
                s.set_paused(true);
                self.game_screen.pause();
            }
            Outcome::Resume => {
                s.set_paused(false);
                self.game_screen.play();
            }
            Outcome::SaveState => match s.save_slot(slot) {
                Ok(()) => s.show_toast(format!("Saved to slot {slot}")),
                Err(e) => {
                    eprintln!("state save failed: {e:#}");
                    s.show_toast(format!("Save failed: {e}"));
                }
            },
            Outcome::LoadStates => {
                self.open_states(Back::Game, None);
                return true;
            }
            Outcome::LoadSlot(n) => {
                self.slot_cursor = n;
                match s.load_slot(n) {
                    Ok(()) => {
                        s.show_toast(format!("Loaded slot {n}"));
                        s.set_paused(false);
                        self.game_screen.play();
                    }
                    Err(e) => s.show_toast(format!("Slot {n}: {e}")),
                }
            }
            Outcome::SelectSlot(n) => self.slot_cursor = n.clamp(1, 8),
            Outcome::ToggleFast => {
                s.ff_on = !s.ff_on;
                s.update_fast();
                let label = self.settings.ff_limit.label();
                s.show_toast(if s.ff_on { format!("Fast forward {label} on") } else { "Fast forward off".to_string() });
            }
            Outcome::Controls => {
                self.open_settings(Back::Game);
                self.settings_screen.show_spread(0);
                return true;
            }
            Outcome::SetFit(f) => {
                if self.settings.screen != f {
                    self.settings.screen = f;
                    self.save_settings();
                }
            }
            Outcome::SetPicture(tv) => {
                if self.settings.tv_picture != tv {
                    self.settings.tv_picture = tv;
                    s.set_tv(tv);
                    s.show_toast(if tv { "Picture: as a TV shows it" } else { "Picture: the framebuffer" });
                    self.save_settings();
                }
            }
            Outcome::SetQueue(on) => {
                if self.settings.frame_queue != on {
                    self.settings.frame_queue = on;
                    s.set_queue(on);
                    s.show_toast(if on { "Frame queue on: 2 fields ahead" } else { "Frame queue off" });
                    self.save_settings();
                }
            }
            Outcome::QuitToLibrary => {
                self.quit_to_library();
                return true;
            }
            Outcome::FullScreen => self.fullscreen_request = true,
            Outcome::AnswerResume(yes) => {
                s.answer_resume(yes);
                self.game_screen.play();
            }
        }
        let _ = now;
        false
    }

    /// Draw the game window into the canvas (also used by the render tests).
    pub fn render_game(&mut self, w: u32, h: u32, fullscreen: bool) {
        self.canvas.resize(w, h);
        if self.session.is_none() {
            return;
        }
        let size = self.compose();
        let toast = self.session.as_mut().expect("session").toast_at(Instant::now()).map(str::to_string);
        let s = self.session.as_ref().expect("session");
        let view = Self::view(&self.pic, size, s, toast.as_deref(), self.slot_cursor, &self.settings, &self.opts, fullscreen);
        self.game_screen.render(&mut self.canvas, &view);
    }

    /// Draw the current screen and present it.
    pub fn render(&mut self, video: &mut Video) -> Result<()> {
        let (w, h) = video.size();
        match self.screen {
            Screen::Game => {
                let Some(s) = self.session.as_mut() else { return Ok(()) };
                if !s.fast || s.last_present.elapsed() >= FAST_FORWARD_PRESENT {
                    self.render_game(w as u32, h as u32, video.is_fullscreen());
                    video.present_canvas(&self.canvas)?;
                    if let Some(s) = self.session.as_mut() {
                        s.last_present = Instant::now();
                    }
                } else {
                    video.poll();
                }
                if let Some(s) = self.session.as_mut()
                    && s.last_title.elapsed() >= TITLE_REFRESH
                {
                    video.set_title(&s.title());
                    s.last_title = Instant::now();
                }
            }
            Screen::SaveStates { .. } => {
                self.canvas.resize(w as u32, h as u32);
                let (slots, game, running) = match (&self.session, &self.states_rom) {
                    (Some(s), _) => (&s.slots, s.game.as_str(), true),
                    (None, Some((_, name, slots))) => (slots, name.as_str(), false),
                    (None, None) => return Ok(()),
                };
                let ctx = StatesCtx { slots, game, running };
                if let Some(screen) = self.states.as_mut() {
                    screen.render(&mut self.canvas, &ctx);
                }
                video.present_canvas(&self.canvas)?;
            }
            Screen::Settings { .. } => {
                self.canvas.resize(w as u32, h as u32);
                let ctx = SettingsCtx {
                    settings: &mut self.settings,
                    keymap: &mut self.keymap,
                    padmap: &mut self.padmap,
                    hotkeys: &mut self.hotkeys,
                    audio_devices: &self.audio_devices,
                    rebinding: false,
                };
                self.settings_screen.render(&mut self.canvas, &ctx);
                video.present_canvas(&self.canvas)?;
            }
            Screen::Library => {
                self.canvas.resize(w as u32, h as u32);
                self.library.poll();
                self.library_screen.render(&mut self.canvas, &self.library);
                video.present_canvas(&self.canvas)?;
                if !self.title_is_library {
                    video.set_title(config::APP_NAME);
                    self.title_is_library = true;
                }
            }
        }
        Ok(())
    }

    /// Sleep until the next refresh is due.
    pub fn pace(&mut self) {
        match (self.screen, self.session.as_mut()) {
            (Screen::Game, Some(s)) if !s.paused => {
                if self.opts.fullspeed {
                    return;
                }
                let base_period = config::frame_period(s.pal);
                if s.fast {
                    if let Some(n) = self.ff_limit.filter(|n| *n > 1) {
                        s.pacer.wait(base_period / n);
                    }
                    return;
                }
                let period = match (&s.audio, self.settings.pacing) {
                    (Some(a), crate::settings::Pacing::AudioClocked) => {
                        paced_period(base_period, a.fill(), a.target_fill(), AUDIO_PACE_MAX_ADJUST)
                    }
                    _ => base_period,
                };
                s.pacer.wait(period);
            }
            (_, s) => {
                if let Some(s) = s {
                    s.pacer.reset();
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    }

    /// Final save flush, remembered window size and the exit statistics line.
    pub fn shutdown(&mut self, window: (usize, usize)) {
        if !self.opts.exact_window && !self.opts.fullscreen {
            self.settings.window = Some((window.0 as u32, window.1 as u32));
            self.save_settings();
        }
        if let Some(mut s) = self.session.take() {
            self.finish_session(&mut s);
            let audio_stats = match &s.audio {
                Some(a) => format!("audio underruns {}, dropped frames {}", a.underruns(), a.dropped()),
                None => "no audio".to_string(),
            };
            let wall = s.started.elapsed().as_secs_f64();
            println!(
                "exit after {} fields in {wall:.2}s (avg {:.2} fps); frame queue {} (late refreshes {}); late frames {}; sleep margin {:?}; {audio_stats}",
                s.frames,
                s.frames as f64 / wall.max(1e-9),
                s.runner.depth(),
                s.runner.late,
                s.pacer.late_frames,
                s.pacer.margin()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glue::tests::{hello_eeprom_in, hello_in, temp_dir, write_block};

    fn session(rom: &Path, depth: usize) -> Session {
        let save = rom.with_file_name("saves").join("game.eep");
        Session::new(rom, save, AudioMode::Off, None, 10, depth).unwrap()
    }

    /// A cartridge the save table does not know keeps the chip its file says it is: a 2 KiB
    /// `.eep` from an earlier session is a 16 Kbit EEPROM before the game runs (`savedb`).
    #[test]
    fn a_probed_save_keeps_its_chip() {
        let dir = temp_dir("probed");
        let rom = hello_in(&dir, "Hello Probe.z64");
        let mut s = session(&rom, 0);
        assert_eq!(s.runner.with(|c| c.n64.sys.save_type), crate::glue::SaveType::Unknown);
        drop(s);
        std::fs::create_dir_all(dir.join("saves")).unwrap();
        std::fs::write(dir.join("saves").join("game.eep"), vec![0x5A; 2048]).unwrap();
        let mut s = session(&rom, 0);
        assert_eq!(s.saves.path(), dir.join("saves").join("game.eep"));
        assert_eq!(s.runner.with(|c| (c.n64.sys.save_type, c.n64.sys.save[100])), (crate::glue::SaveType::Eeprom16k, 0x5A));
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The desktop's saves folder (v1.5): a save and a Controller Pak named for the cartridge
    /// file move to the `game_id` stem when the game opens, and are the session's files.
    #[test]
    fn the_saves_folder_moves_old_saves_to_the_game_id() {
        let dir = temp_dir("stem");
        let rom = hello_in(&dir, "Hello Stem.z64");
        let saves = dir.join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(saves.join("Hello Stem.eep"), vec![0x5A; 2048]).unwrap();
        std::fs::write(saves.join("Hello Stem.mpk"), vec![0x33; 32 << 10]).unwrap();
        let hw = Hardware { pak: starfruit_core::pak::Pak::Controller, ..Hardware::default() };
        let mut s = Session::with_hardware(&rom, SaveAt::Folder(saves.clone()), AudioMode::Off, None, 10, 0, hw).unwrap();
        let id = "n64-2db94bd5470db650"; // hello.z64's game_id
        assert_eq!(s.saves.path(), saves.join(format!("{id}.eep")));
        assert_eq!(s.paks[0].saves.path(), saves.join(format!("{id}.mpk")));
        assert!(!saves.join("Hello Stem.eep").exists() && !saves.join("Hello Stem.mpk").exists());
        assert_eq!(s.runner.with(|c| c.n64.sys.save[100]), 0x5A, "the moved save is loaded");
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn rom_in(tag: &str) -> (PathBuf, PathBuf) {
        let dir = temp_dir(&format!("app-{tag}"));
        let rom = hello_in(&dir, "Hello (World).z64");
        (dir, rom)
    }

    /// Show `n` fields, waiting for each (a test machine is not a 59.94 Hz display).
    fn play(s: &mut Session, n: usize) {
        s.set_paused(false);
        for _ in 0..n {
            let t = Instant::now();
            while !s.step() {
                assert!(t.elapsed() < Duration::from_secs(10), "no field");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// The sound stays on the presenter's clock over a long run (the M4 check):
    /// each refresh plays the shown field's frames (as many as its emulated time, measured on
    /// audiotest.z64), the DAC drains at its real rate, and the presenter's period is the
    /// audio-clocked pacing's (`pace`). Over an hour the ring stays near its target: the
    /// presenter settles on the machine's own field rate and nothing drifts.
    #[test]
    fn audio_holds_the_presenter_clock() {
        let dir = temp_dir("app-clock");
        let rom = dir.join("audiotest.z64");
        std::fs::write(&rom, include_bytes!("../../tests/roms/bin/audiotest.z64")).unwrap();
        let mut c = Console::open(&rom).unwrap();
        let mut per_field = Vec::new();
        let mut out = Vec::new();
        for _ in 0..240 {
            c.run_frame();
            out.clear();
            c.drain_audio(&mut out);
            per_field.push(out.len());
        }
        let per_field = &per_field[120..]; // steady play
        let rate = config::AUDIO_RATE as f64;
        let target = (config::AUDIO_BUFFERING.target_secs * rate) as usize;
        let base = config::frame_period(false);
        let hour = (3600.0 * config::fps(false)) as usize;
        // the ring's lowest and highest fill over the hour (after the first ten seconds), with the
        // fields' sound scaled by `k`
        let run = |k: f64| {
            let (mut fill, mut min, mut max) = (target as f64, f64::MAX, 0f64);
            for i in 0..hour {
                fill += per_field[i % per_field.len()] as f64 * k;
                let period = paced_period(base, fill.max(0.0) as usize, target, AUDIO_PACE_MAX_ADJUST);
                fill -= rate * period.as_secs_f64();
                if i > 600 {
                    min = min.min(fill);
                    max = max.max(fill);
                }
            }
            (min, max)
        };
        let field = per_field.iter().max().copied().unwrap() as f64;
        let near = |(min, max): (f64, f64)| min > target as f64 - 2.0 * field && max < target as f64 + 2.0 * field;
        // one field's frames either side of the target
        assert!(near(run(1.0)), "fill {:?} around {target}", run(1.0));
        // the check bites: sound 3 % faster than the clock (beyond the pacing's 2 %) runs away
        assert!(!near(run(1.03)), "a 3 % drift is caught");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn titles_come_from_the_file_name() {
        assert_eq!(game_title(Path::new("C:/Games/Super Mario 64 (USA).z64")), "Super Mario 64");
        assert_eq!(game_title(Path::new("hello.z64")), "hello");
    }

    #[test]
    fn start_slot_loads_a_saved_state_and_an_empty_one_keeps_the_boot() {
        let (dir, rom) = rom_in("slot");
        for depth in [0, DEPTH] {
            let mut s = session(&rom, depth);
            assert!(!s.load_start_slot(4), "empty slot");
            assert_eq!(s.runner.with(|c| c.frame_count()), 0, "the boot is untouched");
            play(&mut s, 30);
            s.set_paused(true);
            s.save_slot(4).unwrap();
            let frame = s.runner.with(|c| c.frame_count());
            let mut fresh = session(&rom, depth);
            assert!(fresh.load_start_slot(4));
            assert_eq!(fresh.runner.with(|c| c.frame_count()), frame, "booted from slot 4");
            assert_eq!(fresh.field.frames, frame, "the picture is the state's");
            let mut e = session(&rom, depth);
            assert!(!e.load_start_slot(5));
            assert_eq!(e.toast.as_ref().map(|t| t.0.as_str()), Some("Slot 5 is empty"));
            let _ = slots::delete(&rom, 4);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quitting_keeps_the_place_and_the_next_start_offers_it() {
        let (dir, rom) = rom_in("resume");
        let mut s = session(&rom, DEPTH);
        s.offer_resume(ResumeMode::Ask);
        assert!(s.resume_prompt.is_none() && !s.paused, "nothing to resume yet");
        play(&mut s, 40);
        s.set_paused(true);
        s.save_resume().unwrap();
        let place = s.runner.with(|c| c.frame_count());
        assert!(s.slots.slots.iter().all(|m| m.is_none()), "not one of the eight slots");
        assert!(crate::slots::slot_path(&rom, 9).is_file(), "<rom>.s9.state");

        let mut ask = session(&rom, DEPTH);
        ask.offer_resume(ResumeMode::Ask);
        assert!(ask.paused, "the game waits for the answer");
        let pic = ask.resume_prompt.clone().expect("the picture at quitting");
        assert_eq!(pic.len(), config::SCREEN_W * config::SCREEN_H);
        ask.answer_resume(true);
        assert!(!ask.paused && ask.resume_prompt.is_none());
        ask.set_paused(true);
        assert_eq!(ask.field.frames, place, "resumed");

        let mut fresh = session(&rom, DEPTH);
        fresh.offer_resume(ResumeMode::Ask);
        fresh.answer_resume(false);
        fresh.set_paused(true);
        assert_eq!(fresh.field.frames, 0, "Start over boots fresh");

        let mut always = session(&rom, 0);
        always.offer_resume(ResumeMode::Always);
        assert!(always.resume_prompt.is_none() && !always.paused);
        assert_eq!(always.runner.with(|c| c.frame_count()), place);

        let mut off = session(&rom, 0);
        off.offer_resume(ResumeMode::Off);
        assert!(off.resume_prompt.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn states_from_an_older_version_start_fresh_with_a_notice() {
        let (dir, rom) = rom_in("oldstates");
        let mut s = session(&rom, 0);
        play(&mut s, 5);
        let old = crate::slots::SlotFormat { core_version: crate::glue::STATE_VERSION + 1, ..N64_SLOTS };
        s.runner.with(|c| old.save(&Machine::new(c), &rom, crate::glue::RESUME_SLOT, 1)).unwrap();
        for mode in [ResumeMode::Ask, ResumeMode::Always] {
            let mut r = session(&rom, 0);
            r.offer_resume(mode);
            assert!(r.resume_prompt.is_none() && !r.paused, "{mode:?}: no question, play starts");
            assert_eq!(r.runner.with(|c| c.frame_count()), 0, "{mode:?}: a fresh boot");
            let toast = r.toast.as_ref().map(|t| t.0.clone()).unwrap_or_default();
            assert!(toast.contains("older version"), "{mode:?}: {toast:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_runs_resets_and_writes_its_save() {
        let dir = temp_dir("app-session");
        let rom = hello_eeprom_in(&dir, "Mario Test (USA).z64");
        let mut s = session(&rom, DEPTH);
        assert_eq!(s.game, "Mario Test");
        assert!(s.save_written.is_none(), "no save file yet");
        s.set_input(crate::input::A, (0, 0));
        play(&mut s, 3);
        assert_eq!(s.frames, 3);
        s.set_paused(true);
        s.save_slot(1).unwrap();
        assert!(s.slots.get(1).is_some());
        // what a game's save leaves on the chip, reported by the next field
        s.runner.with(|c| write_block(c, 3, 0x5A));
        s.runner.clear();
        s.step();
        s.reset();
        assert_eq!(s.runner.with(|c| c.n64.sys.ports[0].buttons), crate::input::A, "the controller stays across a reset");
        let save = s.saves.path().to_path_buf();
        assert!(save.is_file(), "the reset wrote the save first");
        assert!(save.starts_with(dir.join("saves")), "{}", save.display());
        assert!(s.save_written.is_some(), "the foot says when");
        assert!(s.load_slot(1).is_ok());
        assert_eq!(s.runner.with(|c| c.n64.save_ram()[3 * 8]), 0x5A, "an older state does not roll the save back");
        drop(s);
        let again = session(&rom, 0);
        assert!(again.save_written.is_some(), "the file's time at start");
        let mut again = again;
        assert_eq!(again.runner.with(|c| c.n64.save_ram()[3 * 8]), 0x5A, "the next session reads the save");
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".eep")), "no save file beside the cartridge: {names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a game writes to a Controller Pak lands in `<stem>.mpk` (`<stem>.p2.mpk` for
    /// controller 2) in the saves folder, on the cartridge save's clock, and the next session
    /// loads it before the game runs; queued and inline alike.
    #[test]
    fn controller_paks_land_in_their_files_and_load_back() {
        use starfruit_core::pak::{CPAK_SIZE, Pak};
        for depth in [DEPTH, 0] {
            let dir = temp_dir(&format!("app-paks-{depth}"));
            let rom = hello_in(&dir, "Paks (World).z64");
            let hw = Hardware { pak: Pak::Controller, expansion_pak: true };
            let open = || {
                let save = dir.join("saves").join("Paks (World).eep");
                Session::with_hardware(&rom, SaveAt::File(save), AudioMode::Off, None, 10, depth, hw).unwrap()
            };
            let mut s = open();
            s.set_controllers(Controllers { connected: 0b0010, ..Controllers::default() });
            play(&mut s, 3);
            s.set_paused(true);
            // what a game's save leaves in the paks (the joybus path is the core's own tests')
            s.runner.with(|c| {
                for (port, byte) in [(0, 0x11), (1, 0x22)] {
                    let p = &mut c.n64.sys.ports[port];
                    assert_eq!(p.cpak.len(), CPAK_SIZE, "depth {depth}: port {port} has a Controller Pak");
                    p.cpak[0x300] = byte;
                    p.cpak_dirty = true;
                }
            });
            // the fields queued before the write are shown first
            for _ in 0..=DEPTH {
                s.step();
            }
            assert!(s.paks[0].saves.is_pending() && s.paks[1].saves.is_pending(), "depth {depth}");
            assert!(!s.paks[2].saves.is_pending(), "depth {depth}: nothing written to controller 3");
            s.flush_save();
            let saves = dir.join("saves");
            let p1 = std::fs::read(saves.join("Paks (World).mpk")).unwrap();
            let p2 = std::fs::read(saves.join("Paks (World).p2.mpk")).unwrap();
            assert_eq!((p1.len(), p1[0x300], p2.len(), p2[0x300]), (CPAK_SIZE, 0x11, CPAK_SIZE, 0x22), "depth {depth}");
            assert!(!saves.join("Paks (World).p3.mpk").exists(), "depth {depth}: an untouched pak has no file");
            drop(s);
            let mut again = open();
            assert_eq!(
                again.runner.with(|c| (c.n64.sys.ports[0].cpak[0x300], c.n64.sys.ports[1].cpak[0x300])),
                (0x11, 0x22),
                "depth {depth}: the next session loads both"
            );
            assert!(!again.paks[0].saves.is_pending(), "depth {depth}: loading is not a write");
            drop(again);
            let names: Vec<String> =
                std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            assert!(names.iter().all(|n| !n.ends_with(".mpk")), "depth {depth}: nothing beside the cartridge: {names:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// The Expansion Pak setting holds from a game's start; a state made with the other setting
    /// is refused, and says why.
    #[test]
    fn states_from_the_other_expansion_pak_do_not_load() {
        use starfruit_core::pak::Pak;
        let (dir, rom) = rom_in("expansion");
        let save = || dir.join("saves").join("game.eep");
        let mut big = session(&rom, 0);
        play(&mut big, 3);
        big.set_paused(true);
        big.save_slot(3).unwrap();
        let mut small = Session::with_hardware(
            &rom,
            SaveAt::File(save()),
            AudioMode::Off,
            None,
            10,
            0,
            Hardware { pak: Pak::Rumble, expansion_pak: false },
        )
        .unwrap();
        assert_eq!(small.runner.with(|c| c.n64.sys.rdram.mem.len()), 4 << 20);
        let e = small.load_slot(3).unwrap_err();
        assert!(e.to_string().contains("Expansion Pak"), "{e}");
        assert!(!small.load_start_slot(3));
        let toast = small.toast.as_ref().map(|t| t.0.clone()).unwrap_or_default();
        assert!(toast.contains("other Expansion Pak setting"), "{toast:?}");
        assert_eq!(small.runner.with(|c| c.frame_count()), 0, "the boot is untouched");
        // the App: the setting applies at the next start, not to the game running
        let rom_s = rom.to_string_lossy().into_owned();
        let mut settings = Settings::default();
        settings.expansion_pak = false;
        settings.frame_queue = false;
        let mut app = App::with_settings(&cli(&[&rom_s, "--no-audio", "--no-resume"]), settings, None).unwrap();
        let ram = |app: &mut App| app.session.as_mut().unwrap().runner.with(|c| c.n64.sys.rdram.mem.len());
        assert_eq!(ram(&mut app), 4 << 20);
        app.handle_outcome(Outcome::LoadSlot(3), Instant::now());
        let toast = app.session.as_ref().unwrap().toast.as_ref().map(|t| t.0.clone()).unwrap_or_default();
        assert!(toast.contains("Expansion Pak"), "the pause panel says why: {toast:?}");
        app.settings.expansion_pak = true;
        app.apply_settings();
        assert_eq!(ram(&mut app), 4 << 20, "not live");
        app.start_game(&rom, false).unwrap();
        assert_eq!(ram(&mut app), 8 << 20, "the next start");
        let _ = slots::delete(&rom, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Players 2-4 reach their ports from their pads; a port with no pad is unplugged.
    #[test]
    fn every_player_reaches_the_game() {
        let (dir, rom) = rom_in("players");
        let rom_s = rom.to_string_lossy().into_owned();
        let mut settings = Settings::default();
        settings.frame_queue = false;
        let mut app = App::with_settings(&cli(&[&rom_s, "--no-audio", "--no-resume"]), settings, None).unwrap();
        app.pad_masks = [0, crate::input::B, 0, crate::input::START];
        app.pad_axes[3] = [32767, 0, 0, 0];
        app.pad_connected = 0b1010;
        let held = UiInput { down: vec![minifb::Key::X], ..UiInput::default() };
        app.update_game(&held, false).unwrap();
        let ports = app.session.as_mut().unwrap().runner.with(|c| c.n64.sys.ports.clone());
        assert_eq!((ports[0].buttons, ports[0].connected), (crate::input::A, true), "the keyboard is player 1");
        assert_eq!((ports[1].buttons, ports[1].connected), (crate::input::B, true));
        assert!(!ports[2].connected, "no pad on port 3");
        assert_eq!((ports[3].buttons, ports[3].stick, ports[3].connected), (crate::input::START, (80, 0), true));
        assert!(ports.iter().filter(|p| p.connected).all(|p| p.pak == starfruit_core::pak::Pak::Rumble), "the default pak");
        // paused: nothing held, nothing unplugged
        app.handle_outcome(Outcome::Pause, Instant::now());
        app.update_game(&held, false).unwrap();
        app.handle_outcome(Outcome::Resume, Instant::now());
        app.pad_masks = [0; PORTS];
        app.update_game(&UiInput::default(), false).unwrap();
        let ports = app.session.as_mut().unwrap().runner.with(|c| c.n64.sys.ports.clone());
        assert!(ports[1].connected && ports[3].connected && ports.iter().all(|p| p.buttons == 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Rumble Pak's motor runs the player's pad while the game is played, and stops when it
    /// pauses or quits (`main` sends `input::rumble_calls(app.rumble())` every pass).
    #[test]
    fn rumble_follows_the_game_and_stops_when_it_pauses_or_quits() {
        use crate::input::{RUMBLE_STRENGTH, rumble_calls};
        let (dir, rom) = rom_in("rumble");
        let rom_s = rom.to_string_lossy().into_owned();
        let mut settings = Settings::default();
        settings.frame_queue = false;
        let mut app = App::with_settings(&cli(&[&rom_s, "--no-audio", "--no-resume"]), settings, None).unwrap();
        app.pad_connected = 0b0010;
        app.update_game(&UiInput::default(), false).unwrap();
        assert_eq!(app.rumble(), [false; PORTS]);
        app.session.as_mut().unwrap().runner.with(|c| c.n64.sys.ports[1].rumble = true);
        app.update_game(&UiInput::default(), false).unwrap();
        assert_eq!(app.rumble(), [false, true, false, false]);
        assert_eq!(rumble_calls(app.rumble())[1], (1, RUMBLE_STRENGTH, RUMBLE_STRENGTH));
        assert_eq!(rumble_calls(app.rumble())[0], (0, 0.0, 0.0));
        app.handle_outcome(Outcome::Pause, Instant::now());
        assert_eq!(app.rumble(), [false; PORTS], "paused");
        app.handle_outcome(Outcome::Resume, Instant::now());
        app.update_game(&UiInput::default(), false).unwrap();
        assert_eq!(app.rumble(), [false, true, false, false]);
        // Settings › Controller pak: none takes the Rumble Pak out
        app.settings.pak = crate::settings::PakChoice::None;
        app.apply_settings();
        app.update_game(&UiInput::default(), false).unwrap();
        assert_eq!(app.rumble(), [false; PORTS], "no pak, no rumble");
        app.handle_outcome(Outcome::QuitToLibrary, Instant::now());
        assert_eq!(app.rumble(), [false; PORTS], "quit");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fast_forward_is_a_toggle_that_rests_while_paused() {
        let (dir, rom) = rom_in("ff");
        let mut s = session(&rom, 0);
        s.ff_on = true;
        s.update_fast();
        assert!(s.fast);
        s.set_paused(true);
        assert!(!s.fast && s.ff_on, "paused: not running fast, still switched on");
        s.set_paused(false);
        assert!(s.fast);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cli(args: &[&str]) -> Cli {
        use clap::Parser;
        Cli::parse_from(std::iter::once("starfruit").chain(args.iter().copied()))
    }

    #[test]
    fn the_app_routes_the_pause_panel() {
        let (dir, rom) = rom_in("route");
        let rom_s = rom.to_string_lossy().into_owned();
        let mut app = App::with_settings(&cli(&[&rom_s, "--no-audio"]), Settings::default(), None).unwrap();
        assert_eq!(app.screen, Screen::Game);
        assert_eq!(app.session.as_ref().unwrap().runner.depth(), DEPTH, "the frame queue is on by default");
        assert!(!app.handle_outcome(Outcome::Pause, Instant::now()));
        assert!(app.session.as_ref().unwrap().paused);
        assert_eq!(app.game_screen.mode, Mode::Paused);
        app.handle_outcome(Outcome::SetQueue(false), Instant::now());
        assert_eq!(app.session.as_ref().unwrap().runner.depth(), 0);
        assert!(!app.settings.frame_queue, "kept in the settings");
        app.handle_outcome(Outcome::SaveState, Instant::now());
        assert!(app.session.as_ref().unwrap().slots.get(1).is_some());
        app.handle_outcome(Outcome::Resume, Instant::now());
        assert!(!app.session.as_ref().unwrap().paused);
        app.render_game(1280, 800, false);
        assert!(app.handle_outcome(Outcome::QuitToLibrary, Instant::now()));
        assert_eq!(app.screen, Screen::Library);
        assert!(!app.quit, "back to the library");
        // --exit-on-quit: Quit ends the program
        let mut app =
            App::with_settings(&cli(&[&rom_s, "--no-audio", "--exit-on-quit", "--no-resume"]), Settings::default(), None).unwrap();
        app.handle_outcome(Outcome::QuitToLibrary, Instant::now());
        assert!(app.quit);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The controller reaches the console only while the game is played.
    #[test]
    fn the_controller_reaches_the_game_only_while_playing() {
        let (dir, rom) = rom_in("buttons");
        let rom_s = rom.to_string_lossy().into_owned();
        let mut settings = Settings::default();
        settings.frame_queue = false;
        let mut app = App::with_settings(&cli(&[&rom_s, "--no-audio", "--no-resume"]), settings, None).unwrap();
        app.render_game(1280, 800, false);
        let held = UiInput { down: vec![minifb::Key::X, minifb::Key::Left], ..UiInput::default() };
        app.update_game(&held, false).unwrap();
        let pad = |app: &mut App| app.session.as_mut().unwrap().runner.with(|c| (c.n64.sys.ports[0].buttons, c.n64.sys.ports[0].stick));
        assert_eq!(pad(&mut app), (crate::input::A, (-80, 0)), "X is A, the left arrow pushes the stick");
        app.handle_outcome(Outcome::Pause, Instant::now());
        app.update_game(&held, false).unwrap();
        app.handle_outcome(Outcome::Resume, Instant::now());
        app.update_game(&UiInput::default(), false).unwrap();
        assert_eq!(pad(&mut app), (0, (0, 0)), "released");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
