use serde::{Deserialize, Serialize};

use crate::apu::Apu;
use crate::bus::{Bus, Irq};
use crate::cartridge::Cartridge;
use crate::joypad::{Button, Joypad};
use crate::ppu::{Ppu, FRAME_PIXELS};
use crate::timer::Timer;

/// DMG system bus routing `0000..=FFFF` across Cartridge, PPU, APU, Timer, Joypad,
/// WRAM, HRAM, Serial, OAM DMA, and `IF`/`IE` while clocking peripherals every M-cycle.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Interconnect {
    cartridge: Cartridge,
    ppu: Ppu,
    apu: Apu,
    timer: Timer,
    joypad: Joypad,

    wram: Vec<u8>,
    hram: Vec<u8>,

    if_reg: u8,
    ie_reg: u8,

    dma_reg: u8,
    dma_pending: Option<u8>,
    dma_active: Option<(u8, u8)>,

    serial_sb: u8,
    serial_sc: u8,
    serial_cycles: u8,
    #[serde(skip)]
    pub(crate) serial_output: Vec<u8>,
}

impl Interconnect {
    /// Constructs a DMG interconnect initialized to post-boot hardware defaults.
    pub fn new(cartridge: Cartridge, audio_sample_rate: u32) -> Self {
        Self {
            cartridge,
            ppu: Ppu::new(),
            apu: Apu::new(audio_sample_rate),
            timer: Timer::new(),
            joypad: Joypad::new(),
            wram: vec![0; 0x2000],
            hram: vec![0; 0x7F],
            if_reg: 0x01, // VBlank flag set after DMG boot ROM
            ie_reg: 0x00,
            dma_reg: 0xFF,
            dma_pending: None,
            dma_active: None,
            serial_sb: 0x00,
            serial_sc: 0x7E,
            serial_cycles: 0,
            serial_output: Vec::new(),
        }
    }

    /// Updates host button state and raises `Irq::JOYPAD` on a high-to-low matrix edge.
    pub fn set_button(&mut self, button: Button, pressed: bool) {
        if self.joypad.set_button(button, pressed) {
            self.if_reg |= Irq::JOYPAD.bits();
        }
    }

    /// Returns the most recently completed 160×144 DMG shade buffer (`0..=3`) once per VBlank.
    #[inline]
    pub fn take_frame(&mut self) -> Option<&[u8; FRAME_PIXELS]> {
        self.ppu.take_frame()
    }

    /// Appends buffered interleaved `[L, R]` audio samples into `out`.
    #[inline]
    pub fn drain_samples(&mut self, out: &mut Vec<f32>) {
        self.apu.drain_samples(out);
    }

    #[inline]
    pub(crate) fn cartridge(&self) -> &Cartridge {
        &self.cartridge
    }

    #[inline]
    pub(crate) fn rebind_rom(&mut self, donor: &Cartridge) {
        self.cartridge.rebind_rom(donor);
    }

    #[inline]
    pub(crate) fn sram(&self) -> &[u8] {
        self.cartridge.sram()
    }

    #[inline]
    pub(crate) fn load_sram(&mut self, data: &[u8]) {
        self.cartridge.load_sram(data);
    }

    fn step_m_cycle(&mut self) {
        self.cartridge.tick_m();

        // Advance active OAM DMA transfer (1 byte per M-cycle for 160 M-cycles)
        if let Some((page, idx)) = self.dma_active {
            let effective_page = if page >= 0xFE { page - 0x20 } else { page };
            let src_addr = ((effective_page as u16) << 8) | (idx as u16);
            let val = self.dma_source_read(src_addr);
            self.ppu.dma_write_oam(idx, val);
            if idx + 1 >= 160 {
                self.dma_active = None;
            } else {
                self.dma_active = Some((page, idx + 1));
            }
        }
        // Promote newly requested DMA after its 1-M-cycle startup delay
        if let Some(new_page) = self.dma_pending.take() {
            self.dma_active = Some((new_page, 0));
        }

        if self.timer.tick_m() {
            self.if_reg |= Irq::TIMER.bits();
        }

        let ppu_irqs = self.ppu.tick_m(1);
        self.if_reg |= ppu_irqs.bits();

        self.apu.tick_m(1);

        if self.serial_cycles > 0 {
            self.serial_cycles -= 1;
            if self.serial_cycles == 0 {
                self.serial_sb = 0xFF;
                self.serial_sc &= !0x80;
                self.if_reg |= Irq::SERIAL.bits();
            }
        }
    }

    fn dma_source_read(&self, addr: u16) -> u8 {
        match addr {
            0x0000..=0x7FFF | 0xA000..=0xBFFF => self.cartridge.read(addr),
            0x8000..=0x9FFF => self.ppu.read(addr),
            0xC000..=0xDFFF => self.wram[(addr - 0xC000) as usize],
            0xE000..=0xFDFF => self.wram[(addr - 0xE000) as usize],
            _ => 0xFF,
        }
    }

    fn cpu_read(&self, addr: u16) -> u8 {
        if self.dma_active.is_some() && addr < 0xFF00 {
            return 0xFF;
        }

        match addr {
            0x0000..=0x7FFF | 0xA000..=0xBFFF => self.cartridge.read(addr),
            0x8000..=0x9FFF | 0xFE00..=0xFE9F => self.ppu.read(addr),
            0xC000..=0xDFFF => self.wram[(addr - 0xC000) as usize],
            0xE000..=0xFDFF => self.wram[(addr - 0xE000) as usize],
            0xFEA0..=0xFEFF => 0xFF,
            0xFF00 => self.joypad.read(),
            0xFF01 => self.serial_sb,
            0xFF02 => 0x7E | (self.serial_sc & 0x81),
            0xFF04..=0xFF07 => self.timer.read(addr),
            0xFF0F => 0xE0 | (self.if_reg & 0x1F),
            0xFF10..=0xFF3F => self.apu.read(addr),
            0xFF40..=0xFF45 | 0xFF47..=0xFF4B => self.ppu.read(addr),
            0xFF46 => self.dma_reg,
            0xFF80..=0xFFFE => self.hram[(addr - 0xFF80) as usize],
            0xFFFF => self.ie_reg,
            _ => 0xFF,
        }
    }

    fn cpu_write(&mut self, addr: u16, val: u8) {
        if self.dma_active.is_some() && addr < 0xFF00 {
            return;
        }

        match addr {
            0x0000..=0x7FFF | 0xA000..=0xBFFF => self.cartridge.write(addr, val),
            0x8000..=0x9FFF | 0xFE00..=0xFE9F => {
                let _ = self.ppu.write(addr, val);
            }
            0xC000..=0xDFFF => self.wram[(addr - 0xC000) as usize] = val,
            0xE000..=0xFDFF => self.wram[(addr - 0xE000) as usize] = val,
            0xFEA0..=0xFEFF => {}
            0xFF00 => {
                let before = self.joypad.read() & 0x0F;
                self.joypad.write(val);
                let after = self.joypad.read() & 0x0F;
                if (before & !after) != 0 {
                    self.if_reg |= Irq::JOYPAD.bits();
                }
            }
            0xFF01 => self.serial_sb = val,
            0xFF02 => {
                self.serial_sc = val & 0x81;
                if (val & 0x81) == 0x81 {
                    self.serial_output.push(self.serial_sb);
                    self.serial_cycles = 128;
                }
            }
            0xFF04..=0xFF07 => self.timer.write(addr, val),
            0xFF0F => self.if_reg = val & 0x1F,
            0xFF10..=0xFF3F => self.apu.write(addr, val),
            0xFF40..=0xFF45 | 0xFF47..=0xFF4B => {
                let irqs = self.ppu.write(addr, val);
                self.if_reg |= irqs.bits();
            }
            0xFF46 => {
                self.dma_reg = val;
                self.dma_pending = Some(val);
            }
            0xFF80..=0xFFFE => self.hram[(addr - 0xFF80) as usize] = val,
            0xFFFF => self.ie_reg = val,
            _ => {}
        }
    }
}

impl Bus for Interconnect {
    #[inline]
    fn read_m(&mut self, addr: u16) -> u8 {
        self.step_m_cycle();
        self.cpu_read(addr)
    }

    #[inline]
    fn write_m(&mut self, addr: u16, val: u8) {
        self.step_m_cycle();
        self.cpu_write(addr, val);
    }

    #[inline]
    fn idle_m(&mut self) {
        self.step_m_cycle();
    }

    #[inline]
    fn pending_irqs(&self) -> u8 {
        self.ie_reg & self.if_reg & 0x1F
    }

    #[inline]
    fn ack_irq(&mut self, mask: u8) {
        self.if_reg &= !mask;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::Cpu;

    fn build_rom_with_code(entry_code: &[u8]) -> Cartridge {
        let mut rom = vec![0u8; 0x8000];
        rom[0x0100..0x0100 + entry_code.len()].copy_from_slice(entry_code);
        Cartridge::from_rom(rom).unwrap()
    }

    #[test]
    fn headless_cpu_timer_interrupt_and_serial_output_integration() {
        // Program at 0x0100:
        //   XOR A          ; A = 0
        //   LDH (0x0F), A  ; clear IF
        //   LD A, 0x04     ; IE = Timer (bit 2)
        //   LDH (0xFF), A
        //   LD A, 0xFE
        //   LDH (0x06), A  ; TMA = 0xFE
        //   LDH (0x05), A  ; TIMA = 0xFE
        //   LD A, 0x05
        //   LDH (0x07), A  ; TAC = enable + 16 T-cycles
        //   EI
        // loop:
        //   HALT
        //   JR loop
        //
        // Timer ISR at 0x0050:
        //   LD A, 'O' (0x4F)
        //   LDH (0x01), A  ; SB = 'O'
        //   LD A, 0x81
        //   LDH (0x02), A  ; SC = start internal serial transfer
        //   LD A, 0x77
        //   LD (0xC000), A ; signal completion in WRAM
        //   RETI
        let mut rom = vec![0u8; 0x8000];
        let isr = [
            0xAF, 0xE0, 0x07, // XOR A; LDH (TAC), A -> stop timer after first IRQ
            0x3E, b'O', 0xE0, 0x01, // LD A, 'O'; LDH (SB), A
            0x3E, 0x81, 0xE0, 0x02, // LD A, 0x81; LDH (SC), A
            0x3E, 0x77, 0xEA, 0x00, 0xC0, // LD A, 0x77; LD (0xC000), A
            0xD9, // RETI
        ];
        rom[0x0050..0x0050 + isr.len()].copy_from_slice(&isr);

        let main_prog = [
            0xAF, // XOR A
            0xE0, 0x0F, // LDH (IF), A
            0x3E, 0x04, 0xE0, 0xFF, // LD A, 0x04; LDH (IE), A
            0xAF, 0xE0, 0x06, // TMA = 0x00 (avoid immediate re-overflow inside ISR)
            0x3E, 0xFE, 0xE0, 0x05, // TIMA = 0xFE
            0x3E, 0x05, 0xE0, 0x07, // TAC = 0x05
            0xFB, // EI
            0x76, // HALT
            0x18, 0xFD, // JR -3 (back to HALT)
        ];
        rom[0x0100..0x0100 + main_prog.len()].copy_from_slice(&main_prog);

        let cart = Cartridge::from_rom(rom).unwrap();
        let mut bus = Interconnect::new(cart, 48_000);
        let mut cpu = Cpu::new_dmg();

        for _ in 0..300 {
            cpu.step(&mut bus);
        }

        assert_eq!(bus.wram[0], 0x77);
        assert_eq!(bus.serial_output, vec![b'O']);
        // After >128 M-cycles, serial transfer finished and raised SERIAL bit in IF
        assert_ne!(bus.if_reg & Irq::SERIAL.bits(), 0);
    }

    #[test]
    fn oam_dma_copies_160_bytes_while_cpu_executes_from_hram() {
        // Program copies a 5-byte DMA wait routine into HRAM (0xFF80), populates WRAM 0xC100..0xC19F,
        // disables LCD so OAM is readable after DMA, and jumps to 0xFF80 to run OAM DMA!
        let cart = build_rom_with_code(&[
            0xAF, 0xE0, 0x40, // XOR A; LDH (LCDC), A -> turn LCD off
            // Copy HRAM routine: LDH (0x46), A; LD B, 40; .loop: DEC B; JR NZ, .loop; RET
            0x3E, 0xC1, // A = source page 0xC1
            0xE0, 0x46, // Trigger OAM DMA from 0xC100!
            0x06, 0x28, // LD B, 40 (40 * 4 = 160+ M-cycles)
            0x05, // DEC B
            0x20, 0xFD, // JR NZ, -3
            0x76, // HALT
        ]);
        let mut bus = Interconnect::new(cart, 48_000);
        // Move program to HRAM at 0xFF80 and jump PC there via a small bootstrap at 0x0100
        for i in 0..160usize {
            bus.wram[0x0100 + i] = (i as u8) ^ 0x5A;
        }
        let hram_routine = [
            0x3E, 0xC1, // LD A, 0xC1
            0xE0, 0x46, // LDH (DMA), A
            0x06, 0x2A, // LD B, 42
            0x05, // DEC B
            0x20, 0xFD, // JR NZ, -3
            0xC9, // RET
        ];
        bus.hram[..hram_routine.len()].copy_from_slice(&hram_routine);

        let boot_cart = build_rom_with_code(&[
            0xAF, 0xE0, 0x40, // Turn LCD off
            0xCD, 0x80, 0xFF, // CALL 0xFF80
            0x76, // HALT
        ]);
        bus.cartridge = boot_cart;

        let mut cpu = Cpu::new_dmg();
        for _ in 0..250 {
            cpu.step(&mut bus);
        }

        assert!(bus.dma_active.is_none());
        for i in 0..160u16 {
            assert_eq!(bus.cpu_read(0xFE00 + i), (i as u8) ^ 0x5A);
        }
    }
}
