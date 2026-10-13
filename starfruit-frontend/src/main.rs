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
    let n64 = starfruit_test::run(rom, cli.frames)?;
    let frame = n64.frame();
    println!("{} frames, {}x{}, hash {:016x}", n64.frames, frame.width, frame.height, starfruit_test::frame_hash(&frame));
    if let Some(p) = &cli.dump {
        starfruit_test::write_png(&frame, p)?;
    }
    Ok(())
}
