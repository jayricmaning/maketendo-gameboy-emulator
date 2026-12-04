use std::ops::{BitOr, BitOrAssign};

use serde::{Deserialize, Serialize};

/// DMG hardware interrupt request bitflags (`FF0F` / `FFFF` bits 0..=4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Irq(u8);

impl Irq {
    pub const NONE: Self = Self(0);
    pub const VBLANK: Self = Self(1 << 0);
    pub const STAT: Self = Self(1 << 1);
    pub const TIMER: Self = Self(1 << 2);
    pub const SERIAL: Self = Self(1 << 3);
    pub const JOYPAD: Self = Self(1 << 4);
    pub const ALL: Self = Self(0x1F);

    #[inline]
    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl BitOr for Irq {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Irq {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Narrow M-cycle bus interface between the SM83 CPU and external hardware.
///
/// Every bus transaction (`read_m`, `write_m`, `idle_m`) advances the rest of
/// the machine by exactly 1 M-cycle (4 T-cycles).
pub trait Bus {
    /// Reads a byte at `addr` while advancing hardware by 1 M-cycle.
    fn read_m(&mut self, addr: u16) -> u8;

    /// Writes `val` to `addr` while advancing hardware by 1 M-cycle.
    fn write_m(&mut self, addr: u16, val: u8);

    /// Advances hardware by 1 internal/idle M-cycle with no external transfer.
    fn idle_m(&mut self);

    /// Non-destructively returns `IE & IF & 0x1F` (0 M-cycles).
    fn pending_irqs(&self) -> u8;

    /// Clears the serviced interrupt bit(s) in `IF` during interrupt dispatch (0 M-cycles).
    fn ack_irq(&mut self, mask: u8);
}
