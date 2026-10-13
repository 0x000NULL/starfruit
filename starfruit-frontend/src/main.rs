//! `starfruit`: the desktop player. M0 in progress: only the headless runner exists, and it loads
//! the cartridge and reports it; `--frames` and `--dump` run once the boot HLE and VI land.
//!
//! `--headless --frames N [--dump out.png] <rom>`. Exit status: 0 ok, 2 error.

use anyhow::{Result, anyhow, bail};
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
    let cart = starfruit_test::open(rom)?;
    println!("{}", cart.describe());
    if cli.dump.is_some() {
        bail!("--dump needs the VI, which is not implemented yet (M0)");
    }
    Ok(())
}
