//! Command line and fixed tuning constants.

use clap::Parser;
use std::path::PathBuf;
use std::time::Duration;

/// The product name: window title, settings header, docs.
pub const APP_NAME: &str = "Starfruit";

/// The frontend's picture for slots, thumbnails and the library: the N64 frame filled into a
/// fixed 4:3 256x192, whatever the VI's resolution (`glue::Console::picture`). The game window
/// shows the frame itself, stretched to 4:3 (`screens::game`).
pub const SCREEN_W: usize = crate::glue::PIC_W;
pub const SCREEN_H: usize = crate::glue::PIC_H;
pub const SCREEN: crate::ui::Screen = crate::ui::Screen { w: SCREEN_W as u32, h: SCREEN_H as u32 };

/// The display's field rate: NTSC's 60000/1001 Hz (about 59.94), PAL's 50 Hz. `N64::run_frame`
/// runs one VI field, so this is also the emulated frame rate.
pub fn fps(pal: bool) -> f64 {
    if pal { 50.0 } else { 60_000.0 / 1001.0 }
}

/// One field of wall time.
pub fn frame_period(pal: bool) -> Duration {
    Duration::from_secs_f64(1.0 / fps(pal))
}

/// The audio rate the output runs at (the AI's own rate arrives with M4; silence until then).
pub const AUDIO_RATE: u32 = 44_100;

/// Audio ring buffer capacity (0.25 s); audio-clocked pacing keeps it near 0.05 s.
pub const AUDIO_BUFFERING: crate::audio::Buffering = crate::audio::Buffering { ring_secs: 0.25, target_secs: 0.05 };
/// Maximum relative speed adjustment applied by audio-clocked pacing (+-2%).
pub const AUDIO_PACE_MAX_ADJUST: f64 = 0.02;

/// Title bar refresh interval.
pub const TITLE_REFRESH: Duration = Duration::from_millis(500);
/// Minimum interval between window presents while fast-forwarding.
pub const FAST_FORWARD_PRESENT: Duration = Duration::from_millis(16);

#[derive(Parser, Debug, Clone)]
#[command(name = "starfruit", about = "Starfruit, a Nintendo 64 emulator (Fruit Basket No. 5)", version)]
pub struct Cli {
    /// A cartridge image (.z64, .n64, .v64, or one inside a .zip). Without it the library opens.
    #[arg(value_name = "ROM")]
    pub rom: Option<PathBuf>,
    /// Fixed picture scale (240 lines * N, 4:3) and a window that fits it exactly; default: the
    /// 1280x800 design size with the largest whole-number picture that fits.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=10))]
    pub scale: Option<u32>,
    /// Start the game from save-state slot N (1-8); an empty or unreadable slot boots normally.
    #[arg(long, value_name = "N", requires = "rom", value_parser = clap::value_parser!(u8).range(1..=8))]
    pub slot: Option<u8>,
    /// Start the game from power-on, without the resume point. The resume point is kept;
    /// quitting this run replaces it as usual.
    #[arg(long, requires = "rom")]
    pub no_resume: bool,
    /// Borderless window covering the display, for this run only (nothing is saved).
    #[arg(long, conflicts_with = "scale")]
    pub fullscreen: bool,
    /// The pause menu's Quit exits the program (code 0) instead of returning to the library.
    #[arg(long)]
    pub exit_on_quit: bool,
    /// Extra library folder (repeatable). The folder of a cartridge given on the command line is
    /// always included.
    #[arg(long, value_name = "DIR")]
    pub library: Vec<PathBuf>,
    /// Do not open an audio device; pacing uses the wall clock only.
    #[arg(long)]
    pub no_audio: bool,
    /// Open the audio device but output silence.
    #[arg(long)]
    pub mute: bool,
    /// Run N fields as fast as possible, print the speed, the field-time percentiles, the
    /// frame-queue misses and the frame hash, then exit.
    #[arg(long, value_name = "N")]
    pub bench: Option<u32>,
    /// With --bench: take the framebuffer window each field instead of the TV picture the
    /// desktop shows by default (Settings › Picture).
    #[arg(long)]
    pub framebuffer_picture: bool,
    /// With --bench: write each field's profile as CSV (field, ms, CPU instructions stepped and
    /// idle-skipped, RSP instructions, RDP worker busy ms, ms waited on the worker).
    #[arg(long, value_name = "CSV")]
    pub bench_dump: Option<std::path::PathBuf>,
    /// Bench / headless: run the RDP on the emulation thread (no worker).
    #[arg(long)]
    pub serial: bool,
    /// Disable frame pacing: run as fast as the host allows.
    #[arg(long)]
    pub fullspeed: bool,
    /// Quit after N emulated fields (automated smoke tests).
    #[arg(long, hide = true, value_name = "N")]
    pub exit_after: Option<u64>,
    /// Run without a window: `--frames` fields, then print the frame hash (starfruit-test's).
    #[arg(long)]
    pub headless: bool,
    /// Fields to run headless.
    #[arg(long, default_value_t = 60)]
    pub frames: u32,
    /// Headless: write the picture of the last field as a PNG at its native size.
    #[arg(long, value_name = "PNG")]
    pub dump: Option<PathBuf>,
    /// Headless: write the sound as the player plays it (16-bit stereo at `AUDIO_RATE`) as a WAV.
    #[arg(long, value_name = "WAV")]
    pub audio_out: Option<PathBuf>,
    /// Headless / bench: an input script (`[[press]]` tables, see `input_script`).
    #[arg(long, value_name = "TOML")]
    pub input: Option<PathBuf>,
}

impl Cli {
    /// The command-line game picks up where the last session quit: not when it starts from a
    /// slot, nor with `--no-resume`.
    pub fn offers_resume(&self) -> bool {
        self.slot.is_none() && !self.no_resume
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_is_the_field_rate() {
        assert!((fps(false) - 59.94).abs() < 1e-3, "{}", fps(false));
        assert_eq!(fps(true), 50.0);
        for pal in [false, true] {
            assert!((frame_period(pal).as_secs_f64() - 1.0 / fps(pal)).abs() < 1e-9);
        }
        assert_eq!(SCREEN, crate::ui::Screen { w: 256, h: 192 });
    }

    #[test]
    fn slot_flag_needs_a_rom_and_a_slot_in_range() {
        let cli = Cli::try_parse_from(["starfruit", "--slot", "3", "game.z64"]).unwrap();
        assert_eq!(cli.slot, Some(3));
        assert_eq!(Cli::try_parse_from(["starfruit", "game.z64"]).unwrap().slot, None);
        // Slot 9 is the resume point: the launcher can never ask for it.
        for bad in ["0", "9", "x"] {
            assert!(Cli::try_parse_from(["starfruit", "--slot", bad, "game.z64"]).is_err(), "--slot {bad}");
        }
        assert!(Cli::try_parse_from(["starfruit", "--slot", "2"]).is_err());
    }

    #[test]
    fn no_resume_needs_a_rom_and_turns_the_resume_offer_off() {
        assert!(Cli::try_parse_from(["starfruit", "game.z64"]).unwrap().offers_resume());
        let cli = Cli::try_parse_from(["starfruit", "game.z64", "--no-resume"]).unwrap();
        assert!(cli.no_resume && !cli.offers_resume());
        assert!(!Cli::try_parse_from(["starfruit", "--slot", "2", "game.z64"]).unwrap().offers_resume());
        let cli = Cli::try_parse_from(["starfruit", "game.z64", "--no-resume", "--fullscreen", "--exit-on-quit"]).unwrap();
        assert!(cli.fullscreen && cli.exit_on_quit && !cli.offers_resume());
        assert!(Cli::try_parse_from(["starfruit", "--no-resume"]).is_err());
    }

    #[test]
    fn couch_flags_parse() {
        let cli = Cli::try_parse_from(["starfruit", "game.z64", "--fullscreen", "--exit-on-quit", "--slot", "1"]).unwrap();
        assert!(cli.fullscreen && cli.exit_on_quit);
        assert!(Cli::try_parse_from(["starfruit", "game.z64", "--fullscreen", "--scale", "3"]).is_err());
    }

    #[test]
    fn headless_command_line_parses() {
        let c = Cli::parse_from(["starfruit", "--headless", "--frames", "60", "--dump", "out.png", "--audio-out", "out.wav", "game.z64"]);
        assert!(c.headless);
        assert_eq!(c.frames, 60);
        assert_eq!(c.dump, Some(PathBuf::from("out.png")));
        assert_eq!(c.audio_out, Some(PathBuf::from("out.wav")));
        assert_eq!(c.rom, Some(PathBuf::from("game.z64")));
        let c = Cli::parse_from(["starfruit", "--bench", "1200", "--serial", "game.z64"]);
        assert_eq!((c.bench, c.serial, c.headless), (Some(1200), true, false));
    }
}
