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
