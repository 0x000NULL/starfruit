//! The boot HLE: the state the PIF ROM's IPL1 and IPL2 leave behind, written directly, so the
//! cartridge's own IPL3 runs next (n64brew "PIF-NUS", "CIC-NUS", "IPL3"; libdragon's open IPL3
//! for the register contract). There is no PIF ROM, ever.
//!
//! What IPL2 hands IPL3 (libdragon `boot/ipl3.c`): the ROM header and IPL3 copied into SP DMEM
//! (cartridge 0-FFFh to DMEM 0-FFFh), execution at A4000040h, and in s3-s7 the ROM type
//! (0: cartridge), the TV type (0 PAL, 1 NTSC, 2 MPAL), the reset type (0 cold), the CIC seed
//! and the PIF version. RDRAM is left unconfigured: IPL3 initializes it through the RI.

use crate::cart::{Cart, Cic};
use crate::cpu::{Cpu, reg};
use crate::rsp::Rsp;
use crate::system::System;

/// IPL3's entry point in DMEM.
pub const IPL3_ENTRY: u64 = 0xFFFF_FFFF_A400_0040;
/// The stack IPL3 starts with: the top of IMEM less 16 bytes (Starfruit's choice of a valid
/// stack; IPL3s set their own).
pub const IPL3_SP: u64 = 0xFFFF_FFFF_A400_1FF0;

/// TV types as IPL3 receives them in s4.
pub fn tv_type(cart: &Cart) -> u64 {
    match cart.header.destination {
        b'D' | b'F' | b'I' | b'P' | b'S' | b'U' | b'X' | b'Y' => 0,
        b'B' => 2,
        _ => 1,
    }
}

/// Puts `cpu` and `sys` where IPL2 leaves them, at a cold boot.
pub fn hle(cpu: &mut Cpu, sys: &mut System) {
    *cpu = Cpu::default();
    sys.sp.mem[..0x1000].copy_from_slice(&sys.cart.rom[..0x1000]);
    cpu.r[reg::S3] = 0;
    cpu.r[reg::S4] = tv_type(&sys.cart);
    cpu.r[reg::S5] = 0;
    cpu.r[reg::S6] = sys.cart.cic.seed() as u64;
    cpu.r[reg::S7] = 0;
    cpu.r[reg::SP] = IPL3_SP;
    // t1-t3 and ra as IPL2 leaves them (libdragon's boot/boot_trampoline.S, which restores
    // them for the IPL3 it chains to); the 6105 IPL3 addresses DMEM through t3.
    cpu.r[9] = 0;
    cpu.r[10] = 0x40;
    cpu.r[11] = 0xFFFF_FFFF_A400_0040;
    cpu.r[reg::RA] = 0xFFFF_FFFF_A400_1550;
    // COP0 as a console leaves it after the PIF's stages. Status: CU0, CU1, FR, kernel mode,
    // 32-bit addressing, interrupts off (nemu64-test's StartupTest; krom's CPUTest/CP0 and
    // Exceptions expect 241000E0h, which nemu64-test documents as an EverDrive64 bug). The rest:
    // the power-on values both suites agree on.
    let c = &mut cpu.cop0;
    c.status = 0x3400_0000;
    c.cause = 0xB000_007C;
    c.epc = u64::MAX;
    c.error_epc = u64::MAX;
    c.bad_vaddr = u64::MAX;
    c.context = 0x007F_FFF0;
    c.x_context = 0xFFFF_FFF0;
    c.ll_addr = 0xFFFF_FFFF;
    c.watch_lo = 0xFFFF_FFFB;
    c.watch_hi = 0xF;
    c.compare = 0;
    // The TLB's power-on contents are undefined: every entry is parked in kseg0, which 32-bit
    // mode never translates, so nothing matches until software writes an entry.
    for i in 0..32 {
        cpu.tlb.write(i, 0, 0xFFFF_FFFF_8000_0000 | (i as u64) << 13, 0, 0);
    }
    cpu.jump(IPL3_ENTRY);
}

/// The RSP's scalar registers as the 6105 boot leaves them. The 6105 IPL3 writes three words over
/// the start of IMEM and runs the RSP from PC 0 (n64brew "CIC-NUS": the 6105 "involves the RSP at
/// boot"). On a console the rest of IMEM still holds IPL2, which IPL1 copied there (n64brew
/// "PIF-NUS"), so the RSP runs over the PIF's code and leaves a fixed state that 6105 games check
/// on their first RSP task. Without a PIF ROM IMEM is zero and the registers stay 0. That fails
/// the check, and a 6105 game then misbehaves (one froze at field 1352). The values were
/// determined by testing and by inspecting how 6105 games use them (docs/CLEAN-ROOM.md):
/// t3 3D8h, a0 03A04820h, a2 25290004h
/// and a1 in 4C000h-4FFFFh (a1 >> 12 in 76-79; the middle of the range is used).
pub fn rsp_hle(rsp: &mut Rsp, cart: &Cart) {
    if cart.cic == Cic::C6105 {
        rsp.r[4] = 0x03A0_4820;
        rsp.r[5] = 0x0004_E000;
        rsp.r[6] = 0x2529_0004;
        rsp.r[11] = 0x0000_03D8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipl3_entry_state() {
        let mut rom = vec![0u8; 0x2000];
        rom[0] = 0x80;
        rom[0x3E] = b'E';
        rom[0x40] = 0xAB;
        let cart = Cart::new(rom).unwrap();
        let mut sys = System::new(cart, true);
        let mut cpu = Cpu::default();
        hle(&mut cpu, &mut sys);
        assert_eq!(cpu.pc, IPL3_ENTRY);
        assert_eq!(sys.sp.mem[0x40], 0xAB);
        assert_eq!(cpu.r[reg::S4], 1);
        assert_eq!(cpu.r[reg::S6], 0x3F);
        assert!(!sys.rdram.plain);
    }

    #[test]
    fn rsp_state_after_a_6105_boot() {
        let mut rom = vec![0u8; 0x2000];
        rom[0] = 0x80;
        let mut cart = Cart::new(rom).unwrap();
        let mut rsp = Rsp::default();
        rsp_hle(&mut rsp, &cart);
        assert_eq!(rsp.r, [0; 32], "only the 6105 boot runs the RSP");
        cart.cic = Cic::C6105;
        rsp_hle(&mut rsp, &cart);
        // The values 6105 games accept (docs/CLEAN-ROOM.md).
        assert_eq!((rsp.r[11], rsp.r[4], rsp.r[6]), (0x3D8, 0x03A0_4820, 0x2529_0004));
        assert!((76..=79).contains(&(rsp.r[5] >> 12)));
    }
}
