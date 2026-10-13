//! Thar0/N64-CPU-Tests (CC BY-SA 4.0, by Thar0; @ fca9f40): per-instruction VR4300 tests whose
//! final memory states were recorded on hardware. Each `*_data.bin` holds a code chunk and an
//! initial memory image; the code runs (returning with `jr ra`) and the memory must then equal
//! the recorded final image. The data is used unmodified and never redistributed.

use starfruit_core::cpu::{Bus, BusError, Cpu, Size};
use starfruit_test::tests_dir;

/// A flat 8 MB RAM at physical 0.
struct Ram(Vec<u8>);

impl Bus for Ram {
    fn read(&mut self, paddr: u32, size: Size) -> Result<u64, BusError> {
        let a = paddr as usize;
        let b = self.0.get(a..a + size as usize).ok_or(BusError)?;
        Ok(b.iter().fold(0u64, |v, &x| v << 8 | x as u64))
    }
    fn write(&mut self, paddr: u32, value: u64, size: Size) -> Result<(), BusError> {
        let a = paddr as usize;
        let n = size as usize;
        let b = self.0.get_mut(a..a + n).ok_or(BusError)?;
        for (i, x) in b.iter_mut().enumerate() {
            *x = (value >> ((n - 1 - i) * 8)) as u8;
        }
        Ok(())
    }
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// The address the code returns to: an unmapped kseg0 word nothing else uses.
const RETURN: u64 = 0xFFFF_FFFF_807F_FFF0;

/// DIV with an operand that is not a sign-extended 32-bit value is UNPREDICTABLE in MIPS III, and
/// the VR4300's result for it is not modelled (docs/COMPAT.md "VR4300"); MULT's is, and its file
/// is compared whole. DIV's file is 32-byte records (rs, rt, LO, HI): only the 11 records with two
/// valid operands are compared.
const VALID_OPERANDS_ONLY: &[&str] = &["div_data.bin"];

fn sign_extended(v: u64) -> bool {
    v as u32 as i32 as i64 as u64 == v
}

/// Runs one test file; returns the number of differing memory bytes (and the first few), and how
/// many records were compared when `valid_only`.
fn run(data: &[u8], valid_only: bool) -> (usize, Vec<String>, usize) {
    let code_off = be32(data, 0x00) as usize;
    let code_len = be32(data, 0x04) as usize;
    let init_off = be32(data, 0x08) as usize;
    let final_off = be32(data, 0x0C) as usize;
    let mem_len = be32(data, 0x10) as usize;
    let code_at = be32(data, 0x14);
    let mem_at = be32(data, 0x18);

    let mut ram = Ram(vec![0; 8 << 20]);
    let phys = |v: u32| (v & 0x1FFF_FFFF) as usize;
    ram.0[phys(code_at)..phys(code_at) + code_len].copy_from_slice(&data[code_off..code_off + code_len]);
    ram.0[phys(mem_at)..phys(mem_at) + mem_len].copy_from_slice(&data[init_off..init_off + mem_len]);

    let mut cpu = Cpu::default();
    // Kernel mode with 64-bit addressing, COP1 usable, interrupts off, normal vectors.
    cpu.cop0.status = 0x2400_00E0;
    cpu.r[31] = RETURN;
    cpu.r[29] = 0xFFFF_FFFF_807F_0000;
    cpu.jump(code_at as i32 as i64 as u64);
    let mut steps = 0u64;
    while cpu.pc != RETURN {
        cpu.step(&mut ram);
        steps += 1;
        assert!(steps < 200_000_000, "did not return (pc {:016x})", cpu.pc);
        assert!(
            cpu.pc as u32 & !0x1FF != 0x8000_0000,
            "exception: cause {:08x} epc {:016x} badvaddr {:016x}",
            cpu.cop0.cause,
            cpu.cop0.epc,
            cpu.cop0.bad_vaddr
        );
    }
    let got = &ram.0[phys(mem_at)..phys(mem_at) + mem_len];
    let want = &data[final_off..final_off + mem_len];
    let mut diffs = Vec::new();
    let mut n = 0;
    let mut records = 0;
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        if valid_only {
            let r = &want[i & !31..(i & !31) + 32];
            let (rs, rt) = (u64::from_be_bytes(r[0..8].try_into().unwrap()), u64::from_be_bytes(r[8..16].try_into().unwrap()));
            if !(sign_extended(rs) && sign_extended(rt)) {
                continue;
            }
            if i & 31 == 0 {
                records += 1;
            }
        }
        if g != w {
            n += 1;
            if diffs.len() < 6 {
                diffs.push(format!("+{i:#x}: got {g:02x} want {w:02x}"));
            }
        }
    }
    (n, diffs, records)
}

#[test]
fn thar0_cpu_tests() {
    let Some(dir) = tests_dir() else { return };
    let dir = dir.join("thar0");
    let mut files: Vec<_> =
        std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.to_string_lossy().ends_with("_data.bin")).collect();
    files.sort();
    assert_eq!(files.len(), 30, "Thar0's 30 test files");
    let mut failures = Vec::new();
    for f in &files {
        let data = std::fs::read(f).unwrap();
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        let valid_only = VALID_OPERANDS_ONLY.contains(&name.as_str());
        let r = std::panic::catch_unwind(|| run(&data, valid_only));
        let Ok((n, diffs, records)) = r else {
            failures.push(format!("{name}: did not complete"));
            continue;
        };
        if valid_only {
            assert_eq!(records, 11, "{name}: valid-operand records");
        }
        if n != 0 {
            failures.push(format!("{name}: {n} bytes differ ({})", diffs.join(", ")));
        }
    }
    assert!(failures.is_empty(), "Thar0 N64-CPU-Tests:\n{}", failures.join("\n"));
}
