//! Reading krom's test ROMs' own verdicts. krom's CPU tests (and Lemmy's exception tests built on
//! the same library) compute each result on the console and draw "PASS" in FontGreen8x8 or
//! "FAIL" in FontRed8x8. Each font is 128 glyphs of 8x8 RGBA8888 pixels (256 bytes per glyph).
//! The picture is searched for the exact 32x8 words, so labels drawn in red elsewhere never
//! count. Tests that only display values (no PASS/FAIL) get `Verdict::None` and are checked as
//! goldens instead.

use starfruit_core::Frame;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// At least one PASS and no FAIL.
    Pass { passes: usize },
    /// At least one FAIL.
    Fail { fails: usize, passes: usize },
    /// Neither word on screen.
    None,
}

/// A word rendered in a font: `w` x 8 RGB pixels.
pub struct Word {
    pub w: usize,
    pub rgb: Vec<[u8; 3]>,
}

impl Word {
    pub fn render(font: &[u8], text: &str) -> Word {
        let w = text.len() * 8;
        let mut rgb = vec![[0u8; 3]; w * 8];
        for (i, c) in text.bytes().enumerate() {
            let g = &font[c as usize * 256..c as usize * 256 + 256];
            for y in 0..8 {
                for x in 0..8 {
                    let p = &g[(y * 8 + x) * 4..(y * 8 + x) * 4 + 3];
                    rgb[y * w + i * 8 + x] = [p[0], p[1], p[2]];
                }
            }
        }
        Word { w, rgb }
    }

    /// How many times the word appears in the frame, at any pixel position.
    pub fn count(&self, f: &Frame) -> usize {
        let (fw, fh) = (f.width as usize, f.height as usize);
        if fw < self.w || fh < 8 {
            return 0;
        }
        let px = |x: usize, y: usize| {
            let a = (y * fw + x) * 4;
            [f.rgba[a], f.rgba[a + 1], f.rgba[a + 2]]
        };
        let first = self.rgb[0];
        let mut n = 0;
        for y in 0..=fh - 8 {
            for x in 0..=fw - self.w {
                if px(x, y) != first {
                    continue;
                }
                if (0..8).all(|j| (0..self.w).all(|i| px(x + i, y + j) == self.rgb[j * self.w + i])) {
                    n += 1;
                }
            }
        }
        n
    }
}

pub struct Reader {
    pass: Word,
    fail: Word,
}

impl Reader {
    /// Loads the fonts from the fetched krom tree (CPUTest/CPU/ADD/Font*8x8.bin).
    pub fn new(krom: &Path) -> std::io::Result<Reader> {
        let dir = krom.join("CPUTest/CPU/ADD");
        let green = std::fs::read(dir.join("FontGreen8x8.bin"))?;
        let red = std::fs::read(dir.join("FontRed8x8.bin"))?;
        Ok(Reader { pass: Word::render(&green, "PASS"), fail: Word::render(&red, "FAIL") })
    }

    pub fn verdict(&self, f: &Frame) -> Verdict {
        let passes = self.pass.count(f);
        let fails = self.fail.count(f);
        match (passes, fails) {
            (_, 1..) => Verdict::Fail { fails, passes },
            (1.., 0) => Verdict::Pass { passes },
            _ => Verdict::None,
        }
    }
}
