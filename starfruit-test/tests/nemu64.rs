//! M1's second gate: nemu64-test (thelemmy/nemu64-test, MIT; built by scripts/build-nemu64),
//! a self-checking ROM that reports every test over ISViewer.
//!
//! The run must reach its summary, and every failing test must fall under a documented
//! exclusion below (each with its cause in docs/COMPAT.md "nemu64-test"). An exclusion nothing
//! falls under any more fails this test, so the list stays honest.

use starfruit_test::{open, tests_dir};

/// Failing tests allowed, by name prefix, with the reason.
const EXCLUDED: &[(&str, &str)] = &[
    // M2: the RSP stays halted until then.
    ("RSP ", "the RSP: M2"),
    ("SP Register Read Access From RSP", "the RSP: M2"),
    ("SP Semaphore Register (", "the RSP: M2"),
    ("SP Set/Clear Halt", "the RSP: M2"),
    ("RDP ", "the RDP: M2"),
    // M7.
    ("cache: ", "VR4300 caches are not modelled (the brief: cache ops as needed): M7"),
    ("data cache: ", "VR4300 caches are not modelled: M7"),
    ("icache: ", "VR4300 caches are not modelled: M7"),
    ("CACHE ", "VR4300 caches are not modelled: M7"),
    ("DCACHE: ", "VR4300 caches are not modelled: M7"),
    ("ICACHE: ", "VR4300 caches are not modelled: M7"),
    ("cart_memory: DMA CART -> RDRAM", "PI DMA misaligned and short transfers: M7"),
    ("cart-writing: ", "the PI's cart write latch and its decay: M7"),
    ("cart: Read8", "sub-word PI reads: M7"),
    ("cart: Read16", "sub-word PI reads: M7"),
    ("MI Repeat: ", "MI_MODE repeat mode: M7"),
    ("rdram-regs: Read more", "RDRAM register readback as the real boot leaves it: M7"),
];

/// Fields to allow; the run reports its summary after about 140.
const MAX_FRAMES: u32 = 1200;

#[test]
fn nemu64_test() {
    let Some(dir) = tests_dir() else { return };
    let rom = dir.join("nemu64").join("nemu64-test.z64");
    if !rom.exists() {
        assert!(
            std::env::var_os("STARFRUIT_TESTS_REQUIRED").is_none(),
            "{} missing (run scripts/build-nemu64)",
            rom.display()
        );
        return;
    }
    let mut n64 = starfruit_core::N64::new(open(&rom).unwrap(), true);
    let mut frames = 0;
    while frames < MAX_FRAMES && !n64.tty().contains("\nFinished in ") {
        n64.run_frame();
        frames += 1;
    }
    let tty = n64.tty();
    let summary = tty.lines().find(|l| l.starts_with("Finished in "));
    assert!(summary.is_some(), "nemu64-test did not finish in {MAX_FRAMES} fields; last lines:\n{}", tail(tty));

    let mut failed: Vec<&str> = tty
        .lines()
        .filter_map(|l| l.strip_prefix("Test '"))
        .filter_map(|l| l.split_once("' ").map(|(name, _)| name))
        .collect();
    failed.sort_unstable();
    failed.dedup();

    let mut problems: Vec<String> = failed
        .iter()
        .filter(|name| !EXCLUDED.iter().any(|(p, _)| name.starts_with(p)))
        .map(|name| format!("{name}: fails"))
        .collect();
    for (prefix, _) in EXCLUDED {
        if !failed.iter().any(|name| name.starts_with(prefix)) {
            problems.push(format!("{prefix}: nothing fails under it now; remove it from EXCLUDED"));
        }
    }
    eprintln!("nemu64-test after {frames} fields: {} ({} distinct tests failing)", summary.unwrap(), failed.len());
    assert!(problems.is_empty(), "nemu64-test:\n{}", problems.join("\n"));
}

fn tail(tty: &str) -> String {
    let lines: Vec<&str> = tty.lines().collect();
    lines[lines.len().saturating_sub(10)..].join("\n")
}
