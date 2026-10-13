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
    // The save chip is not in the state; a restart reads it from disk, as here.
    assert!(b.set_save_ram(a.save_ram()));
    b.load_state(&state).unwrap();
    for _ in 0..after {
        a.run_frame();
        b.run_frame();
    }
    assert_eq!(a.save_ram(), b.save_ram(), "{}: the save chips differ", path.display());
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

/// Loading a state never rolls the save chip back: the EEPROM written after the state was taken
/// survives the load.
#[test]
fn load_keeps_the_save() {
    let Some(dir) = roms_dir() else { return };
    let path = dir.join("Super Mario 64 (USA).z64");
    let mut n = N64::new(open(&path).unwrap(), true);
    for _ in 0..60 {
        n.run_frame();
    }
    let state = n.save_state();
    let mut save = n.save_ram().to_vec();
    assert_eq!(save.len(), 512);
    save[100] ^= 0x5A;
    assert!(n.set_save_ram(&save));
    n.load_state(&state).unwrap();
    assert_eq!(n.save_ram(), &save[..]);
    assert!(!n.set_save_ram(&save[..8]), "a save of the wrong size is refused");
}
