//! RDRAM: the memory itself, and the Rambus chips' register interface that IPL3 configures
//! through the RI (n64brew "RDRAM", "RDRAM Interface"; libdragon's open IPL3 `boot/rdram.c`).
//!
//! A cold console's chips all answer to no address until IPL3 gives each one a device ID; until
//! then (and for addresses no chip claims) RDRAM reads as zero and drops writes. IPL3 also
//! calibrates each chip's output current: Starfruit models a chip in manual current mode with a
//! current index below `CURRENT_THRESHOLD` as reading back zeros, and a chip in automatic mode as
//! reporting the index it was given. That is enough for the calibration loops to converge (the
//! value is Starfruit's choice, COMPAT "RDRAM").

/// One chip pair covers 2 MB (libdragon's IPL3 steps chip IDs by 2 per 2 MB).
pub const CHIP_SIZE: usize = 2 << 20;
/// Manual current indices below this read back zeros.
pub const CURRENT_THRESHOLD: u32 = 16;
/// The ID every chip answers to after the broadcast that starts configuration.
const UNCONFIGURED: u32 = u32::MAX;

/// RDRAM register numbers (in units of 4 bytes from the chip's base).
pub mod reg {
    pub const DEVICE_TYPE: u32 = 0;
    pub const DEVICE_ID: u32 = 1;
    pub const DELAY: u32 = 2;
    pub const MODE: u32 = 3;
    pub const REF_INTERVAL: u32 = 4;
    pub const REF_ROW: u32 = 5;
    pub const RAS_INTERVAL: u32 = 6;
    pub const MIN_INTERVAL: u32 = 7;
    pub const ADDR_SELECT: u32 = 8;
    pub const DEVICE_MANUFACTURER: u32 = 9;
}

/// MODE bits (as the register holds them, before the bus byte swap).
const MODE_DEVICE_EN: u32 = 1 << 1;
const MODE_AUTO_CURRENT: u32 = 1 << 7;
/// Where the six current-control bits live (cc bit 0..5).
const CC_BITS: [u32; 6] = [30, 22, 14, 31, 23, 15];
/// DEVICE_TYPE: version 1, type 0, 1 bank bit, 9 row bits, 11 column bits, the ninth bit.
const DEVICE_TYPE_VALUE: u32 = (1 << 28) | (1 << 12) | (9 << 8) | (0xB << 4) | (1 << 2);
/// DEVICE_MANUFACTURER: NEC (5).
const MANUFACTURER_VALUE: u32 = 5 << 16;

fn cc_decode(v: u32) -> u32 {
    CC_BITS.iter().enumerate().fold(0, |cc, (i, &b)| cc | ((v >> b) & 1) << i)
}

fn cc_encode(cc: u32) -> u32 {
    CC_BITS.iter().enumerate().fold(0, |v, (i, &b)| v | ((cc >> i) & 1) << b)
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Chip {
    /// The device ID it answers to (UNCONFIGURED until written), in MB.
    pub id: u32,
    pub regs: [u32; 10],
}

impl Chip {
    fn new() -> Chip {
        Chip { id: UNCONFIGURED, regs: [0; 10] }
    }

    /// The current index software asked for: the cc bits hold it inverted.
    fn current(&self) -> u32 {
        cc_decode(self.regs[reg::MODE as usize]) ^ 0x3F
    }

    /// Whether reads return data.
    fn readable(&self) -> bool {
        let mode = self.regs[reg::MODE as usize];
        mode & MODE_AUTO_CURRENT != 0 || self.current() >= CURRENT_THRESHOLD
    }

    fn read_reg(&self, r: u32) -> u32 {
        match r {
            reg::DEVICE_TYPE => DEVICE_TYPE_VALUE,
            reg::DEVICE_MANUFACTURER => MANUFACTURER_VALUE,
            reg::MODE => {
                let mode = self.regs[reg::MODE as usize];
                if mode & MODE_AUTO_CURRENT != 0 {
                    // Automatic: report the current it settled on (the index it was given).
                    (mode & !cc_encode(0x3F)) | cc_encode(self.current())
                } else {
                    mode
                }
            }
            r if (r as usize) < self.regs.len() => self.regs[r as usize],
            _ => 0,
        }
    }

    fn write_reg(&mut self, r: u32, v: u32) {
        match r {
            reg::DEVICE_ID => {
                self.regs[1] = v;
                // ID bits: 0..5 at 2..7, 6..14 at 15..23, 15 at 31.
                self.id = ((v >> 2) & 0x3F) | ((v >> 15) & 0x1FF) << 6 | ((v >> 31) & 1) << 15;
            }
            reg::DEVICE_TYPE | reg::DEVICE_MANUFACTURER => {}
            r if (r as usize) < self.regs.len() => self.regs[r as usize] = v,
            _ => {}
        }
    }
}

#[derive(Clone)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Rdram {
    pub mem: Vec<u8>,
    pub chips: Vec<Chip>,
    /// Every chip is configured contiguously from 0 and readable: accesses take the fast path.
    pub plain: bool,
}

impl Rdram {
    /// `size` is 4 or 8 MB.
    pub fn new(size: usize) -> Rdram {
        Rdram { mem: vec![0; size], chips: (0..size / CHIP_SIZE).map(|_| Chip::new()).collect(), plain: false }
    }

    /// As IPL3 leaves it: every chip at its place, automatic current.
    pub fn configure(&mut self) {
        for (i, c) in self.chips.iter_mut().enumerate() {
            c.id = 2 * i as u32;
            c.regs[reg::MODE as usize] = MODE_DEVICE_EN | MODE_AUTO_CURRENT | cc_encode(0x3F ^ 35);
        }
        self.plain = true;
    }

    fn refresh_plain(&mut self) {
        self.plain = self.chips.iter().enumerate().all(|(i, c)| c.id == 2 * i as u32 && c.readable());
    }

    /// Whether `addr` reads back data (and takes writes). False for addresses beyond every chip.
    #[inline]
    pub fn present(&self, addr: u32) -> bool {
        if self.plain {
            return (addr as usize) < self.mem.len();
        }
        let mb = addr >> 20;
        self.chips.iter().any(|c| c.id != UNCONFIGURED && mb >= c.id && mb < c.id + 2 && c.readable())
    }

    /// The physical memory slot of `addr` when a chip claims it.
    #[inline]
    pub fn slot(&self, addr: u32) -> Option<usize> {
        if self.plain {
            return ((addr as usize) < self.mem.len()).then_some(addr as usize);
        }
        let mb = addr >> 20;
        self.chips
            .iter()
            .enumerate()
            .find(|(_, c)| c.id != UNCONFIGURED && mb >= c.id && mb < c.id + 2)
            .map(|(i, c)| i * CHIP_SIZE + ((addr - (c.id << 20)) as usize))
    }

    /// A register read at offset `off` within 03F00000h-03FFFFFFh (bus order: byte-swapped).
    pub fn read_reg(&self, off: u32) -> u32 {
        if off >= 0x8_0000 {
            return 0;
        }
        let id = off >> 10;
        let r = (off >> 2) & 0xFF;
        let v = self.chips.iter().find(|c| c.id == id).map_or(0, |c| c.read_reg(r));
        v.swap_bytes()
    }

    /// A register write; offsets from 80000h broadcast to every chip.
    pub fn write_reg(&mut self, off: u32, value: u32) {
        let v = value.swap_bytes();
        let r = (off >> 2) & 0xFF;
        if off >= 0x8_0000 {
            for c in &mut self.chips {
                c.write_reg(r, v);
            }
        } else {
            let id = off >> 10;
            // Chips sharing an ID (all of them, after the broadcast) answer in chain order.
            let target = if id == 0x1FF { UNCONFIGURED } else { id };
            if let Some(c) = self.chips.iter_mut().find(|c| c.id == target || (target == UNCONFIGURED && c.id == 0x1FF)) {
                c.write_reg(r, v);
            }
        }
        // ID 511 is "unconfigured" too.
        for c in &mut self.chips {
            if c.id == 0x1FF {
                c.id = UNCONFIGURED;
            }
        }
        self.refresh_plain();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cc_bits_round_trip() {
        for cc in 0..64 {
            assert_eq!(cc_decode(cc_encode(cc)), cc);
        }
    }

    #[test]
    fn unconfigured_ram_reads_nothing() {
        let r = Rdram::new(8 << 20);
        assert!(!r.present(0));
        assert_eq!(r.slot(0), None);
    }

    #[test]
    fn configure_maps_everything() {
        let mut r = Rdram::new(8 << 20);
        r.configure();
        assert!(r.plain);
        assert_eq!(r.slot(0x7F_FFFF), Some(0x7F_FFFF));
        assert_eq!(r.slot(0x80_0000), None);
    }

    #[test]
    fn ipl3_style_configuration() {
        let mut r = Rdram::new(4 << 20);
        let w = |r: &mut Rdram, id: u32, reg: u32, v: u32| r.write_reg((id << 10) + reg * 4, v.swap_bytes());
        // Broadcast device ID 511 to everyone.
        let id511: u32 = ((511 & 0x3F) << 2) | ((511 >> 6) & 0x1FF) << 15;
        r.write_reg(0x8_0000 + 4, id511.swap_bytes());
        // Move the first unconfigured chip to 0, then the next to 2.
        let id = |n: u32| ((n & 0x3F) << 2) | ((n >> 6) & 0x1FF) << 15;
        w(&mut r, 511, reg::DEVICE_ID, id(0));
        w(&mut r, 511, reg::DEVICE_ID, id(2));
        assert_eq!(r.chips[0].id, 0);
        assert_eq!(r.chips[1].id, 2);
        // Manual low current: unreadable; automatic: readable.
        w(&mut r, 0, reg::MODE, MODE_DEVICE_EN | cc_encode(0x3F ^ 3));
        assert!(!r.present(0x10));
        w(&mut r, 0, reg::MODE, MODE_DEVICE_EN | MODE_AUTO_CURRENT | cc_encode(0x3F ^ 35));
        assert!(r.present(0x10));
        assert_eq!(cc_decode(r.read_reg(reg::MODE * 4).swap_bytes()), 35);
    }
}
