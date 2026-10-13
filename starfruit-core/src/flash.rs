//! The cartridge's 1 Mbit FlashRAM (n64brew "Flash"), on the PI at 0800_0000h (domain 2): what
//! its base address shows depends on the mode the command register (CIR, 0801_0000h, write
//! only) last set: the array (Read Array, the power-on mode), the status register (Status, and
//! during and after an erase or a program), the 64-bit silicon ID, or the 128-byte page buffer
//! (Load Byte Page).
//!
//! Starfruit models one Matsushita MN63F8MPN, byte addressed: silicon ID 1111_8001h, maker 0032h,
//! device 00F1h; writes to the page buffer only clear bits; any write in Status mode clears the
//! OK bits; erase and program finish at once (the chip is ready by the first status read).

/// The array's size in bytes.
pub const SIZE: usize = 128 << 10;

/// The silicon ID: FLASH_TYPE_ID, MANUFACTURER_ID, DEVICE_ID (MN63F8MPN).
const SILICON_ID: u64 = 0x1111_8001_0032_00F1;

const READY: u8 = 0x80;
const ERASE_OK: u8 = 0x08;
const PROGRAM_OK: u8 = 0x04;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Mode {
    #[default]
    ReadArray,
    Status,
    SiliconId,
    LoadPage,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Flash {
    pub mode: Mode,
    pub status: u8,
    /// The internal page buffer (Load Byte Page).
    #[cfg_attr(feature = "savestate", serde(with = "crate::byte_array"))]
    pub page: [u8; 128],
    /// An erase set up and waiting for the Erase command: the byte range it clears.
    pub erase: Option<(usize, usize)>,
}

impl Default for Flash {
    fn default() -> Flash {
        Flash { mode: Mode::ReadArray, status: READY, page: [0xFF; 128], erase: None }
    }
}

impl Flash {
    /// A byte at `off` (the offset from 0800_0000h) as the PI reads it.
    pub fn read(&self, array: &[u8], off: u32) -> u8 {
        match self.mode {
            Mode::ReadArray => array.get(off as usize & (SIZE - 1)).copied().unwrap_or(0xFF),
            // the pattern 00h <status>, repeated
            Mode::Status => {
                if off & 1 == 0 {
                    0
                } else {
                    self.status
                }
            }
            Mode::SiliconId => SILICON_ID.to_be_bytes()[off as usize & 7],
            Mode::LoadPage => self.page[off as usize & 0x7F],
        }
    }

    /// A byte written at `off` (the page buffer, or a status clear).
    pub fn write(&mut self, off: u32, v: u8) {
        match self.mode {
            Mode::LoadPage => self.page[off as usize & 0x7F] &= v,
            Mode::Status => self.status &= !(ERASE_OK | PROGRAM_OK),
            _ => {}
        }
    }

    /// A command written to the CIR. Returns whether the array changed.
    pub fn command(&mut self, array: &mut [u8], cmd: u32) -> bool {
        let page = (cmd & 0x3FF) as usize;
        match cmd >> 24 {
            0x3C => self.erase = Some((0, SIZE)),
            // the sector holding the page: 128 pages of 128 bytes
            0x4B => self.erase = Some(((page >> 7) * 0x4000, 0x4000)),
            0x78 => {
                self.mode = Mode::Status;
                if let Some((at, len)) = self.erase.take() {
                    array[at..at + len].fill(0xFF);
                    self.status = READY | ERASE_OK;
                    return true;
                }
            }
            0xA5 => {
                self.mode = Mode::Status;
                // programming clears bits
                let at = page * 128;
                for (d, s) in array[at..at + 128].iter_mut().zip(self.page) {
                    *d &= s;
                }
                self.page = [0xFF; 128];
                self.status = READY | PROGRAM_OK;
                return true;
            }
            0xB4 => self.mode = Mode::LoadPage,
            0xD2 => self.mode = Mode::Status,
            0xE1 => self.mode = Mode::SiliconId,
            0xF0 => self.mode = Mode::ReadArray,
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erase_program_and_read_back() {
        let mut f = Flash::default();
        let mut a = vec![0u8; SIZE];
        // silicon ID
        f.command(&mut a, 0xE100_0000);
        let id: Vec<u8> = (0..8).map(|i| f.read(&a, i)).collect();
        assert_eq!(id, [0x11, 0x11, 0x80, 0x01, 0x00, 0x32, 0x00, 0xF1]);
        // erase sector 2 (page 123h is in it): only that sector is FFh
        f.command(&mut a, 0x4B00_0123);
        assert!(f.command(&mut a, 0x7800_0000));
        assert_eq!((f.read(&a, 0), f.read(&a, 1)), (0, READY | ERASE_OK));
        assert!(a[0x8000..0xC000].iter().all(|&b| b == 0xFF) && a[0x7FFF] == 0 && a[0xC000] == 0);
        // clear the status, then an Erase without a setup does nothing
        f.write(0, 0);
        assert_eq!(f.read(&a, 1), READY);
        assert!(!f.command(&mut a, 0x7800_0000));
        // program page 101h with a pattern; the page buffer only clears bits
        f.command(&mut a, 0xB400_0000);
        for i in 0..128 {
            f.write(i, i as u8);
        }
        f.write(0, 0xF0);
        assert_eq!(f.read(&a, 0), 0x00);
        assert!(f.command(&mut a, 0xA500_0101));
        assert_eq!(f.read(&a, 1), READY | PROGRAM_OK);
        f.command(&mut a, 0xF000_0000);
        assert_eq!(f.read(&a, 0x8080 + 5), 5);
        assert_eq!(f.read(&a, 0x8100), 0xFF);
        // the buffer is FFh again after a program
        f.command(&mut a, 0xB400_0000);
        assert_eq!(f.read(&a, 7), 0xFF);
    }
}
