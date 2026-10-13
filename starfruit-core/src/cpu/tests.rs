//! Unit tests for the interpreter on a flat 64 KB RAM bus at physical 0.

use super::*;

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

/// Runs `prog` from kseg0 0x80001000 for `steps` instructions.
fn run(prog: &[u32], steps: usize, setup: impl FnOnce(&mut Cpu)) -> (Cpu, Ram) {
    let mut ram = Ram(vec![0; 0x10000]);
    for (i, w) in prog.iter().enumerate() {
        ram.write(0x1000 + 4 * i as u32, *w as u64, Size::Word).unwrap();
    }
    let mut cpu = Cpu::default();
    cpu.cop0.status = 0; // kernel, BEV clear
    cpu.jump(0xFFFF_FFFF_8000_1000);
    setup(&mut cpu);
    for _ in 0..steps {
        cpu.step(&mut ram);
    }
    (cpu, ram)
}

fn i_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    op << 26 | rs << 21 | rt << 16 | imm as u32
}
fn r_type(rs: u32, rt: u32, rd: u32, sa: u32, f: u32) -> u32 {
    rs << 21 | rt << 16 | rd << 11 | sa << 6 | f
}

#[test]
fn addiu_sign_extends_to_64() {
    let (cpu, _) = run(&[i_type(0x09, 0, 1, 0x8000)], 1, |_| {});
    assert_eq!(cpu.r[1], 0xFFFF_FFFF_FFFF_8000);
}

#[test]
fn lui_and_32bit_add_overflow_sign_extends() {
    // lui r1, 0x7fff; addu r2, r1, r1 -> 0xfffe0000 sign-extended
    let (cpu, _) = run(&[i_type(0x0F, 0, 1, 0x7FFF), r_type(1, 1, 2, 0, 0x21)], 2, |_| {});
    assert_eq!(cpu.r[2], 0xFFFF_FFFF_FFFE_0000);
}

#[test]
fn doubleword_shifts_and_adds() {
    // dsll32 r2, r1, 4 ; daddu r3, r2, r1 ; dsra32 r4, r2, 0
    let prog = [r_type(0, 1, 2, 4, 0x3C), r_type(2, 1, 3, 0, 0x2D), r_type(0, 2, 4, 0, 0x3F)];
    let (cpu, _) = run(&prog, 3, |c| c.r[1] = 0x8000_0001);
    assert_eq!(cpu.r[2], 0x0000_0010_0000_0000 << 4 >> 4 | (0x8000_0001u64 << 36));
    assert_eq!(cpu.r[3], cpu.r[2].wrapping_add(0x8000_0001));
    assert_eq!(cpu.r[4], ((cpu.r[2] as i64) >> 32) as u64);
}

#[test]
fn branch_likely_skips_delay_slot_when_not_taken() {
    // beql r0, r1, +2 (r1 != 0: not taken); addiu r2, r0, 1 (skipped); addiu r3, r0, 1
    let prog = [i_type(0x14, 0, 1, 2), i_type(0x09, 0, 2, 1), i_type(0x09, 0, 3, 1)];
    let (cpu, _) = run(&prog, 2, |c| c.r[1] = 5);
    assert_eq!(cpu.r[2], 0);
    assert_eq!(cpu.r[3], 1);
}

#[test]
fn branch_runs_delay_slot() {
    // beq r0, r0, +2 ; addiu r2, r0, 1 (delay) ; addiu r3, r0, 1 (skipped) ; addiu r4, r0, 1
    let prog = [i_type(0x04, 0, 0, 2), i_type(0x09, 0, 2, 1), i_type(0x09, 0, 3, 1), i_type(0x09, 0, 4, 1)];
    let (cpu, _) = run(&prog, 3, |_| {});
    assert_eq!((cpu.r[2], cpu.r[3], cpu.r[4]), (1, 0, 1));
}

#[test]
fn loads_and_stores_doublewords() {
    // sd r1, 0x100(r0+kseg0 base in r2) ; ld r3 ; lwu r4, 0x104 ; lw r5, 0x100
    let prog = [i_type(0x3F, 2, 1, 0x100), i_type(0x37, 2, 3, 0x100), i_type(0x27, 2, 4, 0x100), i_type(0x23, 2, 5, 0x100)];
    let (cpu, _) = run(&prog, 4, |c| {
        c.r[1] = 0x8123_4567_89AB_CDEF;
        c.r[2] = 0xFFFF_FFFF_8000_0000;
    });
    assert_eq!(cpu.r[3], 0x8123_4567_89AB_CDEF);
    assert_eq!(cpu.r[4], 0x8123_4567);
    assert_eq!(cpu.r[5], 0xFFFF_FFFF_8123_4567);
}

#[test]
fn lwl_lwr_assemble_an_unaligned_word() {
    // Memory at 0x200: 00 11 22 33 44 55 66 77. lwl r1, 0x201 ; lwr r1, 0x204 -> 0x11223344
    let prog = [i_type(0x22, 2, 1, 0x201), i_type(0x26, 2, 1, 0x204)];
    let (cpu, _) = run(&prog, 0, |c| c.r[2] = 0xFFFF_FFFF_8000_0000);
    let mut cpu = cpu;
    let mut ram = Ram(vec![0; 0x10000]);
    for (i, w) in prog.iter().enumerate() {
        ram.write(0x1000 + 4 * i as u32, *w as u64, Size::Word).unwrap();
    }
    ram.write(0x200, 0x0011_2233_4455_6677, Size::Dword).unwrap();
    cpu.step(&mut ram);
    cpu.step(&mut ram);
    assert_eq!(cpu.r[1], 0x1122_3344);
}

#[test]
fn swl_swr_write_only_their_bytes() {
    // r1 = 0xAABBCCDD. swl r1, 0x202 -> bytes 2,3 = AA BB ; swr r1, 0x205 -> bytes 4,5 = CC DD
    let prog = [i_type(0x2A, 2, 1, 0x202), i_type(0x2E, 2, 1, 0x205)];
    let (_, mut ram) = run(&prog, 2, |c| {
        c.r[1] = 0xAABB_CCDD;
        c.r[2] = 0xFFFF_FFFF_8000_0000;
    });
    assert_eq!(ram.read(0x200, Size::Dword).unwrap(), 0x0000_AABB_CCDD_0000);
}

#[test]
fn overflow_raises_and_sets_epc() {
    // add r3, r1, r1 with r1 = 0x7fffffff -> Ov
    let (cpu, _) = run(&[r_type(1, 1, 3, 0, 0x20)], 1, |c| c.r[1] = 0x7FFF_FFFF);
    assert_eq!(cpu.r[3], 0);
    assert_eq!(cpu.pc, 0xFFFF_FFFF_8000_0180);
    assert_eq!(cpu.cop0.epc, 0xFFFF_FFFF_8000_1000);
    assert_eq!((cpu.cop0.cause >> 2) & 31, 12);
    assert!(cpu.cop0.status & cop0::SR_EXL != 0);
}

#[test]
fn tlb_refill_vectors_to_80000000() {
    // lw r1, 0(r0): kuseg 0 is mapped and no entry matches ASID 1 -> TLBL refill
    let (cpu, _) = run(&[i_type(0x23, 0, 1, 0)], 1, |c| c.cop0.entry_hi = 1);
    assert_eq!(cpu.pc, 0xFFFF_FFFF_8000_0000);
    assert_eq!((cpu.cop0.cause >> 2) & 31, 2);
    assert_eq!(cpu.cop0.bad_vaddr, 0);
}

#[test]
fn eret_returns_and_clears_exl() {
    // eret with EPC = 0x80001010, EXL set
    let (cpu, _) = run(&[0x4200_0018], 1, |c| {
        c.cop0.epc = 0xFFFF_FFFF_8000_1010;
        c.cop0.status |= cop0::SR_EXL;
    });
    assert_eq!(cpu.pc, 0xFFFF_FFFF_8000_1010);
    assert_eq!(cpu.cop0.status & cop0::SR_EXL, 0);
}

#[test]
fn count_compare_raises_ip7() {
    let mut cop0 = cop0::Cop0::default();
    cop0.write(cop0::reg::COMPARE, 10);
    cop0.tick(19);
    assert_eq!(cop0.cause & cop0::CAUSE_IP7, 0);
    cop0.tick(1);
    assert_ne!(cop0.cause & cop0::CAUSE_IP7, 0);
    assert_eq!(cop0.count, 10);
}

#[test]
fn ddiv_and_dmultu() {
    // ddiv r1, r2 ; dmultu r1, r2 would overwrite: check ddiv only, then dmultu separately
    let (cpu, _) = run(&[r_type(1, 2, 0, 0, 0x1E)], 1, |c| {
        c.r[1] = (-100i64) as u64;
        c.r[2] = 7;
    });
    assert_eq!((cpu.lo as i64, cpu.hi as i64), (-14, -2));
    let (cpu, _) = run(&[r_type(1, 2, 0, 0, 0x1D)], 1, |c| {
        c.r[1] = u64::MAX;
        c.r[2] = 2;
    });
    assert_eq!((cpu.hi, cpu.lo), (1, u64::MAX - 1));
}
