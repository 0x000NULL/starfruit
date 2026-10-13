//! The boot HLE: the state the PIF ROM's IPL1 and IPL2 leave behind, written directly, so the
//! cartridge's own IPL3 runs next (n64brew "PIF-NUS", "CIC-NUS", "IPL3"; libdragon's open IPL3
//! for the register contract). There is no PIF ROM, ever.
//!
//! What IPL2 hands IPL3 (libdragon `boot/ipl3.c`): the ROM header and IPL3 copied into SP DMEM
//! (cartridge 0-FFFh to DMEM 0-FFFh), execution at A4000040h, and in s3-s7 the ROM type
//! (0: cartridge), the TV type (0 PAL, 1 NTSC, 2 MPAL), the reset type (0 cold), the CIC seed
//! and the PIF version. RDRAM is left unconfigured: IPL3 initializes it through the RI.

use crate::cart::Cart;
use crate::cpu::{Cpu, cop0, reg};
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
    // Kernel mode, interrupts off, COP0 and COP1 usable with 32 FGRs (FR = 1), the normal
    // exception vectors (there is no PIF ROM to hold bootstrap ones): Starfruit's choice of what
    // IPL1/IPL2 leave, as no IPL3 depends on more.
    cpu.cop0.status = cop0::SR_CU0 | (cop0::SR_CU0 << 1) | cop0::SR_FR;
    cpu.jump(IPL3_ENTRY);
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
}
