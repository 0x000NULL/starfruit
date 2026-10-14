//! M1's gate: krom's CPUTest suite (CPU, CP0, CP1, Exceptions; PeterLemon/N64 @ 7085543) read by
//! the ROMs' own verdicts (the PASS/FAIL words they draw, `starfruit_test::krom`).
//!
//! Every ROM with a verdict must show PASS and no FAIL, except the documented exclusions below
//! (each with its cause in docs/COMPAT.md); an excluded ROM that starts passing fails this test,
//! so the list stays honest. ROMs that only display values (FPUCompare, COP1FullMode) are
//! goldens: their frame hash must match tests/golden.toml `[krom]` (reviewed).

use starfruit_test::krom::{Reader, Verdict};
use starfruit_test::{frame_hash, open, repo_root, tests_dir};
use std::path::{Path, PathBuf};

/// ROMs expected to FAIL, with the reason (docs/COMPAT.md "krom CPUTest").
const EXCLUDED: &[(&str, &str)] = &[
    ("CPUTIMINGNTSC", "exact instructions-per-field counts: the timing model is approximate by design (within 2.5% per row)"),
    ("CP1TIMINGNTSC", "exact instructions-per-field counts: the timing model is approximate by design (within 2% per row)"),
];

/// ROMs whose one FAIL is their Status row: krom wrote these on an EverDrive, whose boot leaves
/// Status 0x241000E0, where a console's leaves 0x34000000 (nemu64-test's StartupTest; boot.rs).
/// Each must show exactly this verdict, so any other row that regresses still fails the gate.
const EVERDRIVE_STATUS: &[(&str, usize)] = &[
    ("COP0Register", 12),
    ("ExceptionCompareRegisters", 4),
    ("ExceptionSyscall", 4),
    ("ExceptionSyscallDelay", 4),
    ("ExceptionSyscallDelay2", 4),
    ("ExceptionSyscallWhileInException", 4),
    ("ExceptionTLBReadMiss", 6),
    ("ExceptionTLBReadMissDelay", 6),
    ("ExceptionTLBReadMissNested", 6),
    ("ExceptionTLBReadMissNestedDelay", 6),
    ("ExceptionTLBWriteMiss", 6),
    ("ExceptionTLBWriteMissDelay", 6),
    ("ExceptionTEQ", 6),
    ("ExceptionTEQDelay", 6),
    ("ExceptionUnaligned", 5),
    ("ExceptionUnalignedDelay", 5),
];

/// ROMs whose one FAIL is a register row recorded before the test runs: DMAAlignment-PI-ROM-FROM's
/// first row shows PI_CART_ADDR as the boot left it, 1000000Ch on krom's capture setup, where the
/// cartridge IPL3's 1 MB DMA leaves 10101000h. n64brew documents no access that moves it there.
/// Every DMA and sub-word read row after it passes (M7).
const BOOT_ROW: &[(&str, usize)] = &[("DMAAlignment-PI-ROM-FROM", 27)];

/// ROMs without a PASS/FAIL verdict: checked as goldens.
fn is_display_only(name: &str) -> bool {
    name.starts_with("FPUCompare-") || name == "COP1FullMode"
}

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

/// Runs `path` for `frames` fields; its verdict and frame hash.
fn verdict(reader: &Reader, path: &Path, frames: u32) -> (Verdict, u64) {
    let cart = open(path).unwrap();
    let mut n64 = starfruit_core::N64::new(cart, true);
    for _ in 0..frames {
        n64.run_frame();
    }
    let frame = n64.frame();
    (reader.verdict(&frame), frame_hash(&frame))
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
fn krom_cputest() {
    let Some(dir) = tests_dir() else { return };
    let krom = dir.join("krom");
    let reader = Reader::new(&krom).expect("krom fonts (run scripts/fetch-tests)");
    let mut list = Vec::new();
    roms(&krom.join("CPUTest"), &mut list);
    list.sort();
    assert!(list.len() >= 110, "only {} CPUTest ROMs", list.len());

    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let chunks: Vec<&[PathBuf]> = list.chunks(list.len().div_ceil(threads)).collect();
    let results: Vec<(String, (Verdict, u64))> = std::thread::scope(|s| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                let reader = &reader;
                s.spawn(move || {
                    chunk
                        .iter()
                        .map(|p| {
                            let name = p.file_stem().unwrap().to_string_lossy().into_owned();
                            // The timing tests measure 42 rows of one field each.
                            let frames = if name.contains("TIMING") { 120 } else { 60 };
                            (name, verdict(reader, p, frames))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });

    let golden = goldens("krom");
    let mut problems = Vec::new();
    let mut passed = 0;
    for (name, (v, hash)) in &results {
        if is_display_only(name) {
            match golden.iter().find(|(n, _)| n == name) {
                Some((_, want)) if want == hash => {}
                Some((_, want)) => problems.push(format!("{name}: frame {hash:016x}, golden {want:016x}")),
                None => problems.push(format!("{name}: no golden in tests/golden.toml")),
            }
        }
        if let Some(&(_, passes)) = EVERDRIVE_STATUS.iter().chain(BOOT_ROW).find(|(n, _)| n == name) {
            if *v != (Verdict::Fail { fails: 1, passes }) {
                problems.push(format!("{name}: {v:?}, want the boot-state row's FAIL and {passes} PASS"));
            }
            continue;
        }
        let excluded = EXCLUDED.iter().find(|(n, _)| n == name);
        match (v, excluded, is_display_only(name)) {
            (Verdict::None, _, true) => {}
            (Verdict::Pass { .. }, None, false) => passed += 1,
            (Verdict::Fail { .. }, Some(_), _) => {}
            (Verdict::Pass { .. }, Some(_), _) => problems.push(format!("{name}: passes now; remove it from EXCLUDED")),
            (v, _, _) => problems.push(format!("{name}: {v:?}")),
        }
    }
    for (name, _) in &golden {
        if !results.iter().any(|(n, _)| n == name) {
            problems.push(format!("{name}: golden without a ROM"));
        }
    }
    eprintln!(
        "krom CPUTest: {passed} pass, {} boot-state rows, {} excluded, {} goldens, of {}",
        EVERDRIVE_STATUS.len() + BOOT_ROW.len(),
        EXCLUDED.len(),
        results.iter().filter(|(n, _)| is_display_only(n)).count(),
        results.len()
    );
    assert!(problems.is_empty(), "krom CPUTest:\n{}", problems.join("\n"));
}
