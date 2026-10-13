//! The RSP's vector unit (COP2): 32 registers of eight 16-bit lanes, a 48-bit accumulator per
//! lane, and the VCO/VCC/VCE flags. Semantics from n64brew ("Reality Signal Processor/CPU
//! Core": registers, element and broadcast fields, the scalar and 128-bit loads and stores,
//! moves) and from the rules nemu64-test's RSP tests state and check (multiplies, the add/select
//! groups, packed and transposed loads and stores, the reserved encodings). VRCP and VRSQ use
//! tables computed from their definition (`rcp_table`, `rsq_table`). docs/CLEAN-ROOM.md.
//!
//! Lane 0 is the most significant (bytes 0-1 of the register in big-endian order).

/// Lanes read for broadcast modifier `e` (n64brew's table): `BROADCAST[e][i]` is the lane of vt
/// that lane i uses.
const BROADCAST: [[usize; 8]; 16] = {
    let mut t = [[0; 8]; 16];
    let mut e = 0;
    while e < 16 {
        let mut i = 0;
        while i < 8 {
            t[e][i] = match e {
                0 | 1 => i,
                2 | 3 => (i & !1) | (e & 1),
                4..=7 => (i & !3) | (e & 3),
                _ => e & 7,
            };
            i += 1;
        }
        e += 1;
    }
    t
};

#[derive(Clone)]
pub struct Vu {
    pub v: [[u16; 8]; 32],
    /// 48 bits per lane, kept zero-extended.
    pub acc: [u64; 8],
    pub vco: u16,
    pub vcc: u16,
    pub vce: u8,
    /// VRCPH/VRSQH: the high half of the next double-precision input, the high half of the last
    /// result, and whether the next VRCPL/VRSQL is double precision.
    div_in: u16,
    div_out: u16,
    dp: bool,
}

impl Default for Vu {
    fn default() -> Vu {
        Vu { v: [[0; 8]; 32], acc: [0; 8], vco: 0, vcc: 0, vce: 0, div_in: 0, div_out: 0, dp: false }
    }
}

const ACC_MASK: u64 = (1 << 48) - 1;

#[inline]
fn sext48(a: u64) -> i64 {
    ((a << 16) as i64) >> 16
}

/// The accumulator keeps 48 bits: clamps see the wrapped value (nemu64-test's "accumulator
/// itself overflowed").
#[inline]
fn wrap48(a: i64) -> i64 {
    sext48(a as u64 & ACC_MASK)
}

/// Signed clamp of the accumulator's bits 47..16.
#[inline]
fn clamp_hi(acc: i64) -> u16 {
    let x = (acc >> 16) as i32;
    x.clamp(-32768, 32767) as u16
}

/// VMADN/VMADL's clamp: the low half when the accumulator fits in 32 signed bits, else 0 or
/// FFFFh by sign.
#[inline]
fn clamp_lo(acc: i64) -> u16 {
    // Written as selects, not branches: the lanes' signs are data, and mispredicts dominated.
    let saturated = if acc < 0 { 0 } else { 0xFFFF };
    if acc == acc as i32 as i64 { acc as u16 } else { saturated }
}

/// VMULQ/VMACQ's output: bits 32..17 clamped, the low nibble cleared.
#[inline]
fn q_clamp(a: i64) -> u16 {
    let c = if a < 0 {
        if (!a >> 32) != 0 { 0x8000 } else { (a >> 17) as u16 }
    } else if (a >> 32) != 0 {
        0x7FFF
    } else {
        (a >> 17) as u16
    };
    c & 0xFFF0
}

impl Vu {
    #[inline]
    fn byte(&self, r: usize, b: usize) -> u8 {
        let w = self.v[r][(b >> 1) & 7];
        if b & 1 == 0 { (w >> 8) as u8 } else { w as u8 }
    }

    #[inline]
    fn set_byte(&mut self, r: usize, b: usize, x: u8) {
        let w = &mut self.v[r][(b >> 1) & 7];
        *w = if b & 1 == 0 { (*w & 0x00FF) | (x as u16) << 8 } else { (*w & 0xFF00) | x as u16 };
    }

    #[inline]
    fn acc_lo(&mut self, i: usize, x: u16) {
        self.acc[i] = (self.acc[i] & !0xFFFF) | x as u64;
    }

    // ---- COP2: moves and computation ------------------------------------------------------

    pub fn cop2(&mut self, op: u32, gpr: &mut [u32; 32], rt: usize) {
        let rs = (op >> 21) & 31;
        let vs = ((op >> 11) & 31) as usize;
        if rs & 0x10 != 0 {
            return self.compute(op);
        }
        let e = ((op >> 7) & 15) as usize;
        match rs {
            0x00 => {
                // MFC2: two bytes from e, wrapping inside the register.
                let hi = self.byte(vs, e);
                let lo = self.byte(vs, (e + 1) & 15);
                gpr[rt] = (((hi as u16) << 8 | lo as u16) as i16) as i32 as u32;
            }
            0x02 => {
                gpr[rt] = match vs & 3 {
                    0 => self.vco as i16 as i32 as u32,
                    1 => self.vcc as i16 as i32 as u32,
                    _ => self.vce as u32,
                };
            }
            0x04 => {
                // MTC2: no wrap; at e = 15 only the high byte lands.
                let v = gpr[rt];
                self.set_byte(vs, e, (v >> 8) as u8);
                if e < 15 {
                    self.set_byte(vs, e + 1, v as u8);
                }
            }
            0x06 => {
                let v = gpr[rt];
                match vs & 3 {
                    0 => self.vco = v as u16,
                    1 => self.vcc = v as u16,
                    _ => self.vce = v as u8,
                }
            }
            _ => {}
        }
    }

    pub(crate) fn compute(&mut self, op: u32) {
        let e = ((op >> 21) & 15) as usize;
        let vt = ((op >> 16) & 31) as usize;
        let vs = ((op >> 11) & 31) as usize;
        let vd = ((op >> 6) & 31) as usize;
        let funct = op & 0x3F;
        let s = self.v[vs];
        let t: [u16; 8] = if e < 2 { self.v[vt] } else { std::array::from_fn(|i| self.v[vt][BROADCAST[e][i]]) };
        let mut d = [0u16; 8];
        match funct {
            // Multiplies: a = vs, b = vt.
            0x00 | 0x01 | 0x08 | 0x09 => {
                let accumulate = funct & 8 != 0;
                let unsigned = funct & 1 != 0;
                for i in 0..8 {
                    let p = (s[i] as i16 as i32 * t[i] as i16 as i32) as i64 * 2;
                    let a = wrap48(if accumulate { sext48(self.acc[i]) + p } else { p + 0x8000 });
                    d[i] = if unsigned {
                        if a < 0 {
                            0
                        } else if a & !0x7FFF_FFFF != 0 {
                            0xFFFF
                        } else {
                            (a >> 16) as u16
                        }
                    } else {
                        clamp_hi(a)
                    };
                    self.acc[i] = a as u64 & ACC_MASK;
                }
            }
            0x04 | 0x0C => {
                for i in 0..8 {
                    let p = ((s[i] as u32 * t[i] as u32) >> 16) as i64;
                    let a = wrap48(if funct == 0x0C { sext48(self.acc[i]) + p } else { p });
                    d[i] = clamp_lo(a);
                    self.acc[i] = a as u64 & ACC_MASK;
                }
            }
            0x05 | 0x0D => {
                for i in 0..8 {
                    let p = (s[i] as i16 as i32 * t[i] as i32) as i64;
                    let a = wrap48(if funct == 0x0D { sext48(self.acc[i]) + p } else { p });
                    d[i] = clamp_hi(a);
                    self.acc[i] = a as u64 & ACC_MASK;
                }
            }
            0x06 | 0x0E => {
                for i in 0..8 {
                    let p = (s[i] as i32 * t[i] as i16 as i32) as i64;
                    let a = wrap48(if funct == 0x0E { sext48(self.acc[i]) + p } else { p });
                    d[i] = clamp_lo(a);
                    self.acc[i] = a as u64 & ACC_MASK;
                }
            }
            0x07 | 0x0F => {
                for i in 0..8 {
                    let p = ((s[i] as i16 as i32 * t[i] as i16 as i32) as i64) << 16;
                    let a = wrap48(if funct == 0x0F { sext48(self.acc[i]) + p } else { p });
                    d[i] = clamp_hi(a);
                    self.acc[i] = a as u64 & ACC_MASK;
                }
            }
            0x03 => {
                // VMULQ (nemu64-test's stress test states it).
                for i in 0..8 {
                    let p = ((s[i] as i16 as i64) * (t[i] as i16 as i64)) << 16;
                    let a = p + if p < 0 { 0x1F_0000 } else { 0 };
                    d[i] = q_clamp(a);
                    self.acc[i] = a as u64 & ACC_MASK;
                }
            }
            0x0B => {
                // VMACQ.
                for i in 0..8 {
                    // With bit 21 clear, the accumulator moves 200000h toward zero (judged by its
                    // bits from 22 up); then it is clamped and shifted as VMULQ's (nemu64-test).
                    let mut a = sext48(self.acc[i]);
                    if a & 0x20_0000 == 0 {
                        let upper = (a >> 22) as i32;
                        if upper < 0 {
                            a += 0x20_0000;
                        } else if upper > 0 {
                            a -= 0x20_0000;
                        }
                    }
                    d[i] = q_clamp(a);
                    self.acc[i] = a as u64 & ACC_MASK;
                }
            }
            0x02 | 0x0A => {
                // VRNDP / VRNDN: add vt (shifted up 16 when vs's register number is odd) to the
                // accumulator when it is non-negative (P) or negative (N), then clamp.
                for i in 0..8 {
                    let mut a = sext48(self.acc[i]);
                    let mut v = t[i] as i16 as i64;
                    if vs & 1 != 0 {
                        v <<= 16;
                    }
                    if (funct == 0x02) == (a >= 0) {
                        a = sext48((a + v) as u64 & ACC_MASK);
                    }
                    d[i] = clamp_hi(a);
                    self.acc[i] = a as u64 & ACC_MASK;
                }
            }
            0x10 | 0x11 => {
                for i in 0..8 {
                    let c = ((self.vco >> i) & 1) as i32;
                    let r = if funct == 0x10 {
                        s[i] as i16 as i32 + t[i] as i16 as i32 + c
                    } else {
                        s[i] as i16 as i32 - t[i] as i16 as i32 - c
                    };
                    d[i] = r.clamp(-32768, 32767) as u16;
                    self.acc_lo(i, r as u16);
                }
                self.vco = 0;
            }
            0x13 => {
                for i in 0..8 {
                    let (r, acc) = match (s[i] as i16).signum() {
                        -1 if t[i] == 0x8000 => (0x7FFF, 0x8000),
                        -1 => {
                            let n = (t[i] as i16).wrapping_neg() as u16;
                            (n, n)
                        }
                        0 => (0, 0),
                        _ => (t[i], t[i]),
                    };
                    d[i] = r;
                    self.acc_lo(i, acc);
                }
            }
            0x14 => {
                let mut vco = 0;
                for i in 0..8 {
                    let sum = s[i] as u32 + t[i] as u32;
                    d[i] = sum as u16;
                    vco |= ((sum >> 16) as u16) << i;
                    self.acc_lo(i, d[i]);
                }
                self.vco = vco;
            }
            0x15 => {
                let mut vco = 0;
                for i in 0..8 {
                    let r = s[i] as i32 - t[i] as i32;
                    d[i] = r as u16;
                    vco |= ((r < 0) as u16) << i | ((r != 0) as u16) << (i + 8);
                    self.acc_lo(i, d[i]);
                }
                self.vco = vco;
            }
            0x1D => {
                // VSAR: e 8-10 read the accumulator's high, middle and low words.
                for i in 0..8 {
                    d[i] = match e {
                        8 => (self.acc[i] >> 32) as u16,
                        9 => (self.acc[i] >> 16) as u16,
                        10 => self.acc[i] as u16,
                        _ => 0,
                    };
                }
            }
            0x20..=0x23 => {
                let mut vcc = 0;
                for i in 0..8 {
                    let (a, b) = (s[i] as i16, t[i] as i16);
                    let co_lo = (self.vco >> i) & 1 != 0;
                    let co_hi = (self.vco >> (i + 8)) & 1 != 0;
                    let (cond, pick_s) = match funct {
                        0x20 => {
                            let c = a < b || (a == b && co_lo && co_hi);
                            (c, c)
                        }
                        0x21 => (a == b && !co_hi, false),
                        0x22 => (a != b || co_hi, true),
                        _ => {
                            let c = a > b || (a == b && !(co_lo && co_hi));
                            (c, c)
                        }
                    };
                    vcc |= (cond as u16) << i;
                    d[i] = if pick_s { s[i] } else { t[i] };
                    self.acc_lo(i, d[i]);
                }
                self.vcc = vcc;
                self.vco = 0;
            }
            0x24 => {
                // VCL.
                let (mut vcc, vce) = (self.vcc, self.vce);
                for i in 0..8 {
                    let co_lo = (self.vco >> i) & 1 != 0;
                    let co_hi = (self.vco >> (i + 8)) & 1 != 0;
                    let ce = (vce >> i) & 1 != 0;
                    if co_lo {
                        let (sum, carry) = s[i].overflowing_add(t[i]);
                        if !co_hi {
                            let lo = (sum == 0 && !carry) || (ce && (sum == 0 || !carry));
                            vcc = (vcc & !(1 << i)) | (lo as u16) << i;
                        }
                        d[i] = if (vcc >> i) & 1 != 0 { (t[i] as i16).wrapping_neg() as u16 } else { s[i] };
                    } else {
                        if !co_hi {
                            let hi = s[i] >= t[i];
                            vcc = (vcc & !(1 << (i + 8))) | (hi as u16) << (i + 8);
                        }
                        d[i] = if (vcc >> (i + 8)) & 1 != 0 { t[i] } else { s[i] };
                    }
                    self.acc_lo(i, d[i]);
                }
                self.vcc = vcc;
                self.vco = 0;
                self.vce = 0;
            }
            0x25 => {
                // VCH.
                let (mut vcc, mut vco, mut vce) = (0u16, 0u16, 0u8);
                for i in 0..8 {
                    let (a, b) = (s[i] as i16 as i32, t[i] as i16 as i32);
                    if (a ^ b) < 0 {
                        let sum = a + b;
                        let lo = sum <= 0;
                        vcc |= (lo as u16) << i | ((b < 0) as u16) << (i + 8);
                        vce |= ((sum == -1) as u8) << i;
                        vco |= 1 << i | ((sum != 0 && b != !a) as u16) << (i + 8);
                        d[i] = if lo { (-b) as u16 } else { a as u16 };
                    } else {
                        let diff = a - b;
                        let hi = diff >= 0;
                        vcc |= ((b < 0) as u16) << i | (hi as u16) << (i + 8);
                        vco |= ((diff != 0) as u16) << (i + 8);
                        d[i] = if hi { b as u16 } else { a as u16 };
                    }
                    self.acc_lo(i, d[i]);
                }
                self.vcc = vcc;
                self.vco = vco;
                self.vce = vce;
            }
            0x26 => {
                // VCR.
                let mut vcc = 0u16;
                for i in 0..8 {
                    let (a, b) = (s[i] as i16 as i32, t[i] as i16 as i32);
                    if (a ^ b) < 0 {
                        let lo = a + b < 0;
                        vcc |= (lo as u16) << i | ((b < 0) as u16) << (i + 8);
                        d[i] = if lo { !b as u16 } else { a as u16 };
                    } else {
                        let hi = a - b >= 0;
                        vcc |= ((b < 0) as u16) << i | (hi as u16) << (i + 8);
                        d[i] = if hi { b as u16 } else { a as u16 };
                    }
                    self.acc_lo(i, d[i]);
                }
                self.vcc = vcc;
                self.vco = 0;
                self.vce = 0;
            }
            0x27 => {
                for i in 0..8 {
                    d[i] = if (self.vcc >> i) & 1 != 0 { s[i] } else { t[i] };
                    self.acc_lo(i, d[i]);
                }
                self.vco = 0;
            }
            0x28..=0x2D => {
                for i in 0..8 {
                    d[i] = match funct {
                        0x28 => s[i] & t[i],
                        0x29 => !(s[i] & t[i]),
                        0x2A => s[i] | t[i],
                        0x2B => !(s[i] | t[i]),
                        0x2C => s[i] ^ t[i],
                        _ => !(s[i] ^ t[i]),
                    };
                    self.acc_lo(i, d[i]);
                }
            }
            0x30..=0x36 => return self.single_lane(op),
            // VNOP, VNULL: nothing at all.
            0x37 | 0x3F => return,
            // The other encodings zero vd and leave vs + vt in the accumulator's low word.
            _ => {
                for i in 0..8 {
                    self.acc_lo(i, s[i].wrapping_add(t[i]));
                }
            }
        }
        self.v[vd] = d;
    }

    /// VMOV and the VRCP/VRSQ family: one lane in, one lane out.
    fn single_lane(&mut self, op: u32) {
        let e = ((op >> 21) & 15) as usize;
        let vt = ((op >> 16) & 31) as usize;
        let vd_elem = ((op >> 11) & 7) as usize;
        let vd = ((op >> 6) & 31) as usize;
        let funct = op & 0x3F;
        let de = vd_elem;
        // The source lane: VMOV reads the lane the broadcast modifier maps to the destination
        // (n64brew's description of how vd_elem's bits replace e's); the VRCP/VRSQ family
        // reads lane e & 7 (nemu64-test's register and element combinations).
        let se = if funct == 0x33 { BROADCAST[e][de] } else { e & 7 };
        // Every one of them loads vt (broadcast by e) into the accumulator's low word.
        for i in 0..8 {
            let x = self.v[vt][BROADCAST[e][i]];
            self.acc_lo(i, x);
        }
        let input = self.v[vt][se];
        let out = match funct {
            0x33 => input,
            0x30 | 0x34 => {
                let r = if funct == 0x30 { rcp(input as i16 as i32) } else { rsq(input as i16 as i32) };
                self.div_out = (r >> 16) as u16;
                self.dp = false;
                r as u16
            }
            0x31 | 0x35 => {
                let x = if self.dp { ((self.div_in as u32) << 16 | input as u32) as i32 } else { input as i16 as i32 };
                let r = if funct == 0x31 { rcp(x) } else { rsq(x) };
                self.div_out = (r >> 16) as u16;
                self.dp = false;
                r as u16
            }
            _ => {
                // VRCPH / VRSQH.
                self.div_in = input;
                self.dp = true;
                self.div_out
            }
        };
        self.v[vd][de] = out;
    }

    // ---- LWC2 / SWC2 ----------------------------------------------------------------------

    pub fn load(&mut self, mem: &[u8], op: u32, base: u32) {
        let vt = ((op >> 16) & 31) as usize;
        let kind = (op >> 11) & 31;
        let e = ((op >> 7) & 15) as usize;
        let off = ((op & 0x7F) << 25) as i32 >> 25;
        let scale: i32 = match kind {
            0..=3 => 1 << kind,
            6 | 7 => 8,
            _ => 16,
        };
        let addr = base.wrapping_add((off * scale) as u32) & 0xFFF;
        let m = |a: u32| mem[(a & 0xFFF) as usize];
        match kind {
            0..=3 | 4 => {
                // LBV/LSV/LLV/LDV, LQV (to the end of its 16-byte line): no wrap in the
                // register; bytes past lane 7 are dropped.
                let n = if kind == 4 { 16 - (addr & 15) } else { scale as u32 };
                for i in 0..n as usize {
                    if e + i > 15 {
                        break;
                    }
                    self.set_byte(vt, e + i, m(addr + i as u32));
                }
            }
            5 => {
                // LRV: the bytes before addr within its 16-byte line, right-aligned.
                let k = addr & 15;
                let line = addr & !15;
                for i in (16 - k)..16 {
                    let r = e + i as usize;
                    if r > 15 {
                        break;
                    }
                    self.set_byte(vt, r, m(line + i - (16 - k)));
                }
            }
            6..=8 => {
                // LPV / LUV / LHV: one byte per lane, shifted up 8 (LPV) or 7.
                let (shift, step) = match kind {
                    6 => (8, 1),
                    7 => (7, 1),
                    _ => (7, 2),
                };
                let mis = addr & 7;
                let aligned = addr & !7;
                for i in 0..8u32 {
                    let off = (16 - e as u32 + i * step + mis) & 15;
                    self.v[vt][i as usize] = (m(aligned + off) as u16) << shift;
                }
            }
            9 => {
                // LFV.
                let mis = (addr & 7) as usize;
                let aligned = addr & !7;
                let picks = [
                    e as isize,
                    4 - e as isize,
                    8 - e as isize,
                    12 - e as isize,
                    8 - e as isize,
                    12 - e as isize,
                    -(e as isize),
                    4 - e as isize,
                ];
                let mut tmp = [0u16; 8];
                for (i, p) in picks.iter().enumerate() {
                    let off = (mis as isize + p).rem_euclid(16) as u32;
                    tmp[i] = (m(aligned + (off & 15)) as u16) << 7;
                }
                for b in e..(e + 8).min(16) {
                    let x = if b & 1 == 0 { (tmp[b >> 1] >> 8) as u8 } else { tmp[b >> 1] as u8 };
                    self.set_byte(vt, b, x);
                }
            }
            11 => {
                // LTV: a lane into each of eight registers of vt's group.
                let base_vt = vt & !7;
                let odd = addr & 8;
                let aligned = addr & !7;
                for i in 0..8 {
                    let reg = base_vt + (((e >> 1) + i) & 7);
                    let hi = m(aligned + ((odd + e as u32 + 2 * i as u32) & 15));
                    let lo = m(aligned + ((odd + e as u32 + 2 * i as u32 + 1) & 15));
                    self.v[reg][i] = (hi as u16) << 8 | lo as u16;
                }
            }
            // LWV (10) does not exist; others are no-ops too.
            _ => {}
        }
    }

    pub fn store(&mut self, mem: &mut [u8], op: u32, base: u32) {
        let vt = ((op >> 16) & 31) as usize;
        let kind = (op >> 11) & 31;
        let e = ((op >> 7) & 15) as usize;
        let off = ((op & 0x7F) << 25) as i32 >> 25;
        let scale: i32 = match kind {
            0..=3 => 1 << kind,
            6 | 7 => 8,
            _ => 16,
        };
        let addr = base.wrapping_add((off * scale) as u32) & 0xFFF;
        let put = |mem: &mut [u8], a: u32, x: u8| mem[(a & 0xFFF) as usize] = x;
        match kind {
            0..=3 | 4 => {
                // SBV/SSV/SLV/SDV, SQV: the register wraps at e + i.
                let n = if kind == 4 { 16 - (addr & 15) } else { scale as u32 };
                for i in 0..n {
                    put(mem, addr + i, self.byte(vt, (e + i as usize) & 15));
                }
            }
            5 => {
                let k = addr & 15;
                let line = addr & !15;
                for i in (16 - k)..16 {
                    put(mem, line + i - (16 - k), self.byte(vt, (e + i as usize) & 15));
                }
            }
            6 | 7 => {
                // SPV / SUV: lanes e.. as bytes; lanes past 7 wrap with the other shift.
                for i in 0..8 {
                    let idx = e + i;
                    let shift = if (idx & 8 == 0) == (kind == 6) { 8 } else { 7 };
                    put(mem, addr + i as u32, (self.v[vt][idx & 7] >> shift) as u8);
                }
            }
            8 => {
                // SHV.
                let a = addr & 7;
                let b = addr - a;
                for i in 0..8u32 {
                    let idx = e + 2 * i as usize;
                    let w = (self.byte(vt, idx & 15) as u16) << 8 | self.byte(vt, (idx + 1) & 15) as u16;
                    put(mem, b + ((a + 2 * i) & 15), (w >> 7) as u8);
                }
            }
            9 => {
                // SFV: four lanes chosen by e (none for most e: zeros).
                let lanes: Option<[usize; 4]> = match e {
                    0 | 15 => Some([0, 1, 2, 3]),
                    1 => Some([6, 7, 4, 5]),
                    4 => Some([1, 2, 3, 0]),
                    5 => Some([7, 4, 5, 6]),
                    8 => Some([4, 5, 6, 7]),
                    11 => Some([3, 0, 1, 2]),
                    12 => Some([5, 6, 7, 4]),
                    _ => None,
                };
                let a = addr & 7;
                let b = addr - a;
                for i in 0..4u32 {
                    let x = lanes.map_or(0, |l| (self.v[vt][l[i as usize]] >> 7) as u8);
                    put(mem, b + ((a + 4 * i) & 15), x);
                }
            }
            10 => {
                // SWV: the whole register, rotated within the aligned 16 bytes.
                let mis = addr & 7;
                let start = addr & !7;
                for i in 0..16u32 {
                    put(mem, start + ((mis + i) & 15), self.byte(vt, (e + i as usize) & 15));
                }
            }
            11 => {
                // STV: one lane from each of eight registers of vt's group.
                let base_vt = vt & !7;
                let aligned = addr & !7;
                for i in 0..16usize {
                    let reg = base_vt + (((i >> 1).wrapping_sub((aligned as usize & 15) >> 1).wrapping_add(e >> 1)) & 7);
                    let src = (i + aligned as usize) & 15;
                    put(mem, aligned + ((addr + i as u32) & 15), self.byte(reg, src));
                }
            }
            _ => {}
        }
    }
}

// ---- VRCP / VRSQ ------------------------------------------------------------------------------
//
// Both look a 9-bit index up in a 512-entry table of 16-bit fractions; the tables are computed
// here from what they hold (the reciprocal, or reciprocal square root, of the normalised
// mantissa, as the fraction bits of a value in (1, 2]), rounded at 2^-26 and then truncated to
// 16 bits. The rounding was chosen by nemu64-test's RCP/RSQ table checks (docs/CLEAN-ROOM.md).

/// `RCP[i]`: 2/m - 1 for m = 1 + i/512, in 16 fraction bits.
static RCP: [u16; 512] = {
    let mut t = [0u16; 512];
    let mut i = 0;
    while i < 512 {
        let v = (((1u64 << 34) / (512 + i as u64)) + 1) >> 8;
        let f = v - (1 << 16);
        t[i] = if f > 0xFFFF { 0xFFFF } else { f as u16 };
        i += 1;
    }
    t
};

/// Integer square root (floor).
const fn isqrt(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// `RSQ[i]`: 2/sqrt(mm) - 1 for mm = 1 + j/256 (i = j < 256) or 2 * (1 + j/256) (i = 256 + j),
/// in 16 fraction bits.
static RSQ: [u16; 512] = {
    let mut t = [0u16; 512];
    let mut i = 0;
    while i < 512 {
        let j = (i & 255) as u64;
        let s = if i < 256 { 1 } else { 2 };
        // 2/sqrt(mm) * 2^26 = 2^31 / sqrt((256 + j) * s) = sqrt(2^62 / ((256 + j) * s)).
        let v = isqrt((1u64 << 62) / ((256 + j) * s));
        let v = (v + 1) >> 10;
        let f = v - (1 << 16);
        t[i] = if f > 0xFFFF { 0xFFFF } else { f as u16 };
        i += 1;
    }
    t
};

/// The magnitude a VRCP/VRSQ input is looked up by: negated down to -32768, complemented below
/// it (nemu64-test's 16- and 32-bit checks).
#[inline]
fn magnitude(x: i32) -> u32 {
    if x < -32768 { !x as u32 } else { x.unsigned_abs() }
}

/// The 32-bit reciprocal of `x`: 1/x scaled so that 1 gives 7FFFC000h; -32768 gives FFFF0000h.
fn rcp(x: i32) -> u32 {
    if x == 0 {
        return 0x7FFF_FFFF;
    }
    if x == -32768 {
        return 0xFFFF_0000;
    }
    let a = magnitude(x);
    let shift = a.leading_zeros();
    let idx = ((a << shift) >> 22) & 0x1FF;
    let v = ((0x1_0000 | RCP[idx as usize] as u64) << shift >> 17) as u32;
    if x < 0 { !v } else { v }
}

/// The 32-bit reciprocal square root of `x`, scaled and special-cased as `rcp`.
fn rsq(x: i32) -> u32 {
    if x == 0 {
        return 0x7FFF_FFFF;
    }
    if x == -32768 {
        return 0xFFFF_0000;
    }
    let a = magnitude(x);
    let shift = a.leading_zeros();
    let exp = 31 - shift;
    let idx = (((exp & 1) << 8) | (((a << shift) >> 23) & 0xFF)) as usize;
    let v = (((0x1_0000 | RSQ[idx] as u64) << 14) >> (exp >> 1)) as u32;
    if x < 0 { !v } else { v }
}
