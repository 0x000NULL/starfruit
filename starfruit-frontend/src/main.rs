//! `starfruit`: the desktop player. Until M3 only the headless runner exists: it boots the
//! cartridge, runs `--frames` fields and prints the frame hash, optionally dumping the picture.
//!
//! `--headless --frames N [--dump out.png] [--serial] <rom>`. `--bench N <rom>` measures the core's speed
//! in one line, as the siblings' benches do: `bench <title> fields=N fps=F speed=Sx worst=Wms
//! worst60=Wms p50=Wms p90=Wms p99=Wms p999=Wms misses_q1=M misses_q2=M misses_q3=M
//! slack_q2=Sms hash=H` (worst60 and the percentiles over fields 61..N; the VI picture is taken
//! every field, as when playing). The misses are the frame-queue gate (2026-10-13),
//! simulated from the measured field costs (`queue`): a 59.94 Hz presenter with Q fields of lead.
//! Exit status: 0 ok, 2 error.

use anyhow::{Result, anyhow};
use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "starfruit", about = "Starfruit, a Nintendo 64 emulator")]
struct Cli {
    /// A cartridge image (.z64, .n64, .v64, or one of them in a .zip).
    rom: Option<PathBuf>,
    /// Run without a window.
    #[arg(long)]
    headless: bool,
    /// Frames to run headless.
    #[arg(long, default_value_t = 60)]
    frames: u32,
    /// Write the last frame as a PNG (headless).
    #[arg(long)]
    dump: Option<PathBuf>,
    /// Run N fields unpaced and print the speed line (scripts/bench-m8.sh).
    #[arg(long, value_name = "N")]
    bench: Option<u32>,
    /// Run the RDP on the emulation thread instead of its worker (the frames are the same).
    #[arg(long)]
    serial: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let r = if cli.bench.is_some() {
        bench(&cli)
    } else if cli.headless {
        headless(&cli)
    } else {
        Err(anyhow!("the window arrives at M3; use --headless"))
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("starfruit: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn headless(cli: &Cli) -> Result<()> {
    let rom = cli.rom.as_ref().ok_or_else(|| anyhow!("--headless needs a cartridge image"))?;
    let start = std::time::Instant::now();
    let mut n64 = starfruit_core::N64::new(starfruit_test::open(rom)?, true);
    n64.set_serial_rdp(cli.serial);
    for _ in 0..cli.frames {
        n64.run_frame();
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

/// `--bench N`: N fields unpaced, the picture taken every field, then one line: title, fields,
/// fields per second, speed against NTSC (60), the worst field time (overall and after field
/// 60), the 50th, 90th, 99th and 99.9th percentile field times after field 60, the frame hash.
fn bench(cli: &Cli) -> Result<()> {
    let rom = cli.rom.as_ref().ok_or_else(|| anyhow!("--bench needs a cartridge image"))?;
    let fields = cli.bench.unwrap_or(600);
    let mut n64 = starfruit_core::N64::new(starfruit_test::open(rom)?, true);
    n64.set_serial_rdp(cli.serial);
    let (mut worst, mut worst60) = (0f64, 0f64);
    let mut steady = Vec::with_capacity(fields as usize);
    let t0 = std::time::Instant::now();
    let mut last = t0;
    let mut frame = n64.frame();
    // What each field cost, in seconds (the frame-queue simulation).
    let mut costs = Vec::with_capacity(fields as usize);
    for f in 1..=fields {
        n64.run_frame();
        frame = n64.frame();
        let now = std::time::Instant::now();
        let dt = (now - last).as_secs_f64();
        costs.push(dt);
        worst = worst.max(dt);
        if f > 60 {
            worst60 = worst60.max(dt);
            steady.push(dt);
        }
        last = now;
    }
    let dt = t0.elapsed().as_secs_f64();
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
