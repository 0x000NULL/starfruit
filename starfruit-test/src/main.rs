//! `starfruit-test`: boot a cartridge headless, run N frames, hash or dump the picture.
//! Exit status: 0 pass, 1 a check failed (`--expect`), 2 error (bad image, I/O).

use anyhow::{Result, bail};
use clap::Parser;
use starfruit_core::cpu::disasm::disasm;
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
    /// Frames (VI fields) to run.
    #[arg(long, default_value_t = 60)]
    frames: u32,
    /// Write the final picture as a PNG.
    #[arg(long)]
    png: Option<PathBuf>,
    /// Write the VI's TV picture (`N64::vi_output`) as a PNG and print its hash.
    #[arg(long, value_name = "PNG")]
    vi: Option<PathBuf>,
    /// Expected frame hash (16 hex digits); a mismatch exits 1.
    #[arg(long)]
    expect: Option<String>,
    /// Print what the guest logged through ISViewer at the end.
    #[arg(long)]
    tty: bool,
    /// Trace the last N instructions before the end (pc and disassembly).
    #[arg(long)]
    trace: Option<usize>,
    /// With --trace: stop as soon as the pc (low 32 bits) enters LO-HI (hex, HI exclusive).
    #[arg(long, value_name = "LO-HI")]
    stop_pc: Option<String>,
    /// Compare the final picture with this reference PNG (prints how many pixels differ).
    #[arg(long, value_name = "PNG")]
    reference: Option<PathBuf>,
    /// With --reference: the per-channel difference allowed (default 0).
    #[arg(long, default_value_t = 0)]
    tolerance: u8,
    /// With --reference: write where the pictures differ (red) as a PNG.
    #[arg(long, value_name = "PNG")]
    diff: Option<PathBuf>,
    /// Print the krom verdict (PASS/FAIL words on screen), with the fetched krom tree here.
    #[arg(long)]
    krom: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("starfruit-test: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool> {
    let args = Args::parse();
    let cart = starfruit_test::open(&args.image)?;
    println!("{}", cart.describe());
    if args.boot {
        return Ok(true);
    }
    let mut n64 = starfruit_core::N64::new(cart, true);
    let mut ring: std::collections::VecDeque<(u64, u32)> = Default::default();
    let stop = match &args.stop_pc {
        None => None,
        Some(r) => {
            let parse = |x: &str| u32::from_str_radix(x.trim_start_matches("0x"), 16);
            match r.split_once('-').map(|(a, b)| (parse(a), parse(b))) {
                Some((Ok(lo), Ok(hi))) => Some(lo..hi),
                _ => bail!("--stop-pc wants LO-HI in hex"),
            }
        }
    };
    let mut stopped = false;
    // With --vi: the TV picture of the field before the last, for the interlace weave.
    let mut prev_tv = starfruit_core::Frame { width: 0, height: 0, rgba: Vec::new() };
    for i in 0..args.frames {
        if stopped {
            break;
        }
        if args.vi.is_some() && i + 1 == args.frames {
            prev_tv = n64.vi_output();
        }
        match args.trace {
            None => n64.run_frame(),
            Some(n) => {
                n64.sys.frame_done = false;
                let limit = n64.sys.cycles + 2 * starfruit_core::system::CYCLES_PER_FRAME_PAL;
                while !n64.sys.frame_done && n64.sys.cycles < limit {
                    let pc = n64.cpu.pc;
                    if stop.as_ref().is_some_and(|r| r.contains(&(pc as u32))) {
                        println!("stopped: pc {:08x} in --stop-pc", pc as u32);
                        stopped = true;
                        break;
                    }
                    let op = peek(&mut n64, pc);
                    if ring.len() == n {
                        ring.pop_front();
                    }
                    ring.push_back((pc, op));
                    n64.step();
                }
                n64.frames += 1;
            }
        }
    }
    for (pc, op) in &ring {
        println!("{:08x}  {:08x}  {}", *pc as u32, op, disasm(*op, *pc as u32));
    }
    if args.tty {
        print!("{}", n64.tty());
    }
    let frame = n64.frame();
    let hash = starfruit_test::frame_hash(&frame);
    println!("frame {} {}x{} {:016x} pc {:08x}", n64.frames, frame.width, frame.height, hash, n64.cpu.pc as u32);
    if let Some(k) = &args.krom {
        println!("verdict {:?}", starfruit_test::krom::Reader::new(k)?.verdict(&frame));
    }
    if let Some(r) = &args.reference {
        let want = starfruit_test::read_png(r)?;
        let (n, of, diff) = starfruit_test::compare(&frame, &want, args.tolerance);
        println!("reference: {n} of {of} pixels differ ({}x{} against {}x{})", frame.width, frame.height, want.width, want.height);
        if let Some(d) = &args.diff {
            starfruit_test::write_png(&diff, d)?;
        }
    }
    if let Some(p) = &args.png {
        starfruit_test::write_png(&frame, p)?;
    }
    if let Some(p) = &args.vi {
        let tv = n64.vi_output_weave(&prev_tv);
        let ctrl = n64.sys.vi.regs[starfruit_core::system::vi_reg::CTRL];
        println!("vi {}x{} {:016x} ctrl {ctrl:08x}", tv.width, tv.height, starfruit_test::frame_hash(&tv));
        starfruit_test::write_png(&tv, p)?;
    }
    if let Some(e) = &args.expect {
        let Ok(want) = u64::from_str_radix(e, 16) else { bail!("--expect wants 16 hex digits") };
        if want != hash {
            eprintln!("starfruit-test: frame hash {hash:016x}, expected {want:016x}");
            return Ok(false);
        }
    }
    Ok(true)
}

/// The instruction word at a kseg0/kseg1 or DMEM pc, for traces (0 elsewhere).
fn peek(n64: &mut starfruit_core::N64, pc: u64) -> u32 {
    use starfruit_core::cpu::{Bus, Size};
    let v = pc as u32;
    if v >> 29 == 4 || v >> 29 == 5 { n64.sys.read(v & 0x1FFF_FFFF, Size::Word).map_or(0, |x| x as u32) } else { 0 }
}
