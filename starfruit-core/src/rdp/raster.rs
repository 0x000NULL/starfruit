//! Rasterisation: triangles and rectangles walked as spans, and the pixel pipeline.
//!
//! The edge walk (n64brew "Commands", Fill Triangle): y in quarter-pixel subscanlines from yh to
//! yl; the major edge H runs the whole height from xh (at floor(yh)), the minor edge is M (from
//! xm, at floor(yh)) above ym and L (from xl, at ym) below; the left-major flag puts H on the left.
//! Per subscanline the span covers the quarter-pixel columns floor(left) ..= floor(right - e),
//! and a pixel is drawn when any of its sixteen quarter samples is covered; the scissor's top and
//! left edges clip whole pixels and its bottom and right edges clip quarter samples (nemu64-test's
//! FilledTriangle tests, which assert this against the console). Coverage for antialiasing counts
//! eight of those samples, two per subscanline in a staggered pattern.
//!
//! Attributes (shade, texture, Z) are given at (xh, floor(yh)) with a step along the major edge
//! per scanline (DeDe) and a step per pixel (DeDx).

use super::{CYCLE_2, CYCLE_COPY, CYCLE_FILL, Rdp, rd8};

/// An attribute: its value at the start, its step per pixel along x and per scanline along the
/// major edge.
#[derive(Clone, Copy, Default)]
struct Attr {
    v: i64,
    dx: i64,
    de: i64,
}

/// Every interpolated attribute: R G B A (s15.16), S T W (s10.21), Z (s15.16).
const N_ATTR: usize = 8;
const S: usize = 4;
const T: usize = 5;
const W: usize = 6;
const Z: usize = 7;

#[derive(Clone, Copy, Default)]
struct Prim {
    lmajor: bool,
    /// Quarter-pixel y.
    yh: i32,
    ym: i32,
    yl: i32,
    /// 16.16 pixel x, and steps per scanline.
    xh: i64,
    xm: i64,
    xl: i64,
    dxh: i64,
    dxm: i64,
    dxl: i64,
    tile: usize,
    /// The maximum LOD level (triangles' `level` field; 0 for rectangles).
    levels: u32,
    attr: [Attr; N_ATTR],
    shade: bool,
    tex: bool,
    /// Texture coordinates are not divided by W (rectangles).
    flat_tex: bool,
    /// |dZ/dx| + |dZ/dy|, s15.16.
    dz: i64,
}

#[inline]
fn sext(v: u64, bits: u32) -> i64 {
    ((v << (64 - bits)) as i64) >> (64 - bits)
}

#[inline]
fn lane(w: u64, k: u32) -> u64 {
    (w >> (48 - 16 * k)) & 0xFFFF
}

/// Combines an integer lane and a fraction lane into s15.16.
#[inline]
fn fixed(i: u64, f: u64) -> i64 {
    ((i as u16 as i16 as i64) << 16) | f as i64
}

/// The Bayer and magic-square dither matrices (n64brew Set Other Modes), [y][x].
const BAYER: [[i32; 4]; 4] = [[0, 4, 1, 5], [4, 0, 5, 1], [3, 7, 2, 6], [7, 3, 6, 2]];
const MAGIC: [[i32; 4]; 4] = [[0, 6, 1, 7], [4, 2, 5, 3], [3, 5, 2, 4], [7, 1, 6, 0]];

/// The combiner's 9-bit result to 8 bits: 256-383 saturate to 255, 384-511 wrap to 0 (n64brew).
#[inline]
fn cc_clamp(v: i32) -> i32 {
    let r = v & 0x1FF;
    if r & 0x100 != 0 { if r & 0x80 != 0 { 0 } else { 255 } } else { r }
}

#[inline]
fn sext9(v: i32) -> i32 {
    (v << 23) >> 23
}

/// Z: 18 bits stored as 14 (3-bit exponent counting leading ones, 11-bit mantissa) plus a 4-bit
/// log2 of dz split between the 16-bit word's low bits and the two hidden bits.
fn z_compress(z: u32) -> u32 {
    let e = ((!z << 14).leading_zeros()).min(7);
    let m = if e < 7 { (z >> (6 - e)) & 0x7FF } else { z & 0x7FF };
    e << 11 | m
}

fn z_decompress(c: u32) -> u32 {
    let e = (c >> 11) & 7;
    let m = c & 0x7FF;
    let ones = ((1u32 << e) - 1) << (18 - e);
    if e < 7 { ones | m << (6 - e) } else { ones | m }
}

fn dz_compress(dz: u32) -> u32 {
    if dz == 0 { 0 } else { (31 - dz.leading_zeros()).min(15) }
}

/// Per-pixel inputs to the pipeline.
struct Pixel {
    x: i32,
    y: i32,
    /// Eight-sample coverage (0-8).
    cvg: u32,
    shade: [i32; 4],
    s: i32,
    t: i32,
    /// The next pixel's S and T (x + 1), for TEX1's hazard reads (n64brew RH#001/RH#002).
    sn: i32,
    tn: i32,
    /// The tile TEX0 reads (the base tile plus the LOD level) and LOD_FRACTION.
    tile: usize,
    lod_frac: i32,
    z: u32,
    dz: u32,
}

/// A force_blend (no divide) blender sum past 255. FITTED from krom AlphaCoverage's hardware
/// capture, one ROM, mechanism unknown (docs/COMPAT.md): a sum above 288 comes out as sum - 280,
/// one from 256 to 288 saturates to 255. Below 256 it is the sum, as before.
fn force_blend_sum(v: i32) -> i32 {
    if v > 288 { (v - 280).min(255) } else { v }
}

/// Texture LOD from L (the texel step per pixel in 1/32 texels): (TEX0's tile, LOD_FRACTION).
/// n64brew (Set Primitive Color): L = 32 * 2^N selects tile base + N, bounded by the triangle's
/// maximum level; below `min_level` the base tile is used. LOD_FRACTION is L / 2^N - 1 in
/// 0-255: libdragon's test_rdpq_sprite_lod sees level 1 with LOD_FRACTION 255/256 just under
/// two texels per pixel. Magnification (L < 32) takes the base tile with LOD_FRACTION 0; detail
/// and sharpen are not modelled (docs/COMPAT.md).
fn lod(l: u32, levels: u32, min_level: u32, base: usize) -> (usize, i32) {
    if l < 32 || l < min_level {
        return (base, 0);
    }
    let n = (31 - l.leading_zeros()) - 5;
    // At the last level there is no next tile to blend toward.
    if n >= levels {
        return ((base + levels as usize) & 7, 0);
    }
    let frac = ((l << 8) >> (n + 5)) as i32 - 256;
    ((base + n as usize) & 7, frac.clamp(0, 255))
}

impl Rdp {
    // ---- commands ------------------------------------------------------------------------------

    pub(super) fn triangle(&mut self, c: &[u64], mem: &mut [u8]) {
        let w0 = c[0];
        let mut p = Prim {
            lmajor: w0 >> 55 & 1 != 0,
            tile: ((w0 >> 48) & 7) as usize,
            levels: ((w0 >> 51) & 7) as u32,
            yl: sext(w0 >> 32, 14) as i32,
            ym: sext(w0 >> 16, 14) as i32,
            yh: sext(w0, 14) as i32,
            xl: sext(c[1] >> 32, 28),
            dxl: sext(c[1], 30),
            xh: sext(c[2] >> 32, 28),
            dxh: sext(c[2], 30),
            xm: sext(c[3] >> 32, 28),
            dxm: sext(c[3], 30),
            ..Prim::default()
        };
        let id = (w0 >> 56) as u8 & 0x3F;
        let mut i = 4;
        if id & 4 != 0 {
            let s = &c[i..i + 8];
            for k in 0..4 {
                p.attr[k as usize] = Attr {
                    v: fixed(lane(s[0], k), lane(s[2], k)),
                    dx: fixed(lane(s[1], k), lane(s[3], k)),
                    de: fixed(lane(s[4], k), lane(s[6], k)),
                };
            }
            p.shade = true;
            i += 8;
        }
        if id & 2 != 0 {
            let s = &c[i..i + 8];
            for k in 0..3 {
                p.attr[S + k as usize] = Attr {
                    v: fixed(lane(s[0], k), lane(s[2], k)),
                    dx: fixed(lane(s[1], k), lane(s[3], k)),
                    de: fixed(lane(s[4], k), lane(s[6], k)),
                };
            }
            p.tex = true;
            i += 8;
        }
        if id & 1 != 0 {
            let (z0, z1) = (c[i], c[i + 1]);
            p.attr[Z] = Attr { v: (z0 >> 32) as i32 as i64, dx: z0 as i32 as i64, de: (z1 >> 32) as i32 as i64 };
            p.dz = (z0 as i32 as i64).abs() + (z1 as i32 as i64).abs();
        }
        if self.modes.cycle == CYCLE_FILL {
            self.walk(&p, mem, |rdp, mem, x, y, _, _| rdp.fill_pixel(mem, x, y));
        } else {
            self.walk_shaded(&p, mem);
        }
    }

    pub(super) fn fill_rectangle(&mut self, w: u64, mem: &mut [u8]) {
        let f = |n: u32| ((w >> n) & 0xFFF) as i32;
        let (xl, yl, xh, yh) = (f(44), f(32), f(12), f(0));
        match self.modes.cycle {
            CYCLE_FILL => self.box_rect(xh, yh, xl, yl, mem, |rdp, mem, x, y| rdp.fill_pixel(mem, x, y)),
            CYCLE_COPY => self.copy_rect(xh, yh, xl, yl, 0, 0, 0, 0, 0, false, mem),
            _ => {
                let p = self.rect_prim(xh, yh, xl, yl, 0);
                self.walk_shaded(&p, mem);
            }
        }
    }

    pub(super) fn texture_rectangle(&mut self, c: &[u64], flip: bool, mem: &mut [u8]) {
        let w = c[0];
        let f = |n: u32| ((w >> n) & 0xFFF) as i32;
        let (xl, yl, tile, xh, yh) = (f(44), f(32), ((w >> 24) & 7) as usize, f(12), f(0));
        let w1 = c[1];
        let s = (w1 >> 48) as u16 as i16 as i32;
        let t = (w1 >> 32) as u16 as i16 as i32;
        let dsdx = (w1 >> 16) as u16 as i16 as i32;
        let dtdy = w1 as u16 as i16 as i32;
        match self.modes.cycle {
            CYCLE_FILL => self.box_rect(xh, yh, xl, yl, mem, |rdp, mem, x, y| rdp.fill_pixel(mem, x, y)),
            CYCLE_COPY => self.copy_rect(xh, yh, xl, yl, tile, s, t, dsdx, dtdy, flip, mem),
            _ => {
                let mut p = self.rect_prim(xh, yh, xl, yl, tile);
                p.tex = true;
                p.flat_tex = true;
                // s10.5 and s5.10 to the s10.21 the triangle path interpolates.
                let (sx, sy) = if flip { (0, dsdx) } else { (dsdx, 0) };
                let (tx, ty) = if flip { (dtdy, 0) } else { (0, dtdy) };
                p.attr[S] = Attr { v: (s as i64) << 16, dx: (sx as i64) << 11, de: (sy as i64) << 11 };
                p.attr[T] = Attr { v: (t as i64) << 16, dx: (tx as i64) << 11, de: (ty as i64) << 11 };
                self.walk_shaded(&p, mem);
            }
        }
    }

    /// A rectangle as the left-major triangle it is internally (n64brew).
    fn rect_prim(&self, xh: i32, yh: i32, xl: i32, yl: i32, tile: usize) -> Prim {
        let x = |v: i32| (v as i64) << 14;
        Prim { lmajor: true, yh, ym: yl, yl, xh: x(xh), xm: x(xl), xl: x(xl), tile, flat_tex: true, ..Prim::default() }
    }

    // ---- fill and copy -------------------------------------------------------------------------

    /// FILL and COPY rectangles: the fractions are ignored and the lower-right edges are
    /// inclusive; the scissor is inclusive on the right, exclusive at the bottom (n64brew).
    fn rect_bounds(&self, xh: i32, yh: i32, xl: i32, yl: i32) -> (i32, i32, i32, i32) {
        let sc = self.scissor;
        let x0 = (xh >> 2).max(sc.xh >> 2);
        let y0 = (yh >> 2).max(sc.yh >> 2);
        let x1 = (xl >> 2).min(sc.xl >> 2);
        let y1 = (yl >> 2).min((sc.yl >> 2) - 1);
        (x0, y0, x1, y1)
    }

    fn box_rect(&mut self, xh: i32, yh: i32, xl: i32, yl: i32, mem: &mut [u8], mut px: impl FnMut(&mut Rdp, &mut [u8], i32, i32)) {
        let (x0, y0, x1, y1) = self.rect_bounds(xh, yh, xl, yl);
        for y in y0..=y1 {
            if self.skip_line(y) {
                continue;
            }
            for x in x0..=x1 {
                px(self, mem, x, y);
            }
        }
    }

    fn skip_line(&self, y: i32) -> bool {
        (self.scissor.field && (y & 1 != 0) != self.scissor.odd) || (self.band.0 > 1 && (y as u32 >> 3) % self.band.0 != self.band.1)
    }

    fn fill_pixel(&mut self, mem: &mut [u8], x: i32, y: i32) {
        let img = self.color;
        let i = y as u32 * img.width + x as u32;
        match img.size {
            2 => {
                let a = img.addr + i * 2;
                let v = if x & 1 != 0 { self.fill } else { self.fill >> 16 };
                self.write16(mem, a, v as u16, (v & 1) as u8 * 3);
            }
            3 => {
                let a = img.addr + i * 4;
                write_bytes(mem, a, &self.fill.to_be_bytes());
            }
            1 => {
                let a = img.addr + i;
                let v = (self.fill >> (8 * (3 - (x & 3)))) as u8;
                write_bytes(mem, a, &[v]);
            }
            _ => {}
        }
    }

    /// The S coordinate of pixel `x` in a COPY rectangle: the hardware writes 64 bits of pixels
    /// per step, so dsdx advances once per group and the group's pixels take consecutive texels.
    #[allow(clippy::too_many_arguments)]
    fn copy_rect(
        &mut self,
        xh: i32,
        yh: i32,
        xl: i32,
        yl: i32,
        tile: usize,
        s: i32,
        t: i32,
        dsdx: i32,
        dtdy: i32,
        flip: bool,
        mem: &mut [u8],
    ) {
        let (x0, y0, x1, y1) = self.rect_bounds(xh, yh, xl, yl);
        let per = match self.color.size {
            1 => 8,
            3 => 2,
            _ => 4,
        };
        let (ux, uy) = (xh >> 2, yh >> 2);
        for y in y0..=y1 {
            if self.skip_line(y) {
                continue;
            }
            for x in x0..=x1 {
                let (dx, dy) = (x - ux, y - uy);
                // s10.5 + s5.10 * n: work in 10 fractional bits.
                let along = |c: i32, d: i32, n: i32| ((c << 5) + d * n) >> 10;
                let (ss, tt) = if flip {
                    (along(s, dsdx, dy), (((t << 5) + dtdy * (dx / per)) >> 10) + dx % per)
                } else {
                    ((((s << 5) + dsdx * (dx / per)) >> 10) + dx % per, along(t, dtdy, dy))
                };
                self.copy_pixel(mem, x, y, tile, ss, tt);
            }
        }
    }

    /// One COPY pixel: the texel as stored (or through the palette), alpha compare by the color
    /// image's size (n64brew "Pipeline", Copy).
    fn copy_pixel(&mut self, mem: &mut [u8], x: i32, y: i32, ti: usize, s: i32, t: i32) {
        let tile = self.tiles[ti & 7];
        let (a, b) = self.coords(&tile, s << 5, t << 5, true);
        let img = self.color;
        let i = y as u32 * img.width + x as u32;
        match img.size {
            2 => {
                let v = self.texel_raw(&tile, a.i0, b.i0, 2);
                if self.modes.alpha_compare && v & 1 == 0 {
                    return;
                }
                self.write16(mem, img.addr + i * 2, v as u16, (v & 1) as u8 * 3);
            }
            1 => {
                let v = self.texel_raw(&tile, a.i0, b.i0, 1);
                if self.modes.alpha_compare {
                    let thr = if self.modes.dither_alpha { self.noise_at(x, y, 4) & 0xFF } else { self.blend[3] as u32 };
                    if v < thr {
                        return;
                    }
                }
                write_bytes(mem, img.addr + i, &[v as u8]);
            }
            _ => {}
        }
    }

    // ---- the edge walk -------------------------------------------------------------------------

    /// Walks `p`'s pixels: `px(rdp, mem, x, y, cvg16, cvg8)` for every pixel with coverage.
    fn walk(&mut self, p: &Prim, mem: &mut [u8], mut px: impl FnMut(&mut Rdp, &mut [u8], i32, i32, u32, u32)) {
        let sc = self.scissor;
        let ytop = p.yh.max(((sc.yh + 3) >> 2) << 2);
        let ybot = p.yl.min(sc.yl);
        if ytop >= ybot {
            return;
        }
        let qleft = ((sc.xh as i64 + 3) >> 2) << 2;
        let inclusive = self.modes.cycle == CYCLE_FILL;
        let qright = sc.xl as i64;
        let y0 = (p.yh & !3) as i64;
        for row in (ytop >> 2)..=((ybot - 1) >> 2) {
            if self.skip_line(row) {
                continue;
            }
            // Per subscanline: the covered quarter columns [lo, hi], or none.
            let mut lo = [i64::MAX; 4];
            let mut hi = [i64::MIN; 4];
            let mut first = i64::MAX;
            let mut last = i64::MIN;
            for k in 0..4 {
                let y = row * 4 + k;
                if y < ytop || y >= ybot {
                    continue;
                }
                let yy = y as i64;
                let major = p.xh * 4 + p.dxh * (yy - y0);
                let minor = if y < p.ym { p.xm * 4 + p.dxm * (yy - y0) } else { p.xl * 4 + p.dxl * (yy - p.ym as i64) };
                let (left, right) = if p.lmajor { (major, minor) } else { (minor, major) };
                if right < left {
                    continue;
                }
                let l = (left >> 16).max(qleft);
                // FILL spans include the right edge's quarter column (krom's fill
                // triangles are a pixel wider on the right than the 1-cycle walk).
                let r = if inclusive { right >> 16 } else { (right - 8) >> 16 }.min(qright - 1);
                if r < l {
                    continue;
                }
                lo[k as usize] = l;
                hi[k as usize] = r;
                first = first.min(l >> 2);
                last = last.max(r >> 2);
            }
            if first > last {
                continue;
            }
            // Pixels every subscanline covers whole: 16 samples, 8 for AA, without the loop.
            let (full_lo, full_hi) = if lo.iter().all(|&l| l != i64::MAX) {
                ((lo.iter().max().unwrap() + 3) >> 2, ((hi.iter().min().unwrap() + 1) >> 2) - 1)
            } else {
                (1, 0)
            };
            for x in first..=last {
                if full_lo <= x && x <= full_hi {
                    px(self, mem, x as i32, row, 16, 8);
                    continue;
                }
                let (q0, q1) = (x * 4, x * 4 + 3);
                let mut cvg16 = 0;
                let mut cvg8 = 0;
                for k in 0..4 {
                    let (l, r) = (lo[k].max(q0), hi[k].min(q1));
                    if l > r {
                        continue;
                    }
                    cvg16 += (r - l + 1) as u32;
                    // Staggered samples: columns 0 and 2 on even subscanlines, 1 and 3 on odd.
                    let off = (k & 1) as i64;
                    cvg8 += (l <= q0 + off && q0 + off <= r) as u32 + (l <= q0 + off + 2 && q0 + off + 2 <= r) as u32;
                }
                if cvg16 != 0 {
                    px(self, mem, x as i32, row, cvg16, cvg8);
                }
            }
        }
    }

    /// Walks `p` through the 1- or 2-cycle pipeline (or COPY for textured triangles).
    fn walk_shaded(&mut self, p: &Prim, mem: &mut [u8]) {
        let y0px = (p.yh >> 2) as i64;
        let y0 = (p.yh & !3) as i64;
        let copy = self.modes.cycle == CYCLE_COPY;
        let needs = self.tex_needs();
        self.walk(p, mem, |rdp, mem, x, y, _cvg16, cvg8| {
            // The attributes at this pixel: along the major edge to the row, then across.
            let rows = y as i64 - y0px;
            let xmaj = (p.xh * 4 + p.dxh * (y as i64 * 4 - y0)) >> 2;
            let dx = ((x as i64) << 16) - xmaj;
            let at = |a: &Attr| a.v + a.de * rows + ((a.dx * dx) >> 16);
            let st_at = |rows: i64, dx: i64| {
                let at = |a: &Attr| a.v + a.de * rows + ((a.dx * dx) >> 16);
                let (s, t) = (at(&p.attr[S]), at(&p.attr[T]));
                if rdp.modes.persp && !p.flat_tex {
                    let w = at(&p.attr[W]).max(1);
                    let d = |c: i64| ((c << 15) / w).clamp(-0x8000, 0x7FFF) as i32;
                    (d(s), d(t))
                } else {
                    ((s >> 16) as i32, (t >> 16) as i32)
                }
            };
            let st = |dx: i64| st_at(rows, dx);
            let (s, t) = if p.tex || p.flat_tex { st(dx) } else { (0, 0) };
            let (sn, tn) = if (needs.2 || rdp.modes.lod) && (p.tex || p.flat_tex) { st(dx + (1 << 16)) } else { (s, t) };
            // Texture LOD (triangles): L, the larger S/T step to the next pixel across or down, in
            // 1/32 texels; L = 32 * 2^N selects tile base + N (n64brew Set Primitive Color).
            let (tile, lod_frac) = if rdp.modes.lod && p.tex && !p.flat_tex {
                let xmaj1 = (p.xh * 4 + p.dxh * ((y as i64 + 1) * 4 - y0)) >> 2;
                let (sd, td) = st_at(rows + 1, ((x as i64) << 16) - xmaj1);
                let l = [sn - s, tn - t, sd - s, td - t].iter().map(|d| d.unsigned_abs()).max().unwrap();
                lod(l, p.levels, rdp.prim_min_level as u32, p.tile)
            } else {
                (p.tile, if rdp.modes.lod { 0 } else { 255 })
            };
            if copy {
                // COPY steps once per 64-bit group of pixels: S advances by DsDx per group, the
                // group's pixels take consecutive texels (as copy_rect does).
                let per = match rdp.color.size {
                    1 => 8,
                    3 => 2,
                    _ => 4,
                };
                let xg = x & !(per - 1);
                let dxg = (((xg as i64) << 16) - xmaj) / per as i64;
                let sg = p.attr[S].v + p.attr[S].de * rows + ((p.attr[S].dx * dxg) >> 16);
                rdp.copy_pixel(mem, x, y, p.tile, ((sg >> 16) as i32 >> 5) + (x - xg), t >> 5);
                return;
            }
            let mut shade = [0; 4];
            if p.shade {
                for (c, v) in shade.iter_mut().enumerate() {
                    *v = ((at(&p.attr[c]) >> 16) as i32).clamp(0, 255);
                }
            }
            let (z, dz) = if rdp.modes.z_prim {
                (((rdp.prim_z & 0x7FFF) as u32) << 3, rdp.prim_dz as u32)
            } else {
                ((at(&p.attr[Z]) >> 13).clamp(0, 0x3FFFF) as u32, (p.dz >> 13).min(0xFFFF) as u32)
            };
            let px = Pixel { x, y, cvg: cvg8, shade, s, t, sn, tn, tile, lod_frac, z, dz };
            rdp.pixel(mem, &px, needs);
        });
    }

    // ---- the pixel pipeline --------------------------------------------------------------------

    /// One combiner cycle; `comb` is the previous cycle's result (9-bit signed). The constant
    /// one is +256 (n64brew), not a 9-bit -256.
    #[allow(clippy::too_many_arguments)]
    fn combine(&mut self, cyc: usize, comb: [i32; 4], tex0: [i32; 4], tex1: [i32; 4], shade: [i32; 4], lod_frac: i32) -> [i32; 4] {
        let sel = self.cc[cyc];
        let prim = self.prim.map(i32::from);
        let env = self.env.map(i32::from);
        let noise = ((self.noise_at(self.px_at.0, self.px_at.1, cyc as u32) & 7) << 6 | 0x20) as i32;
        // Each selector picks a three-channel input once; then the arithmetic runs over the
        // channels (rather than matching every selector for every channel).
        let rgb = |v: [i32; 4]| [v[0], v[1], v[2]];
        let a = match sel[0] {
            0 => rgb(comb),
            1 => rgb(tex0),
            2 => rgb(tex1),
            3 => rgb(prim),
            4 => rgb(shade),
            5 => rgb(env),
            6 => [256; 3],
            7 => [noise; 3],
            _ => [0; 3],
        };
        let b = match sel[1] {
            0 => rgb(comb),
            1 => rgb(tex0),
            2 => rgb(tex1),
            3 => rgb(prim),
            4 => rgb(shade),
            5 => rgb(env),
            6 => self.key_center.map(i32::from),
            7 => [self.k[4]; 3],
            _ => [0; 3],
        };
        let m = match sel[2] {
            0 => rgb(comb),
            1 => rgb(tex0),
            2 => rgb(tex1),
            3 => rgb(prim),
            4 => rgb(shade),
            5 => rgb(env),
            6 => self.key_scale.map(i32::from),
            7 => [comb[3]; 3],
            8 => [tex0[3]; 3],
            9 => [tex1[3]; 3],
            10 => [prim[3]; 3],
            11 => [shade[3]; 3],
            12 => [env[3]; 3],
            13 => [lod_frac; 3],
            14 => [self.prim_lod_frac as i32; 3],
            15 => [self.k[5]; 3],
            _ => [0; 3],
        };
        let d = match sel[3] {
            0 => rgb(comb),
            1 => rgb(tex0),
            2 => rgb(tex1),
            3 => rgb(prim),
            4 => rgb(shade),
            5 => rgb(env),
            6 => [256; 3],
            _ => [0; 3],
        };
        let mut out = [0; 4];
        for c in 0..3 {
            out[c] = ((a[c] - b[c]) * m[c] + (d[c] << 8) + 0x80) >> 8;
        }
        let alpha = |s: u8| match s {
            0 => comb[3],
            1 => tex0[3],
            2 => tex1[3],
            3 => prim[3],
            4 => shade[3],
            5 => env[3],
            6 => 256,
            _ => 0,
        };
        let m = match sel[6] {
            0 => lod_frac,
            1 => tex0[3],
            2 => tex1[3],
            3 => prim[3],
            4 => shade[3],
            5 => env[3],
            6 => self.prim_lod_frac as i32,
            _ => 0,
        };
        out[3] = ((alpha(sel[4]) - alpha(sel[5])) * m + (alpha(sel[7]) << 8) + 0x80) >> 8;
        out
    }

    /// Which textures the combiner reads (TEX0, TEX1): fixed for a primitive, so `walk_shaded`
    /// asks once.
    fn tex_needs(&self) -> (bool, bool, bool) {
        let uses = |cyc: usize, v: u8| {
            let s = self.cc[cyc];
            s[0] == v || s[1] == v || s[3] == v || s[2] == v || s[2] == v + 7 || s[4] == v || s[5] == v || s[6] == v || s[7] == v
        };
        let two = self.modes.cycle == CYCLE_2;
        // The last cycle's TEX1 is the next pixel's TEX0 (RH#001); in 2-cycle the second cycle's
        // TEX0 reads TEX1 (RH#002).
        let need0 = uses(1, 1) || (two && uses(0, 1));
        let need1 = two && (uses(0, 2) || uses(1, 1));
        // The last cycle's TEX1: the next pixel's TEX0.
        (need0, need1, uses(1, 2))
    }

    fn pixel(&mut self, mem: &mut [u8], px: &Pixel, (need0, need1, need_next): (bool, bool, bool)) {
        let tile = px.tile;
        let m = self.modes;
        let two = m.cycle == CYCLE_2;
        self.px_at = (px.x, px.y);
        let tex0 = if need0 { self.sample(tile, px.s, px.t) } else { [0; 4] };
        let tex1 = if need1 { self.sample(tile + 1, px.s, px.t) } else { [0; 4] };
        let next = if need_next { self.sample(tile, px.sn, px.tn) } else { [0; 4] };
        // LOD_FRACTION with LOD off: krom's texture rectangles multiply alpha by it and draw opaque.
        let lod_frac = px.lod_frac;
        let c = if two {
            let c0 = self.combine(0, [0; 4], tex0, tex1, px.shade, lod_frac).map(|v| sext9(v & 0x1FF));
            // Second cycle: TEX0 reads the second texture, TEX1 the next pixel's TEX0 (RH#002).
            self.combine(1, c0, tex1, next, px.shade, lod_frac)
        } else {
            // 1-cycle: TEX1 reads the next pixel's TEX0 (n64brew RH#001).
            self.combine(1, [0; 4], tex0, next, px.shade, lod_frac)
        };
        let color = c.map(cc_clamp);
        if self.probe == Some((px.x, px.y)) {
            {
                let tile = &self.tiles[tile & 7];
                let (a, b) = self.coords(tile, px.s, px.t, false);
                eprintln!(
                    "pixel {},{}: s {:#x} t {:#x} -> ({},{})/({},{}) frac {},{} tex0 {:?} tex1 {:?} shade {:?} color {:?} cvg {}",
                    px.x, px.y, px.s, px.t, a.i0, b.i0, a.i1, b.i1, a.frac, b.frac, tex0, tex1, px.shade, color, px.cvg
                );
            }
        }

        // Alpha fixup and coverage.
        let mut cvg = px.cvg;
        if !m.aa {
            cvg = cvg.max(1);
        }
        let alpha = color[3];
        if m.cvg_x_alpha {
            cvg = (cvg * alpha as u32 + 128) >> 8;
        }
        let blend_a =
            if m.alpha_cvg_sel { if m.cvg_x_alpha { (cvg as i32 * 32).min(255) } else { (px.cvg as i32 * 32).min(255) } } else { alpha };
        if m.alpha_compare {
            let thr = if m.dither_alpha { (self.noise_at(px.x, px.y, 2) & 0xFF) as i32 } else { self.blend[3] as i32 };
            if blend_a < thr {
                return;
            }
        }
        if m.aa && cvg == 0 {
            return;
        }

        // Z.
        let img = self.color;
        let i = px.y as u32 * img.width + px.x as u32;
        let za = self.z_addr + i * 2;
        let dz4 = dz_compress(px.dz);
        // With Z, an antialiased edge blends only where it meets the surface in memory (within
        // dz: the shared edge of adjacent triangles); a surface in front replaces the pixel and
        // its coverage (n64brew "Pipeline": blend enable comes from the depth compare).
        let mut near = true;
        if m.z_compare {
            let (zm, dzm) = self.read_z(mem, za);
            let max_dz = (1u32 << dz4).max(1 << dzm);
            near = px.z.abs_diff(zm) <= max_dz;
            let front = px.z < zm || zm == 0x3FFFF;
            let pass = match m.z_mode {
                0 | 1 => front || near,
                2 => front,
                _ => near,
            };
            if !pass {
                return;
            }
        }

        // Memory, the blender, coverage, write.
        let (mem_c, mem_cvg) = if m.image_read { self.read_color(mem, img.addr, i) } else { ([0; 3], 7) };
        let edge = cvg < 8;
        let blend_on = m.force_blend || (m.aa && edge && near);
        let mut rgb = [color[0], color[1], color[2]];
        // The last cycle's M input: what color_on_cvg writes without a coverage overflow.
        let mut m_in = rgb;
        let cycles = if two { 2 } else { 1 };
        for cyc in 0..cycles {
            let b = m.blend[cyc];
            let input = |s: u8, rdp: &Rdp, prev: [i32; 3]| match s {
                0 => prev,
                1 => mem_c,
                2 => [rdp.blend[0], rdp.blend[1], rdp.blend[2]].map(i32::from),
                _ => [rdp.fog[0], rdp.fog[1], rdp.fog[2]].map(i32::from),
            };
            let p = input(b[0], self, rgb);
            let mm = input(b[2], self, rgb);
            let a8 = match b[1] {
                0 => blend_a,
                1 => self.fog[3] as i32,
                2 => px.shade[3],
                _ => 0,
            };
            // The blender works on 5-bit alphas and adds one to B (krom's texture rectangles:
            // a white texel at full alpha over yellow blends to blue 247 = (255 * 31 + 0) / 32).
            let aw = a8 >> 3;
            let bw = match b[3] {
                0 => 32 - aw,
                1 => (mem_cvg as i32 + 1) * 4,
                2 => 32,
                _ => 0,
            };
            let last = cyc + 1 == cycles;
            if last {
                m_in = mm;
            }
            if !last || blend_on {
                let div = !m.force_blend && last && aw + bw > 0;
                for ch in 0..3 {
                    let sum = p[ch] * aw + mm[ch] * bw;
                    rgb[ch] = if div {
                        sum / (aw + bw)
                    } else if m.force_blend {
                        force_blend_sum(sum >> 5)
                    } else {
                        sum >> 5
                    }
                    .clamp(0, 255);
                }
            } else {
                rgb = p;
            }
        }

        let overflow = mem_cvg + cvg > 8;
        let new_cvg = match m.cvg_dest {
            // A replacing antialiased pixel keeps only its own coverage.
            0 | 1 if m.aa && m.z_compare && !near => cvg.saturating_sub(1),
            0 => (mem_cvg + cvg).min(8).saturating_sub(1),
            1 => (mem_cvg + cvg).wrapping_sub(1) & 7,
            2 => 7,
            _ => mem_cvg,
        };
        // n64brew: without an overflow color_on_cvg writes the blender's M input verbatim
        // (krom's AlphaCoverage: memory where M is memory, the pixel where M is the pixel).
        if m.color_on_cvg && !overflow {
            rgb = m_in;
        }
        self.write_color(mem, img.addr, i, px.x, px.y, rgb, new_cvg);
        if m.z_update {
            let zc = z_compress(px.z);
            self.write16(mem, za, (zc << 2 | dz4 >> 2) as u16, (dz4 & 3) as u8);
        }
    }

    fn read_z(&self, mem: &[u8], a: u32) -> (u32, u32) {
        let v = (rd8(mem, a) as u32) << 8 | rd8(mem, a + 1) as u32;
        let h = self.hidden.get(((a & 0xFF_FFFF) >> 1) as usize).unwrap_or(0) as u32;
        (z_decompress(v >> 2), (v & 3) << 2 | h)
    }

    /// The color image's pixel `i`: RGB and its coverage (0-7).
    fn read_color(&self, mem: &[u8], base: u32, i: u32) -> ([i32; 3], u32) {
        match self.color.size {
            2 => {
                let a = base + i * 2;
                let v = (rd8(mem, a) as u32) << 8 | rd8(mem, a + 1) as u32;
                let h = self.hidden.get(((a & 0xFF_FFFF) >> 1) as usize).unwrap_or(0) as u32;
                // Five bits shifted up, not replicated: an alpha-0 blend then writes memory back
                // unchanged through the dither (krom's texture rectangles keep their background).
                let c = |x: u32| (x << 3) as i32;
                ([c((v >> 11) & 31), c((v >> 6) & 31), c((v >> 1) & 31)], (v & 1) << 2 | h)
            }
            3 => {
                let a = base + i * 4;
                ([rd8(mem, a), rd8(mem, a + 1), rd8(mem, a + 2)].map(i32::from), rd8(mem, a + 3) as u32 >> 5)
            }
            _ => {
                let v = rd8(mem, base + i) as i32;
                ([v; 3], 7)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn write_color(&mut self, mem: &mut [u8], base: u32, i: u32, x: i32, y: i32, rgb: [i32; 3], cvg: u32) {
        match self.color.size {
            2 => {
                let d = match self.modes.rgb_dither {
                    0 => MAGIC[(y & 3) as usize][(x & 3) as usize],
                    1 => BAYER[(y & 3) as usize][(x & 3) as usize],
                    2 => (self.noise_at(x, y, 3) & 7) as i32,
                    _ => -1,
                };
                let q = |c: i32| {
                    if d < 0 { (c >> 3) as u16 } else { ((c >> 3) + ((c & 7) > d) as i32).min(31) as u16 }
                };
                let v = q(rgb[0]) << 11 | q(rgb[1]) << 6 | q(rgb[2]) << 1 | ((cvg >> 2) & 1) as u16;
                self.write16(mem, base + i * 2, v, (cvg & 3) as u8);
            }
            3 => {
                let px = [rgb[0] as u8, rgb[1] as u8, rgb[2] as u8, (cvg << 5) as u8];
                write_bytes(mem, base + i * 4, &px);
            }
            1 => write_bytes(mem, base + i, &[rgb[0] as u8]),
            _ => {}
        }
    }

    fn write16(&mut self, mem: &mut [u8], a: u32, v: u16, hidden: u8) {
        let a = a & 0xFF_FFFE;
        write_bytes(mem, a, &v.to_be_bytes());
        self.hidden.set((a >> 1) as usize, hidden);
    }
}

fn write_bytes(mem: &mut [u8], a: u32, b: &[u8]) {
    let a = (a & 0xFF_FFFF) as usize;
    if let Some(d) = mem.get_mut(a..a + b.len()) {
        d.copy_from_slice(b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn z_round_trip() {
        for z in [0u32, 1, 0x1FFFF, 0x20000, 0x3F800, 0x3FFFF, 0x2ABCD] {
            let back = z_decompress(z_compress(z));
            assert!(back <= z && z - back < 1 << 7, "{z:x} -> {back:x}");
        }
        assert_eq!(z_decompress(z_compress(0x3FFFF)), 0x3FFFF);
    }

    /// libdragon's test_rdpq_sprite_lod runs on hardware: about two texels per pixel (24 texels
    /// over 11.99998 pixels, trilinear) draws mip level 1, with LOD_FRACTION 255/256. Either
    /// side of L = 64 must give level 1's colour: tile base with a fraction near 255, or tile
    /// base + 1 with 0. Beyond it, the n64brew rule L = 32 * 2^N selects base + N.
    #[test]
    fn lod_matches_libdragons_hardware_point() {
        let (tile, frac) = lod(63, 3, 0, 0);
        assert_eq!(tile, 0);
        assert!(frac >= 248, "{frac}");
        assert_eq!(lod(64, 3, 0, 0), (1, 0));
        assert_eq!(lod(96, 3, 0, 0), (1, 128));
        assert_eq!(lod(128, 3, 0, 2), (4, 0));
        // Magnification and min_level take the base tile; the last level does not blend on.
        assert_eq!(lod(20, 3, 0, 5), (5, 0));
        assert_eq!(lod(40, 3, 48, 1), (1, 0));
        assert_eq!(lod(1000, 2, 0, 0), (2, 0));
        assert_eq!(lod(1000, 2, 0, 7), (1, 0));
    }

    /// The fitted force_blend overflow's breakpoints (krom AlphaCoverage), after the clamp the
    /// blender applies.
    #[test]
    fn force_blend_overflow_breakpoints() {
        let out = |v: i32| force_blend_sum(v).clamp(0, 255);
        assert_eq!(out(255), 255);
        assert_eq!(out(256), 255);
        assert_eq!(out(288), 255);
        assert_eq!(out(289), 9);
        assert_eq!(out(502), 222);
        assert_eq!(out(535), 255);
        assert_eq!(out(600), 255);
    }

    #[test]
    fn combiner_clamp() {
        assert_eq!(cc_clamp(255), 255);
        assert_eq!(cc_clamp(300), 255);
        assert_eq!(cc_clamp(400), 0);
        assert_eq!(cc_clamp(-1), 0);
    }
}
