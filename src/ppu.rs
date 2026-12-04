use serde::{Deserialize, Serialize};

use crate::bus::Irq;

pub const SCREEN_WIDTH: usize = 160;
pub const SCREEN_HEIGHT: usize = 144;
pub const FRAME_PIXELS: usize = SCREEN_WIDTH * SCREEN_HEIGHT;

const DOTS_PER_LINE: u16 = 456;
const TOTAL_LINES: u8 = 154;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
enum Mode {
    HBlank = 0,
    VBlank = 1,
    OamScan = 2,
    Drawing = 3,
}

/// DMG Picture Processing Unit (`8000..=9FFF` VRAM, `FE00..=FE9F` OAM, `FF40..=FF4B` LCD I/O).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ppu {
    vram: Vec<u8>,
    oam: Vec<u8>,
    front_fb: Vec<u8>,
    back_fb: Vec<u8>,
    frame_ready: bool,

    lcdc: u8,
    stat: u8,
    scy: u8,
    scx: u8,
    ly: u8,
    lyc: u8,
    bgp: u8,
    obp0: u8,
    obp1: u8,
    wy: u8,
    wx: u8,

    dot: u16,
    mode: Mode,
    window_line: u8,
    wy_triggered: bool,
    stat_irq_line: bool,
}

impl Default for Ppu {
    fn default() -> Self {
        Self::new()
    }
}

impl Ppu {
    /// Creates a PPU initialized to DMG-ABC post-boot state (`LCDC = 0x91`, `BGP = 0xFC`).
    pub fn new() -> Self {
        let mut ppu = Self {
            vram: vec![0; 0x2000],
            oam: vec![0; 0xA0],
            front_fb: vec![0; FRAME_PIXELS],
            back_fb: vec![0; FRAME_PIXELS],
            frame_ready: false,
            lcdc: 0x91,
            stat: 0x80,
            scy: 0x00,
            scx: 0x00,
            ly: 0x00,
            lyc: 0x00,
            bgp: 0xFC,
            obp0: 0xFF,
            obp1: 0xFF,
            wy: 0x00,
            wx: 0x00,
            dot: 0,
            mode: Mode::OamScan,
            window_line: 0,
            wy_triggered: true, // LY=0 == WY=0 at start of line 0
            stat_irq_line: false,
        };
        let _ = ppu.refresh_stat_irq();
        ppu
    }

    /// Advances the PPU by 1 M-cycle (4 T-cycles / dots), returning any newly raised `VBLANK`/`STAT` IRQs.
    pub fn tick_m(&mut self, m_cycles: u8) -> Irq {
        let mut irqs = Irq::NONE;
        if !self.lcd_enabled() {
            return irqs;
        }

        let dots = (m_cycles as u16) * 4;
        for _ in 0..dots {
            self.dot += 1;

            if self.ly < 144 {
                if self.dot == 80 && self.mode != Mode::Drawing {
                    self.mode = Mode::Drawing;
                    irqs |= self.refresh_stat_irq();
                } else if self.dot == 252 && self.mode != Mode::HBlank {
                    self.render_scanline();
                    self.mode = Mode::HBlank;
                    irqs |= self.refresh_stat_irq();
                }
            }

            if self.dot >= DOTS_PER_LINE {
                self.dot = 0;
                self.ly = (self.ly + 1) % TOTAL_LINES;

                if self.ly < 144 {
                    self.mode = Mode::OamScan;
                    if self.ly == self.wy {
                        self.wy_triggered = true;
                    }
                    irqs |= self.refresh_stat_irq();
                } else if self.ly == 144 {
                    self.mode = Mode::VBlank;
                    std::mem::swap(&mut self.front_fb, &mut self.back_fb);
                    self.frame_ready = true;
                    self.window_line = 0;
                    self.wy_triggered = false;
                    irqs |= Irq::VBLANK;
                    irqs |= self.refresh_stat_irq();
                } else {
                    irqs |= self.refresh_stat_irq();
                }
            }
        }

        irqs
    }

    /// Returns the most recently completed 160×144 DMG shade buffer (`0..=3`) once per VBlank.
    pub fn take_frame(&mut self) -> Option<&[u8; FRAME_PIXELS]> {
        if !self.frame_ready {
            return None;
        }
        self.frame_ready = false;
        self.front_fb.as_slice().try_into().ok()
    }

    /// Reads VRAM (`8000..=9FFF`), OAM (`FE00..=FE9F`), or LCD I/O (`FF40..=FF4B`).
    pub fn read(&self, addr: u16) -> u8 {
        match addr {
            0x8000..=0x9FFF => {
                if self.lcd_enabled() && self.mode == Mode::Drawing {
                    0xFF
                } else {
                    self.vram[(addr - 0x8000) as usize]
                }
            }
            0xFE00..=0xFE9F => {
                if self.lcd_enabled() && matches!(self.mode, Mode::OamScan | Mode::Drawing) {
                    0xFF
                } else {
                    self.oam[(addr - 0xFE00) as usize]
                }
            }
            0xFF40 => self.lcdc,
            0xFF41 => {
                let coincidence = if self.ly == self.lyc { 0x04 } else { 0x00 };
                let mode_bits = if self.lcd_enabled() {
                    self.mode as u8
                } else {
                    0x00
                };
                0x80 | (self.stat & 0x78) | coincidence | mode_bits
            }
            0xFF42 => self.scy,
            0xFF43 => self.scx,
            0xFF44 => self.ly,
            0xFF45 => self.lyc,
            0xFF47 => self.bgp,
            0xFF48 => self.obp0,
            0xFF49 => self.obp1,
            0xFF4A => self.wy,
            0xFF4B => self.wx,
            _ => 0xFF,
        }
    }

    /// Writes VRAM (`8000..=9FFF`), OAM (`FE00..=FE9F`), or LCD I/O (`FF40..=FF4B`).
    /// Returns `Irq::STAT` if the register write caused a rising edge on the STAT interrupt line.
    pub fn write(&mut self, addr: u16, val: u8) -> Irq {
        match addr {
            0x8000..=0x9FFF => {
                if !(self.lcd_enabled() && self.mode == Mode::Drawing) {
                    self.vram[(addr - 0x8000) as usize] = val;
                }
                Irq::NONE
            }
            0xFE00..=0xFE9F => {
                if !(self.lcd_enabled() && matches!(self.mode, Mode::OamScan | Mode::Drawing)) {
                    self.oam[(addr - 0xFE00) as usize] = val;
                }
                Irq::NONE
            }
            0xFF40 => {
                let was_on = self.lcd_enabled();
                self.lcdc = val;
                let is_on = self.lcd_enabled();
                if was_on && !is_on {
                    self.dot = 0;
                    self.ly = 0;
                    self.mode = Mode::HBlank;
                    self.window_line = 0;
                    self.wy_triggered = false;
                    self.stat_irq_line = false;
                    self.back_fb.fill(0);
                    self.front_fb.fill(0);
                    self.frame_ready = true;
                    Irq::NONE
                } else if !was_on && is_on {
                    self.dot = 0;
                    self.ly = 0;
                    self.mode = Mode::OamScan;
                    self.window_line = 0;
                    self.wy_triggered = self.ly == self.wy;
                    self.refresh_stat_irq()
                } else {
                    Irq::NONE
                }
            }
            0xFF41 => {
                self.stat = 0x80 | (val & 0x78);
                self.refresh_stat_irq()
            }
            0xFF42 => {
                self.scy = val;
                Irq::NONE
            }
            0xFF43 => {
                self.scx = val;
                Irq::NONE
            }
            0xFF44 => Irq::NONE, // LY is read-only
            0xFF45 => {
                self.lyc = val;
                self.refresh_stat_irq()
            }
            0xFF47 => {
                self.bgp = val;
                Irq::NONE
            }
            0xFF48 => {
                self.obp0 = val;
                Irq::NONE
            }
            0xFF49 => {
                self.obp1 = val;
                Irq::NONE
            }
            0xFF4A => {
                self.wy = val;
                if self.lcd_enabled() && self.ly < 144 && self.ly == self.wy {
                    self.wy_triggered = true;
                }
                Irq::NONE
            }
            0xFF4B => {
                self.wx = val;
                Irq::NONE
            }
            _ => Irq::NONE,
        }
    }

    /// Direct OAM write path used by OAM DMA (`FF46`), bypassing CPU Mode 2/3 lock.
    pub(crate) fn dma_write_oam(&mut self, offset: u8, val: u8) {
        if (offset as usize) < self.oam.len() {
            self.oam[offset as usize] = val;
        }
    }

    #[inline]
    fn lcd_enabled(&self) -> bool {
        (self.lcdc & 0x80) != 0
    }

    fn refresh_stat_irq(&mut self) -> Irq {
        if !self.lcd_enabled() {
            self.stat_irq_line = false;
            return Irq::NONE;
        }

        let lyc_hit = (self.ly == self.lyc) && ((self.stat & 0x40) != 0);
        let mode_hit = match self.mode {
            Mode::HBlank => (self.stat & 0x08) != 0,
            Mode::VBlank => (self.stat & 0x10) != 0,
            Mode::OamScan => (self.stat & 0x20) != 0,
            Mode::Drawing => false,
        };

        let new_line = lyc_hit || mode_hit;
        let rising = !self.stat_irq_line && new_line;
        self.stat_irq_line = new_line;
        if rising {
            Irq::STAT
        } else {
            Irq::NONE
        }
    }

    fn render_scanline(&mut self) {
        let ly = self.ly;
        let row_offset = (ly as usize) * SCREEN_WIDTH;

        let bg_win_enabled = (self.lcdc & 0x01) != 0;
        let obj_enabled = (self.lcdc & 0x02) != 0;
        let win_enabled =
            bg_win_enabled && (self.lcdc & 0x20) != 0 && self.wy_triggered && self.wx <= 166;
        let unsigned_tiles = (self.lcdc & 0x10) != 0;
        let bg_map_base: usize = if (self.lcdc & 0x08) != 0 {
            0x1C00
        } else {
            0x1800
        };
        let win_map_base: usize = if (self.lcdc & 0x40) != 0 {
            0x1C00
        } else {
            0x1800
        };

        let mut bg_color_ids = [0u8; SCREEN_WIDTH];
        let mut rendered_window = false;

        if bg_win_enabled {
            for (x, bg_cid) in bg_color_ids.iter_mut().enumerate() {
                let use_win = win_enabled && (x as u16 + 7) >= (self.wx as u16);
                let (map_base, map_x, map_y) = if use_win {
                    rendered_window = true;
                    let wx_adj = (x as i16 - (self.wx as i16 - 7)) as u8;
                    (win_map_base, wx_adj, self.window_line)
                } else {
                    (
                        bg_map_base,
                        self.scx.wrapping_add(x as u8),
                        self.scy.wrapping_add(ly),
                    )
                };

                let tile_col = (map_x / 8) as usize;
                let tile_row = (map_y / 8) as usize;
                let tile_id = self.vram[map_base + tile_row * 32 + tile_col];

                let tile_addr = if unsigned_tiles {
                    (tile_id as usize) * 16
                } else {
                    (0x1000isize + ((tile_id as i8 as isize) * 16)) as usize
                };

                let line_in_tile = ((map_y % 8) as usize) * 2;
                let lo = self.vram[tile_addr + line_in_tile];
                let hi = self.vram[tile_addr + line_in_tile + 1];
                let bit = 7 - (map_x % 8);
                let color_id = (((hi >> bit) & 1) << 1) | ((lo >> bit) & 1);

                *bg_cid = color_id;
                self.back_fb[row_offset + x] = map_palette(self.bgp, color_id);
            }
        } else {
            let shade0 = map_palette(self.bgp, 0);
            self.back_fb[row_offset..row_offset + SCREEN_WIDTH].fill(shade0);
        }

        if rendered_window {
            self.window_line = self.window_line.wrapping_add(1);
        }

        if !obj_enabled {
            return;
        }

        // Collect up to 10 sprites on this scanline in OAM index order, then sort by
        // DMG priority: smaller X wins; ties broken by smaller OAM index.
        let obj_height: i16 = if (self.lcdc & 0x04) != 0 { 16 } else { 8 };
        let ly_plus_16 = (ly as i16) + 16;
        let mut line_sprites: [(u8, u8, u8, u8, u8); 10] = [(0, 0, 0, 0, 0); 10]; // (x, y, tile, attr, oam_idx)
        let mut count = 0usize;

        for idx in 0..40usize {
            let base = idx * 4;
            let sy = self.oam[base] as i16;
            if ly_plus_16 >= sy && ly_plus_16 < sy + obj_height {
                line_sprites[count] = (
                    self.oam[base + 1],
                    self.oam[base],
                    self.oam[base + 2],
                    self.oam[base + 3],
                    idx as u8,
                );
                count += 1;
                if count == 10 {
                    break;
                }
            }
        }

        let sprites = &mut line_sprites[..count];
        sprites.sort_by_key(|&(sx, _, _, _, oam_idx)| (sx, oam_idx));

        for (x, &bg_cid) in bg_color_ids.iter().enumerate() {
            for &(sx, sy, raw_tile, attr, _) in sprites.iter() {
                let rel_x = (x as i16) - (sx as i16 - 8);
                if !(0..8).contains(&rel_x) {
                    continue;
                }

                let mut row = ly_plus_16 - (sy as i16);
                if (attr & 0x40) != 0 {
                    row = (obj_height - 1) - row;
                }

                let tile_id = if obj_height == 16 {
                    if row < 8 {
                        raw_tile & 0xFE
                    } else {
                        row -= 8;
                        raw_tile | 0x01
                    }
                } else {
                    raw_tile
                };

                let tile_addr = (tile_id as usize) * 16 + (row as usize) * 2;
                let lo = self.vram[tile_addr];
                let hi = self.vram[tile_addr + 1];
                let bit = if (attr & 0x20) != 0 {
                    rel_x as u8
                } else {
                    7 - (rel_x as u8)
                };
                let color_id = (((hi >> bit) & 1) << 1) | ((lo >> bit) & 1);

                // Transparent sprite pixel does not win priority; check remaining sprites.
                if color_id == 0 {
                    continue;
                }

                let bg_over_obj = (attr & 0x80) != 0;
                if !(bg_over_obj && bg_cid != 0) {
                    let pal = if (attr & 0x10) != 0 {
                        self.obp1
                    } else {
                        self.obp0
                    };
                    self.back_fb[row_offset + x] = map_palette(pal, color_id);
                }
                // First opaque sprite determines the OBJ layer at this X coordinate.
                break;
            }
        }
    }
}

#[inline]
fn map_palette(palette: u8, color_id: u8) -> u8 {
    (palette >> ((color_id & 0x03) * 2)) & 0x03
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vram_and_oam_locking_follows_ppu_modes() {
        let mut ppu = Ppu::new();
        // Starts at LY=0, dot=0 -> Mode 2 (OamScan): OAM locked, VRAM accessible
        ppu.write(0x8000, 0xAB);
        assert_eq!(ppu.read(0x8000), 0xAB);
        ppu.write(0xFE00, 0x55);
        assert_eq!(ppu.read(0xFE00), 0xFF); // locked in Mode 2

        // Advance 20 M-cycles (80 dots) -> Mode 3 (Drawing): both VRAM and OAM locked
        ppu.tick_m(20);
        assert_eq!(ppu.read(0x8000), 0xFF);
        ppu.write(0x8000, 0x11); // ignored in Mode 3
        assert_eq!(ppu.read(0xFE00), 0xFF);

        // Advance 43 M-cycles (172 dots, total 252) -> Mode 0 (HBlank): both unlocked!
        ppu.tick_m(43);
        assert_eq!(ppu.read(0x8000), 0xAB); // Mode 3 write was ignored
        ppu.write(0xFE00, 0x77);
        assert_eq!(ppu.read(0xFE00), 0x77);
    }

    #[test]
    fn renders_known_bg_window_gap_and_ten_sprite_priority_scene() {
        let mut ppu = Ppu::new();
        // Turn off LCD to populate VRAM & OAM freely
        ppu.write(0xFF40, 0x00);

        // Identity palette: color_id 0->0, 1->1, 2->2, 3->3 (0b11_10_01_00 = 0xE4)
        ppu.write(0xFF47, 0xE4); // BGP
        ppu.write(0xFF48, 0xE4); // OBP0
        ppu.write(0xFF49, 0x1B); // OBP1 (inverted: 3->0, 2->1, 1->2, 0->3)

        // Tile 0 (BG default): solid color 1 (lo = 0xFF, hi = 0x00)
        for row in 0..8 {
            ppu.write(0x8000 + row * 2, 0xFF);
            ppu.write(0x8000 + row * 2 + 1, 0x00);
        }
        // Tile 1 (Window tile, map 0x9C00): row 0 = color 2, row 1 = color 3
        ppu.write(0x8010, 0x00);
        ppu.write(0x8011, 0xFF); // row 0 -> color 2
        ppu.write(0x8012, 0xFF);
        ppu.write(0x8013, 0xFF); // row 1 -> color 3
        ppu.write(0x9C00, 0x01); // Window top-left tile = Tile 1

        // Tile 2 (Sprite solid color 3: lo = 0xFF, hi = 0xFF)
        for row in 0..8 {
            ppu.write(0x8020 + row * 2, 0xFF);
            ppu.write(0x8020 + row * 2 + 1, 0xFF);
        }

        // Place 11 sprites on LY=0:
        // Sprites 0..9: Sprite 0 at X=16 (screen x=8..16, OBP0 -> shade 3),
        // Sprite 1 also at X=16 (OBP1 -> shade 0, loses tie-breaker to OAM index 0!),
        // Sprites 2..9 offscreen at X=200 (consume remaining 8 of the 10-sprite quota!),
        // Sprite 10 at X=24 (screen x=16..24) -> MUST BE DROPPED by 10-sprite limit!
        ppu.write(0xFE00, 16); // Sprite 0 Y=16 (LY 0..8)
        ppu.write(0xFE01, 16); // X=16 -> screen x 8..15
        ppu.write(0xFE02, 2); // Tile 2
        ppu.write(0xFE03, 0x00); // OBP0 -> shade 3

        ppu.write(0xFE04, 16); // Sprite 1 Y=16
        ppu.write(0xFE05, 16); // Same X=16 -> loses to Sprite 0!
        ppu.write(0xFE06, 2);
        ppu.write(0xFE07, 0x10); // OBP1

        for i in 2..10u16 {
            ppu.write(0xFE00 + i * 4, 16);
            ppu.write(0xFE00 + i * 4 + 1, 200);
            ppu.write(0xFE00 + i * 4 + 2, 2);
            ppu.write(0xFE00 + i * 4 + 3, 0);
        }

        // 11th sprite on LY=0 at screen x=16..23 -> dropped!
        ppu.write(0xFE00 + 10 * 4, 16);
        ppu.write(0xFE00 + 10 * 4 + 1, 24);
        ppu.write(0xFE00 + 10 * 4 + 2, 2);
        ppu.write(0xFE00 + 10 * 4 + 3, 0);

        // Configure Window at WY=0, WX=7 (starts at x=0) using 0x9C00 map
        ppu.write(0xFF4A, 0);
        ppu.write(0xFF4B, 7);
        // Enable LCD + BG + OBJ + unsigned tiles + Window + 0x9C00 win map = 0xF3
        ppu.write(0xFF40, 0xF3);

        // Line 0 (114 M-cycles = 456 dots): Window renders row 0 (color 2) at x=0..7
        ppu.tick_m(114);
        // Disable Window on Line 1 (`0xD3`) so internal window_line does NOT increment!
        ppu.write(0xFF40, 0xD3);
        ppu.tick_m(114);
        // Re-enable Window on Line 2 (`0xF3`) -> should render Window row 1 (color 3) on Line 2!
        ppu.write(0xFF40, 0xF3);

        // Run remaining 152 lines of frame (`152 * 114 = 17,328` M-cycles)
        let mut saw_vblank = false;
        for _ in 0..152 {
            let irqs = ppu.tick_m(114);
            if irqs.contains(Irq::VBLANK) {
                saw_vblank = true;
            }
        }
        assert!(saw_vblank);

        let fb = ppu.take_frame().expect("frame ready after VBlank");
        // Line 0, x=0..8: Window Tile 1 row 0 = shade 2
        assert_eq!(&fb[0..8], &[2; 8]);
        // Line 0, x=8..16: Sprite 0 wins tie over Sprite 1 = shade 3
        assert_eq!(&fb[8..16], &[3; 8]);
        // Line 0, x=16..24: 11th sprite was dropped -> BG Tile 0 = shade 1
        assert_eq!(&fb[16..24], &[1; 8]);
        // Line 1, x=0..8: Window was disabled -> BG Tile 0 = shade 1
        assert_eq!(&fb[SCREEN_WIDTH..SCREEN_WIDTH + 8], &[1; 8]);
        // Line 2, x=0..8: Window resumed with internal window_line == 1 -> Tile 1 row 1 = shade 3!
        assert_eq!(&fb[2 * SCREEN_WIDTH..2 * SCREEN_WIDTH + 8], &[3; 8]);
    }
}
