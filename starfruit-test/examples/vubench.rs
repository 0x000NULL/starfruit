//! The vector unit's cost per operation: `vubench [n]` runs each COP2 compute the games use over
//! random registers (every element, random vs/vt/vd) and prints nanoseconds per op, `compute`
//! against `compute_reference`, plus LQV/SQV/LDV/SDV/LSV/SSV. Diagnostic only (M8).

use starfruit_core::rsp::vu::Vu;
use std::hint::black_box;
use std::time::Instant;

fn rng(x: &mut u64) -> u64 {
    *x ^= *x << 13;
    *x ^= *x >> 7;
    *x ^= *x << 17;
    *x
}

fn main() {
    let n: usize = std::env::args().nth(1).map_or(2_000_000, |a| a.parse().unwrap());
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut vu = Vu::default();
    for r in 0..32 {
        for l in 0..8 {
            vu.v[r][l] = rng(&mut x) as u16;
        }
    }
    let ops = |funct: u32, x: &mut u64| -> Vec<u32> {
        // E0=1: element 0 only (no broadcast), as most of a game's computes are.
        let mask = if std::env::var_os("E0").is_some() { 0x001F_FFC0 } else { 0x01FF_FFC0 };
        (0..4096).map(|_| 0x4A00_0000 | (rng(x) as u32 & mask) | funct).collect()
    };
    let names = [
        (0x0E, "VMADN"), (0x0F, "VMADH"), (0x0D, "VMADM"), (0x04, "VMUDL"), (0x06, "VMUDN"), (0x11, "VSUB"),
        (0x10, "VADD"), (0x05, "VMUDM"), (0x00, "VMULF"), (0x07, "VMUDH"), (0x08, "VMACF"), (0x0C, "VMADL"),
        (0x15, "VSUBC"), (0x14, "VADDC"), (0x13, "VABS"), (0x1D, "VSAR"), (0x20, "VLT"), (0x23, "VGE"), (0x27, "VMRG"),
        (0x24, "VCL"), (0x25, "VCH"), (0x2C, "VXOR"), (0x32, "VRCPH"), (0x31, "VRCPL"), (0x33, "VMOV"),
    ];
    let mut total = 0.0;
    for (funct, name) in names {
        let list = ops(funct, &mut x);
        let mut best = [f64::MAX; 2];
        for (k, b) in best.iter_mut().enumerate() {
            for _ in 0..3 {
                let t = Instant::now();
                for i in 0..n {
                    let op = list[i & 4095];
                    if k == 0 { vu.compute(black_box(op)) } else { vu.compute_reference(black_box(op)) }
                }
                *b = b.min(t.elapsed().as_secs_f64() * 1e9 / n as f64);
            }
        }
        total += best[0];
        println!("{name:6} {:6.2} ns  (reference {:6.2})", best[0], best[1]);
    }
    let mut mem = vec![0u8; 0x1000];
    for (kind, name) in [(4u32, "LQV/SQV"), (3, "LDV/SDV"), (1, "LSV/SSV")] {
        let list: Vec<(u32, u32)> = (0..4096)
            .map(|_| {
                let r = rng(&mut x) as u32;
                let e = if kind == 4 { 0 } else { (r >> 8) & 14 & if kind == 3 { 8 } else { 14 } };
                ((r >> 16 & 31) << 16 | kind << 11 | e << 7 | (r & 0x3F), (r >> 20 & 0xFF) * 16)
            })
            .collect();
        let t = Instant::now();
        for i in 0..n {
            let (op, base) = list[i & 4095];
            if i & 1 == 0 { vu.load(&mem, black_box(op), base) } else { vu.store(&mut mem, black_box(op), base) }
        }
        println!("{name:8} {:6.2} ns", t.elapsed().as_secs_f64() * 1e9 / n as f64);
    }
    println!("mean of the computes: {:.2} ns", total / names.len() as f64);
    black_box(&vu);
}
