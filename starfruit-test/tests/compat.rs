//! M5's exit: every exit title reaches its checkpoints (runs when STARFRUIT_ROMS is set). Each
//! `[[title]]` of tests/compat.toml boots its cartridge with a blank save, plays its input script
//! (`tests/input/`: controllers, paks and buttons) and must show the pinned frame at each
//! checkpoint `"<name>@<field>"`; `saves = true` also asks that the game wrote its save chip, and
//! `rumbles = true` that it ran controller 1's Rumble Pak motor.
//! Pins are xxh3 frame hashes, taken only after a contact sheet is reviewed.
//!
//! `STARFRUIT_COMPAT_OUT=<dir>` writes each checkpoint's frame there as `<title>-<name>@<field>.png`
//! (never into the repository: they are game pictures), and with `STARFRUIT_COMPAT_EVERY=N` every
//! Nth field too, to find checkpoints. `STARFRUIT_COMPAT_ONLY=<title>` runs one title.

use starfruit_core::N64;
use starfruit_test::input::{InputScript, run_with_input};
use starfruit_test::{frame_hash, open, repo_root, roms_dir, write_png};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(serde::Deserialize)]
struct Compat {
    title: Vec<Title>,
}

#[derive(serde::Deserialize)]
struct Title {
    name: String,
    rom: String,
    script: String,
    /// The game writes its save chip on the way.
    #[serde(default)]
    saves: bool,
    /// The game runs controller 1's Rumble Pak motor on the way.
    #[serde(default)]
    rumbles: bool,
    /// `"<name>@<field>"` -> the frame's hash (empty: not pinned yet).
    pins: BTreeMap<String, String>,
}

/// A title's checkpoints, by field.
fn checkpoints(t: &Title) -> Vec<(u32, String, Option<u64>)> {
    let mut v: Vec<_> = t
        .pins
        .iter()
        .map(|(k, h)| {
            let (name, field) = k.rsplit_once('@').unwrap_or_else(|| panic!("{}: checkpoint {k} is not <name>@<field>", t.name));
            let field: u32 = field.parse().unwrap_or_else(|_| panic!("{}: bad field in {k}", t.name));
            let hash = (!h.is_empty()).then(|| u64::from_str_radix(h, 16).unwrap_or_else(|_| panic!("{}: bad hash for {k}", t.name)));
            (field, name.to_string(), hash)
        })
        .collect();
    v.sort();
    v
}

/// Plays one title; returns its failures.
fn run(t: &Title, rom: PathBuf) -> Vec<String> {
    let out = std::env::var_os("STARFRUIT_COMPAT_OUT").map(PathBuf::from);
    let every: u32 = std::env::var("STARFRUIT_COMPAT_EVERY").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let script = InputScript::load(&repo_root().join("tests/input").join(&t.script)).unwrap();
    let points = checkpoints(t);
    let end = points.last().map_or(0, |p| p.0);
    let mut n = N64::new(open(&rom).unwrap(), true);
    let (mut wrote_save, mut rumbled) = (false, false);
    let mut failures = Vec::new();
    run_with_input(&mut n, &script, 0, end, |f, n| {
        wrote_save |= n.take_save_dirty();
        rumbled |= n.rumble(0);
        let here: Vec<_> = points.iter().filter(|p| p.0 == f).collect();
        let shot = every > 0 && f % every == 0;
        if here.is_empty() && !shot {
            return;
        }
        let frame = n.frame();
        let hash = frame_hash(&frame);
        if let Some(dir) = &out {
            std::fs::create_dir_all(dir).unwrap();
            for (_, name, _) in &here {
                write_png(&frame, &dir.join(format!("{}-{name}@{f}.png", t.name))).unwrap();
            }
            if shot {
                write_png(&frame, &dir.join(format!("{}-{f:05}.png", t.name))).unwrap();
            }
        }
        for (_, name, want) in here {
            println!("{} {name}@{f}: {hash:016x}", t.name);
            match want {
                Some(w) if *w == hash => {}
                Some(w) => failures.push(format!("{} {name}@{f}: frame {hash:016x}, golden {w:016x}", t.name)),
                None => failures.push(format!("{} {name}@{f}: not pinned ({hash:016x})", t.name)),
            }
        }
    })
    .unwrap();
    if t.saves && !wrote_save {
        failures.push(format!("{}: the game never wrote its save chip", t.name));
    }
    if t.rumbles && !rumbled {
        failures.push(format!("{}: the game never ran the Rumble Pak", t.name));
    }
    failures
}

#[test]
fn every_exit_title_reaches_its_checkpoints() {
    let Some(dir) = roms_dir() else { return };
    let text = std::fs::read_to_string(repo_root().join("tests/compat.toml")).unwrap();
    let compat: Compat = toml::from_str(&text).unwrap();
    let only = std::env::var("STARFRUIT_COMPAT_ONLY").ok();
    let titles: Vec<_> = compat.title.iter().filter(|t| only.as_deref().is_none_or(|o| o == t.name)).collect();
    assert!(!titles.is_empty(), "no title to run");
    let failures: Vec<String> = std::thread::scope(|s| {
        let runs: Vec<_> = titles.iter().map(|t| s.spawn(|| run(t, dir.join(&t.rom)))).collect();
        runs.into_iter().flat_map(|r| r.join().unwrap()).collect()
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
