//! The harness library: where the test ROMs and commercial carts live, and opening images.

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
    let names: Vec<String> = zip.file_names().filter(|n| has_rom_extension(n)).map(String::from).collect();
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

/// The repository root (for the committed test ROMs).
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}
