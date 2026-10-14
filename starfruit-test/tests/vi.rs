//! M7: the VI's TV picture (`N64::vi_output`): the framebuffer placed by H_VIDEO/V_VIDEO and
//! scaled by X/Y_SCALE in the standard's visible area. tests/golden.toml `[vi]` holds
//! `"<run>-<name>@<field>" = "<hash>"`, reviewed from a contact sheet:
//! `imagesize-*` runs rasky's n64-vi-imagesize with `tests/input/imagesize.toml` (each window edge
//! moved, into the overscan too), `hello-*` Starfruit's hello.z64.
//!
//! `STARFRUIT_VI_OUT=<dir>` writes each checkpoint's picture there as `<key>.png`.

use starfruit_test::input::{InputScript, run_with_input};
use starfruit_test::{frame_hash, open, repo_root, tests_dir, write_png};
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
    run_with_input(&mut n64, script, 0, end, |field, n64| {
        for (name, at, want) in &mine {
            if *at != field {
                continue;
            }
            let tv = n64.vi_output();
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
    })
    .unwrap();
    problems
}

#[test]
fn vi_pictures() {
    let pins = pins();
    let mut problems = check("hello", repo_root().join("tests/roms/bin/hello.z64"), &InputScript::default(), &pins);
    if let Some(dir) = tests_dir() {
        let script = InputScript::load(&repo_root().join("tests/input/imagesize.toml")).unwrap();
        problems.extend(check("imagesize", dir.join("imagesize/imagesize.z64"), &script, &pins));
    }
    assert!(problems.is_empty(), "VI pictures:\n{}", problems.join("\n"));
}
