//! M0's gate: Starfruit's own hello.z64 boots through the boot HLE and libdragon's IPL3 (RDRAM
//! initialization included) and reaches its main loop, which keeps drawing frames. M1's: the
//! own CPU test ROM, cputest.z64, passes every check.

use starfruit_test::{frame_hash, repo_root, run};

fn hello() -> std::path::PathBuf {
    repo_root().join("tests/roms/bin/hello.z64")
}

#[test]
fn hello_reaches_its_main_loop() {
    let n64 = run(&hello(), 30).unwrap();
    assert!(n64.tty().contains("hello: main loop\n"), "tty: {:?}", n64.tty());
    // Nothing went wrong on the way (libdragon's inspector prints "ASSERTION" or an exception).
    assert!(!n64.tty().contains("ASSERTION") && !n64.tty().contains("Exception"), "tty: {}", n64.tty());
    // RDRAM came up through IPL3's own configuration.
    assert!(n64.sys.rdram.plain);
}

#[test]
fn hello_keeps_drawing() {
    // The frame counter on screen changes from one field to the next.
    let mut n64 = run(&hello(), 30).unwrap();
    let a = frame_hash(&n64.frame());
    n64.run_frame();
    n64.run_frame();
    let b = frame_hash(&n64.frame());
    assert_ne!(a, b);
    let f = n64.frame();
    // A 16-bit 320-wide picture, Paper at the top-left.
    assert_eq!(f.width, 320);
    assert_eq!(&f.rgba[..3], &[0xF7, 0xEF, 0xE7]);
}

/// M1's own CPU test ROM: every check in tests/roms/cputest passes.
#[test]
fn cputest_passes() {
    let n64 = run(&repo_root().join("tests/roms/bin/cputest.z64"), 30).unwrap();
    let tty = n64.tty();
    let fails: Vec<&str> = tty.lines().filter(|l| l.starts_with("cputest: FAIL")).collect();
    assert!(fails.is_empty(), "{}", fails.join("\n"));
    let done = tty.lines().find(|l| l.starts_with("cputest: done, "));
    assert!(done.is_some_and(|l| l.ends_with(", 0 failed")), "tty: {tty}");
    assert!(tty.matches("cputest: PASS ").count() >= 22, "tty: {tty}");
}

/// tests/roms/bin is committed: its MANIFEST must match the sources that build it.
#[test]
fn own_roms_are_current() {
    let root = repo_root();
    let manifest = std::fs::read_to_string(root.join("tests/roms/bin/MANIFEST")).unwrap();
    let mut listed = Vec::new();
    for line in manifest.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let (sha, path) = line.split_once("  ").unwrap();
        let data = std::fs::read(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(sha1(&data), sha, "{path} changed since tests/roms/bin was built: run scripts/build-test-roms");
        listed.push(path.to_string());
    }
    // Every source file is listed.
    let mut stack = vec![root.join("tests/roms")];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            if p.is_dir() {
                if !rel.ends_with("/build") {
                    stack.push(p);
                }
            } else if !rel.starts_with("tests/roms/bin/") {
                assert!(listed.contains(&rel), "{rel} is not in tests/roms/bin/MANIFEST: run scripts/build-test-roms");
            }
        }
    }
}

/// SHA-1 (FIPS 180-4), for the MANIFEST check.
fn sha1(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

#[test]
fn sha1_known_answer() {
    assert_eq!(sha1(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
}
