//! Starfruit's C ABI for the Fruit Basket mobile apps: `fb_starfruit_*`, CORE-ABI v1.4
//! (fruit-basket-ios `docs/CORE-ABI.md`). The ABI itself lands at M6; until then this crate only
//! keeps the rlib building for aarch64-apple-ios(-sim) and aarch64-linux-android in CI. Never add
//! frontend dependencies here.

pub const ABI_VERSION: u32 = 1;
/// The minor CORE-ABI version Starfruit implements (v1.4).
pub const ABI_MINOR: u32 = 4;
/// The core's version string, for the apps' about screens.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The core's version as a NUL-terminated string.
#[unsafe(no_mangle)]
pub extern "C" fn fb_starfruit_version() -> *const std::ffi::c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}
