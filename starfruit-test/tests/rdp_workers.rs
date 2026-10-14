//! M8: the RDP draws the same frames on any number of workers (rows split in 8-row bands,
//! `RdpUnit::workers`). Every krom RDP ROM, and Super Mario 64 and Ocarina of Time when
//! STARFRUIT_ROMS is set (full length in CI's fast release pass, `long_run`), run on one, two
//! and three workers; the framebuffer must match bit for bit at every checkpoint.

use starfruit_test::{frame_hash, long_run, open, roms_dir, tests_dir};
use std::path::{Path, PathBuf};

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

/// The frame hashes every `every` fields up to `fields`, drawn on `workers` workers.
fn run(rom: &Path, workers: u32, fields: u32, every: u32) -> Vec<u64> {
    let mut n64 = starfruit_core::N64::new(open(rom).unwrap(), true);
    n64.set_rdp_workers(workers);
    let mut out = Vec::new();
    for f in 1..=fields {
        n64.run_frame();
        if f % every == 0 {
            out.push(frame_hash(&n64.frame()));
        }
    }
    out
}

#[test]
fn every_worker_count_draws_the_same_frames() {
    let mut cases: Vec<(PathBuf, u32, u32)> = Vec::new();
    if let Some(dir) = tests_dir() {
        let mut list = Vec::new();
        roms(&dir.join("krom/RDP"), &mut list);
        roms(&dir.join("krom/RDPTest"), &mut list);
        list.sort();
        cases.extend(list.into_iter().map(|p| (p, 60, 20)));
    }
    if let Some(dir) = roms_dir() {
        cases.push((dir.join("Super Mario 64 (USA).z64"), long_run(600), 60));
        cases.push((dir.join("Legend of Zelda, The - Ocarina of Time (USA) (Rev 2).z64"), long_run(1200), 60));
    }
    // Every (case, worker count) on its own thread, the longest first.
    let mut jobs: Vec<(usize, u32)> = (0..cases.len()).flat_map(|c| [1, 2, 3].map(|w| (c, w))).collect();
    jobs.sort_by_key(|&(c, _)| std::cmp::Reverse(cases[c].1));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(jobs.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(vec![Vec::new(); cases.len() * 4]);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let j = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(&(c, w)) = jobs.get(j) else { break };
                    let (rom, fields, every) = &cases[c];
                    let hashes = run(rom, w, *fields, *every);
                    results.lock().unwrap()[c * 4 + w as usize] = hashes;
                }
            });
        }
    });
    let results = results.into_inner().unwrap();
    let problems: Vec<String> = (0..cases.len())
        .flat_map(|c| [2usize, 3].map(move |w| (c, w)))
        .filter(|&(c, w)| results[c * 4 + w] != results[c * 4 + 1])
        .map(|(c, w)| format!("{}: {w} workers differ from 1", cases[c].0.display()))
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("
"));
}
