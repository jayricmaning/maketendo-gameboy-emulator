use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum ReloadState {
    Idle,
    /// `TIMA` wrapped to `0x00`; counts down 4 T-cycles until `TMA` reload + Timer IRQ.
    Pending(u8),
    /// `TIMA` was reloaded with `TMA` during the just-completed M-cycle (Cycle B).
    Reloaded,
}

/// DMG hardware timer (`FF04` `DIV`, `FF05` `TIMA`, `FF06` `TMA`, `FF07` `TAC`).
///
/// Models the 16-bit internal system counter, falling-edge multiplexer glitches on
/// `DIV`/`TAC` writes, and the 1-M-cycle `TIMA` overflow reload delay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timer {
    sys_counter: u16,
    tima: u8,
    tma: u8,
    tac: u8,
    reload: ReloadState,
}

impl Default for Timer {
    fn default() -> Self {
        Self::new()
    }
}

impl Timer {
    /// Creates a timer initialized to DMG-ABC post-boot state (`DIV = 0xAB`).
    pub fn new() -> Self {
        Self {
            sys_counter: 0xABCC,
            tima: 0x00,
            tma: 0x00,
            tac: 0x00,
            reload: ReloadState::Idle,
        }
    }

    /// Advances the timer by 1 M-cycle (4 T-cycles). Returns `true` if Timer IRQ fired.
    pub fn tick_m(&mut self) -> bool {
        if self.reload == ReloadState::Reloaded {
            self.reload = ReloadState::Idle;
        }

        let mut irq = false;
        for _ in 0..4 {
            match self.reload {
                ReloadState::Pending(1) => {
                    self.tima = self.tma;
                    irq = true;
                    self.reload = ReloadState::Reloaded;
                }
                ReloadState::Pending(n) => {
                    self.reload = ReloadState::Pending(n - 1);
                }
                ReloadState::Idle | ReloadState::Reloaded => {}
            }

            let old_sig = self.mux_signal();
            self.sys_counter = self.sys_counter.wrapping_add(1);
            let new_sig = self.mux_signal();

            if old_sig && !new_sig {
                self.increment_tima();
            }
        }
        irq
    }

    /// Reads timer I/O register in `0xFF04..=0xFF07`.
    pub fn read(&self, addr: u16) -> u8 {
        match addr {
            0xFF04 => (self.sys_counter >> 8) as u8,
            0xFF05 => self.tima,
            0xFF06 => self.tma,
            0xFF07 => 0xF8 | (self.tac & 0x07),
            _ => 0xFF,
        }
    }

    /// Writes timer I/O register in `0xFF04..=0xFF07`.
    pub fn write(&mut self, addr: u16, val: u8) {
        match addr {
            0xFF04 => {
                let old_sig = self.mux_signal();
                self.sys_counter = 0;
                if old_sig && !self.mux_signal() {
                    self.increment_tima();
                }
            }
            0xFF05 => match self.reload {
                ReloadState::Reloaded => {
                    // Writes to TIMA during Cycle B (the reload M-cycle) are ignored.
                }
                ReloadState::Pending(_) => {
                    // Writing TIMA during Cycle A cancels the TMA reload & IRQ.
                    self.tima = val;
                    self.reload = ReloadState::Idle;
                }
                ReloadState::Idle => {
                    self.tima = val;
                }
            },
            0xFF06 => {
                self.tma = val;
                if self.reload == ReloadState::Reloaded {
                    self.tima = val;
                }
            }
            0xFF07 => {
                let old_sig = self.mux_signal();
                self.tac = val & 0x07;
                if old_sig && !self.mux_signal() {
                    self.increment_tima();
                }
            }
            _ => {}
        }
    }

    #[inline]
    fn mux_signal(&self) -> bool {
        if (self.tac & 0x04) == 0 {
            return false;
        }
        let bit = match self.tac & 0x03 {
            0 => 9,
            1 => 3,
            2 => 5,
            _ => 7,
        };
        ((self.sys_counter >> bit) & 1) != 0
    }

    #[inline]
    fn increment_tima(&mut self) {
        let (next, overflow) = self.tima.overflowing_add(1);
        self.tima = next;
        if overflow {
            self.reload = ReloadState::Pending(4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn div_write_falling_edge_increments_tima() {
        let mut timer = Timer::new();
        timer.write(0xFF04, 0); // Reset sys_counter = 0
        timer.write(0xFF07, 0x05); // Enable + 262144 Hz (bit 3, 16 T-cycles)

        // Advance 2 M-cycles (8 T-cycles) -> sys_counter = 8, so bit 3 is 1!
        assert!(!timer.tick_m());
        assert!(!timer.tick_m());
        assert_eq!(timer.read(0xFF05), 0);

        // Writing DIV resets sys_counter to 0 -> bit 3 falls 1 -> 0, incrementing TIMA immediately!
        timer.write(0xFF04, 0);
        assert_eq!(timer.read(0xFF05), 1);
    }

    #[test]
    fn tima_overflow_reload_delay_cycle_b_ignore_and_cycle_a_cancel() {
        let mut timer = Timer::new();
        timer.write(0xFF04, 0);
        timer.write(0xFF06, 0x42); // TMA = 0x42
        timer.write(0xFF05, 0xFF); // TIMA = 0xFF
        timer.write(0xFF07, 0x05); // Enable + bit 3 (overflows at T=16, end of 4th M-cycle)

        for _ in 0..3 {
            assert!(!timer.tick_m());
        }
        // 4th M-cycle (Cycle A) hits T=16 -> TIMA wraps to 0x00, IRQ NOT fired yet!
        assert!(!timer.tick_m());
        assert_eq!(timer.read(0xFF05), 0x00);

        // 5th M-cycle (Cycle B) reloads TMA (0x42) and fires Timer IRQ!
        assert!(timer.tick_m());
        assert_eq!(timer.read(0xFF05), 0x42);

        // On Cycle B, TIMA writes are ignored while TMA writes propagate to TIMA:
        timer.write(0xFF05, 0x11);
        assert_eq!(timer.read(0xFF05), 0x42);
        timer.write(0xFF06, 0x77);
        assert_eq!(timer.read(0xFF05), 0x77);

        // Advance 1 M-cycle past Cycle B so TIMA is writable again, then test Cycle A cancellation:
        assert!(!timer.tick_m());
        timer.write(0xFF04, 0);
        timer.write(0xFF05, 0xFF);
        for _ in 0..4 {
            assert!(!timer.tick_m());
        }
        assert_eq!(timer.read(0xFF05), 0x00); // Cycle A (Pending)
        timer.write(0xFF05, 0x99); // Cancel reload!
        assert!(!timer.tick_m()); // Cycle B does NOT fire IRQ or overwrite 0x99!
        assert_eq!(timer.read(0xFF05), 0x99);
    }
}
