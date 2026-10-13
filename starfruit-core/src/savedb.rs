//! Which save chip a cartridge carries, by its header's two-letter unique code. The header does
//! not say, so the table is Starfruit's own and holds only rows verified here (COMPAT "Save
//! types": the chip each game was seen to use under trace). No emulator's database is used.
//!
//! A cartridge not in the table starts as [`SaveType::Unknown`] and the chip is fixed by the
//! game's first use of one (`System::probe_*`, the rules of 2026-10-13):
//! - the joybus EEPROM answers its Info as 4 Kbit; the first read or write fixes a 4 Kbit chip,
//!   and a block number of 64 or more (beyond 4 Kbit) makes it 16 Kbit (its bytes kept);
//! - on PI domain 2, a write to the FlashRAM's command register (0801_0000h) fixes FlashRAM, a
//!   read or write in 0800_0000h-0800_7FFFh fixes SRAM.
//!
//! The type is then kept by the save file itself: its extension and size (`.eep` 512 or 2048
//! bytes, `.sra`, `.fla`) say which chip it is, and the frontend sets it before the game runs
//! (`N64::set_save_type`), so it never flips on a later boot.

/// A cartridge's save memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveType {
    /// No save chip.
    None,
    /// Not in the table and not used yet: fixed by the game's first access (module docs).
    Unknown,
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
            SaveType::None | SaveType::Unknown => 0,
            SaveType::Eeprom4k => 512,
            SaveType::Eeprom16k => 2048,
            SaveType::Sram32k => 32 << 10,
            SaveType::Flash1m => crate::flash::SIZE,
        }
    }

    /// The chip a save file is: its extension and size (`None` for neither).
    pub fn from_file(extension: &str, len: usize) -> Option<SaveType> {
        [SaveType::Eeprom4k, SaveType::Eeprom16k, SaveType::Sram32k, SaveType::Flash1m]
            .into_iter()
            .find(|t| t.extension().eq_ignore_ascii_case(extension) && t.size() == len)
    }

    /// Whether the chip answers on the joybus (an EEPROM) rather than the PI.
    pub fn is_eeprom(self) -> bool {
        matches!(self, SaveType::Eeprom4k | SaveType::Eeprom16k)
    }

    /// The save file's extension: `eep`, `sra` or `fla` (none for no chip).
    pub fn extension(self) -> &'static str {
        match self {
            SaveType::None | SaveType::Unknown => "",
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
    TABLE.iter().find(|(u, _)| *u == unique).map_or(SaveType::Unknown, |&(_, t)| t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_say_their_chip() {
        assert_eq!(SaveType::from_file("eep", 512), Some(SaveType::Eeprom4k));
        assert_eq!(SaveType::from_file("EEP", 2048), Some(SaveType::Eeprom16k));
        assert_eq!(SaveType::from_file("sra", 32768), Some(SaveType::Sram32k));
        assert_eq!(SaveType::from_file("fla", 131072), Some(SaveType::Flash1m));
        assert_eq!(SaveType::from_file("sra", 512), None);
        assert_eq!(lookup(*b"SM"), SaveType::Eeprom4k);
        assert_eq!(lookup(*b"??"), SaveType::Unknown);
    }
}
