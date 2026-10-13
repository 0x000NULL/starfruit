//! `starfruit`: the desktop player. Until M3 only the headless runner exists: it boots the
//! cartridge, runs `--frames` fields and prints the frame hash, optionally dumping the picture.
//!
//! `--headless --frames N [--dump out.png] <rom>`. Exit status: 0 ok, 2 error.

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
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let r = if cli.headless { headless(&cli) } else { Err(anyhow!("the window arrives at M3; use --headless")) };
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
    let n64 = starfruit_test::run(rom, cli.frames)?;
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
