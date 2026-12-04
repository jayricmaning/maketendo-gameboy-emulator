use std::fmt;

use serde::{Deserialize, Serialize};

use crate::cartridge::{CartError, Cartridge};
use crate::cpu::Cpu;
use crate::interconnect::Interconnect;
use crate::joypad::Button;
use crate::ppu::FRAME_PIXELS;

const STATE_MAGIC: &[u8; 4] = b"DMGS";
const STATE_VERSION: u16 = 1;
const HEADER_LEN: usize = 16;
const M_CYCLES_PER_FRAME: u32 = 17_556; // 154 lines * 114 M-cycles = 70,224 T-cycles

/// Classic DMG-01 olive-green LCD palette (`0xFFRRGGBB` opaque ARGB; `softbuffer` ignores top byte).
const DMG_PALETTE: [u32; 4] = [
    0xFF9B_BC0F, // Shade 0: Lightest olive
    0xFF8B_AC0F, // Shade 1: Light olive
    0xFF30_6230, // Shade 2: Dark olive
    0xFF0F_380F, // Shade 3: Darkest green
];

/// Errors encountered when saving or loading an emulator state snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateError {
    TruncatedHeader,
    InvalidMagic,
    UnsupportedVersion(u16),
    RomMismatch { expected: u64, found: u64 },
    Codec(String),
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader => write!(f, "save state is shorter than the 16-byte header"),
            Self::InvalidMagic => write!(f, "invalid save-state magic header (expected DMGS)"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported save-state version {v}"),
            Self::RomMismatch { expected, found } => write!(
                f,
                "save-state ROM hash {found:#018x} does not match loaded ROM {expected:#018x}"
            ),
            Self::Codec(msg) => write!(f, "save-state serialization error: {msg}"),
        }
    }
}

impl std::error::Error for StateError {}

#[derive(Serialize)]
struct SnapshotRef<'a> {
    cpu: &'a Cpu,
    bus: &'a Interconnect,
}

#[derive(Deserialize)]
struct SnapshotOwned {
    cpu: Cpu,
    bus: Interconnect,
}

/// Top-level headless Game Boy DMG machine coordinating CPU, peripherals, frame output, and save states.
pub struct Emulator {
    cpu: Cpu,
    bus: Interconnect,
    rgba_fb: Box<[u32; FRAME_PIXELS]>,
}

impl Emulator {
    /// Boots a `.gb` ROM image at the DMG post-boot entry point (`0x0100`).
    pub fn from_rom(rom_bytes: Vec<u8>, audio_sample_rate: u32) -> Result<Self, CartError> {
        let cartridge = Cartridge::from_rom(rom_bytes)?;
        let bus = Interconnect::new(cartridge, audio_sample_rate);
        let cpu = Cpu::new_dmg();
        Ok(Self {
            cpu,
            bus,
            rgba_fb: Box::new([DMG_PALETTE[0]; FRAME_PIXELS]),
        })
    }

    /// Runs the machine until the next VBlank frame completes (or 70,224 T-cycles elapse while LCD is off),
    /// appending stereo `f32` PCM samples to `audio_out` and returning the 160×144 `0x00RRGGBB` framebuffer.
    pub fn run_frame(&mut self, audio_out: &mut Vec<f32>) -> &[u32; FRAME_PIXELS] {
        let mut safety_steps = 0u32;
        loop {
            self.cpu.step(&mut self.bus);
            safety_steps += 1;

            if let Some(shades) = self.bus.take_frame() {
                for (dst, &shade) in self.rgba_fb.iter_mut().zip(shades.iter()) {
                    *dst = DMG_PALETTE[(shade & 0x03) as usize];
                }
                break;
            }

            // When the game turns off LCDC.7, no VBlank occurs; cap frame duration to ~59.73 Hz.
            if safety_steps >= M_CYCLES_PER_FRAME {
                break;
            }
        }

        self.bus.drain_samples(audio_out);
        &self.rgba_fb
    }

    /// Updates host button state on the DMG joypad matrix.
    #[inline]
    pub fn set_button(&mut self, button: Button, pressed: bool) {
        self.bus.set_button(button, pressed);
    }

    /// Returns the deterministic 64-bit FNV-1a hash of the currently loaded ROM.
    #[inline]
    pub fn rom_hash(&self) -> u64 {
        self.bus.cartridge().rom_hash()
    }

    /// Returns the current battery-backed SRAM (cartridge RAM) bytes.
    #[inline]
    pub fn sram(&self) -> &[u8] {
        self.bus.sram()
    }

    /// Loads battery-backed SRAM (cartridge RAM) bytes from disk.
    #[inline]
    pub fn load_sram(&mut self, data: &[u8]) {
        self.bus.load_sram(data);
    }

    /// Serializes the full machine state into the `DMGS` binary save-state wire format.
    pub fn save_state(&self) -> Result<Vec<u8>, StateError> {
        let payload = postcard::to_allocvec(&SnapshotRef {
            cpu: &self.cpu,
            bus: &self.bus,
        })
        .map_err(|e| StateError::Codec(e.to_string()))?;

        let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
        out.extend_from_slice(STATE_MAGIC);
        out.extend_from_slice(&STATE_VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // reserved flags
        out.extend_from_slice(&self.bus.cartridge().rom_hash().to_le_bytes());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    /// Validates header + ROM hash and restores full machine state from `bytes`.
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        if bytes.len() < HEADER_LEN {
            return Err(StateError::TruncatedHeader);
        }
        if &bytes[0..4] != STATE_MAGIC {
            return Err(StateError::InvalidMagic);
        }

        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != STATE_VERSION {
            return Err(StateError::UnsupportedVersion(version));
        }

        let found_hash = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let expected_hash = self.bus.cartridge().rom_hash();
        if found_hash != expected_hash {
            return Err(StateError::RomMismatch {
                expected: expected_hash,
                found: found_hash,
            });
        }

        let mut snapshot: SnapshotOwned = postcard::from_bytes(&bytes[HEADER_LEN..])
            .map_err(|e| StateError::Codec(e.to_string()))?;
        snapshot.bus.rebind_rom(self.bus.cartridge());

        self.cpu = snapshot.cpu;
        self.bus = snapshot.bus;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn animated_scroll_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8000];
        // VBlank ISR at 0x0040: increments SCX (0xFF43), SCY (0xFF42), and WRAM counter (0xC000), then RETI
        let vblank_isr = [
            0xF0, 0x43, 0x3C, 0xE0, 0x43, // LDH A,(SCX); INC A; LDH (SCX),A
            0xF0, 0x42, 0x3C, 0xE0, 0x42, // LDH A,(SCY); INC A; LDH (SCY),A
            0x21, 0x00, 0xC0, 0x34, // LD HL,0xC000; INC (HL)
            0xD9, // RETI
        ];
        rom[0x0040..0x0040 + vblank_isr.len()].copy_from_slice(&vblank_isr);

        // Entry at 0x0100: turn off LCD, write striped tile 0 into VRAM 0x8000..0x800F,
        // turn LCD on, enable VBlank IRQ, EI, and HALT loop.
        let main_code = [
            0xAF, 0xE0, 0x40, // XOR A; LDH (LCDC), A
            0x21, 0x00, 0x80, // LD HL, 0x8000
            0x3E, 0xAA, 0x22, // LD A, 0xAA; LD (HL+), A
            0x3E, 0x55, 0x22, // LD A, 0x55; LD (HL+), A
            0x3E, 0x91, 0xE0, 0x40, // LD A, 0x91; LDH (LCDC), A
            0x3E, 0x01, 0xE0, 0xFF, // LD A, 0x01; LDH (IE), A
            0xFB, // EI
            0x76, // HALT
            0x18, 0xFD, // JR -3
        ];
        rom[0x0100..0x0100 + main_code.len()].copy_from_slice(&main_code);
        rom
    }

    #[test]
    fn save_state_at_frame_30_matches_frame_90_bit_for_bit_and_rejects_wrong_rom() {
        let rom = animated_scroll_rom();
        let mut emu = Emulator::from_rom(rom, 48_000).unwrap();
        let mut audio = Vec::new();

        for _ in 0..30 {
            let _ = emu.run_frame(&mut audio);
            audio.clear();
        }
        let saved_30 = emu.save_state().expect("save state at frame 30");
        assert!(
            saved_30.len() < 64 * 1024,
            "save state should exclude ROM and stay compact (~38 KB), got {} B",
            saved_30.len()
        );

        // Advance from frame 30 -> frame 90
        for _ in 0..59 {
            let _ = emu.run_frame(&mut audio);
            audio.clear();
        }
        let frame_90_first: Vec<u32> = emu.run_frame(&mut audio).to_vec();
        let state_90_first = emu.save_state().unwrap();

        // Restore frame 30 and re-run 60 frames -> must match frame 90 framebuffer & state bytes bit-for-bit!
        emu.load_state(&saved_30).expect("load state from frame 30");
        audio.clear();
        for _ in 0..59 {
            let _ = emu.run_frame(&mut audio);
            audio.clear();
        }
        let frame_90_second: Vec<u32> = emu.run_frame(&mut audio).to_vec();
        let state_90_second = emu.save_state().unwrap();

        assert_eq!(frame_90_first, frame_90_second);
        assert_eq!(state_90_first, state_90_second);

        // Verify loading onto a different ROM fails with RomMismatch
        let mut other_rom = animated_scroll_rom();
        other_rom[0x0200] ^= 0xFF;
        let mut other_emu = Emulator::from_rom(other_rom, 48_000).unwrap();
        assert!(matches!(
            other_emu.load_state(&saved_30),
            Err(StateError::RomMismatch { .. })
        ));
    }

    fn run_blargg_rom(path: &std::path::Path, max_frames: u32) -> Result<String, String> {
        let rom_bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let mut emu = Emulator::from_rom(rom_bytes, 48_000).map_err(|e| e.to_string())?;
        let mut audio = Vec::new();
        let mut serial_text = String::new();

        for _ in 0..max_frames {
            let _ = emu.run_frame(&mut audio);
            audio.clear();

            if !emu.bus.serial_output.is_empty() {
                let bytes = std::mem::take(&mut emu.bus.serial_output);
                serial_text.push_str(&String::from_utf8_lossy(&bytes));
                if serial_text.contains("Passed") {
                    return Ok(serial_text);
                }
                if serial_text.contains("Failed") {
                    return Err(format!("serial failure:\n{serial_text}"));
                }
            }

            let sram = emu.bus.cartridge().sram();
            if sram.len() >= 8 && sram[1] == 0xDE && sram[2] == 0xB0 && sram[3] == 0x61 {
                let status = sram[0];
                if status != 0x80 {
                    let nul = sram[4..]
                        .iter()
                        .position(|&b| b == 0)
                        .unwrap_or(sram.len() - 4);
                    let text = String::from_utf8_lossy(&sram[4..4 + nul]).into_owned();
                    if status == 0x00 {
                        return Ok(text);
                    } else {
                        return Err(format!("SRAM status {status:#04X}:\n{text}"));
                    }
                }
            }
        }

        Err(format!(
            "timed out after {max_frames} frames (serial={serial_text:?})"
        ))
    }

    #[test]
    fn blargg_cpu_instrs_all_11_roms() {
        let dir = std::path::Path::new("test-roms/gb-test-roms/cpu_instrs/individual");
        if !dir.exists() {
            return;
        }
        let mut roms: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("gb"))
            .collect();
        roms.sort();
        assert_eq!(roms.len(), 11);

        for rom in roms {
            if let Err(err) = run_blargg_rom(&rom, 2_400) {
                panic!("{} failed: {err}", rom.display());
            }
        }
    }

    #[test]
    fn blargg_instr_timing_and_mem_timing_suites() {
        for rel in [
            "test-roms/gb-test-roms/cpu_instrs/cpu_instrs.gb",
            "test-roms/gb-test-roms/instr_timing/instr_timing.gb",
            "test-roms/gb-test-roms/mem_timing/mem_timing.gb",
            "test-roms/gb-test-roms/mem_timing-2/mem_timing.gb",
        ] {
            let p = std::path::Path::new(rel);
            if p.exists() {
                if let Err(err) = run_blargg_rom(p, 5_000) {
                    panic!("{rel} failed: {err}");
                }
            }
        }
    }

    #[test]
    fn blargg_dmg_sound_register_and_length_tests() {
        for rel in [
            "test-roms/gb-test-roms/dmg_sound/rom_singles/01-registers.gb",
            "test-roms/gb-test-roms/dmg_sound/rom_singles/02-len ctr.gb",
            "test-roms/gb-test-roms/dmg_sound/rom_singles/06-overflow on trigger.gb",
            "test-roms/gb-test-roms/dmg_sound/rom_singles/08-len ctr during power.gb",
            "test-roms/gb-test-roms/dmg_sound/rom_singles/11-regs after power.gb",
        ] {
            let p = std::path::Path::new(rel);
            if p.exists() {
                if let Err(err) = run_blargg_rom(p, 2_400) {
                    panic!("{rel} failed: {err}");
                }
            }
        }
    }
}
