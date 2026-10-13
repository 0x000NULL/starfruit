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
    /// 256 Kbit (32 KiB) battery-backed SRAM on the PI at 0800_0000h.
    Sram32k,
    /// 1 Mbit (128 KiB) FlashRAM on the PI at 0800_0000h (`flash`).
    Flash1m,
}

impl SaveType {
    #[cfg_attr(not(feature = "savestate"), allow(dead_code))]
    pub(crate) fn none() -> SaveType {
        SaveType::None
    }

    /// The chip's size in bytes.
    pub fn size(self) -> usize {
        match self {
            SaveType::None => 0,
            SaveType::Eeprom4k => 512,
            SaveType::Eeprom16k => 2048,
            SaveType::Sram32k => 32 << 10,
            SaveType::Flash1m => crate::flash::SIZE,
        }
    }

    /// Whether the chip answers on the joybus (an EEPROM) rather than the PI.
    pub fn is_eeprom(self) -> bool {
        matches!(self, SaveType::Eeprom4k | SaveType::Eeprom16k)
    }

    /// The save file's extension: `eep`, `sra` or `fla` (none for no chip).
    pub fn extension(self) -> &'static str {
        match self {
            SaveType::None => "",
            SaveType::Eeprom4k | SaveType::Eeprom16k => "eep",
            SaveType::Sram32k => "sra",
            SaveType::Flash1m => "fla",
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
    // The Legend of Zelda: Ocarina of Time: 256 Kbit SRAM (three files and their backups).
    (*b"ZL", SaveType::Sram32k),
    // Paper Mario: 1 Mbit FlashRAM.
    (*b"MQ", SaveType::Flash1m),
];

/// The save chip of the cartridge whose header has `unique`.
pub fn lookup(unique: [u8; 2]) -> SaveType {
    TABLE.iter().find(|(u, _)| *u == unique).map_or(SaveType::None, |&(_, t)| t)
}
