//! CORE-ABI's tests for starfruit-ffi (fruit-basket-ios `docs/CORE-ABI.md`, "Tests each FFI crate
//! ships"; the mapping and v1.5 in docs/ffi-v1.5.md), on Starfruit's own MIT test ROMs: no
//! commercial ROMs.

use starfruit_ffi::*;
use std::ptr::{null, null_mut};

const HELLO: &[u8] = include_bytes!("../../tests/roms/bin/hello.z64");
const AUDIOTEST: &[u8] = include_bytes!("../../tests/roms/bin/audiotest.z64");

/// The golden: hello.z64 after 60 frames with no input, FNV-1a 64 over the whole 320 x 237 frame
/// (approved 2026-10-13, reproduced independently; fbcore pins the same).
const HELLO_GOLDEN: u64 = 0xd48b_2152_7211_f159;
/// hello.z64's v1.5 `game_id` (its header's game code and CRC words).
const HELLO_GAME_ID: &str = "n64-2db94bd5470db650";

struct Core(*mut FbCore);

impl Core {
    fn new(rom: &[u8]) -> Core {
        let mut st = FbStatus::ErrPanic;
        let c = unsafe { fb_starfruit_create(rom.as_ptr(), rom.len(), null(), 0, &mut st) };
        assert!(!c.is_null() && st == FbStatus::Ok, "{st:?}");
        Core(c)
    }
    fn run(&self, n: u32) {
        for _ in 0..n {
            assert_eq!(unsafe { fb_starfruit_run_frame(self.0) }, FbStatus::Ok);
        }
    }
    fn frame(&self) -> Vec<u8> {
        let (mut w, mut h) = (0, 0);
        unsafe { fb_starfruit_frame_size(self.0, &mut w, &mut h) };
        let p = unsafe { fb_starfruit_framebuffer(self.0) };
        unsafe { std::slice::from_raw_parts(p, (w * h * 4) as usize) }.to_vec()
    }
    fn state(&self) -> Vec<u8> {
        let (mut p, mut n) = (null_mut(), 0);
        assert_eq!(unsafe { fb_starfruit_state_save(self.0, &mut p, &mut n) }, FbStatus::Ok);
        let v = unsafe { std::slice::from_raw_parts(p, n) }.to_vec();
        unsafe { fb_starfruit_buffer_free(p, n) };
        v
    }
    fn load(&self, s: &[u8]) -> FbStatus {
        unsafe { fb_starfruit_state_load(self.0, s.as_ptr(), s.len()) }
    }
    fn audio(&self) -> usize {
        let mut buf = vec![0i16; 2 * 4096];
        let mut total = 0;
        loop {
            let n = unsafe { fb_starfruit_audio_read(self.0, buf.as_mut_ptr(), 4096) };
            total += n;
            if n < 4096 {
                return total;
            }
        }
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        unsafe { fb_starfruit_destroy(self.0) };
    }
}

#[test]
fn null_is_safe() {
    let n = null_mut::<FbCore>();
    unsafe {
        assert_eq!(fb_starfruit_info(n), FbInfo::default());
        assert_eq!(fb_starfruit_display(n), FbDisplay::default());
        let (mut w, mut h) = (7, 7);
        fb_starfruit_frame_size(n, &mut w, &mut h);
        assert_eq!((w, h), (0, 0));
        assert_eq!(fb_starfruit_reset(n), FbStatus::ErrArg);
        assert_eq!(fb_starfruit_run_frame(n), FbStatus::ErrArg);
        assert!(fb_starfruit_framebuffer(n).is_null());
        let mut buf = [0i16; 8];
        assert_eq!(fb_starfruit_audio_read(n, buf.as_mut_ptr(), 4), 0);
        fb_starfruit_set_input(n, 0, 0xFFFF);
        fb_starfruit_set_pad(n, 1, 2);
        fb_starfruit_set_axes(n, 0, [1i16; 4].as_ptr(), 4);
        assert!(!fb_starfruit_pad_analog(n, 0));
        let mut r = [9u8; 2];
        fb_starfruit_rumble(n, 0, r.as_mut_ptr());
        assert_eq!(r, [0, 0]);
        assert_eq!(fb_starfruit_card_size(n, 0), 0);
        fb_starfruit_set_pak(n, 0, 2);
        assert_eq!(fb_starfruit_set_expansion(n, false), FbStatus::ErrArg);
        let mut id = [7 as std::ffi::c_char; 8];
        assert_eq!(fb_starfruit_game_id(n, id.as_mut_ptr(), id.len()), 0);
        assert_eq!(id[0], 0, "a NULL core writes the empty string");
        assert_eq!(fb_starfruit_card_read(n, 0, buf.as_mut_ptr().cast(), 4), 0);
        assert_eq!(fb_starfruit_card_write(n, 0, [0u8; 4].as_ptr(), 4), FbStatus::ErrArg);
        assert!(!fb_starfruit_card_dirty(n, 0));
        fb_starfruit_card_insert(n, 0, true);
        assert_eq!(fb_starfruit_sram_size(n), 0);
        assert_eq!(fb_starfruit_sram_read(n, buf.as_mut_ptr().cast(), 4), 0);
        assert_eq!(fb_starfruit_sram_write(n, [0u8; 512].as_ptr(), 512), FbStatus::ErrArg);
        assert!(!fb_starfruit_sram_dirty(n));
        let (mut p, mut len) = (null_mut(), 0);
        assert_eq!(fb_starfruit_state_save(n, &mut p, &mut len), FbStatus::ErrArg);
        assert_eq!(fb_starfruit_state_load(n, [0u8; 4].as_ptr(), 4), FbStatus::ErrArg);
        fb_starfruit_buffer_free(null_mut(), 0);
        fb_starfruit_destroy(n);
        assert_eq!((fb_starfruit_abi_version(), fb_starfruit_abi_minor()), (1, 5));
    }
}

#[test]
fn garbage_is_refused() {
    let mut st = FbStatus::Ok;
    for rom in [vec![0u8; 4096], vec![0x5Au8; 64], b"not a cartridge at all, really".repeat(200)] {
        let c = unsafe { fb_starfruit_create(rom.as_ptr(), rom.len(), null(), 0, &mut st) };
        assert!(c.is_null());
        assert_eq!(st, FbStatus::ErrRom);
    }
    let c = unsafe { fb_starfruit_create(null(), 10, null(), 0, &mut st) };
    assert!(c.is_null() && st == FbStatus::ErrArg);
}

#[test]
fn info_display_and_the_picture() {
    let c = Core::new(HELLO);
    let info = unsafe { fb_starfruit_info(c.0) };
    assert_eq!(info, FbInfo { width: 320, height: 240, fps_num: 2_863_636, fps_den: 47_775, sample_rate: 48_000, ports: 4 });
    let d = unsafe { fb_starfruit_display(c.0) };
    assert_eq!(
        d,
        FbDisplay {
            base_width: 320,
            base_height: 240,
            max_width: 640,
            max_height: 576,
            tv_par_num: 1,
            tv_par_den: 1,
            flags: 1 | FB_DISPLAY_ASPECT_4_3
        }
    );
    let p0 = unsafe { fb_starfruit_framebuffer(c.0) };
    c.run(120);
    assert_eq!(unsafe { fb_starfruit_framebuffer(c.0) }, p0, "the pointer never moves");
    let f = c.frame();
    assert!(f.len() >= 256 * 200 * 4, "{} bytes", f.len());
    assert!(f.chunks(4).all(|p| p[3] == 255), "A = 255");
    assert!(f.chunks(4).any(|p| p[..3] != f[..3]), "hello.z64 has drawn something");
}

#[test]
fn the_golden() {
    let c = Core::new(HELLO);
    c.run(60);
    let h = frame_fnv(&c.frame());
    let (mut w, mut hh) = (0, 0);
    unsafe { fb_starfruit_frame_size(c.0, &mut w, &mut hh) };
    assert_eq!((w, hh, h), (320, 237, HELLO_GOLDEN), "hello.z64 @60: {w}x{hh}, FNV-1a 64 {h:016x}");
}

#[test]
fn audio_is_48_khz_of_emulated_time() {
    let c = Core::new(AUDIOTEST);
    let mut n = 0;
    for _ in 0..60 {
        c.run(1);
        n += c.audio();
    }
    let n = n as f64;
    let secs = machine(unsafe { &*c.0 }).sys.cycles as f64 / starfruit_core::system::CPU_HZ as f64;
    let rate = n / secs;
    assert!((rate - 48_000.0).abs() < 48_000.0 * 0.02, "{rate} frames/s ({n} in {secs} s)");
    // and the stream is the ROM's sawtooth, not silence
    c.run(60);
    let mut buf = vec![0i16; 2 * 4000];
    let got = unsafe { fb_starfruit_audio_read(c.0, buf.as_mut_ptr(), 4000) };
    assert!(got > 1000 && buf[..got * 2].iter().any(|&s| s != buf[0]));
}

#[test]
fn a_state_round_trips() {
    let c = Core::new(HELLO);
    c.run(60);
    let s = c.state();
    c.run(60);
    let want = c.frame();
    assert_eq!(c.load(&s), FbStatus::Ok);
    c.run(60);
    assert_eq!(c.frame(), want, "the same 60 frames again");
    // garbage, another game's and a truncated state change nothing
    assert_eq!(c.load(&[1, 2, 3, 4, 5]), FbStatus::ErrState);
    let other = Core::new(AUDIOTEST);
    assert_eq!(c.load(&other.state()), FbStatus::ErrState);
    assert_eq!(c.load(&s[..s.len() / 2]), FbStatus::ErrState);
    let mut wrong = s.clone();
    wrong[4] ^= 1;
    assert_eq!(c.load(&wrong), FbStatus::ErrState, "another version");
    assert_eq!(c.frame(), want);
}

#[test]
fn the_save_chip_settles_or_is_restored() {
    // hello.z64 is not in Starfruit's table: no chip until the game or a restore fixes one
    let c = Core::new(HELLO);
    assert_eq!(unsafe { fb_starfruit_sram_size(c.0) }, 0);
    assert_eq!(unsafe { fb_starfruit_sram_write(c.0, [0u8; 100].as_ptr(), 100) }, FbStatus::ErrArg, "not a chip's size");
    assert_eq!(unsafe { fb_starfruit_sram_size(c.0) }, 0);
    let save: Vec<u8> = (0..2048).map(|i| i as u8).collect();
    assert_eq!(unsafe { fb_starfruit_sram_write(c.0, save.as_ptr(), save.len()) }, FbStatus::Ok);
    assert_eq!(unsafe { fb_starfruit_sram_size(c.0) }, 2048, "a 16 Kbit EEPROM");
    assert_eq!(unsafe { fb_starfruit_sram_write(c.0, save.as_ptr(), 512) }, FbStatus::ErrSave, "fixed: only 2048 now");
    let mut back = vec![0u8; 4096];
    assert_eq!(unsafe { fb_starfruit_sram_read(c.0, back.as_mut_ptr(), back.len()) }, 2048);
    assert_eq!(&back[..2048], &save[..]);
    assert!(!unsafe { fb_starfruit_sram_dirty(c.0) });
    // the chip survives reset and a state load
    c.run(10);
    let s = c.state();
    assert_eq!(unsafe { fb_starfruit_reset(c.0) }, FbStatus::Ok);
    assert_eq!(c.load(&s), FbStatus::Ok);
    assert_eq!(unsafe { fb_starfruit_sram_size(c.0) }, 2048);
}

#[test]
fn ports_buttons_and_the_stick_reach_the_controllers() {
    let c = Core::new(HELLO);
    unsafe {
        fb_starfruit_set_input(c.0, 0, 1 << 1 | 1 << 12);
        fb_starfruit_set_pad(c.0, 2, 2);
        fb_starfruit_set_input(c.0, 2, 1 << 11);
        fb_starfruit_set_axes(c.0, 2, [32_767i16, -32_768, 0, 32_767].as_ptr(), 4);
    }
    let ports = |c: &Core| machine(unsafe { &*c.0 }).sys.ports.clone();
    let p = ports(&c);
    assert!(p[0].connected && !p[1].connected && p[2].connected && !p[3].connected);
    assert_eq!(p[0].buttons, 1 << 15 | 1 << 13, "A and Z");
    assert_eq!((p[2].buttons, p[2].stick), (1 << 14 | 1 << 2, (80, 80)), "B, C-Down, the stick right and up");
    assert!(unsafe { fb_starfruit_pad_analog(c.0, 2) } && !unsafe { fb_starfruit_pad_analog(c.0, 1) });
    // host inputs survive reset and a state load
    let s = c.state();
    unsafe { fb_starfruit_reset(c.0) };
    assert_eq!(ports(&c)[2].buttons, 1 << 14 | 1 << 2);
    assert_eq!(c.load(&s), FbStatus::Ok);
    assert_eq!(ports(&c)[0].buttons, 1 << 15 | 1 << 13);
    unsafe { fb_starfruit_set_pad(c.0, 2, 0) };
    assert!(!ports(&c)[2].connected);
}

#[test]
fn controller_paks_by_slot() {
    let c = Core::new(HELLO);
    let pak_in = |c: &Core, p: usize| machine(unsafe { &*c.0 }).sys.ports[p].pak;
    assert_eq!(pak_in(&c, 1), starfruit_core::pak::Pak::None, "no pak by default");
    assert_eq!(unsafe { fb_starfruit_card_size(c.0, 1) }, 32_768, "v1.5 (b): addressed plugged in or not");
    assert_eq!(unsafe { fb_starfruit_card_size(c.0, 4) }, 0);
    unsafe { fb_starfruit_card_insert(c.0, 1, true) };
    assert_eq!(pak_in(&c, 1), starfruit_core::pak::Pak::Controller);
    assert_eq!(unsafe { fb_starfruit_card_write(c.0, 1, [0u8; 100].as_ptr(), 100) }, FbStatus::ErrSave);
    let pak: Vec<u8> = (0..32_768).map(|i| (i * 7) as u8).collect();
    assert_eq!(unsafe { fb_starfruit_card_write(c.0, 1, pak.as_ptr(), pak.len()) }, FbStatus::Ok);
    // the game writes the pak through the joybus: the dirty flag after the next frame
    machine_mut(unsafe { &mut *c.0 }).sys.ports[1].cpak_dirty = true;
    c.run(1);
    assert!(unsafe { fb_starfruit_card_dirty(c.0, 1) });
    let mut back = vec![0u8; 32_768];
    assert_eq!(unsafe { fb_starfruit_card_read(c.0, 1, back.as_mut_ptr(), back.len()) }, 32_768);
    assert_eq!(back, pak);
    assert!(!unsafe { fb_starfruit_card_dirty(c.0, 1) });
    // a state load and a reset keep it
    let s = c.state();
    unsafe { fb_starfruit_reset(c.0) };
    assert_eq!(c.load(&s), FbStatus::Ok);
    assert_eq!(unsafe { fb_starfruit_card_size(c.0, 1) }, 32_768);
    unsafe { fb_starfruit_card_insert(c.0, 1, false) };
    assert_eq!(pak_in(&c, 1), starfruit_core::pak::Pak::None);
    // out of the controller, the pak's bytes are still there to save and restore
    assert_eq!(unsafe { fb_starfruit_card_read(c.0, 1, back.as_mut_ptr(), back.len()) }, 32_768);
    assert_eq!(back, pak);
    let blank = vec![0u8; 32_768];
    assert_eq!(unsafe { fb_starfruit_card_write(c.0, 1, blank.as_ptr(), blank.len()) }, FbStatus::Ok);
    assert_eq!(pak_in(&c, 1), starfruit_core::pak::Pak::None, "a write does not plug it in");
    assert_eq!(unsafe { fb_starfruit_card_read(c.0, 1, back.as_mut_ptr(), back.len()) }, 32_768);
    assert_eq!(back, blank);
}

/// v1.5 item 2: one pak per controller, `card_insert(false)` leaves a Rumble Pak alone, a change
/// is a swap the game sees (status 3), and the choice is a host input.
#[test]
fn set_pak_chooses_one_pak() {
    use starfruit_core::pak::Pak;
    let c = Core::new(HELLO);
    let port = |c: &Core, p: usize| machine(unsafe { &*c.0 }).sys.ports[p].clone();
    unsafe { fb_starfruit_set_pak(c.0, 0, 2) };
    assert_eq!(port(&c, 0).pak, Pak::Rumble);
    assert!(port(&c, 0).pak_new, "reads as newly inserted");
    unsafe { fb_starfruit_card_insert(c.0, 0, false) };
    assert_eq!(port(&c, 0).pak, Pak::Rumble, "(a): card_insert(false) removes only a Controller Pak");
    unsafe { fb_starfruit_card_insert(c.0, 0, true) };
    assert_eq!(port(&c, 0).pak, Pak::Controller, "card_insert(true) = set_pak(1)");
    unsafe { fb_starfruit_set_pak(c.0, 0, 2) };
    assert_eq!(port(&c, 0).pak, Pak::Rumble);
    // the game reads the pak status: 3 newly inserted, then 1
    let mut m = port(&c, 0);
    assert_eq!(m.info()[2], 3);
    assert_eq!(m.info()[2], 1);
    unsafe { fb_starfruit_set_pak(c.0, 0, 0) };
    assert_eq!(port(&c, 0).pak, Pak::None);
    // out of range and unknown kinds do nothing
    unsafe { fb_starfruit_set_pak(c.0, 4, 1) };
    unsafe { fb_starfruit_set_pak(c.0, 0, 3) };
    assert_eq!(port(&c, 0).pak, Pak::None);
    // a host input: survives reset and a state load
    unsafe { fb_starfruit_set_pak(c.0, 3, 2) };
    c.run(5);
    let s = c.state();
    unsafe { fb_starfruit_set_pak(c.0, 3, 1) };
    assert_eq!(c.load(&s), FbStatus::Ok);
    assert_eq!(port(&c, 3).pak, Pak::Controller, "a state never changes the pak");
    unsafe { fb_starfruit_reset(c.0) };
    assert_eq!(port(&c, 3).pak, Pak::Controller);
}

/// v1.5 item 3: the Expansion Pak is a power-on setting, and a state of the other RDRAM size runs
/// at its own size until the next reset.
#[test]
fn set_expansion_is_a_power_on_setting() {
    let c = Core::new(HELLO);
    let rdram = |c: &Core| machine(unsafe { &*c.0 }).sys.rdram.mem.len();
    assert_eq!(rdram(&c), 8 << 20, "on by default");
    assert_eq!(unsafe { fb_starfruit_set_expansion(c.0, false) }, FbStatus::Ok);
    assert_eq!(rdram(&c), 4 << 20, "before the first frame: at once");
    c.run(60);
    let f = c.frame();
    assert!(f.chunks(4).any(|p| p[..3] != f[..3]), "hello.z64 runs on 4 MiB");
    let small = c.state();
    assert_eq!(unsafe { fb_starfruit_set_expansion(c.0, true) }, FbStatus::Ok);
    assert_eq!(rdram(&c), 4 << 20, "after the first frame: not yet");
    unsafe { fb_starfruit_reset(c.0) };
    assert_eq!(rdram(&c), 8 << 20, "at the reset");
    c.run(30);
    let big = c.state();
    // the 4 MiB state loads on the 8 MiB setting and runs at 4 MiB
    assert_eq!(c.load(&small), FbStatus::Ok);
    assert_eq!(rdram(&c), 4 << 20);
    c.run(10);
    let after_small = c.frame();
    assert_eq!(c.load(&big), FbStatus::Ok);
    assert_eq!(rdram(&c), 8 << 20);
    assert_eq!(c.load(&small), FbStatus::Ok);
    c.run(10);
    assert_eq!(c.frame(), after_small, "the same 10 frames from the 4 MiB state");
    // a state claiming another RDRAM size changes nothing
    let mut odd = small.clone();
    odd[20..24].copy_from_slice(&(6u32 << 20).to_le_bytes());
    assert_eq!(c.load(&odd), FbStatus::ErrState);
    assert_eq!(rdram(&c), 4 << 20);
    // the next reset brings the setting back
    unsafe { fb_starfruit_reset(c.0) };
    assert_eq!(rdram(&c), 8 << 20);
}

/// v1.5 item 4: `game_id`, snprintf style, the desktop's save stem.
#[test]
fn game_id_is_the_save_stem() {
    let get = |rom: &[u8]| {
        let c = Core::new(rom);
        let n = unsafe { fb_starfruit_game_id(c.0, null_mut(), 0) };
        let mut buf = vec![0x55 as std::ffi::c_char; n + 1];
        assert_eq!(unsafe { fb_starfruit_game_id(c.0, buf.as_mut_ptr(), buf.len()) }, n);
        assert_eq!(buf[n], 0);
        // truncation: cap - 1 bytes and a NUL, the full length returned
        let mut short = [0x55 as std::ffi::c_char; 4];
        assert_eq!(unsafe { fb_starfruit_game_id(c.0, short.as_mut_ptr(), 4) }, n);
        assert_eq!(short[3], 0);
        assert_eq!(&short[..3], &buf[..3]);
        let id: String = buf[..n].iter().map(|&b| b as u8 as char).collect();
        assert!(id.len() <= 32 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'), "{id}");
        id
    };
    let hello = get(HELLO);
    assert_eq!(hello, HELLO_GAME_ID);
    // every byte order gives the same key
    let n64: Vec<u8> = HELLO.chunks(4).flat_map(|c| [c[3], c[2], c[1], c[0]]).collect();
    let v64: Vec<u8> = HELLO.chunks(2).flat_map(|c| [c[1], c[0]]).collect();
    assert_eq!(get(&n64), hello);
    assert_eq!(get(&v64), hello);
    assert_ne!(get(AUDIOTEST), hello);
}
