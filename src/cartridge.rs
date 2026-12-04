use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

const ROM_BANK_SIZE: usize = 0x4000;
const RAM_BANK_SIZE: usize = 0x2000;

fn empty_rom() -> Arc<[u8]> {
    Arc::from(&[][..])
}

/// Errors returned when parsing or validating a `.gb` cartridge image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CartError {
    RomTooSmall(usize),
    UnsupportedMapper(u8),
    InvalidRamSize(u8),
}

impl fmt::Display for CartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RomTooSmall(len) => {
                write!(f, "ROM image is too small ({len} bytes; minimum 32768)")
            }
            Self::UnsupportedMapper(code) => {
                write!(f, "unsupported cartridge type {code:#04X} at 0x0147")
            }
            Self::InvalidRamSize(code) => {
                write!(f, "invalid cartridge RAM size code {code:#04X} at 0x0149")
            }
        }
    }
}

impl std::error::Error for CartError {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct RtcRegs {
    sec: u8,
    min: u8,
    hr: u8,
    dl: u8,
    dh: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Mapper {
    NoMbc,
    Mbc1 {
        ram_enabled: bool,
        rom_bank_low5: u8,
        bank_high2: u8,
        banking_mode: bool,
    },
    Mbc3 {
        has_rtc: bool,
        ram_rtc_enabled: bool,
        rom_bank: u8,
        ram_or_rtc_sel: u8,
        latch_prev: u8,
        rtc_live: RtcRegs,
        rtc_latched: RtcRegs,
        rtc_subcycles: u32,
    },
    Mbc5 {
        ram_enabled: bool,
        rom_bank_lo: u8,
        rom_bank_hi: u8,
        ram_bank: u8,
    },
}

/// Game Boy cartridge owning immutable ROM data, banked external RAM, and mapper state.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cartridge {
    #[serde(skip, default = "empty_rom")]
    rom: Arc<[u8]>,
    rom_bank_count: usize,
    rom_bank_mask: usize,
    rom_hash: u64,
    ram: Vec<u8>,
    mapper: Mapper,
}

impl PartialEq for Cartridge {
    fn eq(&self, other: &Self) -> bool {
        self.rom_bank_count == other.rom_bank_count
            && self.rom_bank_mask == other.rom_bank_mask
            && self.rom_hash == other.rom_hash
            && self.ram == other.ram
            && self.mapper == other.mapper
    }
}

impl Eq for Cartridge {}

impl Cartridge {
    /// Parses the `.gb` header (`0x0147`..=`0x0149`) and constructs the appropriate MBC.
    pub fn from_rom(rom_bytes: Vec<u8>) -> Result<Self, CartError> {
        if rom_bytes.len() < 2 * ROM_BANK_SIZE {
            return Err(CartError::RomTooSmall(rom_bytes.len()));
        }

        let cart_type = rom_bytes[0x0147];
        let ram_code = rom_bytes[0x0149];

        let mapper = match cart_type {
            0x00 | 0x08 | 0x09 => Mapper::NoMbc,
            0x01..=0x03 => Mapper::Mbc1 {
                ram_enabled: false,
                rom_bank_low5: 1,
                bank_high2: 0,
                banking_mode: false,
            },
            0x0F..=0x13 => Mapper::Mbc3 {
                has_rtc: matches!(cart_type, 0x0F | 0x10),
                ram_rtc_enabled: false,
                rom_bank: 1,
                ram_or_rtc_sel: 0,
                latch_prev: 0xFF,
                rtc_live: RtcRegs::default(),
                rtc_latched: RtcRegs::default(),
                rtc_subcycles: 0,
            },
            0x19..=0x1E => Mapper::Mbc5 {
                ram_enabled: false,
                rom_bank_lo: 1,
                rom_bank_hi: 0,
                ram_bank: 0,
            },
            other => return Err(CartError::UnsupportedMapper(other)),
        };

        let has_ram_in_type = matches!(
            cart_type,
            0x02 | 0x03 | 0x08 | 0x09 | 0x10 | 0x12 | 0x13 | 0x1A | 0x1B | 0x1D | 0x1E
        );
        let ram_len = match ram_code {
            0x00 if has_ram_in_type => 8 * 1024,
            0x00 => 0,
            0x01 => 2 * 1024,
            0x02 => 8 * 1024,
            0x03 => 32 * 1024,
            0x04 => 128 * 1024,
            0x05 => 64 * 1024,
            other => return Err(CartError::InvalidRamSize(other)),
        };

        let rom_bank_count = (rom_bytes.len() / ROM_BANK_SIZE).max(2);
        let rom_bank_mask = rom_bank_count.next_power_of_two() - 1;
        let rom_hash = fnv1a_64(&rom_bytes);

        Ok(Self {
            rom: Arc::from(rom_bytes),
            rom_bank_count,
            rom_bank_mask,
            rom_hash,
            ram: vec![0; ram_len],
            mapper,
        })
    }

    /// Deterministic 64-bit FNV-1a hash of the loaded ROM image.
    #[inline]
    pub fn rom_hash(&self) -> u64 {
        self.rom_hash
    }

    /// Reattaches the immutable ROM buffer after deserializing a save-state snapshot.
    pub fn rebind_rom(&mut self, donor: &Self) {
        self.rom = Arc::clone(&donor.rom);
    }

    pub(crate) fn sram(&self) -> &[u8] {
        &self.ram
    }

    pub(crate) fn load_sram(&mut self, data: &[u8]) {
        let len = self.ram.len().min(data.len());
        self.ram[..len].copy_from_slice(&data[..len]);
    }

    /// Advances any cartridge real-time clock (MBC3 RTC) by 1 M-cycle (4 T-cycles).
    pub(crate) fn tick_m(&mut self) {
        if let Mapper::Mbc3 {
            has_rtc: true,
            rtc_live,
            rtc_subcycles,
            ..
        } = &mut self.mapper
        {
            if (rtc_live.dh & 0x40) == 0 {
                *rtc_subcycles += 4;
                if *rtc_subcycles >= 4_194_304 {
                    *rtc_subcycles -= 4_194_304;
                    tick_rtc_second(rtc_live);
                }
            }
        }
    }

    /// Reads from cartridge ROM (`0000..=7FFF`) or external RAM (`A000..=BFFF`).
    pub fn read(&self, addr: u16) -> u8 {
        match addr {
            0x0000..=0x3FFF => {
                let bank = match &self.mapper {
                    Mapper::Mbc1 {
                        bank_high2,
                        banking_mode: true,
                        ..
                    } => ((*bank_high2 as usize) << 5) & self.rom_bank_mask,
                    _ => 0,
                };
                self.read_rom_bank(bank, addr as usize)
            }
            0x4000..=0x7FFF => {
                let bank = match &self.mapper {
                    Mapper::NoMbc => 1,
                    Mapper::Mbc1 {
                        rom_bank_low5,
                        bank_high2,
                        ..
                    } => {
                        (((*bank_high2 as usize) << 5) | (*rom_bank_low5 as usize))
                            & self.rom_bank_mask
                    }
                    Mapper::Mbc3 { rom_bank, .. } => (*rom_bank as usize) & self.rom_bank_mask,
                    Mapper::Mbc5 {
                        rom_bank_lo,
                        rom_bank_hi,
                        ..
                    } => {
                        (((*rom_bank_hi as usize) << 8) | (*rom_bank_lo as usize))
                            & self.rom_bank_mask
                    }
                };
                self.read_rom_bank(bank, (addr - 0x4000) as usize)
            }
            0xA000..=0xBFFF => self.read_ram((addr - 0xA000) as usize),
            _ => 0xFF,
        }
    }

    /// Writes to MBC control registers (`0000..=7FFF`) or external RAM (`A000..=BFFF`).
    pub fn write(&mut self, addr: u16, val: u8) {
        match &mut self.mapper {
            Mapper::NoMbc => {
                if (0xA000..=0xBFFF).contains(&addr) {
                    let offset = (addr - 0xA000) as usize;
                    if offset < self.ram.len() {
                        self.ram[offset] = val;
                    }
                }
            }
            Mapper::Mbc1 {
                ram_enabled,
                rom_bank_low5,
                bank_high2,
                banking_mode,
            } => match addr {
                0x0000..=0x1FFF => *ram_enabled = (val & 0x0F) == 0x0A,
                0x2000..=0x3FFF => {
                    let low = val & 0x1F;
                    *rom_bank_low5 = if low == 0 { 1 } else { low };
                }
                0x4000..=0x5FFF => *bank_high2 = val & 0x03,
                0x6000..=0x7FFF => *banking_mode = (val & 0x01) != 0,
                0xA000..=0xBFFF if *ram_enabled && !self.ram.is_empty() => {
                    let bank = if *banking_mode {
                        *bank_high2 as usize
                    } else {
                        0
                    };
                    let idx = resolve_ram_index(&self.ram, bank, (addr - 0xA000) as usize);
                    self.ram[idx] = val;
                }
                _ => {}
            },
            Mapper::Mbc3 {
                has_rtc,
                ram_rtc_enabled,
                rom_bank,
                ram_or_rtc_sel,
                latch_prev,
                rtc_live,
                rtc_latched,
                rtc_subcycles,
            } => match addr {
                0x0000..=0x1FFF => *ram_rtc_enabled = (val & 0x0F) == 0x0A,
                0x2000..=0x3FFF => {
                    let b = val & 0x7F;
                    *rom_bank = if b == 0 { 1 } else { b };
                }
                0x4000..=0x5FFF => *ram_or_rtc_sel = val,
                0x6000..=0x7FFF => {
                    if *latch_prev == 0x00 && val == 0x01 {
                        *rtc_latched = *rtc_live;
                    }
                    *latch_prev = val;
                }
                0xA000..=0xBFFF => {
                    if !*ram_rtc_enabled {
                        return;
                    }
                    match *ram_or_rtc_sel {
                        0x00..=0x03 => {
                            if !self.ram.is_empty() {
                                let idx = resolve_ram_index(
                                    &self.ram,
                                    *ram_or_rtc_sel as usize,
                                    (addr - 0xA000) as usize,
                                );
                                self.ram[idx] = val;
                            }
                        }
                        0x08 if *has_rtc => {
                            rtc_live.sec = val & 0x3F;
                            *rtc_subcycles = 0;
                        }
                        0x09 if *has_rtc => rtc_live.min = val & 0x3F,
                        0x0A if *has_rtc => rtc_live.hr = val & 0x1F,
                        0x0B if *has_rtc => rtc_live.dl = val,
                        0x0C if *has_rtc => rtc_live.dh = val & 0xC1,
                        _ => {}
                    }
                }
                _ => {}
            },
            Mapper::Mbc5 {
                ram_enabled,
                rom_bank_lo,
                rom_bank_hi,
                ram_bank,
            } => match addr {
                0x0000..=0x1FFF => *ram_enabled = (val & 0x0F) == 0x0A,
                0x2000..=0x2FFF => *rom_bank_lo = val,
                0x3000..=0x3FFF => *rom_bank_hi = val & 0x01,
                0x4000..=0x5FFF => *ram_bank = val & 0x0F,
                0xA000..=0xBFFF if *ram_enabled && !self.ram.is_empty() => {
                    let idx =
                        resolve_ram_index(&self.ram, *ram_bank as usize, (addr - 0xA000) as usize);
                    self.ram[idx] = val;
                }
                _ => {}
            },
        }
    }

    #[inline]
    fn read_rom_bank(&self, bank: usize, offset: usize) -> u8 {
        let wrapped_bank = bank % self.rom_bank_count;
        let idx = wrapped_bank * ROM_BANK_SIZE + offset;
        self.rom.get(idx).copied().unwrap_or(0xFF)
    }

    fn read_ram(&self, offset: usize) -> u8 {
        match &self.mapper {
            Mapper::NoMbc => self.ram.get(offset).copied().unwrap_or(0xFF),
            Mapper::Mbc1 {
                ram_enabled,
                bank_high2,
                banking_mode,
                ..
            } => {
                if !*ram_enabled || self.ram.is_empty() {
                    return 0xFF;
                }
                let bank = if *banking_mode {
                    *bank_high2 as usize
                } else {
                    0
                };
                self.ram[resolve_ram_index(&self.ram, bank, offset)]
            }
            Mapper::Mbc3 {
                has_rtc,
                ram_rtc_enabled,
                ram_or_rtc_sel,
                rtc_latched,
                ..
            } => {
                if !*ram_rtc_enabled {
                    return 0xFF;
                }
                match *ram_or_rtc_sel {
                    0x00..=0x03 => {
                        if self.ram.is_empty() {
                            0xFF
                        } else {
                            self.ram[resolve_ram_index(&self.ram, *ram_or_rtc_sel as usize, offset)]
                        }
                    }
                    0x08 if *has_rtc => rtc_latched.sec,
                    0x09 if *has_rtc => rtc_latched.min,
                    0x0A if *has_rtc => rtc_latched.hr,
                    0x0B if *has_rtc => rtc_latched.dl,
                    0x0C if *has_rtc => rtc_latched.dh,
                    _ => 0xFF,
                }
            }
            Mapper::Mbc5 {
                ram_enabled,
                ram_bank,
                ..
            } => {
                if !*ram_enabled || self.ram.is_empty() {
                    return 0xFF;
                }
                self.ram[resolve_ram_index(&self.ram, *ram_bank as usize, offset)]
            }
        }
    }
}

#[inline]
fn resolve_ram_index(ram: &[u8], bank: usize, offset: usize) -> usize {
    if ram.len() <= RAM_BANK_SIZE {
        offset % ram.len()
    } else {
        let num_banks = ram.len() / RAM_BANK_SIZE;
        (bank % num_banks) * RAM_BANK_SIZE + offset
    }
}

fn tick_rtc_second(rtc: &mut RtcRegs) {
    rtc.sec = (rtc.sec + 1) & 0x3F;
    if rtc.sec != 60 {
        return;
    }
    rtc.sec = 0;

    rtc.min = (rtc.min + 1) & 0x3F;
    if rtc.min != 60 {
        return;
    }
    rtc.min = 0;

    rtc.hr = (rtc.hr + 1) & 0x1F;
    if rtc.hr != 24 {
        return;
    }
    rtc.hr = 0;

    let days = (((rtc.dh & 1) as u16) << 8) | (rtc.dl as u16);
    let next_days = days + 1;
    rtc.dl = next_days as u8;
    if next_days > 0x01FF {
        rtc.dh = (rtc.dh & !0x01) | 0x80; // Day counter carry bit 7, bit 8 wraps to 0
    } else {
        rtc.dh = (rtc.dh & !0x01) | (((next_days >> 8) as u8) & 0x01);
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_synthetic_rom(banks: usize, cart_type: u8, ram_code: u8) -> Vec<u8> {
        let mut rom = vec![0u8; banks * ROM_BANK_SIZE];
        for bank in 0..banks {
            // Stamp bank index low & high bytes at start of each 16 KB bank.
            rom[bank * ROM_BANK_SIZE] = bank as u8;
            rom[bank * ROM_BANK_SIZE + 1] = (bank >> 8) as u8;
        }
        rom[0x0147] = cart_type;
        rom[0x0149] = ram_code;
        rom
    }

    #[test]
    fn mbc1_mode0_and_mode1_upper_bits_and_zero_translation() {
        // 64 banks = 1 MB MBC1 + RAM (0x03), 32 KB RAM (code 0x03)
        let rom = make_synthetic_rom(64, 0x03, 0x03);
        let mut cart = Cartridge::from_rom(rom).unwrap();

        // Default: bank 0 at 0x0000, bank 1 at 0x4000
        assert_eq!(cart.read(0x0000), 0);
        assert_eq!(cart.read(0x4000), 1);

        // Writing 0 to low5 translates to 1
        cart.write(0x2000, 0x00);
        assert_eq!(cart.read(0x4000), 1);

        // Upper 2 bits = 1 -> 0x4000 becomes bank 0x21 (33), while Mode 0 keeps 0x0000 at bank 0!
        cart.write(0x4000, 0x01);
        assert_eq!(cart.read(0x0000), 0);
        assert_eq!(cart.read(0x4000), 0x21);

        // Switch to Mode 1 -> 0x0000 now maps to bank 0x20 (32)!
        cart.write(0x6000, 0x01);
        assert_eq!(cart.read(0x0000), 0x20);
        assert_eq!(cart.read(0x4000), 0x21);

        // RAM disabled returns 0xFF; enabled switches RAM banks in Mode 1 vs forced bank 0 in Mode 0
        assert_eq!(cart.read(0xA000), 0xFF);
        cart.write(0x0000, 0x0A); // enable RAM
        cart.write(0x4000, 0x00);
        cart.write(0xA000, 0x11); // write bank 0
        cart.write(0x4000, 0x02);
        cart.write(0xA000, 0x22); // write bank 2 (in Mode 1)
        assert_eq!(cart.read(0xA000), 0x22);

        // Switch back to Mode 0 -> 0xA000 reads RAM bank 0 (0x11) even though bank_high2 == 2!
        cart.write(0x6000, 0x00);
        assert_eq!(cart.read(0xA000), 0x11);
    }

    #[test]
    fn mbc5_9bit_rom_banking_and_bank_zero_allowed() {
        // 300 banks padded/non-pow2 or 512 banks (8 MB) MBC5 + RAM (0x1B), 128 KB RAM (0x04)
        let rom = make_synthetic_rom(512, 0x1B, 0x04);
        let mut cart = Cartridge::from_rom(rom).unwrap();

        // MBC5 allows bank 0 in 0x4000..=0x7FFF!
        cart.write(0x2000, 0x00);
        cart.write(0x3000, 0x00);
        assert_eq!(cart.read(0x4000), 0);
        assert_eq!(cart.read(0x4001), 0);

        // Select bank 0x012C (300) using 9-bit bank number
        cart.write(0x2000, 0x2C);
        cart.write(0x3000, 0x01);
        assert_eq!(cart.read(0x4000), 0x2C);
        assert_eq!(cart.read(0x4001), 0x01);
    }

    #[test]
    fn mbc3_rtc_latch_and_serde_rebind_roundtrip() {
        let rom = make_synthetic_rom(16, 0x10, 0x03); // MBC3 + Timer + RAM + Battery
        let mut cart = Cartridge::from_rom(rom).unwrap();

        cart.write(0x0000, 0x0A); // enable RAM/RTC
        cart.write(0x4000, 0x08); // select RTC seconds
        cart.write(0xA000, 59);

        // Tick 1 full second (1,048,576 M-cycles = 4,194,304 T-cycles)
        for _ in 0..1_048_576 {
            cart.tick_m();
        }

        // Before latching, latched seconds is still 0
        assert_eq!(cart.read(0xA000), 0);

        // Latch 0x00 -> 0x01: 59s rolled over to 0s, minutes = 1!
        cart.write(0x6000, 0x00);
        cart.write(0x6000, 0x01);
        assert_eq!(cart.read(0xA000), 0);
        cart.write(0x4000, 0x09); // RTC minutes
        assert_eq!(cart.read(0xA000), 1);

        // Serialize, deserialize (ROM skipped), rebind ROM, verify bank reads still work!
        cart.write(0x2000, 7);
        let encoded = serde_json::to_string(&cart).unwrap();
        let mut restored: Cartridge = serde_json::from_str(&encoded).unwrap();
        restored.rebind_rom(&cart);

        assert_eq!(restored.rom_hash(), cart.rom_hash());
        assert_eq!(restored.read(0x4000), 7);
        assert_eq!(restored.read(0xA000), 1);
    }
}
