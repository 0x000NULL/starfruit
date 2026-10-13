//! Texture sampling: the coordinate stage (shift, tile origin, clamp, mirror, mask; n64brew
//! "Pipeline" and Set Tile), TMEM addressing (odd rows have their 32-bit words swapped, 32-bit and
//! YUV texels split across the two 2 KB halves, palettes in the high half with each entry
//! quadrupled), the formats, and the 3-point bilinear filter.

use super::{Rdp, Tile};

/// One axis of the coordinate stage: the two texel indices a 2x2 filter needs and the fraction.
#[derive(Clone, Copy)]
pub(super) struct Axis {
    pub i0: i32,
    pub i1: i32,
    pub frac: i32,
}

#[allow(clippy::too_many_arguments)]
fn axis(c: i32, shift: u32, lo: i32, hi: i32, clamp: bool, mirror: bool, mask: u32, copy: bool) -> Axis {
    let mut c = match shift {
        0 => c,
        1..=10 => c >> shift,
        _ => c << (16 - shift),
    };
    c -= lo << 3;
    let mut frac = c & 31;
    let mut i0 = c >> 5;
    let mut i1 = i0 + 1;
    if !copy && (clamp || mask == 0) {
        let max = (hi - lo) << 3;
        if c < 0 {
            (i0, i1, frac) = (0, 0, 0);
        } else if c >= max {
            let m = max >> 5;
            (i0, i1, frac) = (m, m, 0);
        } else if i1 > max >> 5 {
            i1 = max >> 5;
        }
    }
    if mask != 0 {
        let m = mask.min(10);
        let wrap = |i: i32| {
            let i = if mirror && (i >> m) & 1 != 0 { !i } else { i };
            i & ((1 << m) - 1)
        };
        i0 = wrap(i0);
        i1 = wrap(i1);
    }
    Axis { i0, i1, frac }
}

#[inline]
fn rgba16(v: u32) -> [i32; 4] {
    let c = |x: u32| ((x << 3) | (x >> 2)) as i32;
    [c((v >> 11) & 31), c((v >> 6) & 31), c((v >> 1) & 31), if v & 1 != 0 { 255 } else { 0 }]
}

#[inline]
fn ia16(v: u32) -> [i32; 4] {
    let i = (v >> 8) as i32;
    [i, i, i, (v & 0xFF) as i32]
}

impl Rdp {
    /// The tile's coordinate stage for (s, t) in s10.5.
    pub(super) fn coords(&self, tile: &Tile, s: i32, t: i32, copy: bool) -> (Axis, Axis) {
        (
            axis(s, tile.shift_s, tile.sl, tile.sh, tile.clamp_s, tile.mirror_s, tile.mask_s, copy),
            axis(t, tile.shift_t, tile.tl, tile.th, tile.clamp_t, tile.mirror_t, tile.mask_t, copy),
        )
    }

    #[inline]
    fn tmem16(&self, a: u32) -> u32 {
        let a = (a & 0xFFE) as usize;
        (self.tmem[a] as u32) << 8 | self.tmem[a + 1] as u32
    }

    /// A palette entry (the first of its four copies).
    #[inline]
    fn palette(&self, index: u32) -> u32 {
        self.tmem16(0x800 + (index & 0xFF) * 8)
    }

    #[inline]
    fn tlut_color(&self, index: u32) -> [i32; 4] {
        let v = self.palette(index);
        if self.modes.tlut_ia { ia16(v) } else { rgba16(v) }
    }

    /// The texel at integer TMEM coordinates, as RGBA8 (YUV: Y in alpha, U and V in R and G).
    pub(super) fn texel(&self, tile: &Tile, s: i32, t: i32) -> [i32; 4] {
        let (s, t) = (s as u32, t as u32);
        let row = (tile.addr * 8).wrapping_add(t.wrapping_mul(tile.line * 8));
        let swap = (t & 1) * 4;
        match tile.size {
            0 => {
                let b = self.tmem[(((row + (s >> 1)) ^ swap) & 0xFFF) as usize] as u32;
                let n = if s & 1 != 0 { b & 15 } else { b >> 4 };
                if self.modes.tlut || tile.fmt == 2 {
                    return self.tlut_color(tile.pal << 4 | n);
                }
                match tile.fmt {
                    3 => {
                        let i = (n >> 1) as i32;
                        let i = (i << 5) | (i << 2) | (i >> 1);
                        [i, i, i, if n & 1 != 0 { 255 } else { 0 }]
                    }
                    _ => {
                        let i = (n * 17) as i32;
                        [i; 4]
                    }
                }
            }
            1 => {
                let b = self.tmem[(((row + s) ^ swap) & 0xFFF) as usize] as u32;
                if self.modes.tlut || tile.fmt == 2 {
                    return self.tlut_color(b);
                }
                match tile.fmt {
                    3 => {
                        let i = ((b >> 4) * 17) as i32;
                        [i, i, i, ((b & 15) * 17) as i32]
                    }
                    _ => [b as i32; 4],
                }
            }
            2 => {
                if tile.fmt == 1 {
                    let a = ((row + (s & !1)) ^ swap) & 0x7FF;
                    let u = self.tmem[a as usize] as i32;
                    let v = self.tmem[((a + 1) & 0x7FF) as usize] as i32;
                    let y = self.tmem[(((a + (s & 1)) & 0x7FF) + 0x800) as usize] as i32;
                    return [u, v, y, y];
                }
                let v = self.tmem16((row + s * 2) ^ swap);
                if self.modes.tlut {
                    return self.tlut_color(v >> 8);
                }
                if tile.fmt == 3 { ia16(v) } else { rgba16(v) }
            }
            _ => {
                let a = (((row + s * 2) ^ swap) & 0x7FF) as usize;
                [self.tmem[a], self.tmem[a + 1], self.tmem[a + 0x800], self.tmem[a + 0x801]].map(i32::from)
            }
        }
    }

    /// The raw texel copy mode writes: 16 bits (through the palette when TLUT is on), or a byte.
    pub(super) fn texel_raw(&self, tile: &Tile, s: i32, t: i32, bytes: u32) -> u32 {
        let (s, t) = (s as u32, t as u32);
        let row = (tile.addr * 8).wrapping_add(t.wrapping_mul(tile.line * 8));
        let swap = (t & 1) * 4;
        let index = match tile.size {
            0 => {
                let b = self.tmem[(((row + (s >> 1)) ^ swap) & 0xFFF) as usize] as u32;
                let n = if s & 1 != 0 { b & 15 } else { b >> 4 };
                if bytes == 1 && !self.modes.tlut {
                    return n * 17;
                }
                tile.pal << 4 | n
            }
            1 => {
                let b = self.tmem[(((row + s) ^ swap) & 0xFFF) as usize] as u32;
                if bytes == 1 && !self.modes.tlut {
                    return b;
                }
                b
            }
            _ => {
                let v = self.tmem16((row + s * 2) ^ swap);
                if !self.modes.tlut {
                    return if bytes == 1 { v >> 8 } else { v };
                }
                v >> 8
            }
        };
        let v = self.palette(index);
        if bytes == 1 { v >> 8 } else { v }
    }

    /// Samples tile `ti` at (s, t) (s10.5) through the filter.
    pub(super) fn sample(&self, ti: usize, s: i32, t: i32) -> [i32; 4] {
        let tile = &self.tiles[ti & 7];
        let (a, b) = self.coords(tile, s, t, false);
        let yuv = tile.fmt == 1 && tile.size == 2;
        let mut out = if !self.modes.bilerp {
            self.texel(tile, a.i0, b.i0)
        } else {
            // Three texels: the triangle of the 2x2 the sample falls in (only those three count).
            let (fs, ft) = (a.frac, b.frac);
            let t10 = self.texel(tile, a.i1, b.i0);
            let t01 = self.texel(tile, a.i0, b.i1);
            let mut o = [0; 4];
            if fs + ft < 32 {
                let t00 = self.texel(tile, a.i0, b.i0);
                for c in 0..4 {
                    o[c] = t00[c] + (((t10[c] - t00[c]) * fs + (t01[c] - t00[c]) * ft + 16) >> 5);
                }
            } else {
                let t11 = self.texel(tile, a.i1, b.i1);
                for c in 0..4 {
                    o[c] = t11[c] + (((t01[c] - t11[c]) * (32 - fs) + (t10[c] - t11[c]) * (32 - ft) + 16) >> 5);
                }
            }
            o
        };
        if yuv && !self.modes.bi_lerp0 {
            // The filter's half of YUV to RGB: Y plus the chroma terms (K0-K3, n64brew Set
            // Convert); the combiner applies K4/K5.
            let (u, v, y) = (out[0] - 128, out[1] - 128, out[2]);
            let k = &self.k;
            out = [y + ((k[0] * v) >> 7), y + ((k[1] * u + k[2] * v) >> 7), y + ((k[3] * u) >> 7), y];
        }
        out
    }
}
