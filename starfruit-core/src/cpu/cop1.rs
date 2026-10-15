//! COP1, the floating-point unit (VR4300 user's manual chapters 7, 8 and 17).
//!
//! Registers: 32 FGRs of 64 bits. With Status.FR = 1 each FPR is one FGR; with FR = 0 the
//! 32-bit FGR k is half of `fgr[k & !1]` (k odd: the upper half) and a double uses the even pair.
//!
//! Arithmetic runs on the host's IEEE 754 binary64. Every result is carried as a binary64 value
//! plus the sign of what that value lost (two-sum for add, the exact product for single
//! multiply, a fused multiply-add residual for divide and square root), then rounded once to
//! the destination format under FCR31.RM by `round`. Per chapter 8: a denormal or quiet-NaN
//! operand raises the unimplemented operation (E) exception, which no enable bit masks; a
//! signaling NaN raises invalid (V); a tiny result (judged before rounding) raises E unless FS
//! is set with U and I disabled, when it is flushed; conversions to fixed point raise E on
//! overflow, infinity or NaN. NaNs use the MIPS encoding: the top mantissa bit SET signals.

/// FCR31 fields (manual Figure 7-2).
pub const FCR31_RM: u32 = 3;
pub const FCR31_C: u32 = 1 << 23;
pub const FCR31_FS: u32 = 1 << 24;
const FCR31_FLAGS_SHIFT: u32 = 2;
const FCR31_ENABLES_SHIFT: u32 = 7;
const FCR31_CAUSE_SHIFT: u32 = 12;
/// The bits CTC1 writes (31:25 and 22:18 read 0).
const FCR31_WRITABLE: u32 = 0x0183_FFFF;
/// FCR0: Imp 0Ah, revision 0, as the console reads it (nemu64-test; the manual's 7.2.5 gives
/// the VR4300 series' 0Bh).
pub const FCR0: u32 = 0x0000_0A00;

/// The exception bits, in Cause/Enable/Flag order: I U O Z V (E is Cause only).
pub const EX_I: u32 = 1 << 0;
pub const EX_U: u32 = 1 << 1;
pub const EX_O: u32 = 1 << 2;
pub const EX_Z: u32 = 1 << 3;
pub const EX_V: u32 = 1 << 4;
pub const EX_E: u32 = 1 << 5;

/// The MIPS default NaNs (quiet: top mantissa bit clear).
pub const QNAN_S: u32 = 0x7FBF_FFFF;
pub const QNAN_D: u64 = 0x7FF7_FFFF_FFFF_FFFF;

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Fpu {
    pub fgr: [u64; 32],
    pub fcr31: u32,
}

/// What an FPU instruction did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FpuResult {
    Ok,
    /// A floating-point exception (Cause has its bits): the destination was not written.
    Exception,
}

/// Rounding modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rm {
    Nearest,
    Zero,
    Up,
    Down,
}

/// The two formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fmt {
    S,
    D,
}

/// An operand's class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Zero,
    Denormal,
    Normal,
    Inf,
    /// MIPS quiet NaN (top mantissa bit clear).
    QNan,
    /// MIPS signaling NaN (top mantissa bit set).
    SNan,
}

fn class_s(v: u32) -> Class {
    let (e, m) = ((v >> 23) & 0xFF, v & 0x7F_FFFF);
    match (e, m) {
        (0, 0) => Class::Zero,
        (0, _) => Class::Denormal,
        (0xFF, 0) => Class::Inf,
        (0xFF, m) if m & 0x40_0000 != 0 => Class::SNan,
        (0xFF, _) => Class::QNan,
        _ => Class::Normal,
    }
}

fn class_d(v: u64) -> Class {
    let (e, m) = ((v >> 52) & 0x7FF, v & 0xF_FFFF_FFFF_FFFF);
    match (e, m) {
        (0, 0) => Class::Zero,
        (0, _) => Class::Denormal,
        (0x7FF, 0) => Class::Inf,
        (0x7FF, m) if m & 0x8_0000_0000_0000 != 0 => Class::SNan,
        (0x7FF, _) => Class::QNan,
        _ => Class::Normal,
    }
}

fn sign(x: f64) -> i32 {
    if x > 0.0 {
        1
    } else if x < 0.0 {
        -1
    } else {
        0
    }
}

/// A rounded result.
struct Rounded {
    bits: u64,
    cause: u32,
    /// Tiny before rounding (underflow handling applies).
    tiny: bool,
}

/// Rounds `hi + eps` to `fmt` under `rm`, where `hi` is a binary64 value and `eps` (only its
/// sign `e` matters) is smaller than half an ulp of `hi` in binary64.
fn round(fmt: Fmt, hi: f64, e: i32, rm: Rm) -> Rounded {
    if hi.is_infinite() {
        return Rounded { bits: to_bits(fmt, hi), cause: 0, tiny: false };
    }
    let neg = hi.is_sign_negative();
    let (r, d) = match fmt {
        Fmt::S => {
            let r = hi as f32 as f64;
            if r.is_infinite() {
                // At least half an ulp beyond the largest single.
                return beyond(fmt, neg, rm, below_pow2(hi, e, 128));
            }
            (r, hi - r)
        }
        Fmt::D => (hi, 0.0),
    };
    let max = match fmt {
        Fmt::S => f32::MAX as f64,
        Fmt::D => f64::MAX,
    };
    let min_normal = match fmt {
        Fmt::S => f32::MIN_POSITIVE as f64,
        Fmt::D => f64::MIN_POSITIVE,
    };
    // The direction of the exact value from r.
    let dir = if d != 0.0 { sign(d) } else { e };
    let exact = dir == 0;
    let step = |r: f64, up: bool| -> f64 {
        match fmt {
            Fmt::S => {
                let f = r as f32;
                (if up { f.next_up() } else { f.next_down() }) as f64
            }
            Fmt::D => {
                if up {
                    r.next_up()
                } else {
                    r.next_down()
                }
            }
        }
    };
    let mut out = r;
    if !exact {
        match rm {
            Rm::Nearest => {
                // A binary32 tie that the residual breaks: round away from r.
                if fmt == Fmt::S && d != 0.0 && e != 0 && sign(d) == e {
                    let half = (step(r, d > 0.0) - r).abs() / 2.0;
                    if d.abs() == half {
                        out = step(r, d > 0.0);
                    }
                }
            }
            Rm::Up if dir > 0 => out = step(r, true),
            Rm::Down if dir < 0 => out = step(r, false),
            Rm::Zero if r > 0.0 && dir < 0 || r < 0.0 && dir > 0 => out = step(r, dir > 0),
            Rm::Zero if r == 0.0 => {}
            _ => {}
        }
        // Directed rounding can step past the largest value: overflow.
        if out.is_infinite() || out.abs() > max {
            return overflow(fmt, neg, rm);
        }
    }
    // Tininess before rounding: the exact value is nonzero and below the smallest normal.
    let tiny = (hi != 0.0 || !exact) && (hi.abs() < min_normal || (hi.abs() == min_normal && dir == -sign(hi)));
    Rounded { bits: to_bits(fmt, out), cause: if exact { 0 } else { EX_I }, tiny }
}

fn to_bits(fmt: Fmt, v: f64) -> u64 {
    match fmt {
        Fmt::S => (v as f32).to_bits() as u64,
        Fmt::D => v.to_bits(),
    }
}

impl Fpu {
    /// PCycles an arithmetic instruction occupies the pipeline (manual Table 7-14). A multiply,
    /// divide, square root or convert finishes in 2 when its result is trivial (manual 7.5.6):
    /// a zero, infinite or NaN source, or (multiply) a power-of-two source. The caller charges
    /// the cycles beyond 2: krom's CPUTest/CP1/TIMINGNTSC shows the rest overlapping.
    pub fn cycles(&self, op: u32, fr: bool) -> u32 {
        let fmt = (op >> 21) & 31;
        let double = fmt == 17;
        let funct = op & 0x3F;
        let (fs, ft) = (Self::fs_index(((op >> 11) & 31) as usize, fr), ((op >> 16) & 31) as usize);
        // (exponent all zeros or all ones, mantissa zero) for each source.
        let class = |n: usize| -> (bool, bool) {
            if double {
                let v = self.get(Fmt::D, n);
                let e = (v >> 52) & 0x7FF;
                (e == 0 || e == 0x7FF, v & 0xF_FFFF_FFFF_FFFF == 0)
            } else {
                let v = self.get(Fmt::S, n);
                let e = (v >> 23) & 0xFF;
                (e == 0 || e == 0xFF, v & 0x7F_FFFF == 0)
            }
        };
        let float = fmt == 16 || fmt == 17;
        let trivial = |n: usize| float && class(n).0;
        let full = match funct {
            // ADD/SUB: 3, of which krom's timing loop sees 2 beyond the overlap.
            0 | 1 => 4,
            2 => {
                let pow2 = |n: usize| float && class(n).1;
                if trivial(fs) || trivial(ft) || pow2(fs) || pow2(ft) {
                    return 2;
                }
                if double { 8 } else { 5 }
            }
            3 => {
                if trivial(fs) || trivial(ft) {
                    return 2;
                }
                if double { 58 } else { 29 }
            }
            4 => {
                if trivial(fs) {
                    return 2;
                }
                if double { 58 } else { 29 }
            }
            5..=7 => 1,
            8..=15 | 36 | 37 => 5,
            // CVT.S: from D 2, from W/L 5. CVT.D: from S 1, from W/L 5.
            32 => {
                if double {
                    2
                } else {
                    5
                }
            }
            33 => {
                if fmt == 16 {
                    1
                } else {
                    5
                }
            }
            _ => 1,
        };
        // Conversions to floating point finish early for a trivial source (a fixed-point zero
        // too); conversions to fixed point never do (krom's CPUTest/CP1/TIMINGNTSC).
        let fixed_zero = (fmt == 20 && self.get(Fmt::S, fs) == 0) || (fmt == 21 && self.get(Fmt::D, fs) == 0);
        if matches!(funct, 32 | 33) && (trivial(fs) || fixed_zero) { full.min(2) } else { full }
    }

    fn rm(&self) -> Rm {
        match self.fcr31 & FCR31_RM {
            0 => Rm::Nearest,
            1 => Rm::Zero,
            2 => Rm::Up,
            _ => Rm::Down,
        }
    }

    fn enables(&self) -> u32 {
        (self.fcr31 >> FCR31_ENABLES_SHIFT) & 0x1F
    }

    /// Sets Cause to `cause`; if an enabled bit (or E) is in it, the instruction traps, otherwise
    /// its bits accumulate in Flags.
    fn finish(&mut self, cause: u32) -> FpuResult {
        self.fcr31 = (self.fcr31 & !(0x3F << FCR31_CAUSE_SHIFT)) | (cause << FCR31_CAUSE_SHIFT);
        if cause & EX_E != 0 || cause & self.enables() != 0 {
            return FpuResult::Exception;
        }
        self.fcr31 |= (cause & 0x1F) << FCR31_FLAGS_SHIFT;
        FpuResult::Ok
    }

    /// True when FCR31 itself requests a trap (after CTC1): a Cause bit with its Enable, or E.
    pub fn pending_trap(&self) -> bool {
        let cause = (self.fcr31 >> FCR31_CAUSE_SHIFT) & 0x3F;
        cause & EX_E != 0 || cause & self.enables() != 0
    }

    pub fn condition(&self) -> bool {
        self.fcr31 & FCR31_C != 0
    }

    // ---- register views ------------------------------------------------------------------

    /// The 32-bit FGR `n` (MFC1, SWC1, single-precision operands).
    pub fn get32(&self, n: usize, fr: bool) -> u32 {
        if fr { self.fgr[n] as u32 } else { (self.fgr[n & !1] >> ((n & 1) * 32)) as u32 }
    }

    /// MTC1, LWC1, single-precision results. With FR = 1 the upper half is kept.
    pub fn set32(&mut self, n: usize, fr: bool, v: u32) {
        if fr {
            self.fgr[n] = (self.fgr[n] & !0xFFFF_FFFF) | v as u64;
        } else {
            let shift = (n & 1) * 32;
            let r = &mut self.fgr[n & !1];
            *r = (*r & !(0xFFFF_FFFFu64 << shift)) | (v as u64) << shift;
        }
    }

    /// DMFC1, SDC1, double-precision operands.
    pub fn get64(&self, n: usize, fr: bool) -> u64 {
        if fr { self.fgr[n] } else { self.fgr[n & !1] }
    }

    /// DMTC1, LDC1, double-precision results.
    pub fn set64(&mut self, n: usize, fr: bool, v: u64) {
        if fr {
            self.fgr[n] = v;
        } else {
            self.fgr[n & !1] = v;
        }
    }

    /// The register an arithmetic fs names: with FR = 0 the low bit of the index is ignored.
    /// ft and fd use their index as is, odd or not (nemu64-test's half mode tests).
    fn fs_index(fs: usize, fr: bool) -> usize {
        if fr { fs } else { fs & !1 }
    }

    /// An arithmetic operand: the whole 64-bit register `i`; a single is its low word.
    fn get(&self, fmt: Fmt, i: usize) -> u64 {
        match fmt {
            Fmt::S => self.fgr[i] & 0xFFFF_FFFF,
            Fmt::D => self.fgr[i],
        }
    }

    /// An arithmetic result: the whole 64-bit register `n`, odd ones included with FR = 0, a
    /// single zero-extended (nemu64-test's full/half mode tests).
    fn set(&mut self, fmt: Fmt, n: usize, _fr: bool, v: u64) {
        self.fgr[n] = match fmt {
            Fmt::S => v & 0xFFFF_FFFF,
            Fmt::D => v,
        };
    }

    /// CFC1.
    pub fn read_control(&self, n: usize) -> u32 {
        match n {
            0 => FCR0,
            31 => self.fcr31,
            _ => 0,
        }
    }

    /// CTC1. Returns true when the write itself raises a floating-point exception (a Cause bit
    /// with its Enable set, or E).
    pub fn write_control(&mut self, n: usize, v: u32) -> bool {
        if n == 31 {
            self.fcr31 = v & FCR31_WRITABLE;
            return self.pending_trap();
        }
        false
    }

    // ---- arithmetic ------------------------------------------------------------------------

    /// Executes COP1 arithmetic `op` (fmt in bits 25:21: 16 S, 17 D, 20 W, 21 L).
    pub fn arith(&mut self, op: u32, fr: bool) -> FpuResult {
        if let Some(r) = self.arith_fast(op, fr) {
            return r;
        }
        self.arith_full(op, fr)
    }

    /// The common case of single precision, as `op_float` computes it in less time: ADD, SUB,
    /// MUL and DIV.S rounding to nearest, both operands normal and the result well inside the
    /// normal range, no exception enabled that it raises. Computed in binary64 and rounded once
    /// to binary32: exact for MUL (24-bit by 24-bit), for ADD and SUB when the sum is exact in
    /// binary64 (two-sum's error is zero), and for DIV because rounding to 53 bits and then to
    /// 24 is the correct rounding when 53 >= 2 x 24 + 2 (Figueroa). Inexact when the binary32
    /// result differs from the exact value: for DIV, when it times the divisor (exact in
    /// binary64) is not the dividend. None when it does not apply. Fuzzed against `arith_full`
    /// (`fast_single_matches_the_full_path`).
    #[inline]
    fn arith_fast(&mut self, op: u32, fr: bool) -> Option<FpuResult> {
        let funct = op & 0x3F;
        if (op >> 21) & 31 != 16 || funct > 3 || self.fcr31 & FCR31_RM != 0 {
            return None;
        }
        let fs = Self::fs_index(((op >> 11) & 31) as usize, fr);
        let (ft, fd) = (((op >> 16) & 31) as usize, ((op >> 6) & 31) as usize);
        let (a, b) = (self.fgr[fs] as u32, self.fgr[ft] as u32);
        let normal = |v: u32| (v >> 23) & 0xFF != 0 && (v >> 23) & 0xFF != 0xFF;
        if !normal(a) || !normal(b) {
            return None;
        }
        let (x, y) = (f32::from_bits(a) as f64, f32::from_bits(b) as f64);
        let v = match funct {
            0 | 1 => {
                let y = if funct == 1 { -y } else { y };
                let s = x + y;
                let bb = s - x;
                if (x - (s - bb)) + (y - bb) != 0.0 {
                    return None;
                }
                s
            }
            2 => x * y,
            _ => x / y,
        };
        // Well inside the normal range: no tininess, no overflow, no rounding at either edge.
        if !(v.abs() >= 2.0 * f32::MIN_POSITIVE as f64 && v.abs() <= 0.5 * f32::MAX as f64) {
            return None;
        }
        let r = v as f32;
        let inexact = if funct == 3 { r as f64 * y != x } else { r as f64 != v };
        let cause = if inexact { EX_I } else { 0 };
        if cause & self.enables() != 0 {
            return None;
        }
        let ok = self.finish(cause);
        self.set(Fmt::S, fd, fr, r.to_bits() as u64);
        Some(ok)
    }

    /// `arith` without the fast path.
    fn arith_full(&mut self, op: u32, fr: bool) -> FpuResult {
        let fmt = (op >> 21) & 31;
        let ft = ((op >> 16) & 31) as usize;
        let fs = ((op >> 11) & 31) as usize;
        let fd = ((op >> 6) & 31) as usize;
        let funct = op & 0x3F;
        match fmt {
            16 => self.op_float(Fmt::S, funct, fs, ft, fd, fr),
            17 => self.op_float(Fmt::D, funct, fs, ft, fd, fr),
            20 | 21 => self.op_fixed(fmt == 21, funct, fs, fd, fr),
            _ => self.finish(EX_E),
        }
    }

    /// Stores `bits` to `fd` when the cause does not trap.
    fn store(&mut self, fmt: Fmt, fd: usize, fr: bool, bits: u64, cause: u32) -> FpuResult {
        let r = self.finish(cause);
        if r == FpuResult::Ok {
            self.set(fmt, fd, fr, bits);
        }
        r
    }

    /// An invalid operation: the default NaN unless V traps.
    fn invalid(&mut self, fmt: Fmt, fd: usize, fr: bool) -> FpuResult {
        let nan = match fmt {
            Fmt::S => QNAN_S as u64,
            Fmt::D => QNAN_D,
        };
        self.store(fmt, fd, fr, nan, EX_V)
    }

    /// Stores a rounded result, with the underflow rules for a tiny one.
    fn store_rounded(&mut self, fmt: Fmt, fd: usize, fr: bool, r: Rounded, neg: bool) -> FpuResult {
        if r.tiny {
            // E unless FS is set with U and I disabled; then flushed (manual Table 7-2).
            if self.fcr31 & FCR31_FS == 0 || self.enables() & (EX_U | EX_I) != 0 {
                return self.finish(EX_E);
            }
            let rm = self.rm();
            let min = match fmt {
                Fmt::S => f32::MIN_POSITIVE as f64,
                Fmt::D => f64::MIN_POSITIVE,
            };
            let v = match (rm, neg) {
                (Rm::Up, false) => min,
                (Rm::Down, true) => -min,
                (_, true) => -0.0,
                _ => 0.0,
            };
            return self.store(fmt, fd, fr, to_bits(fmt, v), EX_U | EX_I);
        }
        self.store(fmt, fd, fr, r.bits, r.cause)
    }

    fn op_float(&mut self, fmt: Fmt, funct: u32, fs: usize, ft: usize, fd: usize, fr: bool) -> FpuResult {
        let fs = Self::fs_index(fs, fr);
        let (a, b) = (self.get(fmt, fs), self.get(fmt, ft));
        let class = |v: u64| match fmt {
            Fmt::S => class_s(v as u32),
            Fmt::D => class_d(v),
        };
        let val = |v: u64| match fmt {
            Fmt::S => f32::from_bits(v as u32) as f64,
            Fmt::D => f64::from_bits(v),
        };
        let (ca, cb) = (class(a), class(b));
        // Which operands this instruction reads.
        let two = matches!(funct, 0..=3) || funct >= 48;
        let one = matches!(funct, 4 | 5 | 7 | 8..=15 | 32 | 33 | 36 | 37);
        if funct >= 48 {
            return self.compare(funct, ca, cb, val(a), val(b));
        }
        if funct == 6 {
            // MOV: no checks, no flags; MOV.S copies the upper word too (nemu64-test).
            self.fgr[fd] = self.fgr[fs];
            return FpuResult::Ok;
        }
        if two || one {
            let ops: &[Class] = if two { &[ca, cb] } else { &[ca] };
            if ops.iter().any(|c| matches!(c, Class::Denormal | Class::QNan)) {
                return self.finish(EX_E);
            }
            if ops.contains(&Class::SNan) {
                if matches!(funct, 8..=15 | 36 | 37) {
                    return self.finish(EX_E);
                }
                return self.invalid(
                    if funct == 32 {
                        Fmt::S
                    } else if funct == 33 {
                        Fmt::D
                    } else {
                        fmt
                    },
                    fd,
                    fr,
                );
            }
        }
        let rm = self.rm();
        let (x, y) = (val(a), val(b));
        match funct {
            0 | 1 => {
                let y = if funct == 1 { -y } else { y };
                if x.is_infinite() && y.is_infinite() && x.is_sign_positive() != y.is_sign_positive() {
                    return self.invalid(fmt, fd, fr);
                }
                let s = x + y;
                if s.is_infinite() && x.is_finite() && y.is_finite() {
                    // A binary64 sum beyond range: halved, both operands (huge) stay exact.
                    let (hx, hy) = (x * 0.5, y * 0.5);
                    let h = hx + hy;
                    let bb = h - hx;
                    let err = (hx - (h - bb)) + (hy - bb);
                    let below = below_pow2(h, sign(err), 1023);
                    return self.store_rounded(fmt, fd, fr, beyond(fmt, s < 0.0, rm, below), s < 0.0);
                }
                // two-sum: x + y = s + err exactly.
                let bb = s - x;
                let err = (x - (s - bb)) + (y - bb);
                let s = if s == 0.0 && err == 0.0 {
                    // An exact zero sum (IEEE 754): two zeros of one sign keep it; otherwise +0,
                    // or -0 when rounding down.
                    if x == 0.0 && y == 0.0 && x.is_sign_negative() == y.is_sign_negative() {
                        x
                    } else if rm == Rm::Down {
                        -0.0
                    } else {
                        0.0
                    }
                } else {
                    s
                };
                let r = round(fmt, s, sign(err), rm);
                self.store_rounded(fmt, fd, fr, r, s.is_sign_negative())
            }
            2 => {
                if (x == 0.0 && y.is_infinite()) || (x.is_infinite() && y == 0.0) {
                    return self.invalid(fmt, fd, fr);
                }
                let p = x * y;
                let err = if p.is_finite() && fmt == Fmt::D { mul_residual(x, y, p) } else { 0 };
                let tiny_d = fmt == Fmt::D && x != 0.0 && y != 0.0 && below_pow2(p, err, -1022);
                let neg = x.is_sign_negative() != y.is_sign_negative();
                if p.is_infinite() && x.is_finite() && y.is_finite() {
                    // Beyond binary64: |x| >= 1 here, so x * 2^-64 is exact.
                    let (xs, ys) = if x.abs() >= y.abs() { (x * SCALE_DOWN, y) } else { (y * SCALE_DOWN, x) };
                    let p = xs * ys;
                    let below = below_pow2(p, sign(xs.mul_add(ys, -p)), 960);
                    return self.store_rounded(fmt, fd, fr, beyond(fmt, neg, rm, below), neg);
                }
                let mut r = round(fmt, p, err, rm);
                if tiny_d {
                    r.tiny = true;
                }
                self.store_rounded(fmt, fd, fr, r, neg)
            }
            3 => {
                if (x == 0.0 && y == 0.0) || (x.is_infinite() && y.is_infinite()) {
                    return self.invalid(fmt, fd, fr);
                }
                let neg = x.is_sign_negative() != y.is_sign_negative();
                if y == 0.0 {
                    let inf = if neg { f64::NEG_INFINITY } else { f64::INFINITY };
                    return self.store(fmt, fd, fr, to_bits(fmt, inf), EX_Z);
                }
                let q = x / y;
                if q.is_infinite() && x.is_finite() {
                    // Beyond binary64: |x| > 4 here, so x * 2^-64 is exact.
                    let xs = x * SCALE_DOWN;
                    let q = xs / y;
                    let below = below_pow2(q, sign((-q).mul_add(y, xs)) * sign(y), 960);
                    return self.store_rounded(fmt, fd, fr, beyond(fmt, neg, rm, below), neg);
                }
                let err = if q.is_finite() { div_residual(x, y, q) * sign(y) } else { 0 };
                let mut r = round(fmt, q, err, rm);
                if fmt == Fmt::D && q.abs() < f64::MIN_POSITIVE && x != 0.0 && y.is_finite() {
                    r.tiny = true;
                }
                self.store_rounded(fmt, fd, fr, r, neg)
            }
            4 => {
                if x < 0.0 {
                    return self.invalid(fmt, fd, fr);
                }
                let s = x.sqrt();
                let err = if s.is_finite() { sqrt_residual(x, s) } else { 0 };
                let r = round(fmt, s, err, rm);
                self.store_rounded(fmt, fd, fr, r, false)
            }
            5 | 7 => {
                // ABS / NEG: sign only, but the operand checks above still apply.
                let bit = match fmt {
                    Fmt::S => 1u64 << 31,
                    Fmt::D => 1u64 << 63,
                };
                let v = if funct == 5 { a & !bit } else { a ^ bit };
                self.store(fmt, fd, fr, v, 0)
            }
            8..=15 | 36 | 37 => {
                if matches!(ca, Class::Inf) {
                    return self.finish(EX_E);
                }
                self.to_fixed(funct, x, fd, fr)
            }
            32 => {
                if fmt == Fmt::S {
                    // CVT.S.S: an invalid format.
                    return self.finish(EX_E);
                }
                let r = round(Fmt::S, x, 0, rm);
                self.store_rounded(Fmt::S, fd, fr, r, x.is_sign_negative())
            }
            33 => {
                if fmt == Fmt::D {
                    return self.finish(EX_E);
                }
                self.store(Fmt::D, fd, fr, x.to_bits(), 0)
            }
            _ => self.finish(EX_E),
        }
    }

    /// CVT.S / CVT.D from W (`long` false) or L. A long of 2^55 or more in magnitude is
    /// unimplemented (nemu64-test).
    fn op_fixed(&mut self, long: bool, funct: u32, fs: usize, fd: usize, fr: bool) -> FpuResult {
        let fs = Self::fs_index(fs, fr);
        let v: i64 = if long { self.get(Fmt::D, fs) as i64 } else { self.get(Fmt::S, fs) as u32 as i32 as i64 };
        if long && !(-(1i64 << 55)..(1i64 << 55)).contains(&v) {
            return self.finish(EX_E);
        }
        let fmt = match funct {
            32 => Fmt::S,
            33 => Fmt::D,
            _ => return self.finish(EX_E),
        };
        let hi = v as f64;
        let err = (v as i128 - hi as i128).signum() as i32;
        let r = round(fmt, hi, err, self.rm());
        self.store_rounded(fmt, fd, fr, r, v < 0)
    }

    /// ROUND/TRUNC/CEIL/FLOOR .L/.W and CVT.W/CVT.L (current mode) of a finite `x`.
    fn to_fixed(&mut self, funct: u32, x: f64, fd: usize, fr: bool) -> FpuResult {
        let rounded = match funct {
            8 | 12 => x.round_ties_even(),
            9 | 13 => x.trunc(),
            10 | 14 => x.ceil(),
            11 | 15 => x.floor(),
            _ => match self.rm() {
                Rm::Nearest => x.round_ties_even(),
                Rm::Zero => x.trunc(),
                Rm::Up => x.ceil(),
                Rm::Down => x.floor(),
            },
        };
        let long = matches!(funct, 8..=11 | 37);
        let inexact = if rounded != x { EX_I } else { 0 };
        if long {
            // Only |result| < 2^53 is implemented (nemu64-test).
            if rounded.abs() >= 9_007_199_254_740_992.0 {
                return self.finish(EX_E);
            }
            self.store(Fmt::D, fd, fr, rounded as i64 as u64, inexact)
        } else {
            if !(-2_147_483_648.0..2_147_483_648.0).contains(&rounded) {
                return self.finish(EX_E);
            }
            self.store(Fmt::S, fd, fr, rounded as i32 as u32 as u64, inexact)
        }
    }

    /// C.cond.fmt: bit 0 unordered, bit 1 equal, bit 2 less; conditions 8-15 signal on any NaN,
    /// 0-7 on signaling NaNs only. C is written unless the invalid exception traps.
    fn compare(&mut self, funct: u32, ca: Class, cb: Class, x: f64, y: f64) -> FpuResult {
        let cond = funct & 15;
        let nan = |c: Class| matches!(c, Class::QNan | Class::SNan);
        let unordered = nan(ca) || nan(cb);
        let signal = ca == Class::SNan || cb == Class::SNan || (unordered && cond & 8 != 0);
        let result = if unordered { cond & 1 != 0 } else { (cond & 2 != 0 && x == y) || (cond & 4 != 0 && x < y) };
        let r = self.finish(if signal { EX_V } else { 0 });
        if r == FpuResult::Ok {
            if result {
                self.fcr31 |= FCR31_C;
            } else {
                self.fcr31 &= !FCR31_C;
            }
        }
        r
    }
}

/// An overflowed result per the rounding mode: infinity or the largest finite value.
fn overflow(fmt: Fmt, neg: bool, rm: Rm) -> Rounded {
    let to_inf = match rm {
        Rm::Nearest => true,
        Rm::Zero => false,
        Rm::Up => !neg,
        Rm::Down => neg,
    };
    let max = match fmt {
        Fmt::S => f32::MAX as f64,
        Fmt::D => f64::MAX,
    };
    let mag = if to_inf { f64::INFINITY } else { max };
    Rounded { bits: to_bits(fmt, if neg { -mag } else { mag }), cause: EX_O | EX_I, tiny: false }
}

/// A result at least half an ulp beyond the largest finite value. Rounded with an unbounded
/// exponent it is the next power of two (an overflow) unless it lies below that power and the
/// mode rounds toward zero: then it is the largest finite value, inexact only (IEEE 754 7.4).
fn beyond(fmt: Fmt, neg: bool, rm: Rm, below_next: bool) -> Rounded {
    let toward_zero = match rm {
        Rm::Nearest => false,
        Rm::Zero => true,
        Rm::Up => neg,
        Rm::Down => !neg,
    };
    if !(toward_zero && below_next) {
        return overflow(fmt, neg, rm);
    }
    let max = match fmt {
        Fmt::S => f32::MAX as f64,
        Fmt::D => f64::MAX,
    };
    Rounded { bits: to_bits(fmt, if neg { -max } else { max }), cause: EX_I, tiny: false }
}

/// Whether `v + eps` (`e` the sign of a residual smaller than v's ulp) is below 2^`exp` in
/// magnitude.
fn below_pow2(v: f64, e: i32, exp: i32) -> bool {
    let p = 2f64.powi(exp);
    v.abs() < p || (v.abs() == p && e * sign(v) < 0)
}

/// 2^128 and the magnitude below which a residual is taken scaled by it: near the bottom of the
/// binary64 range `x*y - p` (and its kin) fall below the subnormals and would read as exact.
const SCALE_UP: f64 = 340_282_366_920_938_463_463_374_607_431_768_211_456.0;
const SMALL: f64 = 1.0e-270;

/// The sign of `x*y - p`, `p` the rounded product.
fn mul_residual(x: f64, y: f64, p: f64) -> i32 {
    if p.abs() >= SMALL {
        return sign(x.mul_add(y, -p));
    }
    // Scale the smaller operand (normal, and far from overflowing).
    let (s, t) = if x.abs() <= y.abs() { (x, y) } else { (y, x) };
    sign((s * SCALE_UP).mul_add(t, -p * SCALE_UP))
}

/// The sign of `x - q*y`, `q` the rounded quotient.
fn div_residual(x: f64, y: f64, q: f64) -> i32 {
    if x.abs() >= SMALL {
        return sign((-q).mul_add(y, x));
    }
    sign((-q * SCALE_UP).mul_add(y, x * SCALE_UP))
}

/// The sign of `x - s*s`, `s` the rounded square root.
fn sqrt_residual(x: f64, s: f64) -> i32 {
    if x >= SMALL {
        return sign((-s).mul_add(s, x));
    }
    let r = s * 18_446_744_073_709_551_616.0;
    sign((-r).mul_add(r, x * SCALE_UP))
}

/// 2^-64: scales a binary64 operation that overflowed the host back into range, exactly.
const SCALE_DOWN: f64 = 1.0 / 18_446_744_073_709_551_616.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// `arith_fast` against `arith_full`, bit for bit (registers and FCR31), over random
    /// single-precision operands (all exponents, so the fast path's edges are crossed) and
    /// FCR31s (rounding modes, enables, FS).
    #[test]
    fn fast_single_matches_the_full_path() {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut taken = 0;
        for i in 0..400_000 {
            let mut f = Fpu::default();
            for r in f.fgr.iter_mut() {
                let v = next();
                // half the time near 1.0 (exponents 120-134), else any bits
                *r = if v & 1 == 0 { (v >> 32) & 0x807F_FFFF | (120 + (v >> 8) % 15) << 23 } else { v >> 32 } | next() << 32;
            }
            let w = next() as u32;
            f.fcr31 = if i % 4 == 0 { w & FCR31_WRITABLE & !(0x3F << FCR31_CAUSE_SHIFT) } else { w & 0x0100_0F7C };
            let fr = next() & 1 == 0;
            let o = op(16, (w >> 8) & 31, (w >> 13) & 31, (w >> 18) & 31, (w >> 23) & 3);
            let mut fast = f.clone();
            let r1 = fast.arith(o, fr);
            let mut full = f.clone();
            let r2 = full.arith_full(o, fr);
            taken += f.clone().arith_fast(o, fr).is_some() as u32;
            assert!(r1 == r2 && fast.fgr == full.fgr && fast.fcr31 == full.fcr31, "op {o:08x} fr {fr} fcr31 {:08x}: {:x?} vs {:x?}", f.fcr31, fast.fgr, full.fgr);
        }
        assert!(taken > 100_000, "the fast path ran {taken} times");
    }

    fn op(fmt: u32, ft: u32, fs: u32, fd: u32, funct: u32) -> u32 {
        0x4600_0000 & !(31 << 21) | fmt << 21 | ft << 16 | fs << 11 | fd << 6 | funct
    }

    /// The PCG generators (XSH RR 64/32, and its 128/64 form) of the oorandom crate, seeded the
    /// way its `new` seeds them: the sequences nemu64-test's randomized COP1 tests draw.
    struct Pcg32(u64);

    impl Pcg32 {
        const INC: u64 = (1_442_695_040_888_963_407 << 1) | 1;

        fn new(seed: u64) -> Self {
            let mut r = Pcg32(0);
            r.next();
            r.0 = r.0.wrapping_add(seed);
            r.next();
            r
        }

        fn next(&mut self) -> u32 {
            let old = self.0;
            self.0 = old.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(Self::INC);
            ((((old >> 18) ^ old) >> 27) as u32).rotate_right((old >> 59) as u32)
        }
    }

    struct Pcg64(u128);

    impl Pcg64 {
        const MUL: u128 = 0x2360_ED05_1FC6_5DA4_4385_DF64_9FCC_F645;
        const INC: u128 = (0x2FE0_E169_FFBD_06E3_5BC3_07BD_4D2F_814F << 1) | 1;

        fn new(seed: u128) -> Self {
            let mut r = Pcg64(0);
            r.next();
            r.0 = r.0.wrapping_add(seed);
            r.next();
            r
        }

        fn next(&mut self) -> u64 {
            let old = self.0;
            self.0 = old.wrapping_mul(Self::MUL).wrapping_add(Self::INC);
            ((((old >> 29) ^ old) >> 58) as u64).rotate_right((old >> 122) as u32)
        }
    }

    /// nemu64-test's randomized COP1 hash: `iterations` of `op` on f0, f2 (random bits) into
    /// f4, cycling the rounding mode and FS, folding in each result and FCR31.
    fn randomized_hash(op: u32, double: bool, iterations: u32) -> u64 {
        let (mut r32, mut r64) = (Pcg32::new(0), Pcg64::new(0));
        let mut f = Fpu::default();
        let mut hash = 0u64;
        for i in 0..iterations {
            f.fcr31 = (i & 1) << 24 | (i >> 1) & 3;
            if double {
                f.fgr[0] = r64.next();
                f.fgr[2] = r64.next();
            } else {
                f.fgr[0] = r32.next() as u64;
                f.fgr[2] = r32.next() as u64;
            }
            // The test's handler resumes after a trapping instruction, so f4 is read either way.
            f.arith(op, true);
            let result = if double { f.fgr[4] } else { f.fgr[4] & 0xFFFF_FFFF };
            hash = hash.wrapping_mul(397) ^ result;
            hash = hash.wrapping_mul(397) ^ f.fcr31 as u64;
        }
        hash
    }

    /// The quick randomized tests of nemu64-test (thelemmy/nemu64-test, MIT), with the hashes
    /// its source states for the hardware.
    #[test]
    fn randomized_hashes_match_nemu64() {
        let cases = [
            ("ADD.S", op(16, 2, 0, 4, 0), false, 3000, 0x341a_a5e3_310b_4ab0u64),
            ("ADD.D", op(17, 2, 0, 4, 0), true, 3000, 0xe888_e60d_c53b_5a03),
            ("SUB.S", op(16, 2, 0, 4, 1), false, 3000, 0xa56d_beaf_17cd_7173),
            ("SUB.D", op(17, 2, 0, 4, 1), true, 3000, 0x79d3_b74f_1bc3_ff24),
            ("MUL.S", op(16, 2, 0, 4, 2), false, 2000, 0x1707_88e9_b03e_2c0a),
            ("MUL.D", op(17, 2, 0, 4, 2), true, 2000, 0x15e6_d768_53f4_df59),
            ("DIV.S", op(16, 2, 0, 4, 3), false, 2000, 0x55c6_8396_00fd_0fa2),
            ("DIV.D", op(17, 2, 0, 4, 3), true, 2000, 0xa2ae_9ba9_a3fe_c554),
            ("SQRT.S", op(16, 0, 0, 4, 4), false, 2000, 0x0276_c42a_0e3a_11a1),
            ("SQRT.D", op(17, 0, 0, 4, 4), true, 2000, 0x6cb8_9862_81ef_ca80),
            ("CVT.S.W", op(20, 0, 0, 4, 32), false, 2000, 0x8ac0_9585_da53_7355),
            ("CVT.W.S", op(16, 0, 0, 4, 36), false, 2000, 0x41ca_0130_57f7_2659),
        ];
        let bad: Vec<String> = cases
            .iter()
            .filter_map(|&(name, op, double, n, want)| {
                let got = randomized_hash(op, double, n);
                (got != want).then(|| format!("{name}: {got:#018x}, want {want:#018x}"))
            })
            .collect();
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn add_single_and_double() {
        let mut f = Fpu::default();
        f.set32(0, true, 1.5f32.to_bits());
        f.set32(1, true, 2.25f32.to_bits());
        assert_eq!(f.arith(op(16, 1, 0, 2, 0), true), FpuResult::Ok);
        assert_eq!(f32::from_bits(f.get32(2, true)), 3.75);
        f.set64(4, true, 0.1f64.to_bits());
        f.set64(5, true, 0.2f64.to_bits());
        assert_eq!(f.arith(op(17, 5, 4, 6, 0), true), FpuResult::Ok);
        assert_eq!(f64::from_bits(f.get64(6, true)), 0.1 + 0.2);
        // 0.1 + 0.2 is inexact: I in Cause and Flags.
        assert_eq!((f.fcr31 >> 12) & 0x3F, EX_I);
        assert_eq!((f.fcr31 >> 2) & 0x1F, EX_I);
    }

    #[test]
    fn single_add_far_apart_is_inexact_and_rounds_up() {
        let mut f = Fpu::default();
        f.set32(0, true, 1e15f32.to_bits());
        f.set32(1, true, 5e-20f32.to_bits());
        f.write_control(31, 2); // RP
        assert_eq!(f.arith(op(16, 1, 0, 2, 0), true), FpuResult::Ok);
        assert_eq!(f.get32(2, true), 0x5863_5FAA);
        assert_eq!((f.fcr31 >> 12) & 0x3F, EX_I);
    }

    #[test]
    fn inf_minus_inf_is_the_default_nan() {
        let mut f = Fpu::default();
        f.set32(0, true, f32::INFINITY.to_bits());
        f.set32(1, true, f32::NEG_INFINITY.to_bits());
        f.arith(op(16, 1, 0, 2, 0), true);
        assert_eq!(f.get32(2, true), QNAN_S);
        assert_eq!((f.fcr31 >> 12) & 0x3F, EX_V);
    }

    #[test]
    fn rounding_modes_on_division() {
        let mut f = Fpu::default();
        f.set64(0, true, 1.0f64.to_bits());
        f.set64(1, true, 3.0f64.to_bits());
        f.write_control(31, 2); // RP
        f.arith(op(17, 1, 0, 2, 3), true);
        let up = f64::from_bits(f.get64(2, true));
        f.write_control(31, 3); // RM
        f.arith(op(17, 1, 0, 2, 3), true);
        let down = f64::from_bits(f.get64(2, true));
        assert_eq!(up, down.next_up());
    }

    #[test]
    fn fr0_pairs_and_halves() {
        let mut f = Fpu::default();
        f.set32(0, false, 0x1111_1111);
        f.set32(1, false, 0x2222_2222);
        assert_eq!(f.get64(0, false), 0x2222_2222_1111_1111);
        assert_eq!(f.get32(1, false), 0x2222_2222);
    }

    #[test]
    fn traps() {
        let mut f = Fpu::default();
        // 1/0 with Z enabled traps and leaves fd alone.
        f.set64(0, true, 1.0f64.to_bits());
        f.set64(1, true, 0);
        f.set64(2, true, 7);
        f.write_control(31, EX_Z << 7);
        assert_eq!(f.arith(op(17, 1, 0, 2, 3), true), FpuResult::Exception);
        assert_eq!(f.get64(2, true), 7);
        // A denormal operand is unimplemented (E), whatever the enables.
        f.write_control(31, 0);
        f.set64(3, true, 1);
        assert_eq!(f.arith(op(17, 3, 3, 2, 0), true), FpuResult::Exception);
        assert_eq!((f.fcr31 >> 12) & 0x3F, EX_E);
        // CVT.W.D of 2^31 overflows: E.
        f.set64(4, true, 2_147_483_648.0f64.to_bits());
        assert_eq!(f.arith(op(17, 0, 4, 5, 36), true), FpuResult::Exception);
        // An inexact CVT.W with I enabled traps without writing.
        f.write_control(31, EX_I << 7);
        f.set64(4, true, 4.5f64.to_bits());
        f.set32(5, true, 0x1234_5678);
        assert_eq!(f.arith(op(17, 0, 4, 5, 36), true), FpuResult::Exception);
        assert_eq!(f.get32(5, true), 0x1234_5678);
    }

    #[test]
    fn compare_sets_c_even_when_signaling() {
        let mut f = Fpu::default();
        f.set32(0, true, 1.0f32.to_bits());
        f.set32(1, true, 2.0f32.to_bits());
        f.arith(op(16, 1, 0, 0, 0x3C), true); // C.LT.S
        assert!(f.condition());
        f.arith(op(16, 0, 1, 0, 0x3C), true);
        assert!(!f.condition());
        // A signaling NaN (top mantissa bit set) against 0: unordered, V, C written false.
        f.fcr31 |= FCR31_C;
        f.set32(0, true, 0x7FC0_0000);
        f.set32(1, true, 0);
        f.arith(op(16, 1, 0, 0, 0x32), true); // C.EQ.S
        assert!(!f.condition());
        assert_eq!((f.fcr31 >> 12) & 0x3F, EX_V);
    }
}
