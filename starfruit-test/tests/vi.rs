//! M7: the VI's TV picture (`N64::vi_output`): the framebuffer placed by H_VIDEO/V_VIDEO and
//! scaled by X/Y_SCALE in the standard's visible area. tests/golden.toml `[vi]` holds
//! `"<run>-<name>@<field>" = "<hash>"`, reviewed from a contact sheet:
//! `imagesize-*` runs rasky's n64-vi-imagesize with `tests/input/imagesize.toml` (each window edge
//! moved, into the overscan too), `hello-*` Starfruit's hello.z64, `interlace-*` Starfruit's
//! interlace.z64 (640x480 interlaced: even lines Paper, odd lines Ink; the pictures are woven
//! field by field as the desktop shows them, `N64::vi_output_weave`).
//!
//! `STARFRUIT_VI_OUT=<dir>` writes each checkpoint's picture there as `<key>.png`.

use starfruit_test::input::{InputScript, run_with_input};
use starfruit_test::{frame_hash, open, repo_root, roms_dir, tests_dir, write_png};
use std::path::PathBuf;

fn pins() -> Vec<(String, u32, Option<u64>)> {
    let text = std::fs::read_to_string(repo_root().join("tests/golden.toml")).unwrap();
    let mut inside = false;
    let mut pins = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[vi]";
        } else if inside && let Some((k, v)) = line.split_once('=') {
            let key = k.trim().trim_matches('"');
            let (name, field) = key.rsplit_once('@').expect("vi pins are \"run-name@field\"");
            let v = v.trim().trim_matches('"');
            let hash = (!v.is_empty()).then(|| u64::from_str_radix(v, 16).unwrap());
            pins.push((name.to_string(), field.parse().unwrap(), hash));
        }
    }
    pins
}

/// Runs `rom` with `script` to the last of `run`'s checkpoints; returns the problems.
fn check(run: &str, rom: PathBuf, script: &InputScript, pins: &[(String, u32, Option<u64>)]) -> Vec<String> {
    let mine: Vec<_> = pins.iter().filter(|(n, _, _)| n.split('-').next() == Some(run)).collect();
    assert!(!mine.is_empty(), "no [vi] pins for {run}");
    let end = mine.iter().map(|p| p.1).max().unwrap();
    let out = std::env::var_os("STARFRUIT_VI_OUT").map(PathBuf::from);
    let mut n64 = starfruit_core::N64::new(open(&rom).unwrap(), true);
    let mut problems = Vec::new();
    let mut prev = starfruit_core::Frame { width: 0, height: 0, rgba: Vec::new() };
    run_with_input(&mut n64, script, 0, end, |field, n64| {
        let tv = n64.vi_output_weave(&prev);
        for (name, at, want) in &mine {
            if *at != field {
                continue;
            }
            let got = frame_hash(&tv);
            eprintln!("{name}@{at}: {got:016x}");
            if let Some(dir) = &out {
                write_png(&tv, &dir.join(format!("{name}@{at}.png"))).unwrap();
            }
            match want {
                Some(w) if *w == got => {}
                Some(w) => problems.push(format!("{name}@{at}: {got:016x}, golden {w:016x}")),
                None => problems.push(format!("{name}@{at}: not pinned ({got:016x})")),
            }
        }
        prev = tv;
    })
    .unwrap();
    problems
}

#[test]
fn vi_pictures() {
    let pins = pins();
    let mut problems = check("hello", repo_root().join("tests/roms/bin/hello.z64"), &InputScript::default(), &pins);
    problems.extend(check("interlace", repo_root().join("tests/roms/bin/interlace.z64"), &InputScript::default(), &pins));
    if let Some(dir) = tests_dir() {
        let script = InputScript::load(&repo_root().join("tests/input/imagesize.toml")).unwrap();
        problems.extend(check("imagesize", dir.join("imagesize/imagesize.z64"), &script, &pins));
    }
    assert!(problems.is_empty(), "VI pictures:\n{}", problems.join("\n"));
}

/// The interlace ROM reads VI_V_CURRENT's field bit at the start of 8 fields in a row: it must
/// alternate.
#[test]
fn the_field_bit_alternates() {
    let mut n64 = starfruit_core::N64::new(open(&repo_root().join("tests/roms/bin/interlace.z64")).unwrap(), true);
    for _ in 0..30 {
        n64.run_frame();
    }
    let bits: Vec<char> = n64.tty().lines().filter_map(|l| l.strip_prefix("field ")).filter_map(|l| l.chars().last()).collect();
    assert_eq!(bits.len(), 8, "{}", n64.tty());
    assert!(bits.windows(2).all(|w| w[0] != w[1]), "the field bit does not alternate: {bits:?}");
}

/// The fast TV picture (`vi::output`: sample tables, each source row decoded once) is bit for bit
/// the reference path's (`vi::output_reference`), field by field: on hello, interlace and
/// imagesize (every window edge and scale), and on Super Mario 64 past field 534, where its VI
/// switches to resampling (when STARFRUIT_ROMS is set).
#[test]
fn the_fast_picture_matches_the_reference() {
    let same = |n64: &starfruit_core::N64, what: &str, field: u32| {
        let (fast, slow) = (n64.vi_output(), n64.vi_output_reference());
        assert!(
            fast.width == slow.width && fast.height == slow.height && fast.rgba == slow.rgba,
            "{what}@{field}: the fast TV picture differs from the reference"
        );
    };
    for rom in ["hello", "interlace"] {
        let mut n64 = starfruit_core::N64::new(open(&repo_root().join(format!("tests/roms/bin/{rom}.z64"))).unwrap(), true);
        for field in 1..=90 {
            n64.run_frame();
            same(&n64, rom, field);
        }
    }
    if let Some(dir) = tests_dir() {
        let script = InputScript::load(&repo_root().join("tests/input/imagesize.toml")).unwrap();
        let mut n64 = starfruit_core::N64::new(open(&dir.join("imagesize/imagesize.z64")).unwrap(), true);
        let end = pins().iter().filter(|p| p.0.starts_with("imagesize")).map(|p| p.1).max().unwrap();
        run_with_input(&mut n64, &script, 0, end, |field, n64| same(n64, "imagesize", field)).unwrap();
    }
    if let Some(roms) = roms_dir() {
        let mut n64 = starfruit_core::N64::new(open(&roms.join("Super Mario 64 (USA).z64")).unwrap(), true);
        for field in 1..=600 {
            n64.run_frame();
            if field >= 500 {
                same(&n64, "sm64", field);
            }
        }
    }
}
