//! The headless runner end to end: `starfruit --headless --frames N --dump out.png hello.z64`
//! exits 0, prints the frame hash and writes the picture at its own size; an input script drives
//! controller 1; `--bench` prints its one line; a broken image exits 2.

use std::process::Command;

const HELLO: &[u8] = include_bytes!("../../tests/roms/bin/hello.z64");

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("starfruit-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn headless_dumps_the_picture() {
    let dir = scratch("headless");
    let rom = dir.join("hello.z64");
    std::fs::write(&rom, HELLO).unwrap();
    let png = dir.join("out.png");
    let script = dir.join("input.toml");
    std::fs::write(&script, "[[step]]\nat = 5\nbuttons = [\"A\"]\nstick = [10, -10]\nframes = 3\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_starfruit"))
        .args(["--headless", "--frames", "30", "--input"])
        .arg(&script)
        .arg("--dump")
        .arg(&png)
        .arg(&rom)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("30 frames, 320x") && stdout.contains(", hash "), "{stdout:?}");
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&png).unwrap()));
    let info = dec.read_info().unwrap();
    let (w, h) = (info.info().width, info.info().height);
    assert!(w == 320 && (200..=240).contains(&h), "{w}x{h}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bench_prints_one_line() {
    let dir = scratch("bench");
    let rom = dir.join("hello.z64");
    std::fs::write(&rom, HELLO).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_starfruit")).args(["--bench", "90"]).arg(&rom).output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let line = String::from_utf8(out.stdout).unwrap();
    assert!(
        line.starts_with("bench \"hello\" fields=90 fps=")
            && line.contains(" p99=")
            && line.contains(" misses_q2=")
            && line.contains(" hash="),
        "{line}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn bad_image_exits_2() {
    let dir = scratch("badrom");
    let rom = dir.join("short.z64");
    std::fs::write(&rom, [0u8; 16]).unwrap();
    let st = Command::new(env!("CARGO_BIN_EXE_starfruit")).arg("--headless").arg(&rom).status().unwrap();
    assert_eq!(st.code(), Some(2));
    std::fs::remove_dir_all(&dir).ok();
}
