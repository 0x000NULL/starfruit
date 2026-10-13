//! The exit titles' pinned frames (M2: Super Mario 64 and Ocarina of Time title screens),
//! reviewed from a contact sheet. tests/golden.toml `[titles]` holds
//! `"<file in STARFRUIT_ROMS>@<fields>" = "<hash>"`. Commercial carts are never committed: the
//! test skips when STARFRUIT_ROMS is unset, and it only reads the carts.

use starfruit_test::{frame_hash, open, repo_root, roms_dir};

#[test]
fn titles() {
    let Some(dir) = roms_dir() else { return };
    let text = std::fs::read_to_string(repo_root().join("tests/golden.toml")).unwrap();
    let mut inside = false;
    let mut pins = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[titles]";
        } else if inside && let Some((k, v)) = line.split_once('=') {
            let key = k.trim().trim_matches('"');
            let (file, fields) = key.rsplit_once('@').expect("title pins are \"file@fields\"");
            let hash = u64::from_str_radix(v.trim().trim_matches('"'), 16).unwrap();
            pins.push((file.to_string(), fields.parse::<u32>().unwrap(), hash));
        }
    }
    assert!(!pins.is_empty(), "no [titles] pins");
    let problems: Vec<String> = std::thread::scope(|s| {
        let handles: Vec<_> = pins
            .iter()
            .map(|(file, fields, want)| {
                let path = dir.join(file);
                s.spawn(move || {
                    let mut n64 = starfruit_core::N64::new(open(&path).unwrap(), true);
                    for _ in 0..*fields {
                        n64.run_frame();
                    }
                    let got = frame_hash(&n64.frame());
                    (got != *want).then(|| format!("{file}@{fields}: frame {got:016x}, golden {want:016x}"))
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().unwrap()).collect()
    });
    assert!(problems.is_empty(), "titles:\n{}", problems.join("\n"));
}

/// The fast paths (fetch-page cache, idle fast path) against the reference interpreter, in
/// lockstep on the exit titles: the same frame every 60 fields and the same CPU and RSP state at
/// the end.
#[test]
fn fast_matches_reference() {
    let Some(dir) = roms_dir() else { return };
    let titles = ["Super Mario 64 (USA).z64", "Legend of Zelda, The - Ocarina of Time (USA) (Rev 2).z64"];
    let problems: Vec<String> = std::thread::scope(|s| {
        let handles: Vec<_> = titles
            .iter()
            .map(|file| {
                let path = dir.join(file);
                s.spawn(move || {
                    let mut fast = starfruit_core::N64::new(open(&path).unwrap(), true);
                    let mut reference = starfruit_core::N64::new(open(&path).unwrap(), true);
                    fast.set_reference(false);
                    reference.set_reference(true);
                    for field in 1..=1200 {
                        fast.run_frame();
                        reference.run_frame();
                        if field % 60 == 0 && frame_hash(&fast.frame()) != frame_hash(&reference.frame()) {
                            return Some(format!("{file}: frames differ at field {field}"));
                        }
                    }
                    let state = |n: &starfruit_core::N64| {
                        (n.cpu.retired, n.cpu.pc, n.cpu.cop0.count, n.cpu.cop0.random, n.sys.cycles, n.rsp.retired)
                    };
                    (state(&fast) != state(&reference))
                        .then(|| format!("{file}: state {:?} against reference {:?}", state(&fast), state(&reference)))
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().unwrap()).collect()
    });
    assert!(problems.is_empty(), "fast paths:\n{}", problems.join("\n"));
}
