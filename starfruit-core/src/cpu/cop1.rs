//! COP1, the floating-point unit (VR4300 user's manual chapters 7, 8 and 17).
//!
//! Registers: 32 FGRs of 64 bits. With Status.FR = 1 each FPR is one FGR; with FR = 0 the
//! 32-bit FGR k is half of `fgr[k & !1]` (k odd: the upper half) and a double uses the even pair.
//!
//! Arithmetic runs on the host's IEEE 754 binary32/binary64 and is rounded to FCR31.RM by
//! measuring the exact residual (two-sum, fused multiply-add). Per chapter 8: a denormal or
//! quiet-NaN operand and a denormal result raise the unimplemented operation (E) exception,
//! which no enable bit masks; conversions to integer raise E on overflow, infinity or NaN.

/// FCR31 fields (manual Figure 7-2).
pub const FCR31_RM: u32 = 3;
pub const FCR31_C: u32 = 1 << 23;
pub const FCR31_FS: u32 = 1 << 24;
const FCR31_FLAGS_SHIFT: u32 = 2;
const FCR31_ENABLES_SHIFT: u32 = 7;
const FCR31_CAUSE_SHIFT: u32 = 12;
/// The bits CTC1 writes (31:25 and 22:18 read 0).
const FCR31_WRITABLE: u32 = 0x0183_FFFF;
/// FCR0: Imp 0Bh (manual 7.2.5); revision 0.
pub const FCR0: u32 = 0x0000_0B00;

/// The exception bits, in Cause/Enable/Flag order: I U O Z V (E is Cause only).
pub const EX_I: u32 = 1 << 0;
pub const EX_U: u32 = 1 << 1;
pub const EX_O: u32 = 1 << 2;
pub const EX_Z: u32 = 1 << 3;
pub const EX_V: u32 = 1 << 4;
pub const EX_E: u32 = 1 << 5;

/// The MIPS default quiet NaNs (quiet bit clear, as in all MIPS I-IV FPUs).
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

/// A value's class, for the operand checks.
fn is_denormal_s(v: u32) -> bool {
    v & 0x7F80_0000 == 0 && v & 0x007F_FFFF != 0
}
fn is_denormal_d(v: u64) -> bool {
    v & 0x7FF0_0000_0000_0000 == 0 && v & 0x000F_FFFF_FFFF_FFFF != 0
}
fn is_nan_s(v: u32) -> bool {
    v & 0x7F80_0000 == 0x7F80_0000 && v & 0x007F_FFFF != 0
}
fn is_nan_d(v: u64) -> bool {
    v & 0x7FF0_0000_0000_0000 == 0x7FF0_0000_0000_0000 && v & 0x000F_FFFF_FFFF_FFFF != 0
}
/// MIPS legacy encoding: a NaN whose top mantissa bit is SET is signaling.
fn is_snan_s(v: u32) -> bool {
    is_nan_s(v) && v & 0x0040_0000 != 0
}
fn is_snan_d(v: u64) -> bool {
    is_nan_d(v) && v & 0x0008_0000_0000_0000 != 0
}
fn is_qnan_s(v: u32) -> bool {
    is_nan_s(v) && !is_snan_s(v)
}
fn is_qnan_d(v: u64) -> bool {
    is_nan_d(v) && !is_snan_d(v)
}

/// Moves `r` one ulp in the direction of `exact - r` when the mode requires it. `err` is the sign
/// of (exact - r): -1, 0 or 1.
fn adjust_f64(r: f64, err: i32, rm: Rm) -> f64 {
    if err == 0 || !r.is_finite() && rm == Rm::Nearest {
        return r;
    }
    match rm {
        Rm::Nearest => r,
        Rm::Up if err > 0 => r.next_up(),
        Rm::Down if err < 0 => r.next_down(),
        Rm::Zero if r > 0.0 && err < 0 => r.next_down(),
        Rm::Zero if r < 0.0 && err > 0 => r.next_up(),
        _ => r,
    }
}

fn adjust_f32(r: f32, err: i32, rm: Rm) -> f32 {
    if err == 0 {
        return r;
    }
    match rm {
        Rm::Nearest => r,
        Rm::Up if err > 0 => r.next_up(),
        Rm::Down if err < 0 => r.next_down(),
        Rm::Zero if r > 0.0 && err < 0 => r.next_down(),
        Rm::Zero if r < 0.0 && err > 0 => r.next_up(),
        _ => r,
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

/// An overflowed result per the rounding mode: infinity or the largest finite value.
fn overflow_f64(neg: bool, rm: Rm) -> f64 {
    let to_inf = match rm {
        Rm::Nearest => true,
        Rm::Zero => false,
        Rm::Up => !neg,
        Rm::Down => neg,
    };
    let mag = if to_inf { f64::INFINITY } else { f64::MAX };
    if neg { -mag } else { mag }
}

fn overflow_f32(neg: bool, rm: Rm) -> f32 {
    let to_inf = match rm {
        Rm::Nearest => true,
        Rm::Zero => false,
        Rm::Up => !neg,
        Rm::Down => neg,
    };
    let mag = if to_inf { f32::INFINITY } else { f32::MAX };
    if neg { -mag } else { mag }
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
        let (fs, ft) = (((op >> 11) & 31) as usize, ((op >> 16) & 31) as usize);
        // (exponent all zeros or all ones, mantissa zero) for each source.
        let class = |n: usize| -> (bool, bool) {
            if double {
                let v = self.get64(n, fr);
                let e = (v >> 52) & 0x7FF;
                (e == 0 || e == 0x7FF, v & 0xF_FFFF_FFFF_FFFF == 0)
            } else {
                let v = self.get32(n, fr) as u64;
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
        let fixed_zero = (fmt == 20 && self.get32(fs, fr) == 0) || (fmt == 21 && self.get64(fs, fr) == 0);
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
        let fmt = (op >> 21) & 31;
        let ft = ((op >> 16) & 31) as usize;
        let fs = ((op >> 11) & 31) as usize;
        let fd = ((op >> 6) & 31) as usize;
        let funct = op & 0x3F;
        match fmt {
            16 => self.op_s(funct, fs, ft, fd, fr),
            17 => self.op_d(funct, fs, ft, fd, fr),
            20 | 21 => self.op_fixed(fmt == 21, funct, fs, fd, fr),
            _ => self.finish(EX_E),
        }
    }

    fn op_s(&mut self, funct: u32, fs: usize, ft: usize, fd: usize, fr: bool) -> FpuResult {
        let a = self.get32(fs, fr);
        let b = self.get32(ft, fr);
        match funct {
            0..=3 => {
                if let Some(c) = Self::check_operands_s(&[a, b]) {
                    return self.invalid_s(c, fd, fr);
                }
                let (x, y) = (f32::from_bits(a) as f64, f32::from_bits(b) as f64);
                // +, - and * of two singles are exact in f64 (bar extreme exponent gaps in +/-).
                let (exact, zero_div) = match funct {
                    0 => (x + y, false),
                    1 => (x - y, false),
                    2 => (x * y, false),
                    _ => (x / y, y == 0.0),
                };
                if zero_div {
                    if x == 0.0 {
                        return self.invalid_s(EX_V, fd, fr);
                    }
                    return self.store_s(fd, fr, exact as f32, EX_Z);
                }
                // The f64 quotient is itself rounded: its residual's sign breaks the tie when
                // it lands exactly on a single.
                let err_hint = if funct == 3 { sign((-exact).mul_add(y, x)) * sign(y) } else { 0 };
                self.round_store_s(fd, fr, exact, err_hint)
            }
            4 => {
                if let Some(c) = Self::check_operands_s(&[a]) {
                    return self.invalid_s(c, fd, fr);
                }
                let x = f32::from_bits(a) as f64;
                if x < 0.0 {
                    return self.invalid_s(EX_V, fd, fr);
                }
                let r = x.sqrt();
                let err = sign((-r).mul_add(r, x));
                self.round_store_s(fd, fr, r, err)
            }
            5 | 7 => {
                if let Some(c) = Self::check_operands_s(&[a]) {
                    return self.invalid_s(c, fd, fr);
                }
                let v = if funct == 5 { a & 0x7FFF_FFFF } else { a ^ 0x8000_0000 };
                self.set32(fd, fr, v);
                self.finish(0)
            }
            6 => {
                self.set32(fd, fr, a);
                FpuResult::Ok
            }
            8..=15 | 36 | 37 => {
                if is_nan_s(a) || is_denormal_s(a) || a & 0x7F80_0000 == 0x7F80_0000 {
                    return self.finish(EX_E);
                }
                self.to_fixed(funct, f32::from_bits(a) as f64, fd, fr)
            }
            33 => {
                if let Some(c) = Self::check_operands_s(&[a]) {
                    return self.invalid_d(c, fd, fr);
                }
                self.set64(fd, fr, (f32::from_bits(a) as f64).to_bits());
                self.finish(0)
            }
            48..=63 => self.compare(
                funct,
                is_nan_s(a) || is_nan_s(b),
                is_snan_s(a) || is_snan_s(b),
                f32::from_bits(a) as f64,
                f32::from_bits(b) as f64,
            ),
            _ => self.finish(EX_E),
        }
    }

    fn op_d(&mut self, funct: u32, fs: usize, ft: usize, fd: usize, fr: bool) -> FpuResult {
        let a = self.get64(fs, fr);
        let b = self.get64(ft, fr);
        let (x, y) = (f64::from_bits(a), f64::from_bits(b));
        match funct {
            0..=3 => {
                if let Some(c) = Self::check_operands_d(&[a, b]) {
                    return self.invalid_d(c, fd, fr);
                }
                let (r, err) = match funct {
                    0 | 1 => {
                        let y = if funct == 1 { -y } else { y };
                        let s = x + y;
                        // two-sum: x + y = s + e exactly
                        let bb = s - x;
                        let e = (x - (s - bb)) + (y - bb);
                        (s, sign(e))
                    }
                    2 => {
                        let p = x * y;
                        (p, sign(x.mul_add(y, -p)))
                    }
                    _ => {
                        if y == 0.0 {
                            if x == 0.0 {
                                return self.invalid_d(EX_V, fd, fr);
                            }
                            return self.store_d(fd, fr, x / y, EX_Z);
                        }
                        let q = x / y;
                        (q, sign((-q).mul_add(y, x)) * sign(y))
                    }
                };
                self.round_store_d(fd, fr, r, err)
            }
            4 => {
                if let Some(c) = Self::check_operands_d(&[a]) {
                    return self.invalid_d(c, fd, fr);
                }
                if x < 0.0 {
                    return self.invalid_d(EX_V, fd, fr);
                }
                let r = x.sqrt();
                self.round_store_d(fd, fr, r, sign((-r).mul_add(r, x)))
            }
            5 | 7 => {
                if let Some(c) = Self::check_operands_d(&[a]) {
                    return self.invalid_d(c, fd, fr);
                }
                let v = if funct == 5 { a & !(1 << 63) } else { a ^ (1 << 63) };
                self.set64(fd, fr, v);
                self.finish(0)
            }
            6 => {
                self.set64(fd, fr, a);
                FpuResult::Ok
            }
            8..=15 | 36 | 37 => {
                if is_nan_d(a) || is_denormal_d(a) || a & 0x7FF0_0000_0000_0000 == 0x7FF0_0000_0000_0000 {
                    return self.finish(EX_E);
                }
                self.to_fixed(funct, x, fd, fr)
            }
            32 => {
                if let Some(c) = Self::check_operands_d(&[a]) {
                    return self.invalid_s(c, fd, fr);
                }
                self.round_store_s(fd, fr, x, 0)
            }
            48..=63 => self.compare(funct, is_nan_d(a) || is_nan_d(b), is_snan_d(a) || is_snan_d(b), x, y),
            _ => self.finish(EX_E),
        }
    }

    /// CVT.S / CVT.D from W (`long` false) or L.
    fn op_fixed(&mut self, long: bool, funct: u32, fs: usize, fd: usize, fr: bool) -> FpuResult {
        let v: i64 = if long { self.get64(fs, fr) as i64 } else { self.get32(fs, fr) as i32 as i64 };
        match funct {
            32 => {
                let r = v as f32;
                let err = sign_i128(v as i128 - r as i128);
                let r = adjust_f32(r, err, self.rm());
                self.set32(fd, fr, r.to_bits());
                self.finish(if err != 0 { EX_I } else { 0 })
            }
            33 => {
                let r = v as f64;
                let err = sign_i128(v as i128 - r as i128);
                let r = adjust_f64(r, err, self.rm());
                self.set64(fd, fr, r.to_bits());
                self.finish(if err != 0 { EX_I } else { 0 })
            }
            _ => self.finish(EX_E),
        }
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
            if !(-9.223_372_036_854_776e18..9.223_372_036_854_776e18).contains(&rounded) {
                return self.finish(EX_E);
            }
            self.set64(fd, fr, rounded as i64 as u64);
        } else {
            if !(-2_147_483_648.0..2_147_483_648.0).contains(&rounded) {
                return self.finish(EX_E);
            }
            self.set32(fd, fr, rounded as i32 as u32);
        }
        self.finish(inexact)
    }

    /// C.cond.fmt: bit 0 unordered, bit 1 equal, bit 2 less; conditions 8-15 signal on any NaN.
    fn compare(&mut self, funct: u32, nan: bool, snan: bool, x: f64, y: f64) -> FpuResult {
        let cond = funct & 15;
        if snan || (nan && cond & 8 != 0) {
            return self.finish(EX_V);
        }
        let result = if nan { cond & 1 != 0 } else { (cond & 2 != 0 && x == y) || (cond & 4 != 0 && x < y) };
        if result {
            self.fcr31 |= FCR31_C;
        } else {
            self.fcr31 &= !FCR31_C;
        }
        self.finish(0)
    }

    /// E for denormal or quiet-NaN operands, V for signaling NaNs.
    fn check_operands_s(ops: &[u32]) -> Option<u32> {
        if ops.iter().any(|&v| is_denormal_s(v) || is_qnan_s(v)) {
            return Some(EX_E);
        }
        if ops.iter().any(|&v| is_snan_s(v)) {
            return Some(EX_V);
        }
        None
    }

    fn check_operands_d(ops: &[u64]) -> Option<u32> {
        if ops.iter().any(|&v| is_denormal_d(v) || is_qnan_d(v)) {
            return Some(EX_E);
        }
        if ops.iter().any(|&v| is_snan_d(v)) {
            return Some(EX_V);
        }
        None
    }

    /// An invalid operation: E traps; V stores the default NaN unless enabled.
    fn invalid_s(&mut self, cause: u32, fd: usize, fr: bool) -> FpuResult {
        let r = self.finish(cause);
        if r == FpuResult::Ok {
            self.set32(fd, fr, QNAN_S);
        }
        r
    }

    fn invalid_d(&mut self, cause: u32, fd: usize, fr: bool) -> FpuResult {
        let r = self.finish(cause);
        if r == FpuResult::Ok {
            self.set64(fd, fr, QNAN_D);
        }
        r
    }

    fn store_s(&mut self, fd: usize, fr: bool, v: f32, cause: u32) -> FpuResult {
        let r = self.finish(cause);
        if r == FpuResult::Ok {
            self.set32(fd, fr, v.to_bits());
        }
        r
    }

    fn store_d(&mut self, fd: usize, fr: bool, v: f64, cause: u32) -> FpuResult {
        let r = self.finish(cause);
        if r == FpuResult::Ok {
            self.set64(fd, fr, v.to_bits());
        }
        r
    }

    /// Rounds the f64 `exact` (with `err_hint` the sign of any error already in it) to single
    /// precision under RM, with the overflow, underflow and inexact rules.
    fn round_store_s(&mut self, fd: usize, fr: bool, exact: f64, err_hint: i32) -> FpuResult {
        let rm = self.rm();
        let near = exact as f32;
        let err = match sign(exact - near as f64) {
            0 => err_hint,
            e => e,
        };
        let mut cause = if err != 0 { EX_I } else { 0 };
        let r = if near.is_infinite() && exact.is_finite() {
            cause |= EX_O | EX_I;
            overflow_f32(exact < 0.0, rm)
        } else {
            adjust_f32(near, err, rm)
        };
        if is_denormal_s(r.to_bits()) || (r == 0.0 && exact != 0.0) {
            return self.underflow_s(fd, fr, exact < 0.0, rm);
        }
        self.store_s(fd, fr, r, cause)
    }

    fn round_store_d(&mut self, fd: usize, fr: bool, near: f64, err: i32) -> FpuResult {
        let rm = self.rm();
        let mut cause = if err != 0 { EX_I } else { 0 };
        let r = if near.is_infinite() {
            cause |= EX_O | EX_I;
            overflow_f64(near < 0.0, rm)
        } else {
            adjust_f64(near, err, rm)
        };
        if is_denormal_d(r.to_bits()) || (r == 0.0 && err != 0) {
            return self.underflow_d(fd, fr, near.is_sign_negative(), rm);
        }
        self.store_d(fd, fr, r, cause)
    }

    /// A denormal or underflowed result: E unless FS is set with U and I disabled, in which case
    /// it is flushed (manual Table 7-2) with U and I raised.
    fn underflow_s(&mut self, fd: usize, fr: bool, neg: bool, rm: Rm) -> FpuResult {
        if self.fcr31 & FCR31_FS == 0 || self.enables() & (EX_U | EX_I) != 0 {
            return self.finish(EX_E);
        }
        let v = match (rm, neg) {
            (Rm::Up, false) => f32::MIN_POSITIVE,
            (Rm::Down, true) => -f32::MIN_POSITIVE,
            (_, true) => -0.0,
            _ => 0.0,
        };
        self.store_s(fd, fr, v, EX_U | EX_I)
    }

    fn underflow_d(&mut self, fd: usize, fr: bool, neg: bool, rm: Rm) -> FpuResult {
        if self.fcr31 & FCR31_FS == 0 || self.enables() & (EX_U | EX_I) != 0 {
            return self.finish(EX_E);
        }
        let v = match (rm, neg) {
            (Rm::Up, false) => f64::MIN_POSITIVE,
            (Rm::Down, true) => -f64::MIN_POSITIVE,
            (_, true) => -0.0,
            _ => 0.0,
        };
        self.store_d(fd, fr, v, EX_U | EX_I)
    }
}

fn sign_i128(x: i128) -> i32 {
    x.signum() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(fmt: u32, ft: u32, fs: u32, fd: u32, funct: u32) -> u32 {
        0x4600_0000 & !(31 << 21) | fmt << 21 | ft << 16 | fs << 11 | fd << 6 | funct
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
        assert!(down < 1.0 / 3.0 || up > 1.0 / 3.0);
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
    }

    #[test]
    fn compare_sets_c() {
        let mut f = Fpu::default();
        f.set32(0, true, 1.0f32.to_bits());
        f.set32(1, true, 2.0f32.to_bits());
        f.arith(op(16, 1, 0, 0, 0x3C), true); // C.LT.S
        assert!(f.condition());
        f.arith(op(16, 0, 1, 0, 0x3C), true);
        assert!(!f.condition());
    }
}
