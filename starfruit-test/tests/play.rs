//! M3's exit, on Super Mario 64 (runs when STARFRUIT_ROMS is set): the game plays from scripted
//! input (`tests/input/`), its EEPROM save survives a restart, and a save state taken mid-play
//! round-trips. The frames it shows are pinned in tests/golden.toml `[play]` (reviewed
//! from a contact sheet); `STARFRUIT_PLAY_OUT=<dir>` writes them as PNGs there, for
//! review (never into the repository: they are game pictures).

use starfruit_core::N64;
use starfruit_test::input::{InputScript, run_with_input};
use starfruit_test::{frame_hash, open, repo_root, roms_dir, write_png};
use std::path::{Path, PathBuf};

const SM64: &str = "Super Mario 64 (USA).z64";

/// The `[play]` pin of `<run>@<field>` (a `-loaded` run shares its run's pins).
fn pin(run: &str, field: u32) -> Option<u64> {
    let text = std::fs::read_to_string(repo_root().join("tests/golden.toml")).unwrap();
    let key = format!("\"{}@{field}\"", run.trim_end_matches("-loaded"));
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[play]";
        } else if inside
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            return Some(u64::from_str_radix(v.trim().trim_matches('"'), 16).unwrap());
        }
    }
    None
}

fn script(name: &str) -> InputScript {
    InputScript::load(&repo_root().join("tests/input").join(name)).unwrap()
}

/// A fresh SM64 with `save` in its EEPROM (`None`: a blank chip).
fn boot(rom: &Path, save: Option<&[u8]>) -> N64 {
    let mut n = N64::new(open(rom).unwrap(), true);
    if let Some(s) = save {
        assert!(n.set_save_ram(s));
    }
    n
}

/// Runs `n` from `start` to `end` with `script`, writing the frame at each field of `shots` as
/// `<name>-<field>.png` when STARFRUIT_PLAY_OUT is set. Returns those frames' hashes.
fn play(n: &mut N64, s: &InputScript, start: u32, end: u32, name: &str, shots: &[u32]) -> Vec<(u32, u64)> {
    let out = std::env::var_os("STARFRUIT_PLAY_OUT").map(PathBuf::from);
    let mut hashes = Vec::new();
    run_with_input(n, s, start, end, |f, n| {
        if shots.contains(&f) {
            let frame = n.frame();
            hashes.push((f, frame_hash(&frame)));
            if let Some(dir) = &out {
                std::fs::create_dir_all(dir).unwrap();
                write_png(&frame, &dir.join(format!("{name}-{f}.png"))).unwrap();
            }
        }
    })
    .unwrap();
    for &(f, h) in &hashes {
        println!("{name} @{f}: {h:016x}");
        let want = pin(name, f).unwrap_or_else(|| panic!("no [play] pin for {name}@{f}"));
        assert_eq!(h, want, "{name}@{f}: frame {h:016x}, golden {want:016x}");
    }
    hashes
}

#[test]
fn the_eeprom_survives_a_restart() {
    let Some(dir) = roms_dir() else { return };
    let rom = dir.join(SM64);
    // power-on with a blank chip: SM64 formats it as it boots
    let mut first = boot(&rom, None);
    play(&mut first, &script("sm64-sound-mono.toml"), 0, 1150, "sound", &[760, 950, 1150]);
    let mono = first.save_ram().to_vec();
    assert_eq!(mono.len(), 512);
    // the same boot without the choice leaves another save: MONO is in the chip
    let mut plain = boot(&rom, None);
    play(&mut plain, &script("sm64-title-to-file-select.toml"), 0, 1150, "plain", &[]);
    assert_ne!(plain.save_ram(), &mono[..], "choosing MONO wrote the EEPROM");
    // restart with the chip as the file left it: the file select says MONO, unlike a blank chip's
    let mut again = boot(&rom, Some(&mono));
    let kept = play(&mut again, &script("sm64-title-to-file-select.toml"), 0, 800, "restart", &[800]);
    let mut blank = boot(&rom, Some(plain.save_ram()));
    let fresh = play(&mut blank, &script("sm64-title-to-file-select.toml"), 0, 800, "restart-stereo", &[800]);
    assert_ne!(kept, fresh, "the restart reads the saved sound mode back");
    assert_eq!(again.save_ram(), &mono[..], "and does not need to write it again");
}

#[test]
fn mario_runs_with_the_stick_and_a_state_round_trips() {
    let Some(dir) = roms_dir() else { return };
    let rom = dir.join(SM64);
    let s = script("sm64-play.toml");
    let mut n = boot(&rom, None);
    play(&mut n, &s, 0, 3700, "play", &[3600, 3640, 3700]);
    let state = n.save_state();
    let ran = play(&mut n, &s, 3700, 3780, "play", &[3760, 3780]);
    // the state, loaded into a fresh machine, plays on to the same fields
    let mut b = boot(&rom, None);
    b.load_state(&state).unwrap();
    assert!(b.set_save_ram(n.save_ram()) || n.save_ram().is_empty());
    let again = play(&mut b, &s, 3700, 3780, "play-loaded", &[3760, 3780]);
    assert_eq!(ran, again, "the loaded state plays the same");
    assert_eq!((n.cpu.pc, n.frames), (b.cpu.pc, b.frames));
}
