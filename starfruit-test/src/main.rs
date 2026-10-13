//! `starfruit-test`: load a cartridge headless and report on it.
//! Exit status: 0 pass, 1 a check failed, 2 error (bad image, I/O).
//!
//! M0 in progress: `--boot` prints the cartridge line; running frames arrives with the boot HLE.

use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(about = "Starfruit's headless test harness")]
struct Args {
    /// A cartridge image (.z64, .n64, .v64, or one of them in a .zip).
    image: PathBuf,
    /// Print the cartridge line and exit.
    #[arg(long)]
    boot: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let cart = match starfruit_test::open(&args.image) {
        Ok(cart) => cart,
        Err(e) => {
            eprintln!("starfruit-test: {e:#}");
            return ExitCode::from(2);
        }
    };
    println!("{}", cart.describe());
    if args.boot {
        return ExitCode::SUCCESS;
    }
    eprintln!("starfruit-test: running frames is not implemented yet (M0)");
    ExitCode::from(2)
}
