//! M4: the Audio Interface on Starfruit's own audiotest.z64 (tests/roms, MIT), which plays a
//! known stream through libdragon's audio: stereo frame n is (n x 1021 mod 65536, its
//! complement). Every sample the AI plays must be that stream, in order, none lost or repeated,
//! and the AI must play them at its rate (the VI clock over DACRATE + 1) in emulated time, with no
//! drift over a long run.

use starfruit_core::N64;
use starfruit_core::system::CPU_HZ;
use starfruit_test::{long_run, open, repo_root};

fn audiotest() -> N64 {
    N64::new(open(&repo_root().join("tests/roms/bin/audiotest.z64")).unwrap(), true)
}

/// Stereo frame `n` of the stream.
fn want(n: u32) -> [i16; 2] {
    let v = n.wrapping_mul(1021) as u16;
    [v as i16, !v as i16]
}

#[test]
fn the_ai_plays_every_sample_in_order() {
    let mut n = audiotest();
    let mut got = Vec::new();
    for _ in 0..600 {
        n.run_frame();
        n.drain_audio(&mut got);
    }
    assert!(got.len() > 300_000, "ten seconds of sound: {}", got.len());
    // libdragon may start with a buffer of silence; from the stream's first frame on, every one
    let first = got.iter().position(|s| *s == want(0)).expect("the stream starts");
    assert!(first <= 4096, "{first} frames before the stream");
    for (k, s) in got[first..].iter().enumerate() {
        assert_eq!(*s, want(k as u32), "frame {k} of the stream");
    }
    // the rate: the VI clock over DACRATE + 1; libdragon writes DACRATE = round(VI / 32000) - 1
    // = 1520, and logs its own estimate of the rate (2 VI / (2 VI / 32000 + 1), 31995 Hz)
    let rate = n.audio_rate();
    assert_eq!(n.sys.ai.dacrate, 1520);
    assert!((rate - 48_681_812.0 / 1521.0).abs() < 1e-6, "{rate}");
    let logged: f64 =
        n.tty().split("audiotest: ").nth(1).and_then(|t| t.split(' ').next()).and_then(|v| v.parse().ok()).expect("the log line");
    assert!((rate - logged).abs() < 16.0, "{rate} Hz, the ROM says {logged}");
}

/// What the AI has played tracks emulated time: samples = rate x seconds, within the buffers
/// queued at the moment, at 10 s and at 1 min alike (no drift). The minute is run in release
/// (`long_run`); under debug assertions the first 10 s.
#[test]
fn the_ai_keeps_time_over_a_long_run() {
    let mut n = audiotest();
    let mut got = Vec::new();
    let mut worst = 0f64;
    for field in 1..=long_run(3600) {
        n.run_frame();
        n.drain_audio(&mut got);
        if field % 600 == 0 {
            let secs = n.sys.cycles as f64 / CPU_HZ as f64;
            let ahead = got.len() as f64 - n.audio_rate() * secs;
            worst = worst.max(ahead.abs());
            // samples are handed over when a buffer starts, so at most the playing buffer and a
            // little boot time (before the AI starts) separate the two
            assert!(ahead.abs() < 4096.0, "field {field}: {ahead:.0} frames off after {secs:.1} s");
        }
    }
    println!("worst offset {worst:.0} frames");
}
