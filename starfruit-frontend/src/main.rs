//! Starfruit: Fruit Basket No. 5, a Nintendo 64 emulator. The desktop player for
//! starfruit-core: minifb window, cpal audio, gilrs gamepads, and the GUI of the Fruit Basket
//! emulators (library, the game window with its pause panel, save states, settings) on the shared
//! `fruit-basket` crates, ported from Fig's.
//!
//! Layout: `app` (screens and the game session), `runner` (the frame queue: emulation on its own
//! thread up to 2 fields ahead of the display), `ui` (basket-ui: window-resolution rendering),
//! `window` (minifb, input snapshot, full screen), `input` (the four controllers: buttons, the
//! stick, which ports are plugged in, rumble), `glue` (starfruit-core behind the generic traits:
//! the 4:3 picture, the cartridge save, the paks),
//! `pixels` (BGR555 and the brand marks), `debug_ui` (hotkeys, register dump, screenshots, title
//! bar), `config` (CLI + constants).
//!
//! `--headless --frames N [--input s.toml] [--dump out.png] [--audio-out out.wav] [--serial] <rom>`
//! runs without a window and prints the frame hash and the speed (`--audio-out`: the sound as the
//! player plays it, through `glue::Console`, 16-bit stereo at `config::AUDIO_RATE`); `--bench N [--input s.toml] <rom>` measures
//! the core's speed in one line: `bench <title> fields=N fps=F speed=Sx worst=Wms worst60=Wms
//! p50=Wms p90=Wms p99=Wms p999=Wms misses_q1=M misses_q2=M misses_q3=M slack_q2=Sms hash=H`
//! (worst60 and the percentiles over fields 61..N; the VI picture is taken every field, as when
//! playing). The misses are the frame-queue gate (2026-10-13), simulated from the measured
//! field costs (`queue`): a 59.94 Hz presenter with Q fields of lead. Exit status: 0 ok, 2 error.
//!
//! Default keys (controller 1): X=A Z=B A=Z Q=L W=R Enter=START I/K/J/L=C-Up/Down/Left/Right, the
//! arrows push the stick (Left Shift: half way). Esc pause; F5 save state; F7 load state; Tab fast
//! forward; F11 full screen; F2 save states; F4 reset; F6 write the save file now; N field step
//! (paused); F10 dump registers; F12 screenshot. Gamepad by position: South=A West=B, left
//! trigger Z, bumpers L/R, North=C-Up East=C-Right right trigger=C-Down Select=C-Left, the left
//! stick is the stick and the right stick the C buttons, D-pad, Start. Keys and pad buttons are
//! rebindable in Settings.
//!
//! Four players: the keyboard and the first gamepad are player 1, the second to fourth gamepads
//! players 2-4 (`gamepad_ports` in the settings file pins pads to players by gilrs UUID, as
//! Crabapple's does; the rest fill the free players in connection order). A controller is
//! plugged into a port while a pad is assigned to it, between fields; port 1 always has one. Every
//! connected controller holds the pak Settings › Controls chooses (`pak`: a Rumble Pak by default,
//! which shakes that player's pad; a Controller Pak; or none). The Expansion Pak (`expansion_pak`,
//! on by default) applies from the next game's start; a save state made with the other setting
//! does not load.
//!
//! The cartridge save (EEPROM) is `<data dir>/starfruit/saves/<rom stem>.eep`
//! (`%APPDATA%\starfruit\saves` on Windows), and each Controller Pak `<rom stem>.mpk` (player 1)
//! or `<rom stem>.p2.mpk` .. `.p4.mpk` beside it. Nothing is written beside the cartridges but the
//! save states the launcher contract names there (`<stem>.sN.state`/`.png`). Loading a state never
//! takes the save file or a Controller Pak back in time.

mod affinity;
mod app;
mod brand;
mod config;
mod debug_ui;
mod glue;
mod input;
mod overlay;
mod pixels;
mod render_tests;
mod runner;
mod screens;
mod settings;
mod sound;
mod window;

// the generic half of the frontend (fruit-basket), under the module names Crabapple uses
use basket_app::{audio, icon, library, pacing, prefs, saves, slots};
use basket_ui as ui;

use anyhow::{Result, anyhow};
use clap::{CommandFactory, FromArgMatches};
use config::Cli;
use starfruit_test::input::InputScript;
use std::process::ExitCode;
use std::time::Instant;

/// macOS: ask the scheduler for the performance cores. The emulation runs on this thread (and
/// the frame queue's), and at the default QoS it can be parked on an efficiency core or preempted
/// for tens of milliseconds. The iOS app's emulation thread does the same.
#[cfg(target_os = "macos")]
fn performance_cores() {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    // SAFETY: plain FFI call on the current thread with constant arguments.
    let r = unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) };
    if r != 0 {
        eprintln!("warning: could not raise the thread's QoS ({r})");
    }
}

fn main() -> ExitCode {
    // Before any thread exists: every thread started later inherits it.
    let cpus = affinity::describe(affinity::pin());
    eprintln!("starfruit: {cpus}");
    #[cfg(target_os = "macos")]
    performance_cores();
    // `--version` shows the CPU choice too (a bug report's first line).
    let version: &'static str = Box::leak(format!("{} ({cpus})", env!("CARGO_PKG_VERSION")).into_boxed_str());
    let cli = match Cli::from_arg_matches(&Cli::command().version(version).get_matches()) {
        Ok(c) => c,
        Err(e) => e.exit(),
    };
    let r = if cli.bench.is_some() {
        bench(&cli)
    } else if cli.headless {
        headless(&cli)
    } else {
        run(&cli)
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("starfruit: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn input_script(cli: &Cli) -> Result<InputScript> {
    Ok(match &cli.input {
        Some(p) => InputScript::load(p)?,
        None => InputScript::default(),
    })
}

/// `--headless`: run the cartridge for `--frames` fields with the input script, print the frame
/// hash and the speed, optionally dump the picture.
fn headless(cli: &Cli) -> Result<()> {
    let rom = cli.rom.as_ref().ok_or_else(|| anyhow!("--headless needs a cartridge image"))?;
    let start = Instant::now();
    let mut n64 = starfruit_core::N64::new(starfruit_test::open(rom)?, true);
    n64.set_serial_rdp(cli.serial);
    let script = input_script(cli)?;
    if let Some(wav) = &cli.audio_out {
        // The frontend's path: each field's sound resampled to AUDIO_RATE, as the player gets it.
        let mut c = glue::Console::new(n64, rom);
        let mut sound = Vec::new();
        for f in 0..cli.frames {
            let (buttons, stick) = script.input(f)?;
            c.set_input(buttons, stick);
            c.run_frame();
            c.drain_audio(&mut sound);
        }
        write_wav(wav, &sound, config::AUDIO_RATE)?;
        let (dry, dropped) = c.sound_gaps();
        println!(
            "{} sound frames ({:.2} s) to {}; {dry} held while the AI was idle, {dropped} dropped",
            sound.len(),
            sound.len() as f64 / config::AUDIO_RATE as f64,
            wav.display()
        );
        n64 = c.n64;
    } else {
        starfruit_test::input::run_with_input(&mut n64, &script, 0, cli.frames, |_, _| {})?;
    }
    let secs = start.elapsed().as_secs_f64();
    let frame = n64.frame();
    println!("{} frames, {}x{}, hash {:016x}", n64.frames, frame.width, frame.height, starfruit_test::frame_hash(&frame));
    // Speed (PROGRESS's table): wall time including the load, fields per second, VR4300 and RSP
    // MIPS.
    println!(
        "{secs:.2} s, {:.1} fields/s, {:.1} MIPS, RSP {:.1} MIPS",
        n64.frames as f64 / secs,
        n64.cpu.retired as f64 / secs / 1e6,
        n64.rsp.retired as f64 / secs / 1e6
    );
    if let Some(p) = &cli.dump {
        starfruit_test::write_png(&frame, p)?;
    }
    Ok(())
}

/// Writes 16-bit stereo PCM `frames` at `rate` Hz as a WAV file.
fn write_wav(path: &std::path::Path, frames: &[[i16; 2]], rate: u32) -> Result<()> {
    let data = (frames.len() * 4) as u32;
    let mut b = Vec::with_capacity(44 + data as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&2u16.to_le_bytes()); // channels
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 4).to_le_bytes()); // bytes a second
    b.extend_from_slice(&4u16.to_le_bytes()); // bytes a frame
    b.extend_from_slice(&16u16.to_le_bytes()); // bits a sample
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for f in frames {
        b.extend_from_slice(&f[0].to_le_bytes());
        b.extend_from_slice(&f[1].to_le_bytes());
    }
    std::fs::write(path, b).map_err(|e| anyhow!("{}: {e}", path.display()))
}

/// `--bench N`: N fields unpaced, the picture taken every field (the TV picture unless
/// `--framebuffer-picture`), then one line: title, fields,
/// fields per second, speed against NTSC (60), the worst field time (overall and after field
/// 60), the 50th, 90th, 99th and 99.9th percentile field times after field 60, the frame-queue
/// misses at Q = 1, 2, 3 and the smallest margin at Q = 2, the frame hash.
fn bench(cli: &Cli) -> Result<()> {
    let rom = cli.rom.as_ref().ok_or_else(|| anyhow!("--bench needs a cartridge image"))?;
    let fields = cli.bench.unwrap_or(600);
    let mut n64 = starfruit_core::N64::new(starfruit_test::open(rom)?, true);
    n64.set_serial_rdp(cli.serial);
    let script = input_script(cli)?;
    let (mut worst, mut worst60) = (0f64, 0f64);
    let mut steady = Vec::with_capacity(fields as usize);
    let t0 = Instant::now();
    let mut last = t0;
    let picture = |n64: &starfruit_core::N64| if cli.framebuffer_picture { n64.frame() } else { n64.vi_output() };
    let mut frame = picture(&n64);
    // What each field cost, in seconds (the frame-queue simulation).
    let mut costs = Vec::with_capacity(fields as usize);
    // --bench-dump: each field's profile, from the counters' deltas.
    let mut dump = String::new();
    let counters = |n64: &starfruit_core::N64| {
        let (busy, wait) = n64.sys.rdp.profile();
        [n64.cpu.retired - n64.cpu.idle_retired, n64.cpu.idle_retired, n64.rsp.retired, busy, wait]
    };
    let mut prev = counters(&n64);
    if cli.bench_dump.is_some() {
        dump.push_str("field,ms,cpu_stepped,cpu_idle,rsp,rdp_busy_ms,rdp_wait_ms
");
    }
    for f in 1..=fields {
        let (buttons, stick) = script.input(f - 1)?;
        n64.set_pad(buttons, stick);
        n64.run_frame();
        frame = picture(&n64);
        let now = Instant::now();
        let dt = (now - last).as_secs_f64();
        costs.push(dt);
        if cli.bench_dump.is_some() {
            let c = counters(&n64);
            let d: Vec<u64> = c.iter().zip(&prev).map(|(a, b)| a - b).collect();
            dump.push_str(&format!(
                "{f},{:.3},{},{},{},{:.3},{:.3}
",
                dt * 1000.0,
                d[0],
                d[1],
                d[2],
                d[3] as f64 / 1e6,
                d[4] as f64 / 1e6
            ));
            prev = c;
        }
        worst = worst.max(dt);
        if f > 60 {
            worst60 = worst60.max(dt);
            steady.push(dt);
        }
        last = now;
    }
    let dt = t0.elapsed().as_secs_f64();
    if let Some(path) = &cli.bench_dump {
        std::fs::write(path, &dump)?;
    }
    steady.sort_by(f64::total_cmp);
    let pct = |p: f64| -> f64 {
        if steady.is_empty() {
            return 0.0;
        }
        let i = ((steady.len() as f64 * p).ceil() as usize).clamp(1, steady.len()) - 1;
        steady[i] * 1000.0
    };
    let misses = |q: usize| queue(&costs, q).0;
    let slack_q2 = queue(&costs, 2).1;
    let title = rom.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    println!(
        "bench {title:?} fields={fields} fps={:.1} speed={:.2}x worst={:.2}ms worst60={:.2}ms p50={:.2}ms p90={:.2}ms p99={:.2}ms p999={:.2}ms misses_q1={} misses_q2={} misses_q3={} slack_q2={:.2}ms hash={:016x}",
        fields as f64 / dt,
        fields as f64 / dt / 60.0,
        worst * 1000.0,
        worst60 * 1000.0,
        pct(0.5),
        pct(0.9),
        pct(0.99),
        pct(0.999),
        misses(1),
        misses(2),
        misses(3),
        slack_q2 * 1000.0,
        starfruit_test::frame_hash(&frame)
    );
    Ok(())
}

/// The presenter's period: 59.94 Hz.
const PERIOD: f64 = 1001.0 / 60_000.0;

/// The frame-queue gate (2026-10-13; the capped recurrence), from what each
/// field cost to emulate (seconds): a presenter shows field i (from 0) at P_i = (i + q) x PERIOD,
/// and emulation may start field i only once field i - q has been shown, so it never banks more
/// than q fields: start_i = max(finish_(i-1), i x PERIOD), finish_i = start_i + cost_i, the first
/// field starting at 0. Returns the misses (finish_i > P_i) and the smallest slack P_i - finish_i.
/// `runner` is this rule running for real.
fn queue(costs: &[f64], q: usize) -> (usize, f64) {
    let (mut finish, mut misses, mut slack) = (0f64, 0, f64::INFINITY);
    for (i, &c) in costs.iter().enumerate() {
        finish = finish.max(i as f64 * PERIOD) + c;
        let due = (i + q) as f64 * PERIOD;
        misses += (finish > due) as usize;
        slack = slack.min(due - finish);
    }
    (misses, slack)
}

/// The windowed player.
fn run(cli: &Cli) -> Result<()> {
    let mut app = app::App::new(cli)?;
    let (w, h) = app.initial_window_size();
    let title = match &app.session {
        Some(s) => s.title(),
        None => config::APP_NAME.to_string(),
    };
    if app.session.is_none() {
        println!("library: {} folder(s)", app.library.folders().len());
    }
    let mut video = if cli.fullscreen { window::Video::new_fullscreen(&title, w, h)? } else { window::Video::new(&title, w, h)? };
    video.set_brand_icon(app::App::cache_dir().as_deref());
    let (vw, vh) = video.size();
    println!("window: {vw}x{vh}{}", if cli.fullscreen { " (fullscreen)" } else { "" });
    let mut pads = basket_app::pads::Gamepads::new(app.settings.ports());
    let mut watch = crate::input::PadWatch::new(app.settings.ports());

    while video.is_open() && !app.quit {
        let polls = pads.poll_ports(&[&app.padmap; crate::input::PORTS]);
        for port in 0..crate::input::PORTS {
            app.pad_axes[port] = pads.axes(port);
            app.pad_masks[port] = polls.get(port).map(|p| p.mask).unwrap_or(0);
        }
        app.pad_connected = watch.connected();
        let input = video.gather_input(&app.keymap, &polls, Instant::now());
        app.update(&input, &video)?;
        if app.quit {
            break;
        }
        if app.fullscreen_request {
            app.fullscreen_request = false;
            let on = !video.is_fullscreen();
            if let Err(e) = video.set_fullscreen(on) {
                eprintln!("full screen: {e:#}");
            }
        }
        if app.settings_dirty {
            app.apply_settings();
            pads.set_ports(app.settings.ports());
            watch.set_ports(app.settings.ports());
        }
        app.render(&mut video)?;
        // the Rumble Paks: every pass, so a pause or a closed game stops the motors
        for (port, strong, weak) in crate::input::rumble_calls(app.rumble()) {
            pads.set_rumble_dual(port, strong, weak);
        }
        app.pace();
    }
    for port in 0..crate::input::PORTS {
        pads.set_rumble_dual(port, 0.0, 0.0);
    }
    let size = video.windowed_size();
    app.shutdown(size);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_banks_at_most_q_fields() {
        // A long run of light fields cannot pay for a 50 ms field at Q = 2: at most 2 x 16.68 ms
        // can be banked, and the heavy field needs more than that beyond its own period.
        let mut costs = vec![0.001; 1000];
        costs.push(0.050);
        assert_eq!(queue(&costs, 2).0, 1);
        assert_eq!(queue(&costs, 3).0, 0);
        // Steady fields within the period never miss, and the slack is q periods less the cost.
        let (m, s) = queue(&[0.010; 100], 2);
        assert_eq!(m, 0);
        assert!((s - (2.0 * PERIOD - 0.010)).abs() < 1e-9);
        // A field over the period with no lead misses.
        assert_eq!(queue(&[0.010, 0.020, 0.010], 1).0, 1);
    }
}
