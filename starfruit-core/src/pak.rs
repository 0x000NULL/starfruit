//! The four controller ports and what is plugged into the bottom of each controller (n64brew
//! "Joybus Protocol", "Controller Pak", "Rumble Pak"): a pak is read and written 32 bytes at a
//! time through the controller (commands 02h and 03h), the address sent with a 5-bit checksum
//! and the data answered with a CRC-8 the console checks; a missing pak, or an address with a bad
//! checksum, answers zeroes and the CRC complemented.
//!
//! - The Controller Pak: 32 KiB of SRAM at 0000h-7FFFh; 8000h-FFFFh reads zero and ignores writes
//!   (an OEM pak: one bank). Its contents live on disk like the cartridge's save chip, so they
//!   are not part of a save state.
//! - The Rumble Pak: 80h written to 8000h-BFFFh unlocks it (anything else locks it) and reads back
//!   80h while unlocked; at C000h-FFFFh an odd byte starts the motor, an even one stops it.

/// The Controller Pak's size in bytes.
pub const CPAK_SIZE: usize = 32 << 10;

/// What is plugged into a controller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub enum Pak {
    #[default]
    None,
    Controller,
    Rumble,
}

/// One controller port.
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "savestate", derive(serde::Serialize, serde::Deserialize))]
pub struct Port {
    /// A standard controller is plugged in.
    pub connected: bool,
    /// Buttons in the joybus layout (A B Z Start Up Down Left Right, -, -, L R C-Up C-Down
    /// C-Left C-Right from bit 15) and the stick (x right, y up).
    pub buttons: u16,
    pub stick: (i8, i8),
    pub pak: Pak,
    /// The pak went in since the last Info command (status 3); until that command it is not
    /// accessible.
    pub pak_new: bool,
    /// The Rumble Pak's state: unlocked, and the motor on.
    pub rumble_unlocked: bool,
    pub rumble: bool,
    /// The Controller Pak's SRAM (`CPAK_SIZE` bytes when the pak is a Controller Pak), and
    /// whether it was written since the frontend last looked. Not part of a save state.
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub cpak: Vec<u8>,
    #[cfg_attr(feature = "savestate", serde(skip))]
    pub cpak_dirty: bool,
}

impl Port {
    /// Plugs `pak` in (a Controller Pak gets blank SRAM unless it has some already).
    pub fn insert(&mut self, pak: Pak) {
        self.pak = pak;
        self.pak_new = pak != Pak::None;
        self.rumble = false;
        self.rumble_unlocked = false;
        if pak == Pak::Controller && self.cpak.len() != CPAK_SIZE {
            self.cpak = vec![0; CPAK_SIZE];
        }
    }

    /// The Info (00h/FFh) reply: a standard controller (0500h) and the pak status: 1 present,
    /// 2 absent, 3 newly inserted (which this read acknowledges).
    pub fn info(&mut self) -> [u8; 3] {
        let status = match (self.pak, self.pak_new) {
            (Pak::None, _) => 2,
            (_, true) => 3,
            (_, false) => 1,
        };
        self.pak_new = false;
        [0x05, 0x00, status]
    }

    /// 02h: 32 bytes from the pak at the address word `addr` (11 address bits and the checksum),
    /// then their CRC.
    pub fn read(&mut self, addr: u16) -> [u8; 33] {
        let mut r = [0u8; 33];
        let a = (addr & 0xFFE0) as usize;
        if !self.accessible(addr) {
            r[32] = !crc8(&r[..32]);
            return r;
        }
        match self.pak {
            Pak::Controller if a < 0x8000 => r[..32].copy_from_slice(&self.cpak[a..a + 32]),
            Pak::Rumble if (0x8000..0xC000).contains(&a) => r[..32].fill(if self.rumble_unlocked { 0x80 } else { 0 }),
            Pak::Rumble if a >= 0xC000 => r[..32].fill(self.rumble as u8),
            _ => {}
        }
        r[32] = crc8(&r[..32]);
        r
    }

    /// 03h: 32 bytes `data` to the pak at the address word `addr`; the reply is their CRC.
    pub fn write(&mut self, addr: u16, data: &[u8; 32]) -> u8 {
        if !self.accessible(addr) {
            return !crc8(data);
        }
        let a = (addr & 0xFFE0) as usize;
        match self.pak {
            Pak::Controller if a < 0x8000 => {
                self.cpak[a..a + 32].copy_from_slice(data);
                self.cpak_dirty = true;
            }
            Pak::Rumble if (0x8000..0xC000).contains(&a) => self.rumble_unlocked = data[31] == 0x80,
            Pak::Rumble if a >= 0xC000 => self.rumble = data[31] & 1 != 0,
            _ => {}
        }
        crc8(data)
    }

    fn accessible(&self, addr: u16) -> bool {
        self.pak != Pak::None && !self.pak_new && address_checksum(addr) == (addr & 0x1F) as u8
    }
}

/// The 5-bit checksum of an accessory address's top 11 bits: each set bit, from bit 15 down to
/// bit 5, XORs in its value from n64brew's table.
pub fn address_checksum(addr: u16) -> u8 {
    const XOR: [u8; 11] = [0x01, 0x1A, 0x0D, 0x1C, 0x0E, 0x07, 0x19, 0x16, 0x0B, 0x1F, 0x15];
    (0..11).filter(|i| addr & (0x8000 >> i) != 0).fold(0, |c, i| c ^ XOR[i])
}

/// The accessory data CRC: CRC-8, polynomial 85h, seed 0, most significant bit first.
pub fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { crc << 1 ^ 0x85 } else { crc << 1 };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_sum(a: u16) -> u16 {
        a | address_checksum(a) as u16
    }

    #[test]
    fn checksums() {
        // one bit each: the table
        assert_eq!(address_checksum(0x8000), 0x01);
        assert_eq!(address_checksum(0x0020), 0x15);
        assert_eq!(address_checksum(0xC000), 0x01 ^ 0x1A);
        // CRC-8/85h: one set bit gives the polynomial shifted through
        let mut d = [0u8; 32];
        d[31] = 1;
        assert_eq!(crc8(&d), 0x85);
        d[31] = 2;
        assert_eq!(crc8(&d), 0x8F);
        assert_eq!(crc8(&[0; 32]), 0);
    }

    #[test]
    fn controller_pak_reads_back_and_absent_paks_complement_the_crc() {
        let mut p = Port { connected: true, ..Port::default() };
        assert_eq!(p.info()[2], 2);
        let r = p.read(with_sum(0x0000));
        assert_eq!((r[0], r[32]), (0, 0xFF), "no pak: zeroes, CRC complemented");
        p.insert(Pak::Controller);
        assert_eq!(p.read(with_sum(0x0000))[32], 0xFF, "not accessible until Info");
        assert_eq!(p.info()[2], 3);
        assert_eq!(p.info()[2], 1);
        let data: [u8; 32] = std::array::from_fn(|i| i as u8 * 3);
        assert_eq!(p.write(with_sum(0x0120), &data), crc8(&data));
        assert!(p.cpak_dirty);
        let r = p.read(with_sum(0x0120));
        assert_eq!((&r[..32], r[32]), (&data[..], crc8(&data)));
        assert_eq!(p.read(0x0120 | (address_checksum(0x0120) ^ 1) as u16)[32], 0xFF, "a bad address checksum");
        assert!(p.read(with_sum(0x8000))[..32].iter().all(|&b| b == 0));
    }

    #[test]
    fn rumble_pak_unlocks_and_runs_the_motor() {
        let mut p = Port { connected: true, ..Port::default() };
        p.insert(Pak::Rumble);
        p.info();
        p.write(with_sum(0x8000), &[0xFE; 32]);
        assert_eq!(p.read(with_sum(0x8000))[0], 0);
        p.write(with_sum(0x8000), &[0x80; 32]);
        assert_eq!(p.read(with_sum(0x8000))[0], 0x80);
        p.write(with_sum(0xC000), &[1; 32]);
        assert!(p.rumble);
        p.write(with_sum(0xC000), &[0; 32]);
        assert!(!p.rumble);
    }
}
