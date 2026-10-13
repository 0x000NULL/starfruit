//! The fetched test suites (scripts/fetch-tests.*): present at their pins, and every krom test ROM
//! loads as a cartridge. Skipped when STARFRUIT_TESTS_DIR is unset (a failure under
//! STARFRUIT_TESTS_REQUIRED=1, as in CI). The suites' own pass/fail checks start at M1.

use starfruit_test::{open, repo_root, tests_dir};
use std::path::{Path, PathBuf};

fn pins() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(repo_root().join("scripts/tests-pin.txt")).unwrap();
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f[0].to_string(), f[2].to_string())
        })
        .collect()
}

fn find_roms(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            find_roms(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("n64")) {
            out.push(p);
        }
    }
}

#[test]
fn suites_are_at_their_pins() {
    let Some(dir) = tests_dir() else { return };
    for (name, sha) in pins() {
        let got = std::fs::read_to_string(dir.join(&name).join(".starfruit-pin"))
            .unwrap_or_else(|_| panic!("{name} is not fetched: run scripts/fetch-tests"));
        assert_eq!(got.split_whitespace().next().unwrap_or(""), sha, "{name} is at the wrong commit: run scripts/fetch-tests");
    }
}

#[test]
fn krom_roms_load() {
    let Some(dir) = tests_dir() else { return };
    let mut roms = Vec::new();
    find_roms(&dir.join("krom"), &mut roms);
    assert!(roms.len() > 250, "only {} krom ROMs", roms.len());
    for r in &roms {
        let cart = open(r).unwrap_or_else(|e| panic!("{}: {e:#}", r.display()));
        assert_eq!(cart.rom[0], 0x80, "{}", r.display());
    }
}
