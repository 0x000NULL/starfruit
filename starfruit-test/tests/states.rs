//! Save states round-trip (M3): save mid-run, keep running, load the state into a fresh machine
//! and run it as far; both must reach the same frame and the same CPU/RSP state. On Starfruit's
//! own ROMs, a krom RDP ROM (the RSP and RDP busy), and the exit titles when STARFRUIT_ROMS is set.

use starfruit_core::N64;
use starfruit_test::{frame_hash, open, repo_root, roms_dir, tests_dir};
use std::path::Path;

fn round_trip(path: &Path, before: u32, after: u32) {
    let mut a = N64::new(open(path).unwrap(), true);
    for _ in 0..before {
        a.run_frame();
    }
    let state = a.save_state();
    let mut b = N64::new(open(path).unwrap(), true);
    b.load_state(&state).unwrap();
    for _ in 0..after {
        a.run_frame();
        b.run_frame();
    }
    let at = |n: &N64| (frame_hash(&n.frame()), n.cpu.pc, n.cpu.retired, n.cpu.cop0.count, n.rsp.retired, n.sys.cycles, n.frames);
    assert_eq!(at(&a), at(&b), "{}: the loaded state ran differently", path.display());
    // The state of the loaded machine saves to the same bytes as the original's.
    assert!(a.save_state() == b.save_state(), "{}: states differ after the same run", path.display());
}

#[test]
fn own_roms() {
    round_trip(&repo_root().join("tests/roms/bin/hello.z64"), 30, 30);
}

#[test]
fn rdp_rom() {
    let Some(dir) = tests_dir() else { return };
    let rom = dir.join("krom/RDPTest/RSP/RDPTestRSP.N64");
    round_trip(&rom, 20, 40);
}

#[test]
fn titles() {
    let Some(dir) = roms_dir() else { return };
    std::thread::scope(|s| {
        s.spawn(|| round_trip(&dir.join("Super Mario 64 (USA).z64"), 300, 300));
        s.spawn(|| round_trip(&dir.join("Legend of Zelda, The - Ocarina of Time (USA) (Rev 2).z64"), 900, 300));
    });
}
