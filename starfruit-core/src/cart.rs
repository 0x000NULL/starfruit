//! Cartridge images (n64brew "ROM Header"): byte order, the header, and the CIC.
//!
//! Images come as `.z64` (big-endian, the console's order), `.v64` (each 16-bit half swapped) or
//! `.n64` (each 32-bit word little-endian). The order is detected from the first byte, which is
//! 80h in every known cartridge (n64brew: the reserved byte before the PI DOM1 config), and the
//! ROM is normalized to big-endian. The file extension is never trusted.

/// The byte order an image was stored in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteOrder {
    /// `.z64`: big-endian, as the console sees it.
    Big,
    /// `.v64`: bytes swapped in each halfword.
    ByteSwapped,
    /// `.n64`: each word little-endian.
    Little,
}

/// Why an image was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CartError {
    /// Shorter than the header plus IPL3 (4 KB).
    TooSmall(usize),
    /// The first word matches no byte order.
    UnknownByteOrder([u8; 4]),
}

impl std::fmt::Display for CartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CartError::TooSmall(n) => write!(f, "image is {n} bytes, smaller than the 4 KB header and IPL3"),
            CartError::UnknownByteOrder(b) => {
                write!(f, "unrecognised first word {:02x}{:02x}{:02x}{:02x} (not a .z64/.v64/.n64 image)", b[0], b[1], b[2], b[3])
            }
        }
    }
}

impl std::error::Error for CartError {}

/// The header and IPL3 together: everything before the game code.
pub const BOOT_SIZE: usize = 0x1000;
/// IPL3, the cartridge's boot code (n64brew: 40h-FFFh, tied to the CIC).
pub const IPL3: std::ops::Range<usize> = 0x40..0x1000;

/// The CIC lock-out chip, identified from the cartridge's IPL3 (n64brew "CIC-NUS", "PIF-NUS").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cic {
    C6101,
    /// 6102 and 7101 share an IPL3.
    C6102,
    C7102,
    /// 6103 and 7103.
    C6103,
    /// 6105 and 7105.
    C6105,
    /// 6106 and 7106.
    C6106,
}

impl Cic {
    /// The 8-bit seed IPL2 and IPL3 receive (n64brew "PIF-NUS": the two seeds are the same byte
    /// in every known CIC).
    pub fn seed(self) -> u8 {
        match self {
            Cic::C6101 | Cic::C6102 | Cic::C7102 => 0x3F,
            Cic::C6103 => 0x78,
            Cic::C6105 => 0x91,
            Cic::C6106 => 0x85,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Cic::C6101 => "6101",
            Cic::C6102 => "6102/7101",
            Cic::C7102 => "7102",
            Cic::C6103 => "6103/7103",
            Cic::C6105 => "6105/7105",
            Cic::C6106 => "6106/7106",
        }
    }
}

/// Known IPL3s by Starfruit's CRC-32 of bytes 40h-FFFh. The CRCs are computed by Starfruit from
/// the carts themselves; each CIC is n64brew's for that game, confirmed where the seed is what
/// takes the IPL3 past its checksum into the game, a wrong seed failing it (all four so far;
/// docs/CLEAN-ROOM.md "CIC detection"). The table grows as carts arrive.
const KNOWN_IPL3: &[(u32, Cic)] = &[
    // Super Mario 64, Mario Kart 64, GoldenEye 007 (USA); krom's test ROMs.
    (0x90BB_6CB5, Cic::C6102),
    // Star Fox 64 (USA) (Rev 1).
    (0x6170_A4A1, Cic::C6101),
    // Paper Mario (USA).
    (0x0B05_0EE0, Cic::C6103),
    // The Legend of Zelda: Ocarina of Time (USA) (Rev 2).
    (0x98BC_2C86, Cic::C6105),
];

/// How the CIC was decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CicSource {
    /// The IPL3's CRC is in the table.
    Known,
    /// An IPL3 Starfruit has not seen (homebrew, libdragon's open IPL3): booted as 6102, the
    /// variant homebrew IPL3s are written for.
    Assumed,
}

/// The parsed header (n64brew "ROM Header").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// 01h-03h with the reserved byte: the PI DOM1 configuration word.
    pub pi_config: u32,
    pub clock_rate: u32,
    /// The initial PC in RDRAM.
    pub boot_address: u32,
    pub libultra_version: u32,
    /// 10h: the check code IPL3 verifies.
    pub check_code: u64,
    /// 20h, 20 bytes, trailing spaces and NULs trimmed (JIS X 0201 bytes above 7Fh kept as-is).
    pub title: String,
    /// 3Bh: 'N' cartridge, 'D' 64DD disk, ...
    pub category: u8,
    /// 3Ch-3Dh, the two-letter unique code.
    pub unique: [u8; 2],
    /// 3Eh: the destination (region) code.
    pub destination: u8,
    pub version: u8,
}

impl Header {
    /// The four-character game code (category, unique code, destination), e.g. "NSME".
    pub fn game_code(&self) -> String {
        [self.category, self.unique[0], self.unique[1], self.destination]
            .iter()
            .map(|&b| if b.is_ascii_graphic() { b as char } else { '?' })
            .collect()
    }
}

/// A cartridge image, normalized to big-endian.
#[derive(Clone)]
pub struct Cart {
    pub rom: Vec<u8>,
    pub order: ByteOrder,
    pub header: Header,
    pub cic: Cic,
    pub cic_source: CicSource,
    /// CRC-32 of the IPL3.
    pub ipl3_crc: u32,
}

impl std::fmt::Debug for Cart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cart")
            .field("len", &self.rom.len())
            .field("order", &self.order)
            .field("header", &self.header)
            .field("cic", &self.cic)
            .field("cic_source", &self.cic_source)
            .field("ipl3_crc", &format_args!("{:08x}", self.ipl3_crc))
            .finish()
    }
}

impl Cart {
    /// No cartridge: what a deserialised save state holds until `N64::load_state` puts the
    /// running cartridge back (states never carry the ROM).
    pub fn detached() -> Cart {
        Cart {
            rom: Vec::new(),
            order: ByteOrder::Big,
            header: parse_header(&[0; 0x40]),
            cic: Cic::C6102,
            cic_source: CicSource::Assumed,
            ipl3_crc: 0,
        }
    }

    /// What saves are keyed on, on every platform (CORE-ABI v1.5 `fb_starfruit_game_id`, the
    /// desktop's save stem), from the normalized image, so every byte order gives the same key:
    /// - all four game-code bytes ASCII letters or digits: the code in lower case and CRC1,
    ///   "nsme-635a2bff" (ROM revisions differ in CRC1, so each has its own saves);
    /// - else (homebrew, blank or odd codes) "n64-" and both CRC words;
    /// - else, both CRC words zero too (libdragon leaves them blank, so every such ROM would share
    ///   one key): "n64-" and the FNV-1a 64 of the whole image.
    ///
    /// ASCII [a-z0-9-], 20 or 21 bytes.
    pub fn game_id(&self) -> String {
        let h = &self.header;
        let code = [h.category, h.unique[0], h.unique[1], h.destination];
        if code.iter().all(u8::is_ascii_alphanumeric) {
            let code: String = code.iter().map(|b| b.to_ascii_lowercase() as char).collect();
            format!("{code}-{:08x}", h.check_code >> 32)
        } else if h.check_code != 0 {
            format!("n64-{:016x}", h.check_code)
        } else {
            let fnv = self.rom.iter().fold(0xcbf2_9ce4_8422_2325u64, |x, &b| (x ^ b as u64).wrapping_mul(0x100_0000_01b3));
            format!("n64-{fnv:016x}")
        }
    }

    /// Loads an image in any byte order.
    pub fn new(mut rom: Vec<u8>) -> Result<Cart, CartError> {
        if rom.len() < BOOT_SIZE {
            return Err(CartError::TooSmall(rom.len()));
        }
        let order = detect_order(&rom)?;
        normalize(&mut rom, order);
        let header = parse_header(&rom);
        let ipl3_crc = crc32(&rom[IPL3]);
        let (cic, cic_source) = match KNOWN_IPL3.iter().find(|(crc, _)| *crc == ipl3_crc) {
            Some(&(_, cic)) => (cic, CicSource::Known),
            None => (Cic::C6102, CicSource::Assumed),
        };
        Ok(Cart { rom, order, header, cic, cic_source, ipl3_crc })
    }

    /// One line for logs and `--boot`.
    pub fn describe(&self) -> String {
        format!(
            "\"{}\" {} v{} boot {:08x} CIC {}{} (IPL3 crc {:08x}), {} KB {:?}",
            self.header.title,
            self.header.game_code(),
            self.header.version,
            self.header.boot_address,
            self.cic.name(),
            if self.cic_source == CicSource::Assumed { " assumed" } else { "" },
            self.ipl3_crc,
            self.rom.len() / 1024,
            self.order,
        )
    }
}

/// The byte order, from the first byte (80h in every cartridge), where it lands under each order.
pub fn detect_order(rom: &[u8]) -> Result<ByteOrder, CartError> {
    match rom[0] {
        0x80 => Ok(ByteOrder::Big),
        0x37 if rom[1] == 0x80 => Ok(ByteOrder::ByteSwapped),
        0x40 if rom[3] == 0x80 => Ok(ByteOrder::Little),
        _ => Err(CartError::UnknownByteOrder([rom[0], rom[1], rom[2], rom[3]])),
    }
}

/// Rewrites `rom` in place to big-endian. A trailing partial word is left as it is.
pub fn normalize(rom: &mut [u8], order: ByteOrder) {
    match order {
        ByteOrder::Big => {}
        ByteOrder::ByteSwapped => rom.chunks_exact_mut(2).for_each(|c| c.swap(0, 1)),
        ByteOrder::Little => rom.chunks_exact_mut(4).for_each(|c| c.reverse()),
    }
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn parse_header(rom: &[u8]) -> Header {
    let title_bytes = &rom[0x20..0x34];
    let end = title_bytes.iter().rposition(|&b| b != b' ' && b != 0).map_or(0, |i| i + 1);
    let title = title_bytes[..end].iter().map(|&b| b as char).collect();
    Header {
        pi_config: be32(rom, 0x00),
        clock_rate: be32(rom, 0x04),
        boot_address: be32(rom, 0x08),
        libultra_version: be32(rom, 0x0C),
        check_code: (be32(rom, 0x10) as u64) << 32 | be32(rom, 0x14) as u64,
        title,
        category: rom[0x3B],
        unique: [rom[0x3C], rom[0x3D]],
        destination: rom[0x3E],
        version: rom[0x3F],
    }
}

/// CRC-32 (IEEE 802.3, reflected, polynomial EDB88320h), bitwise: it runs once per load.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4 KB big-endian image with a recognisable header.
    fn image() -> Vec<u8> {
        let mut rom = vec![0u8; 0x2000];
        rom[0..4].copy_from_slice(&0x8037_1240u32.to_be_bytes());
        rom[4..8].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
        rom[8..12].copy_from_slice(&0x8000_0400u32.to_be_bytes());
        rom[0x10..0x18].copy_from_slice(&0x0123_4567_89AB_CDEFu64.to_be_bytes());
        rom[0x20..0x34].copy_from_slice(b"STARFRUIT TEST      ");
        rom[0x3B..0x40].copy_from_slice(b"NSFE\x01");
        for (i, b) in rom[0x40..0x1000].iter_mut().enumerate() {
            *b = (i * 7) as u8;
        }
        rom
    }

    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn header_fields() {
        let cart = Cart::new(image()).unwrap();
        let h = &cart.header;
        assert_eq!(cart.order, ByteOrder::Big);
        assert_eq!(h.pi_config, 0x8037_1240);
        assert_eq!(h.clock_rate, 0xF);
        assert_eq!(h.boot_address, 0x8000_0400);
        assert_eq!(h.check_code, 0x0123_4567_89AB_CDEF);
        assert_eq!(h.title, "STARFRUIT TEST");
        assert_eq!(h.game_code(), "NSFE");
        assert_eq!(h.version, 1);
        assert_eq!(cart.cic, Cic::C6102);
        assert_eq!(cart.cic_source, CicSource::Assumed);
    }

    #[test]
    fn every_byte_order_normalizes_to_the_same_rom() {
        let z64 = image();
        let v64: Vec<u8> = z64.chunks(2).flat_map(|c| [c[1], c[0]]).collect();
        let n64: Vec<u8> = z64.chunks(4).flat_map(|c| [c[3], c[2], c[1], c[0]]).collect();
        for (img, order) in [(v64, ByteOrder::ByteSwapped), (n64, ByteOrder::Little)] {
            let cart = Cart::new(img).unwrap();
            assert_eq!(cart.order, order);
            assert_eq!(cart.rom, z64);
        }
    }

    /// v1.5's `game_id`: code and CRC1 for a proper game code, "n64-" and both CRCs otherwise,
    /// the image's FNV-1a 64 when the CRCs are blank too; the same from every byte order.
    #[test]
    fn game_id_is_the_code_and_crc() {
        let z64 = image();
        assert_eq!(Cart::new(z64.clone()).unwrap().game_id(), "nsfe-01234567");
        let n64: Vec<u8> = z64.chunks(4).flat_map(|c| [c[3], c[2], c[1], c[0]]).collect();
        assert_eq!(Cart::new(n64).unwrap().game_id(), "nsfe-01234567");
        let mut blank = image();
        blank[0x3B..0x3F].copy_from_slice(&[0, 0, 0, 0]);
        assert_eq!(Cart::new(blank.clone()).unwrap().game_id(), "n64-0123456789abcdef");
        let mut odd = image();
        odd[0x3C] = b' ';
        assert_eq!(Cart::new(odd).unwrap().game_id(), "n64-0123456789abcdef");
        // blank CRCs: the image's hash, which tells two such ROMs apart
        blank[0x10..0x18].fill(0);
        let a = Cart::new(blank.clone()).unwrap().game_id();
        blank[0x1000] ^= 1;
        let b = Cart::new(blank.clone()).unwrap().game_id();
        assert!(a.starts_with("n64-") && a.len() == 20 && a != b, "{a} {b}");
        let v64: Vec<u8> = blank.chunks(2).flat_map(|c| [c[1], c[0]]).collect();
        assert_eq!(Cart::new(v64).unwrap().game_id(), b);
    }

    #[test]
    fn refuses_junk() {
        assert_eq!(Cart::new(vec![0; 16]).unwrap_err(), CartError::TooSmall(16));
        let mut junk = image();
        junk[0] = 0x12;
        assert!(matches!(Cart::new(junk), Err(CartError::UnknownByteOrder(_))));
    }

    #[test]
    fn seeds_match_n64brew() {
        // n64brew "PIF-NUS": the 8-bit IPL2/IPL3 seeds.
        assert_eq!(Cic::C6101.seed(), 0x3F);
        assert_eq!(Cic::C6102.seed(), 0x3F);
        assert_eq!(Cic::C7102.seed(), 0x3F);
        assert_eq!(Cic::C6103.seed(), 0x78);
        assert_eq!(Cic::C6105.seed(), 0x91);
        assert_eq!(Cic::C6106.seed(), 0x85);
    }
}
