//! Which save chip a cartridge carries, by its header's two-letter unique code (Starfruit's own
//! table: the header does not say). M3 has the exit titles' chips; M5 completes the table, with a
//! COMPAT note for every row that is not obvious.

/// A cartridge's save memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveType {
    None,
    /// 4 Kbit (512 bytes) on the joybus, channel 4.
    Eeprom4k,
    /// 16 Kbit (2048 bytes) on the joybus, channel 4.
    Eeprom16k,
}

impl SaveType {
    pub(crate) fn none() -> SaveType {
        SaveType::None
    }

    /// The chip's size in bytes.
    pub fn size(self) -> usize {
        match self {
            SaveType::None => 0,
            SaveType::Eeprom4k => 512,
            SaveType::Eeprom16k => 2048,
        }
    }
}

/// (unique code, save type). The unique code is the same across regions.
const TABLE: &[([u8; 2], SaveType)] = &[
    // Super Mario 64: 4 Kbit EEPROM (its four files are 512 bytes with their checksums).
    (*b"SM", SaveType::Eeprom4k),
    // Mario Kart 64: 4 Kbit EEPROM (and the Controller Pak, M5).
    (*b"KT", SaveType::Eeprom4k),
    // Star Fox 64: 4 Kbit EEPROM.
    (*b"FX", SaveType::Eeprom4k),
    // GoldenEye 007: 4 Kbit EEPROM.
    (*b"GE", SaveType::Eeprom4k),
];

/// The save chip of the cartridge whose header has `unique`.
pub fn lookup(unique: [u8; 2]) -> SaveType {
    TABLE.iter().find(|(u, _)| *u == unique).map_or(SaveType::None, |&(_, t)| t)
}
