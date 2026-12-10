//! The harness library: where the test ROMs and commercial carts live, and opening images.

pub mod input;
pub mod krom;

use anyhow::{Context, Result, bail};
use starfruit_core::cart::Cart;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Extensions of cartridge images (also inside a `.zip`).
pub const ROM_EXTENSIONS: &[&str] = &["z64", "n64", "v64"];

/// `STARFRUIT_TESTS_DIR`: the downloaded test ROMs. `None` means the caller skips, unless
/// `STARFRUIT_TESTS_REQUIRED=1`, which turns the skip into a panic (CI sets it).
pub fn tests_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("STARFRUIT_TESTS_DIR").map(PathBuf::from);
    if dir.is_none() && std::env::var("STARFRUIT_TESTS_REQUIRED").as_deref() == Ok("1") {
        panic!("STARFRUIT_TESTS_DIR is unset and STARFRUIT_TESTS_REQUIRED=1");
    }
    dir
}

/// `STARFRUIT_ROMS`: the commercial carts (read only). `None` means the caller skips.
pub fn roms_dir() -> Option<PathBuf> {
    std::env::var_os("STARFRUIT_ROMS").map(PathBuf::from)
}

fn has_rom_extension(name: &str) -> bool {
    Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|e| ROM_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Reads an image's bytes: the file itself, or the one cartridge image inside a `.zip`.
pub fn read_image(path: &Path) -> Result<Vec<u8>> {
    let is_zip = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if !is_zip {
        return std::fs::read(path).with_context(|| format!("reading {}", path.display()));
    }
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).with_context(|| format!("reading {} as a zip", path.display()))?;
    let names: Vec<String> = zip.file_names().flatten().filter(|n| has_rom_extension(n)).map(String::from).collect();
    let name = match names.as_slice() {
        [one] => one.clone(),
        [] => bail!("{} holds no .z64/.n64/.v64 image", path.display()),
        _ => bail!("{} holds {} images, expected one", path.display(), names.len()),
    };
    let mut entry = zip.by_name(&name)?;
    let mut rom = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut rom)?;
    Ok(rom)
}

/// Reads a PNG as RGBA8 (gray, RGB and palette images expanded).
pub fn read_png(path: &Path) -> Result<starfruit_core::Frame> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().context("PNG too large")?];
    let info = reader.next_frame(&mut buf)?;
    let px = (info.width * info.height) as usize;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..px * 4].to_vec(),
        png::ColorType::Rgb => buf[..px * 3].chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf[..px * 2].chunks(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        _ => buf[..px].iter().flat_map(|&g| [g, g, g, 255]).collect(),
    };
    Ok(starfruit_core::Frame { width: info.width, height: info.height, rgba })
}

/// Pixels whose RGB differ by more than `tolerance` in any channel (alpha ignored), of how many
/// compared, and a picture of where (red). The comparison is on `want`'s grid: when the sizes
/// differ, `got` is sampled at the nearest pixel centre (krom's reference pictures are the VI's
/// 237 lines scaled to 240).
pub fn compare(got: &starfruit_core::Frame, want: &starfruit_core::Frame, tolerance: u8) -> (usize, usize, starfruit_core::Frame) {
    let mut best = compare_on(got, want, tolerance, true, 0);
    for shift in 0..4 {
        let c = compare_on(got, want, tolerance, false, shift);
        if c.0 < best.0 {
            best = c;
        }
    }
    best
}

/// `compare` with `got` either scaled to `want`'s size or aligned top-left and moved down
/// `shift` rows (some references are the VI's picture a line or more lower); pixels outside
/// `got` are not compared.
fn compare_on(
    got: &starfruit_core::Frame,
    want: &starfruit_core::Frame,
    tolerance: u8,
    scale: bool,
    shift: u32,
) -> (usize, usize, starfruit_core::Frame) {
    let (w, h) = (want.width, want.height);
    let mut diff = starfruit_core::Frame { width: w, height: h, rgba: vec![0; (w * h * 4) as usize] };
    let mut n = 0;
    for y in 0..h {
        let gy = if scale { (2 * y + 1) * got.height / (2 * h) } else { y.wrapping_sub(shift) };
        for x in 0..w {
            let gx = if scale { (2 * x + 1) * got.width / (2 * w) } else { x };
            if gx >= got.width || gy >= got.height {
                continue;
            }
            let p = &got.rgba[((gy * got.width + gx) * 4) as usize..][..4];
            let q = &want.rgba[((y * w + x) * 4) as usize..][..4];
            let d = &mut diff.rgba[((y * w + x) * 4) as usize..][..4];
            if (0..3).any(|c| p[c].abs_diff(q[c]) > tolerance) {
                n += 1;
                d.copy_from_slice(&[255, 0, 0, 255]);
            } else {
                d.copy_from_slice(&[p[0] / 3, p[1] / 3, p[2] / 3, 255]);
            }
        }
    }
    (n, (w * h) as usize, diff)
}

/// Opens a cartridge image in any byte order, or from a `.zip`.
pub fn open(path: &Path) -> Result<Cart> {
    let rom = read_image(path)?;
    Cart::new(rom).with_context(|| format!("loading {}", path.display()))
}

/// The frame hash goldens pin: xxh3-64 of width, height (little-endian u32s) and the RGBA bytes.
pub fn frame_hash(f: &starfruit_core::Frame) -> u64 {
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    h.update(&f.width.to_le_bytes());
    h.update(&f.height.to_le_bytes());
    h.update(&f.rgba);
    h.digest()
}

/// Writes a frame as an RGBA PNG.
pub fn write_png(f: &starfruit_core::Frame, path: &Path) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), f.width, f.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&f.rgba)?;
    Ok(())
}

/// Boots `path` and runs `frames` fields.
pub fn run(path: &Path, frames: u32) -> Result<starfruit_core::N64> {
    let cart = open(path)?;
    let mut n64 = starfruit_core::N64::new(cart, true);
    for _ in 0..frames {
        n64.run_frame();
    }
    Ok(n64)
}

/// The fields a long-run gate runs: `full` in an optimised build without debug assertions under
/// the fast interpreter (CI's release pass); [`SHORT_RUN`] under debug assertions (CI's debug
/// pass, which keeps the overflow checks on every gate) and under the reference interpreter (CI's
/// second release pass: titles.rs runs both interpreters in lockstep, which is the proof they
/// agree; 2026-10-13). The shared runners spend their time once.
pub fn long_run(full: u32) -> u32 {
    let reference = std::env::var("STARFRUIT_INTERPRETER").is_ok_and(|v| v == "reference");
    if cfg!(debug_assertions) || reference { full.min(SHORT_RUN) } else { full }
}

/// A long-run gate's length under debug assertions.
pub const SHORT_RUN: u32 = 600;

/// The repository root (for the committed test ROMs).
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}
