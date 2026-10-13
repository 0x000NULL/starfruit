//! M2's RSP gate: krom's RSPTest suite (PeterLemon/N64 @ 7085543) read by the ROMs' own verdicts,
//! as krom_cpu.rs reads CPUTest.
//!
//! Every ROM must show PASS and no FAIL, except the documented exclusions below (each with its
//! cause in docs/COMPAT.md "krom RSPTest"); an excluded ROM that starts passing fails this test.

use starfruit_test::krom::{Reader, Verdict};
use starfruit_test::{open, tests_dir};
use std::path::{Path, PathBuf};

/// ROMs that do not pass, with the reason (docs/COMPAT.md "krom RSPTest").
const EXCLUDED: &[(&str, &str)] = &[
    // The reserved vector opcodes: nemu64-test, which asserts against the console, has these
    // write vs+vt to the accumulator's low lane and zero vd; krom's expected values disagree.
    ("RSPCP2V073", "reserved opcode: krom's expectations contradict nemu64-test's"),
    ("RSPCP2VACC", "reserved opcode: krom's expectations contradict nemu64-test's"),
    ("RSPCP2VEXTN", "reserved opcode: krom's expectations contradict nemu64-test's"),
    ("RSPCP2VEXTQ", "reserved opcode: krom's expectations contradict nemu64-test's"),
    ("RSPCP2VEXTT", "reserved opcode: krom's expectations contradict nemu64-test's"),
    ("RSPCP2VSAC", "reserved opcode: krom's expectations contradict nemu64-test's"),
    ("DMAAlignment-SP-TO", "SP DMA timing: registers read mid-transfer and a queued second DMA (instant DMA): M7"),
    ("DMAAlignment-SP-FROM", "SP DMA timing: registers read mid-transfer and a queued second DMA (instant DMA): M7"),
    ("RSPXBUSRDP", "display only (no PASS/FAIL): pinned with the RDP goldens after review"),
];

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

fn verdict(reader: &Reader, path: &Path) -> Verdict {
    let cart = open(path).unwrap();
    let mut n64 = starfruit_core::N64::new(cart, true);
    for _ in 0..60 {
        n64.run_frame();
    }
    reader.verdict(&n64.frame())
}

#[test]
fn krom_rsptest() {
    let Some(dir) = tests_dir() else { return };
    let krom = dir.join("krom");
    let reader = Reader::new(&krom).expect("krom fonts (run scripts/fetch-tests)");
    let mut list = Vec::new();
    roms(&krom.join("RSPTest"), &mut list);
    list.sort();
    assert!(list.len() >= 56, "only {} RSPTest ROMs", list.len());

    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let chunks: Vec<&[PathBuf]> = list.chunks(list.len().div_ceil(threads)).collect();
    let results: Vec<(String, Verdict)> = std::thread::scope(|s| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                let reader = &reader;
                s.spawn(move || {
                    chunk.iter().map(|p| (p.file_stem().unwrap().to_string_lossy().into_owned(), verdict(reader, p))).collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });

    let mut problems = Vec::new();
    let mut passed = 0;
    for (name, v) in &results {
        let excluded = EXCLUDED.iter().any(|(n, _)| n == name);
        match (v, excluded) {
            (Verdict::Pass { .. }, false) => passed += 1,
            (Verdict::Pass { .. }, true) => problems.push(format!("{name}: passes now; remove it from EXCLUDED")),
            (_, true) => {}
            (v, false) => problems.push(format!("{name}: {v:?}")),
        }
    }
    for (name, _) in EXCLUDED {
        if !results.iter().any(|(n, _)| n == name) {
            problems.push(format!("{name}: excluded but no such ROM"));
        }
    }
    eprintln!("krom RSPTest: {passed} pass, {} excluded, of {}", EXCLUDED.len(), results.len());
    assert!(problems.is_empty(), "krom RSPTest:\n{}", problems.join("\n"));
}
