//! The VI's picture as a TV shows it (M7): the framebuffer placed by H_VIDEO/V_VIDEO inside the
//! visible area and sampled through X/Y_SCALE and X/Y_OFFSET (n64brew "Video Interface").
//!
//! The canvas is the visible area of the standard: 640 screen pixels from n64brew's typical
//! H_START to H_END (NTSC 108-748, PAL and MPAL 128-768) by the typical V_START-V_END half-lines
//! (NTSC 25h-1FFh, PAL 5Fh-239h), one row per line: 237 rows. A picture that starts later, ends
//! sooner or is shifted shows black around it; what falls outside the canvas is overscan and is
//! not shown. With SERRATE (interlace) the canvas has 474 rows and the current field is shown on
//! both rows of its line pair (no state is kept between fields).
//!
//! Sampling: screen pixel `sx` of the picture reads framebuffer x = X_OFFSET + (sx - H_START) *
//! X_SCALE in 2.10 fixed point, and line `l` reads y = Y_OFFSET + l * Y_SCALE. AA_MODE
//! REPLICATE takes the pixel at the integer part; the other modes interpolate the four
//! neighbours by the fraction's top 5 bits. GAMMA_ENABLE takes the square root of each channel
//! in its 0-1 range (n64brew: the VI "square roots the linear color space"), rounded to 8 bits.
//! Not modelled: the AA filter on partial coverage, divot, dedither (no clean source describes
//! their algorithms beyond their purpose), gamma's dither, the few blank pixels after H_START,
//! and the X_SCALE errata (docs/COMPAT.md).

use crate::Frame;
use crate::system::{System, vi_reg};

/// The visible area: (first screen pixel, first half-line, last half-line) of a standard.
fn canvas(sys: &System) -> (u32, u32, u32) {
    // 625-line standards count more half-lines per field than NTSC's 525.
    if sys.vi.regs[vi_reg::V_SYNC] & 0x3FF > 0x220 { (128, 0x5F, 0x239) } else { (108, 0x25, 0x1FF) }
}

/// Canvas width in screen pixels.
pub const WIDTH: u32 = 640;

/// The TV picture of the current field, RGBA.
pub fn output(sys: &System) -> Frame {
    let r = &sys.vi.regs;
    let ctrl = r[vi_reg::CTRL];
    let kind = ctrl & 3;
    let interlace = ctrl & (1 << 6) != 0;
    let (hs0, vs0, vs1) = canvas(sys);
    let lines = (vs1 - vs0) / 2;
    let rows = if interlace { lines * 2 } else { lines };
    let mut rgba = vec![0u8; (WIDTH * rows * 4) as usize];
    for px in rgba.chunks_exact_mut(4) {
        px[3] = 255;
    }
    let stride = r[vi_reg::WIDTH] & 0xFFF;
    let (h0, h1) = ((r[vi_reg::H_VIDEO] >> 16) & 0x3FF, r[vi_reg::H_VIDEO] & 0x3FF);
    let (v0, v1) = ((r[vi_reg::V_VIDEO] >> 16) & 0x3FF, r[vi_reg::V_VIDEO] & 0x3FF);
    if kind < 2 || stride == 0 || h1 <= h0 || v1 <= v0 {
        return Frame { width: WIDTH, height: rows, rgba };
    }
    let xs = r[vi_reg::X_SCALE] & 0xFFF;
    let x_off = (r[vi_reg::X_SCALE] >> 16) & 0xFFF;
    let ys = r[vi_reg::Y_SCALE] & 0xFFF;
    let y_off = (r[vi_reg::Y_SCALE] >> 16) & 0x3FF;
    let origin = r[vi_reg::ORIGIN] & 0xFF_FFFF;
    let bpp = if kind == 2 { 2 } else { 4 };
    let replicate = (ctrl >> 8) & 3 == 3;
    let gamma = ctrl & (1 << 3) != 0;
    // The picture's lines; the RDP worker may still be drawing into the framebuffer.
    let pic_lines = (v1 - v0) / 2;
    let fb_rows = (y_off + pic_lines * ys) / 1024 + 2;
    sys.rdp.wait_range(origin, origin + fb_rows * stride * bpp);
    let mem = &sys.rdram.mem;
    // Screen columns of the picture: the framebuffer x each samples and its 5-bit fraction.
    let cols: Vec<(u32, u32, u32)> = (0..WIDTH)
        .filter_map(|px| {
            let sx = hs0 + px;
            (sx >= h0 && sx < h1).then(|| {
                let fx = x_off + (sx - h0) * xs;
                (px, fx >> 10, (fx >> 5) & 31)
            })
        })
        .collect();
    // Framebuffer pixels a row needs (the last column's right neighbour included), read from
    // the row's start address on, as one run: a sample past the row's end reads on into the next.
    let span = cols.last().map_or(0, |c| c.1 + 2) as usize;
    let decode = |y: u32, out: &mut Vec<[u32; 3]>| {
        out.clear();
        let base = (origin + y * stride * bpp) as usize;
        for x in 0..span {
            let a = base + x * bpp as usize;
            out.push(if bpp == 2 {
                let p = mem.get(a..a + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as u32);
                let c5 = |v: u32| (v & 31) << 3 | (v & 31) >> 2;
                [c5(p >> 11), c5(p >> 6), c5(p >> 1)]
            } else {
                mem.get(a..a + 3).map_or([0; 3], |b| [b[0] as u32, b[1] as u32, b[2] as u32])
            });
        }
    };
    // The two source rows a line samples, kept while consecutive lines share them.
    let (mut r0, mut r1) = (Vec::with_capacity(span), Vec::with_capacity(span));
    let mut have: Option<u32> = None;
    for line in 0..lines {
        let half = vs0 + 2 * line;
        if half < v0 || half >= v1 {
            continue;
        }
        let fy = y_off + ((half - v0) / 2) * ys;
        let (y, ty) = (fy >> 10, (fy >> 5) & 31);
        if have != Some(y) {
            if have == Some(y.wrapping_sub(1)) {
                std::mem::swap(&mut r0, &mut r1);
            } else {
                decode(y, &mut r0);
            }
            if !replicate {
                decode(y + 1, &mut r1);
            }
            have = Some(y);
        }
        let row_out = if interlace { 2 * line..2 * line + 2 } else { line..line + 1 };
        for &(px, x, tx) in &cols {
            let x = x as usize;
            let c = if replicate {
                r0[x]
            } else {
                let (a, b, c, d) = (r0[x], r0[x + 1], r1[x], r1[x + 1]);
                let mut out = [0; 3];
                for i in 0..3 {
                    let top = a[i] * (32 - tx) + b[i] * tx;
                    let bottom = c[i] * (32 - tx) + d[i] * tx;
                    out[i] = (top * (32 - ty) + bottom * ty) >> 10;
                }
                out
            };
            let c = if gamma { c.map(|v| GAMMA[v as usize] as u32) } else { c };
            for row in row_out.clone() {
                let o = ((row * WIDTH + px) * 4) as usize;
                rgba[o..o + 3].copy_from_slice(&[c[0] as u8, c[1] as u8, c[2] as u8]);
            }
        }
    }
    Frame { width: WIDTH, height: rows, rgba }
}

/// `output` as first written (b07b8e7): every sample decoded from RDRAM on its own. Kept as
/// the reference the fast path is compared with (starfruit-test/tests/vi.rs).
#[doc(hidden)]
pub fn output_reference(sys: &System) -> Frame {
    let r = &sys.vi.regs;
    let ctrl = r[vi_reg::CTRL];
    let kind = ctrl & 3;
    let interlace = ctrl & (1 << 6) != 0;
    let (hs0, vs0, vs1) = canvas(sys);
    let lines = (vs1 - vs0) / 2;
    let rows = if interlace { lines * 2 } else { lines };
    let mut rgba = vec![0u8; (WIDTH * rows * 4) as usize];
    for px in rgba.chunks_exact_mut(4) {
        px[3] = 255;
    }
    let stride = r[vi_reg::WIDTH] & 0xFFF;
    let (h0, h1) = ((r[vi_reg::H_VIDEO] >> 16) & 0x3FF, r[vi_reg::H_VIDEO] & 0x3FF);
    let (v0, v1) = ((r[vi_reg::V_VIDEO] >> 16) & 0x3FF, r[vi_reg::V_VIDEO] & 0x3FF);
    if kind < 2 || stride == 0 || h1 <= h0 || v1 <= v0 {
        return Frame { width: WIDTH, height: rows, rgba };
    }
    let xs = r[vi_reg::X_SCALE] & 0xFFF;
    let x_off = (r[vi_reg::X_SCALE] >> 16) & 0xFFF;
    let ys = r[vi_reg::Y_SCALE] & 0xFFF;
    let y_off = (r[vi_reg::Y_SCALE] >> 16) & 0x3FF;
    let origin = r[vi_reg::ORIGIN] & 0xFF_FFFF;
    let bpp = if kind == 2 { 2 } else { 4 };
    let replicate = (ctrl >> 8) & 3 == 3;
    let gamma = ctrl & (1 << 3) != 0;
    // The picture's lines; the RDP worker may still be drawing into the framebuffer.
    let pic_lines = (v1 - v0) / 2;
    let fb_rows = (y_off + pic_lines * ys) / 1024 + 2;
    sys.rdp.wait_range(origin, origin + fb_rows * stride * bpp);
    let mem = &sys.rdram.mem;
    let texel = |x: u32, y: u32| -> [u32; 3] {
        let a = (origin + (y * stride + x) * bpp) as usize;
        if bpp == 2 {
            let p = mem.get(a..a + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as u32);
            let c5 = |v: u32| (v & 31) << 3 | (v & 31) >> 2;
            [c5(p >> 11), c5(p >> 6), c5(p >> 1)]
        } else {
            mem.get(a..a + 3).map_or([0; 3], |b| [b[0] as u32, b[1] as u32, b[2] as u32])
        }
    };
    for line in 0..lines {
        let half = vs0 + 2 * line;
        if half < v0 || half >= v1 {
            continue;
        }
        let fy = y_off + ((half - v0) / 2) * ys;
        let (y, ty) = (fy >> 10, (fy >> 5) & 31);
        for px in 0..WIDTH {
            let sx = hs0 + px;
            if sx < h0 || sx >= h1 {
                continue;
            }
            let fx = x_off + (sx - h0) * xs;
            let (x, tx) = (fx >> 10, (fx >> 5) & 31);
            let c = if replicate {
                texel(x, y)
            } else {
                let (a, b, c, d) = (texel(x, y), texel(x + 1, y), texel(x, y + 1), texel(x + 1, y + 1));
                let mut out = [0; 3];
                for i in 0..3 {
                    let top = a[i] * (32 - tx) + b[i] * tx;
                    let bottom = c[i] * (32 - tx) + d[i] * tx;
                    out[i] = (top * (32 - ty) + bottom * ty) >> 10;
                }
                out
            };
            let c = if gamma { c.map(|v| GAMMA[v as usize] as u32) } else { c };
            for row in if interlace { 2 * line..2 * line + 2 } else { line..line + 1 } {
                let o = ((row * WIDTH + px) * 4) as usize;
                rgba[o..o + 3].copy_from_slice(&[c[0] as u8, c[1] as u8, c[2] as u8]);
            }
        }
    }
    Frame { width: WIDTH, height: rows, rgba }
}

/// GAMMA_ENABLE's curve: round(sqrt(v / 255) * 255).
static GAMMA: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut v = 0;
    while v < 256 {
        // sqrt(v / 255) * 255 = sqrt(v * 255): the integer root, then rounded.
        let n = v * 255;
        let mut r = 0;
        while (r + 1) * (r + 1) <= n {
            r += 1;
        }
        // Round to nearest: r + 1 when n is past (r + 0.5)^2 = r^2 + r + 0.25.
        if n > r * r + r {
            r += 1;
        }
        t[v] = r as u8;
        v += 1;
    }
    t
};

/// An interlaced TV picture with the other field's rows kept from `prev` (the last picture shown):
/// the current field fills the rows of its parity (field 1 is the lower one, half a line down),
/// so the two fields together make the full 474-row picture. Progressive pictures, or a `prev`
/// of another size, are returned as `cur`.
pub fn weave(cur: Frame, prev: &Frame, field: u32) -> Frame {
    if cur.height != 2 * 237 || prev.width != cur.width || prev.height != cur.height {
        return cur;
    }
    let mut out = cur;
    let row = (out.width * 4) as usize;
    for y in (0..out.height as usize).filter(|y| (*y as u32 & 1) != (field & 1)) {
        out.rgba[y * row..(y + 1) * row].copy_from_slice(&prev.rgba[y * row..(y + 1) * row]);
    }
    out
}
