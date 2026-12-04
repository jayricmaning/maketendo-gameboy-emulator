use serde::{Deserialize, Serialize};

/// Physical DMG buttons mapped onto the `FF00` (`P1` / `JOYP`) matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    Right,
    Left,
    Up,
    Down,
    A,
    B,
    Select,
    Start,
}

impl Button {
    #[inline]
    const fn bit(self) -> u8 {
        match self {
            Self::Right => 1 << 0,
            Self::Left => 1 << 1,
            Self::Up => 1 << 2,
            Self::Down => 1 << 3,
            Self::A => 1 << 4,
            Self::B => 1 << 5,
            Self::Select => 1 << 6,
            Self::Start => 1 << 7,
        }
    }
}

/// DMG `FF00` (`P1` / `JOYP`) active-low button matrix.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Joypad {
    /// Bitmask of currently held buttons (`bits 0..3` = D-pad, `bits 4..7` = Action).
    pressed: u8,
    /// Bits `4..5` written to `FF00` (`0` = selected row, `1` = deselected).
    select: u8,
}

impl Default for Joypad {
    fn default() -> Self {
        Self::new()
    }
}

impl Joypad {
    /// Creates a joypad in DMG post-boot state (`FF00 = 0xCF`, no buttons pressed).
    pub fn new() -> Self {
        Self {
            pressed: 0x00,
            select: 0x00,
        }
    }

    /// Updates host button state. Returns `true` if a Joypad IRQ (`high -> low` on `P10..P13`) occurred.
    pub fn set_button(&mut self, button: Button, is_pressed: bool) -> bool {
        let before = self.low_nibble();
        if is_pressed {
            self.pressed |= button.bit();
        } else {
            self.pressed &= !button.bit();
        }
        let after = self.low_nibble();
        // High (1) -> Low (0) transition on any line P10..P13 triggers Joypad IRQ.
        (before & !after) != 0
    }

    /// Reads `FF00` (`bits 6..7` always `1`, `bits 4..5` select lines, `bits 0..3` active-low inputs).
    #[inline]
    pub fn read(&self) -> u8 {
        0xC0 | (self.select & 0x30) | self.low_nibble()
    }

    /// Writes `FF00` row-select lines (`bits 4..5`).
    #[inline]
    pub fn write(&mut self, val: u8) {
        self.select = val & 0x30;
    }

    #[inline]
    fn low_nibble(&self) -> u8 {
        let mut low = 0x0F;
        // Bit 4 == 0 selects D-pad (Right, Left, Up, Down)
        if (self.select & 0x10) == 0 {
            low &= !(self.pressed & 0x0F);
        }
        // Bit 5 == 0 selects Action buttons (A, B, Select, Start)
        if (self.select & 0x20) == 0 {
            low &= !((self.pressed >> 4) & 0x0F);
        }
        low
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p14_and_p15_matrix_isolation_and_irq_edge() {
        let mut joy = Joypad::new();

        // Deselect both rows (bits 4 & 5 = 1) -> low nibble stays 0x0F even if buttons pressed
        joy.write(0x30);
        assert_eq!(joy.read(), 0xFF);
        assert!(!joy.set_button(Button::A, true));
        assert_eq!(joy.read(), 0xFF);

        // Select D-pad row only (bit 4 = 0, bit 5 = 1) -> A (Action) must NOT leak into D-pad!
        joy.write(0x20);
        assert_eq!(joy.read(), 0xEF);

        // Pressing Right while D-pad row is selected drops bit 0 high -> low and triggers IRQ!
        assert!(joy.set_button(Button::Right, true));
        assert_eq!(joy.read(), 0xEE);

        // Holding Right again does NOT re-trigger IRQ; releasing does NOT trigger IRQ
        assert!(!joy.set_button(Button::Right, true));
        assert!(!joy.set_button(Button::Right, false));
        assert_eq!(joy.read(), 0xEF);

        // Select Action row only (bit 4 = 1, bit 5 = 0) -> sees held A on bit 0!
        joy.write(0x10);
        assert_eq!(joy.read(), 0xDE);
    }
}
