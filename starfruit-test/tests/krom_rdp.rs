//! M2's RDP gate: krom's RDP and RDPTest ROMs, plus RSPTest's RSPXBUSRDP, have no PASS/FAIL, only
//! a reference picture that is not hardware ground truth (docs/COMPAT.md "krom RDP"). Each ROM's
//! frame after 60 fields is pinned in tests/golden.toml `[krom_rdp]` after review of
//! a contact sheet of ours beside krom's reference (the label for every difference is in
//! COMPAT). A ROM without a golden, or a golden without a ROM, fails the gate.

use starfruit_test::{frame_hash, open, repo_root, tests_dir};
use std::path::{Path, PathBuf};

const FIELDS: u32 = 60;

fn roms(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            roms(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("n64")) {
            out.push(p);
        }
    }
}

/// tests/golden.toml's `[section]`: `"name" = "hash"` lines.
fn goldens(section: &str) -> Vec<(String, u64)> {
    let text = std::fs::read_to_string(repo_root().join("tests/golden.toml")).unwrap();
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == format!("[{section}]");
        } else if inside && let Some((k, v)) = line.split_once('=') {
            let hash = u64::from_str_radix(v.trim().trim_matches('"'), 16).unwrap();
            out.push((k.trim().trim_matches('"').to_string(), hash));
        }
    }
    out
}

#[test]
fn krom_rdp() {
    let Some(dir) = tests_dir() else { return };
    let krom = dir.join("krom");
    let mut list = Vec::new();
    roms(&krom.join("RDP"), &mut list);
    roms(&krom.join("RDPTest"), &mut list);
    list.push(krom.join("RSPTest/XBUS/RSPXBUSRDP.N64"));
    list.sort();
    assert!(list.len() >= 130, "only {} RDP ROMs", list.len());

    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let chunks: Vec<&[PathBuf]> = list.chunks(list.len().div_ceil(threads)).collect();
    let results: Vec<(String, u64)> = std::thread::scope(|s| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                s.spawn(move || {
                    chunk
                        .iter()
                        .map(|p| {
                            let mut n64 = starfruit_core::N64::new(open(p).unwrap(), true);
                            for _ in 0..FIELDS {
                                n64.run_frame();
                            }
                            (p.file_stem().unwrap().to_string_lossy().into_owned(), frame_hash(&n64.frame()))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });

    let golden = goldens("krom_rdp");
    let mut problems = Vec::new();
    for (name, hash) in &results {
        match golden.iter().find(|(n, _)| n == name) {
            Some((_, want)) if want == hash => {}
            Some((_, want)) => problems.push(format!("{name}: frame {hash:016x}, golden {want:016x}")),
            None => problems.push(format!("{name}: no golden in tests/golden.toml [krom_rdp] (frame {hash:016x})")),
        }
    }
    for (name, _) in &golden {
        if !results.iter().any(|(n, _)| n == name) {
            problems.push(format!("{name}: golden without a ROM"));
        }
    }
    eprintln!("krom RDP: {} ROMs against {} goldens", results.len(), golden.len());
    assert!(problems.is_empty(), "krom RDP:\n{}", problems.join("\n"));
}
