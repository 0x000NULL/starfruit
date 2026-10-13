//! A one-line disassembler for traces (psx-spx "CPU Opcode Encoding"), in the native syntax.

const R: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "s0", "s1", "s2", "s3", "s4", "s5",
    "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp", "ra",
];

/// Disassembles `op` at `pc`.
pub fn disasm(op: u32, pc: u32) -> String {
    let rs = R[((op >> 21) & 31) as usize];
    let rt = R[((op >> 16) & 31) as usize];
    let rd = R[((op >> 11) & 31) as usize];
    let sa = (op >> 6) & 31;
    let imm = op & 0xFFFF;
    let simm = imm as u16 as i16 as i32;
    let btarget = pc.wrapping_add(4).wrapping_add((simm << 2) as u32);
    let jtarget = (pc.wrapping_add(4) & 0xF000_0000) | ((op & 0x03FF_FFFF) << 2);
    let mem = |m: &str| format!("{m} {rt}, {simm}({rs})");
    match op >> 26 {
        0x00 => match op & 0x3F {
            0x00 if op == 0 => "nop".into(),
            0x00 => format!("sll {rd}, {rt}, {sa}"),
            0x02 => format!("srl {rd}, {rt}, {sa}"),
            0x03 => format!("sra {rd}, {rt}, {sa}"),
            0x04 => format!("sllv {rd}, {rt}, {rs}"),
            0x06 => format!("srlv {rd}, {rt}, {rs}"),
            0x07 => format!("srav {rd}, {rt}, {rs}"),
            0x08 => format!("jr {rs}"),
            0x09 => format!("jalr {rd}, {rs}"),
            0x0C => format!("syscall {:#x}", (op >> 6) & 0xF_FFFF),
            0x0D => format!("break {:#x}", (op >> 6) & 0xF_FFFF),
            0x10 => format!("mfhi {rd}"),
            0x11 => format!("mthi {rs}"),
            0x12 => format!("mflo {rd}"),
            0x13 => format!("mtlo {rs}"),
            0x18 => format!("mult {rs}, {rt}"),
            0x19 => format!("multu {rs}, {rt}"),
            0x1A => format!("div {rs}, {rt}"),
            0x1B => format!("divu {rs}, {rt}"),
            f @ (0x20..=0x27 | 0x2A | 0x2B) => {
                let n = ["add", "addu", "sub", "subu", "and", "or", "xor", "nor", "", "", "slt", "sltu"][(f - 0x20) as usize];
                format!("{n} {rd}, {rs}, {rt}")
            }
            _ => format!(".word {op:08x}"),
        },
        0x01 => {
            let t = (op >> 16) & 31;
            let n = match (t & 1 != 0, t & 0x1E == 0x10) {
                (false, false) => "bltz",
                (true, false) => "bgez",
                (false, true) => "bltzal",
                (true, true) => "bgezal",
            };
            format!("{n} {rs}, {btarget:08x}")
        }
        0x02 => format!("j {jtarget:08x}"),
        0x03 => format!("jal {jtarget:08x}"),
        0x04 => format!("beq {rs}, {rt}, {btarget:08x}"),
        0x05 => format!("bne {rs}, {rt}, {btarget:08x}"),
        0x06 => format!("blez {rs}, {btarget:08x}"),
        0x07 => format!("bgtz {rs}, {btarget:08x}"),
        0x08 => format!("addi {rt}, {rs}, {simm}"),
        0x09 => format!("addiu {rt}, {rs}, {simm}"),
        0x0A => format!("slti {rt}, {rs}, {simm}"),
        0x0B => format!("sltiu {rt}, {rs}, {simm}"),
        0x0C => format!("andi {rt}, {rs}, {imm:#x}"),
        0x0D => format!("ori {rt}, {rs}, {imm:#x}"),
        0x0E => format!("xori {rt}, {rs}, {imm:#x}"),
        0x0F => format!("lui {rt}, {imm:#x}"),
        n @ 0x10..=0x13 => {
            let c = n & 3;
            let r = (op >> 11) & 31;
            match (op >> 21) & 31 {
                0 => format!("mfc{c} {rt}, ${r}"),
                2 => format!("cfc{c} {rt}, ${r}"),
                4 => format!("mtc{c} {rt}, ${r}"),
                6 => format!("ctc{c} {rt}, ${r}"),
                8 => format!("bc{c}{} {btarget:08x}", if op & (1 << 16) != 0 { "t" } else { "f" }),
                0x10..=0x1F if c == 0 && op & 0x3F == 0x10 => "rfe".into(),
                0x10..=0x1F => format!("cop{c} {:#x}", op & 0x1FF_FFFF),
                _ => format!(".word {op:08x}"),
            }
        }
        0x20 => mem("lb"),
        0x21 => mem("lh"),
        0x22 => mem("lwl"),
        0x23 => mem("lw"),
        0x24 => mem("lbu"),
        0x25 => mem("lhu"),
        0x26 => mem("lwr"),
        0x28 => mem("sb"),
        0x29 => mem("sh"),
        0x2A => mem("swl"),
        0x2B => mem("sw"),
        0x2E => mem("swr"),
        n @ (0x30..=0x33 | 0x38..=0x3B) => {
            format!("{}c{} ${}, {simm}({rs})", if n & 8 != 0 { "sw" } else { "lw" }, n & 3, (op >> 16) & 31)
        }
        0x3F => format!("hle {:#x}", (op >> 6) & 0xF_FFFF),
        _ => format!(".word {op:08x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::disasm;

    #[test]
    fn a_few_lines() {
        assert_eq!(disasm(0, 0), "nop");
        assert_eq!(disasm(0x8FBF_0010, 0), "lw ra, 16(sp)");
        assert_eq!(disasm(0x0C00_4000, 0x8001_0000), "jal 80010000");
        assert_eq!(disasm(0x1440_FFFF, 0x8001_0010), "bne v0, zero, 80010010");
        assert_eq!(disasm(0x4200_0010, 0), "rfe");
    }
}
