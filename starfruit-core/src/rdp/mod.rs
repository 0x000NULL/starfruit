//! The RDP: an LLE software rasteriser fed by the command list the DP interface fetches (n64brew
//! "Reality Display Processor", "…/Commands", "…/Pipeline"). Commands arrive as 64-bit words;
//! `push` buffers them until a command is whole and executes it at once (drawing is not timed).
//!
//! `mod.rs` holds the state the commands set and the TMEM loads; `raster.rs` walks edges and runs
//! the pixel pipeline; `tex.rs` samples TMEM. The rasteriser's rules come from the command docs and
//! from what the hardware-checked test suites assert (nemu64-test's triangle tests, krom's
//! reference pictures), each noted where it is used. `unit.rs` runs it on the emulation thread or
//! on a worker thread (`RdpUnit`).

pub mod hidden;
mod raster;
mod tex;
pub mod unit;

/// A tile descriptor (Set Tile, Set Tile Size).
#[derive(Clone, Copy, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Tile {
    pub fmt: u8,
    pub size: u8,
    /// Line length and address, in 64-bit TMEM words.
    pub line: u32,
    pub addr: u32,
    pub pal: u32,
    pub clamp_t: bool,
    pub mirror_t: bool,
    pub mask_t: u32,
    pub shift_t: u32,
    pub clamp_s: bool,
    pub mirror_s: bool,
    pub mask_s: u32,
    pub shift_s: u32,
    /// The extents, u10.2.
    pub sl: i32,
    pub tl: i32,
    pub sh: i32,
    pub th: i32,
}

/// The texture, color or depth image (Set Texture/Color/Depth Image).
#[derive(Clone, Copy, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Image {
    pub fmt: u8,
    pub size: u8,
    pub width: u32,
    pub addr: u32,
}

/// Set Other Modes, decoded.
#[derive(Clone, Copy, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Modes {
    pub cycle: u8,
    pub persp: bool,
    pub lod: bool,
    pub tlut: bool,
    pub tlut_ia: bool,
    pub bilerp: bool,
    pub mid_texel: bool,
    pub bi_lerp0: bool,
    pub bi_lerp1: bool,
    pub key: bool,
    pub rgb_dither: u8,
    pub alpha_dither: u8,
    /// Blender inputs per cycle: P, A, M, B.
    pub blend: [[u8; 4]; 2],
    pub force_blend: bool,
    pub alpha_cvg_sel: bool,
    pub cvg_x_alpha: bool,
    pub z_mode: u8,
    pub cvg_dest: u8,
    pub color_on_cvg: bool,
    pub image_read: bool,
    pub z_update: bool,
    pub z_compare: bool,
    pub aa: bool,
    pub z_prim: bool,
    pub dither_alpha: bool,
    pub alpha_compare: bool,
}

impl Modes {
    pub(crate) fn decode(w: u64) -> Modes {
        let b = |n: u32| (w >> n) & 1 != 0;
        let f = |n: u32, m: u64| ((w >> n) & m) as u8;
        Modes {
            cycle: f(52, 3),
            persp: b(51),
            lod: b(48),
            tlut: b(47),
            tlut_ia: b(46),
            bilerp: b(45),
            mid_texel: b(44),
            bi_lerp0: b(43),
            bi_lerp1: b(42),
            key: b(40),
            rgb_dither: f(38, 3),
            alpha_dither: f(36, 3),
            blend: [[f(30, 3), f(26, 3), f(22, 3), f(18, 3)], [f(28, 3), f(24, 3), f(20, 3), f(16, 3)]],
            force_blend: b(14),
            alpha_cvg_sel: b(13),
            cvg_x_alpha: b(12),
            z_mode: f(10, 3),
            cvg_dest: f(8, 3),
            color_on_cvg: b(7),
            image_read: b(6),
            z_update: b(5),
            z_compare: b(4),
            aa: b(3),
            z_prim: b(2),
            dither_alpha: b(1),
            alpha_compare: b(0),
        }
    }
}

pub const CYCLE_1: u8 = 0;
pub const CYCLE_2: u8 = 1;
pub const CYCLE_COPY: u8 = 2;
pub const CYCLE_FILL: u8 = 3;

/// The scissor box, u10.2.
#[derive(Clone, Copy, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Scissor {
    pub xh: i32,
    pub yh: i32,
    pub xl: i32,
    pub yl: i32,
    pub field: bool,
    pub odd: bool,
}

#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Rdp {
    /// The words of the command being assembled.
    cmd: Vec<u64>,
    pub modes: Modes,
    /// Combiner inputs per cycle: RGB A B C D, alpha A B C D.
    pub cc: [[u8; 8]; 2],
    pub fill: u32,
    pub fog: [u8; 4],
    pub blend: [u8; 4],
    pub prim: [u8; 4],
    pub env: [u8; 4],
    pub prim_min_level: u8,
    pub prim_lod_frac: u8,
    pub prim_z: u16,
    pub prim_dz: u16,
    pub key_width: [u16; 3],
    pub key_center: [u8; 3],
    pub key_scale: [u8; 3],
    /// Set Convert's K0-K5, sign-extended.
    pub k: [i32; 6],
    pub scissor: Scissor,
    pub tex_img: Image,
    pub color: Image,
    pub z_addr: u32,
    pub tiles: [Tile; 8],
    pub tmem: Vec<u8>,
    /// RDRAM's ninth bits, two per 16-bit halfword (coverage under 16-bit pixels, dz under Z),
    /// shared with this RDP's replicas when it draws on several workers.
    pub hidden: hidden::Hidden,
    /// Draws so far: with the pixel and the use, the seed of the noise (`noise_at`).
    noise: u32,
    /// The pixel the 1/2-cycle pipeline is on (the combiner's noise input).
    #[cfg_attr(feature = "savestate", serde(skip))]
    px_at: (i32, i32),
    /// With several workers: (how many, which one this replica is). It draws only rows y with
    /// (y / 8) mod count = which (`skip_line`). (0, 0) or (1, 0): every row.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub(crate) band: (u32, u32),
    /// With several workers: every replica meets here at each Set Color Image / Set Z Image, so
    /// no replica draws into a new image while another still draws into the old one.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub(crate) sync: Option<std::sync::Arc<std::sync::Barrier>>,
    /// Debugging, from the environment at power-on: STARFRUIT_RDP_TRACE prints every command,
    /// STARFRUIT_RDP_PIXEL=x,y the pipeline's inputs at that pixel.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub(crate) trace: bool,
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub(crate) probe: Option<(i32, i32)>,
}

impl Rdp {
    pub fn new(rdram_size: usize) -> Rdp {
        Rdp {
            cmd: Vec::with_capacity(22),
            modes: Modes::default(),
            cc: [[0; 8]; 2],
            fill: 0,
            fog: [0; 4],
            blend: [0; 4],
            prim: [0; 4],
            env: [0; 4],
            prim_min_level: 0,
            prim_lod_frac: 0,
            prim_z: 0,
            prim_dz: 0,
            key_width: [0; 3],
            key_center: [0; 3],
            key_scale: [0; 3],
            k: [0; 6],
            scissor: Scissor::default(),
            tex_img: Image::default(),
            color: Image::default(),
            z_addr: 0,
            tiles: [Tile::default(); 8],
            tmem: vec![0; 4096],
            hidden: hidden::Hidden::new(rdram_size / 2),
            noise: 1,
            px_at: (0, 0),
            band: (1, 0),
            sync: None,
            trace: std::env::var_os("STARFRUIT_RDP_TRACE").is_some(),
            probe: std::env::var("STARFRUIT_RDP_PIXEL").ok().and_then(|v| {
                let (x, y) = v.split_once(',')?;
                Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
            }),
        }
    }

    /// Takes one command word; true when a Sync Full completed (the DP interrupt). A load command
    /// reads its texels from `snap` when given (the worker thread: what RDRAM held when the
    /// command arrived), else from `mem`.
    pub fn push(&mut self, w: u64, mem: &mut [u8], snap: Option<&unit::Snap>) -> bool {
        self.cmd.push(w);
        let id = (self.cmd[0] >> 56) as u8 & 0x3F;
        if self.cmd.len() < cmd_len(id) {
            return false;
        }
        if self.trace {
            eprintln!("rdp {id:02x}: {}", self.cmd.iter().map(|w| format!("{w:016x}")).collect::<Vec<_>>().join(" "));
        }
        let cmd = std::mem::take(&mut self.cmd);
        let full = self.execute(id, &cmd, mem, snap);
        self.cmd = cmd;
        self.cmd.clear();
        full
    }

    fn execute(&mut self, id: u8, c: &[u64], mem: &mut [u8], snap: Option<&unit::Snap>) -> bool {
        fn src<'a>(snap: Option<&'a unit::Snap>, mem: &'a [u8]) -> Src<'a> {
            snap.map_or(Src::Mem(mem), Src::Snap)
        }
        let w = c[0];
        let f = |n: u32, m: u64| ((w >> n) & m) as u32;
        match id {
            0x08..=0x0F => {
                self.noise = self.noise.wrapping_add(1);
                self.triangle(c, mem)
            }
            0x24 | 0x25 => {
                self.noise = self.noise.wrapping_add(1);
                self.texture_rectangle(c, id == 0x25, mem)
            }
            0x29 => return true,
            0x2A => {
                self.key_width[1] = f(44, 0xFFF) as u16;
                self.key_width[2] = f(32, 0xFFF) as u16;
                self.key_center[1] = f(24, 0xFF) as u8;
                self.key_scale[1] = f(16, 0xFF) as u8;
                self.key_center[2] = f(8, 0xFF) as u8;
                self.key_scale[2] = f(0, 0xFF) as u8;
            }
            0x2B => {
                self.key_width[0] = f(16, 0xFFF) as u16;
                self.key_center[0] = f(8, 0xFF) as u8;
                self.key_scale[0] = f(0, 0xFF) as u8;
            }
            0x2C => {
                for (i, k) in self.k.iter_mut().enumerate() {
                    let v = f(45 - 9 * i as u32, 0x1FF);
                    *k = (v as i32) << 23 >> 23;
                }
            }
            0x2D => {
                self.scissor = Scissor {
                    xh: f(44, 0xFFF) as i32,
                    yh: f(32, 0xFFF) as i32,
                    field: w >> 25 & 1 != 0,
                    odd: w >> 24 & 1 != 0,
                    xl: f(12, 0xFFF) as i32,
                    yl: f(0, 0xFFF) as i32,
                };
            }
            0x2E => {
                self.prim_z = f(16, 0xFFFF) as u16;
                self.prim_dz = f(0, 0xFFFF) as u16;
            }
            0x2F => self.modes = Modes::decode(w),
            0x30 => self.load_tlut(w, &src(snap, mem)),
            0x32 => {
                let t = &mut self.tiles[f(24, 7) as usize];
                t.sl = f(44, 0xFFF) as i32;
                t.tl = f(32, 0xFFF) as i32;
                t.sh = f(12, 0xFFF) as i32;
                t.th = f(0, 0xFFF) as i32;
            }
            0x33 => self.load_block(w, &src(snap, mem)),
            0x34 => self.load_tile(w, &src(snap, mem)),
            0x35 => {
                let t = &mut self.tiles[f(24, 7) as usize];
                t.fmt = f(53, 7) as u8;
                t.size = f(51, 3) as u8;
                t.line = f(41, 0x1FF);
                t.addr = f(32, 0x1FF);
                t.pal = f(20, 0xF);
                t.clamp_t = w >> 19 & 1 != 0;
                t.mirror_t = w >> 18 & 1 != 0;
                t.mask_t = f(14, 0xF);
                t.shift_t = f(10, 0xF);
                t.clamp_s = w >> 9 & 1 != 0;
                t.mirror_s = w >> 8 & 1 != 0;
                t.mask_s = f(4, 0xF);
                t.shift_s = f(0, 0xF);
            }
            0x36 => {
                self.noise = self.noise.wrapping_add(1);
                self.fill_rectangle(w, mem)
            }
            0x37 => self.fill = w as u32,
            0x38 => self.fog = (w as u32).to_be_bytes(),
            0x39 => self.blend = (w as u32).to_be_bytes(),
            0x3A => {
                self.prim_min_level = f(40, 0x1F) as u8;
                self.prim_lod_frac = f(32, 0xFF) as u8;
                self.prim = (w as u32).to_be_bytes();
            }
            0x3B => self.env = (w as u32).to_be_bytes(),
            0x3C => {
                self.cc = [
                    [f(52, 0xF), f(28, 0xF), f(47, 0x1F), f(15, 7), f(44, 7), f(12, 7), f(41, 7), f(9, 7)].map(|v| v as u8),
                    [f(37, 0xF), f(24, 0xF), f(32, 0x1F), f(6, 7), f(21, 7), f(3, 7), f(18, 7), f(0, 7)].map(|v| v as u8),
                ];
            }
            0x3D => self.tex_img = image(w),
            0x3E => {
                self.meet();
                self.z_addr = f(0, 0xFF_FFFF)
            }
            0x3F => {
                self.meet();
                self.color = image(w)
            }
            // No-ops and syncs (no pipeline to wait for).
            _ => {}
        }
        false
    }

    /// With several workers: waits until every replica reaches this image change.
    fn meet(&self) {
        if let Some(b) = &self.sync {
            b.wait();
        }
    }

    /// Draws every row again, meeting no one (the workers stopped, or a copy of the state).
    pub(crate) fn solo(&mut self) {
        self.band = (1, 0);
        self.sync = None;
    }

    /// A replica for another worker: this RDP's state, sharing its ninth bits, drawing the rows
    /// of band `which` of `count`, meeting the others at `sync`.
    pub(crate) fn replica(&self, count: u32, which: u32, sync: &std::sync::Arc<std::sync::Barrier>) -> Rdp {
        let mut r = self.clone();
        r.hidden = self.hidden.share();
        r.band = (count, which);
        r.sync = Some(sync.clone());
        r
    }

    /// A pseudo-random value for noise and random dither at pixel (x, y), for one `use` of it
    /// (0-1 the combiner's cycles, 2 alpha dither, 3 color dither, 4 COPY's alpha dither): a
    /// hash of the draw's number, the pixel and the use (splitmix64's finaliser). It depends on
    /// nothing drawn before, so any split of a draw's rows gives the same pixels.
    pub(crate) fn noise_at(&self, x: i32, y: i32, use_: u32) -> u32 {
        let mut z = (self.noise as u64) << 32 | ((y as u64) & 0xFFF) << 20 | ((x as u64) & 0xFFF) << 8 | use_ as u64;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) as u32
    }

    // ---- TMEM loads ----------------------------------------------------------------------------

    /// The load commands' tile index and coordinates (Load Tile/Block/TLUT share the layout).
    fn load_args(w: u64) -> (usize, i32, i32, i32, i32) {
        let f = |n: u32| ((w >> n) & 0xFFF) as i32;
        (((w >> 24) & 7) as usize, f(44), f(32), f(12), f(0))
    }

    /// Load Tile: a rectangle of the texture image into the tile's TMEM rows (odd rows have their
    /// 32-bit words swapped; 32-bit RGBA and YUV split across the two TMEM halves).
    fn load_tile(&mut self, w: u64, mem: &Src) {
        let (ti, sl, tl, sh, th) = Self::load_args(w);
        let tile = &mut self.tiles[ti];
        (tile.sl, tile.tl, tile.sh, tile.th) = (sl, tl, sh, th);
        let tile = *tile;
        let img = self.tex_img;
        let (s0, t0, s1, t1) = (sl >> 2, tl >> 2, sh >> 2, th >> 2);
        if s1 < s0 || t1 < t0 {
            return;
        }
        let base = tile.addr * 8;
        let line = tile.line * 8;
        for t in t0..=t1 {
            let row = (t - t0) as u32;
            let swap = (row & 1) * 4;
            let dst = base + row * line;
            match img.size {
                3 => {
                    for s in s0..=s1 {
                        let src = img.addr + ((t as u32 * (img.width) + s as u32) << 2);
                        let a = ((dst + (s - s0) as u32 * 2) ^ swap) & 0x7FF;
                        for i in 0..2 {
                            self.tmem[(a + i) as usize] = mem.rd8(src + i);
                            self.tmem[(a + 0x800 + i) as usize] = mem.rd8(src + 2 + i);
                        }
                    }
                }
                2 if tile.fmt == 1 => {
                    // YUV: U Y0 V Y1 per pair; UV to the low half, the Ys to the high half.
                    let mut s = s0;
                    while s <= s1 {
                        let src = img.addr + ((t as u32 * img.width + s as u32) << 1);
                        let a = ((dst + (s - s0) as u32) ^ swap) & 0x7FF;
                        let b = (a + 1) & 0x7FF;
                        self.tmem[a as usize] = mem.rd8(src);
                        self.tmem[b as usize] = mem.rd8(src + 2);
                        self.tmem[(a + 0x800) as usize] = mem.rd8(src + 1);
                        self.tmem[(b + 0x800) as usize] = mem.rd8(src + 3);
                        s += 2;
                    }
                }
                _ => {
                    let bits = 4u32 << img.size;
                    let src = img.addr + ((t as u32 * img.width + s0 as u32) * bits) / 8;
                    let n = ((s1 - s0 + 1) as u32 * bits).div_ceil(8);
                    for i in 0..n {
                        let a = ((dst + i) ^ swap) & 0xFFF;
                        self.tmem[a as usize] = mem.rd8(src + i);
                    }
                }
            }
        }
    }

    /// Load Block: contiguous texels into TMEM; a word's row parity (its swap) comes from the dxt
    /// counter, one step per 64-bit TMEM word.
    fn load_block(&mut self, w: u64, mem: &Src) {
        let (ti, sl, tl, sh, dxt) = Self::load_args(w);
        let tile = &mut self.tiles[ti];
        (tile.sl, tile.tl, tile.sh, tile.th) = (sl, tl, sh, dxt);
        let tile = *tile;
        let img = self.tex_img;
        if sh < sl {
            return;
        }
        let count = (sh - sl + 1) as u32;
        if count > 2048 {
            return;
        }
        let base = tile.addr * 8;
        let bits = 4u32 << img.size;
        let src = img.addr + ((tl as u32 * img.width + sl as u32) * bits) / 8;
        let odd = |word: u32| ((word * dxt as u32) >> 11) & 1;
        if img.size == 3 {
            for i in 0..count {
                let off = i * 2;
                let swap = odd(off >> 2) * 4;
                let a = ((base + off) ^ swap) & 0x7FF;
                for j in 0..2 {
                    self.tmem[(a + j) as usize] = mem.rd8(src + i * 4 + j);
                    self.tmem[(a + 0x800 + j) as usize] = mem.rd8(src + i * 4 + 2 + j);
                }
            }
        } else {
            let n = (count * bits).div_ceil(64) * 8;
            for i in 0..n {
                let swap = odd(i >> 3) * 4;
                let a = ((base + i) ^ swap) & 0xFFF;
                self.tmem[a as usize] = mem.rd8(src + i);
            }
        }
    }

    /// Load TLUT: 16-bit entries, each written four times (one per TMEM bank). With the documented
    /// setup (16-bit image, 4-bit tile) every texel is an entry, one TMEM word apart. Other sizes,
    /// as krom's LoadTLUT hardware captures show (docs/COMPAT.md): the span is counted in the
    /// image's texels and read a 64-bit word at a time; a 16-bit image gives an entry per halfword,
    /// an 8- or 32-bit image one per word (its first halfword). Entries land `32 << tile size >>
    /// image size` bytes apart, rounded down to a word (with a 32-bit image and a 4-bit tile each
    /// odd entry overwrites the even one before it); a 32-bit tile halves the
    /// address and splits the copies over the two TMEM halves, as its texels are.
    fn load_tlut(&mut self, w: u64, mem: &Src) {
        let (ti, sl, tl, sh, th) = Self::load_args(w);
        let tile = &mut self.tiles[ti];
        (tile.sl, tile.tl, tile.sh, tile.th) = (sl, tl, sh, th);
        let tile = *tile;
        let img = self.tex_img;
        let (s0, t0, s1, t1) = (sl >> 2, tl >> 2, sh >> 2, th >> 2);
        if s1 < s0 || t1 < t0 {
            return;
        }
        let bits = 4u32 << img.size;
        // Bytes between entries: one per halfword for 16-bit images, one per word otherwise.
        let stride = (32u32 << tile.size) >> img.size.max(1);
        let per_word = if img.size == 2 { 4 } else { 1 };
        let base = tile.addr * 8;
        let mut n = 0u32;
        for t in t0..=t1 {
            let src = img.addr + ((t as u32 * img.width + s0 as u32) * bits) / 8;
            let words = ((s1 - s0 + 1) as u32 * bits).div_ceil(64);
            for wd in 0..words {
                for j in 0..per_word {
                    let at = src + wd * 8 + j * 2;
                    let (hi, lo) = (mem.rd8(at), mem.rd8(at + 1));
                    // A word's worth of copies, on a word boundary.
                    let dst = (n * stride) & !7;
                    n += 1;
                    if tile.size == 3 {
                        let a = (base + dst / 2) & 0x7FF;
                        for k in 0..2 {
                            for half in [0, 0x800] {
                                let p = ((a + k * 2) & 0x7FF) as usize + half;
                                self.tmem[p] = hi;
                                self.tmem[p + 1] = lo;
                            }
                        }
                    } else {
                        for k in 0..4 {
                            let a = ((base + dst + k * 2) & 0xFFF) as usize;
                            self.tmem[a] = hi;
                            self.tmem[a + 1] = lo;
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn image(w: u64) -> Image {
    Image { fmt: ((w >> 53) & 7) as u8, size: ((w >> 51) & 3) as u8, width: ((w >> 32) & 0x3FF) as u32 + 1, addr: (w & 0xFF_FFFF) as u32 }
}

/// The words a command takes, by its id (triangles by their shade, texture and Z flags).
pub(crate) fn cmd_len(id: u8) -> usize {
    match id {
        0x08..=0x0F => 4 + if id & 4 != 0 { 8 } else { 0 } + if id & 2 != 0 { 8 } else { 0 } + if id & 1 != 0 { 2 } else { 0 },
        0x24 | 0x25 => 2,
        _ => 1,
    }
}

/// Where a load command reads its texels: RDRAM, or a snapshot of the bytes it reads.
pub(crate) enum Src<'a> {
    Mem(&'a [u8]),
    Snap(&'a unit::Snap),
}

impl Src<'_> {
    #[inline]
    fn rd8(&self, a: u32) -> u8 {
        match self {
            Src::Mem(m) => rd8(m, a),
            Src::Snap(s) => s.rd8(a),
        }
    }
}

#[inline]
pub(crate) fn rd8(mem: &[u8], a: u32) -> u8 {
    mem.get((a & 0xFF_FFFF) as usize).copied().unwrap_or(0)
}

#[cfg(test)]
mod noise_tests {
    use super::*;

    /// The 8-bit noise of every pixel of a 320x240 field, for one use and draw number.
    fn field(rdp: &mut Rdp, draw: u32, use_: u32) -> Vec<f64> {
        rdp.noise = draw;
        (0..240).flat_map(|y| (0..320).map(move |x| (x, y))).map(|(x, y)| (rdp.noise_at(x, y, use_) & 0xFF) as f64).collect()
    }

    fn correlation(a: &[f64], b: &[f64]) -> f64 {
        let n = a.len() as f64;
        let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
        let cov: f64 = a.iter().zip(b).map(|(x, y)| (x - ma) * (y - mb)).sum();
        let va: f64 = a.iter().map(|x| (x - ma) * (x - ma)).sum();
        let vb: f64 = b.iter().map(|y| (y - mb) * (y - mb)).sum();
        cov / (va * vb).sqrt()
    }

    /// No band, column or frame pattern in the noise (dithered fills would show it): every low
    /// bit is set about half the time, and a pixel's noise does not predict the next row's, the
    /// next column's or the next draw's at the same pixel.
    #[test]
    fn noise_has_no_pattern() {
        let mut rdp = Rdp::new(1 << 20);
        for use_ in 0..5 {
            let a = field(&mut rdp, 1000, use_);
            let b = field(&mut rdp, 1001, use_);
            for bit in 0..8 {
                let ones = a.iter().filter(|v| (**v as u32 >> bit) & 1 != 0).count() as f64 / a.len() as f64;
                assert!((ones - 0.5).abs() < 0.01, "use {use_} bit {bit}: {ones}");
            }
            let rows = correlation(&a[..320 * 239], &a[320..]);
            let cols: (Vec<f64>, Vec<f64>) = (0..240).flat_map(|y| (0..319).map(move |x| (y * 320 + x, y * 320 + x + 1))).map(|(i, j)| (a[i], a[j])).unzip();
            let cols = correlation(&cols.0, &cols.1);
            let frames = correlation(&a, &b);
            for (what, r) in [("row", rows), ("column", cols), ("draw", frames)] {
                assert!(r.abs() < 0.02, "use {use_}: {what} correlation {r}");
            }
        }
    }
}
