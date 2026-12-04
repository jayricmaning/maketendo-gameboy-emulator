use serde::{Deserialize, Serialize};

const CPU_CLOCK_HZ: u64 = 4_194_304;
const FRAME_SEQ_PERIOD_T: u16 = 8192;

const DUTY_TABLE: [[u8; 8]; 4] = [
    [0, 0, 0, 0, 0, 0, 0, 1], // 12.5%
    [1, 0, 0, 0, 0, 0, 0, 1], // 25%
    [1, 0, 0, 0, 0, 1, 1, 1], // 50%
    [0, 1, 1, 1, 1, 1, 1, 0], // 75%
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct PulseChannel {
    has_sweep: bool,
    enabled: bool,
    nr0: u8, // NR10 (sweep, CH1 only)
    nr1: u8, // Duty & length load
    nr2: u8, // Volume envelope
    nr3: u8, // Period low
    nr4: u8, // Trigger, length enable, period high

    timer: u16,
    duty_step: u8,
    length_counter: u8,

    volume: u8,
    env_timer: u8,

    sweep_enabled: bool,
    sweep_shadow: u16,
    sweep_timer: u8,
}

impl PulseChannel {
    fn new(has_sweep: bool) -> Self {
        Self {
            has_sweep,
            ..Self::default()
        }
    }

    #[inline]
    fn dac_enabled(&self) -> bool {
        (self.nr2 & 0xF8) != 0
    }

    #[inline]
    fn period(&self) -> u16 {
        (((self.nr4 as u16) & 0x07) << 8) | (self.nr3 as u16)
    }

    fn set_period(&mut self, p: u16) {
        self.nr3 = p as u8;
        self.nr4 = (self.nr4 & 0xF8) | (((p >> 8) as u8) & 0x07);
    }

    fn tick_t(&mut self) {
        if self.timer > 0 {
            self.timer -= 1;
        }
        if self.timer == 0 {
            self.timer = (2048 - self.period()) * 4;
            self.duty_step = (self.duty_step + 1) & 7;
        }
    }

    fn clock_length(&mut self) {
        if (self.nr4 & 0x40) != 0 && self.length_counter > 0 {
            self.length_counter -= 1;
            if self.length_counter == 0 {
                self.enabled = false;
            }
        }
    }

    fn clock_envelope(&mut self) {
        let period = self.nr2 & 0x07;
        if period == 0 {
            return;
        }
        if self.env_timer > 0 {
            self.env_timer -= 1;
        }
        if self.env_timer == 0 {
            self.env_timer = period;
            if (self.nr2 & 0x08) != 0 {
                if self.volume < 15 {
                    self.volume += 1;
                }
            } else if self.volume > 0 {
                self.volume -= 1;
            }
        }
    }

    fn clock_sweep(&mut self) {
        if !self.has_sweep {
            return;
        }
        if self.sweep_timer > 0 {
            self.sweep_timer -= 1;
        }
        if self.sweep_timer == 0 {
            let sweep_period = (self.nr0 >> 4) & 0x07;
            self.sweep_timer = if sweep_period == 0 { 8 } else { sweep_period };
            if self.sweep_enabled && sweep_period > 0 {
                if let Some(new_freq) = self.calc_sweep_freq() {
                    if (self.nr0 & 0x07) != 0 {
                        self.sweep_shadow = new_freq;
                        self.set_period(new_freq);
                        let _ = self.calc_sweep_freq();
                    }
                }
            }
        }
    }

    fn calc_sweep_freq(&mut self) -> Option<u16> {
        let shift = self.nr0 & 0x07;
        let delta = self.sweep_shadow >> shift;
        let next = if (self.nr0 & 0x08) != 0 {
            self.sweep_shadow.wrapping_sub(delta)
        } else {
            self.sweep_shadow + delta
        };
        if next > 2047 {
            self.enabled = false;
            None
        } else {
            Some(next)
        }
    }

    fn trigger(&mut self) {
        self.enabled = self.dac_enabled();
        if self.length_counter == 0 {
            self.length_counter = 64;
        }
        self.timer = (2048 - self.period()) * 4;
        self.volume = self.nr2 >> 4;
        let env_p = self.nr2 & 0x07;
        self.env_timer = if env_p == 0 { 8 } else { env_p };

        if self.has_sweep {
            self.sweep_shadow = self.period();
            let sweep_p = (self.nr0 >> 4) & 0x07;
            let shift = self.nr0 & 0x07;
            self.sweep_timer = if sweep_p == 0 { 8 } else { sweep_p };
            self.sweep_enabled = sweep_p != 0 || shift != 0;
            if shift != 0 {
                let _ = self.calc_sweep_freq();
            }
        }
    }

    fn sample_analog(&self) -> f32 {
        if !self.dac_enabled() {
            return 0.0;
        }
        let digital = if self.enabled {
            let duty = (self.nr1 >> 6) as usize;
            if DUTY_TABLE[duty][self.duty_step as usize] != 0 {
                self.volume
            } else {
                0
            }
        } else {
            0
        };
        dac_to_analog(digital)
    }

    fn reset_registers(&mut self) {
        self.enabled = false;
        self.nr0 = 0;
        self.nr1 = 0;
        self.nr2 = 0;
        self.nr3 = 0;
        self.nr4 = 0;
        self.volume = 0;
        self.env_timer = 0;
        self.sweep_enabled = false;
        self.sweep_shadow = 0;
        self.sweep_timer = 0;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct WaveChannel {
    enabled: bool,
    nr0: u8, // DAC power (bit 7)
    nr1: u8, // Length load
    nr2: u8, // Output level (bits 5..6)
    nr3: u8, // Period low
    nr4: u8, // Trigger, length enable, period high

    wave_ram: [u8; 16],
    timer: u16,
    pos: u8,
    length_counter: u16,
}

impl WaveChannel {
    #[inline]
    fn dac_enabled(&self) -> bool {
        (self.nr0 & 0x80) != 0
    }

    #[inline]
    fn period(&self) -> u16 {
        (((self.nr4 as u16) & 0x07) << 8) | (self.nr3 as u16)
    }

    fn tick_t(&mut self) {
        if self.timer > 0 {
            self.timer -= 1;
        }
        if self.timer == 0 {
            self.timer = (2048 - self.period()) * 2;
            self.pos = (self.pos + 1) & 31;
        }
    }

    fn clock_length(&mut self) {
        if (self.nr4 & 0x40) != 0 && self.length_counter > 0 {
            self.length_counter -= 1;
            if self.length_counter == 0 {
                self.enabled = false;
            }
        }
    }

    fn trigger(&mut self) {
        self.enabled = self.dac_enabled();
        if self.length_counter == 0 {
            self.length_counter = 256;
        }
        self.timer = (2048 - self.period()) * 2;
        self.pos = 0;
    }

    fn sample_analog(&self) -> f32 {
        if !self.dac_enabled() {
            return 0.0;
        }
        let digital = if self.enabled {
            let byte = self.wave_ram[(self.pos / 2) as usize];
            let nibble = if (self.pos & 1) == 0 {
                byte >> 4
            } else {
                byte & 0x0F
            };
            match (self.nr2 >> 5) & 0x03 {
                0 => 0,
                1 => nibble,
                2 => nibble >> 1,
                _ => nibble >> 2,
            }
        } else {
            0
        };
        dac_to_analog(digital)
    }

    fn reset_registers(&mut self) {
        self.enabled = false;
        self.nr0 = 0;
        self.nr1 = 0;
        self.nr2 = 0;
        self.nr3 = 0;
        self.nr4 = 0;
        self.pos = 0;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct NoiseChannel {
    enabled: bool,
    nr1: u8, // Length load
    nr2: u8, // Volume envelope
    nr3: u8, // Clock shift, width, divisor
    nr4: u8, // Trigger, length enable

    timer: u32,
    lfsr: u16,
    length_counter: u8,
    volume: u8,
    env_timer: u8,
}

impl NoiseChannel {
    #[inline]
    fn dac_enabled(&self) -> bool {
        (self.nr2 & 0xF8) != 0
    }

    #[inline]
    fn period_t(&self) -> u32 {
        let divisor: u32 = match self.nr3 & 0x07 {
            0 => 8,
            n => (n as u32) * 16,
        };
        divisor << (self.nr3 >> 4)
    }

    fn tick_t(&mut self) {
        if self.timer > 0 {
            self.timer -= 1;
        }
        if self.timer == 0 {
            self.timer = self.period_t();
            let xor = (self.lfsr & 1) ^ ((self.lfsr >> 1) & 1);
            self.lfsr = (self.lfsr >> 1) | (xor << 14);
            if (self.nr3 & 0x08) != 0 {
                self.lfsr = (self.lfsr & !(1 << 6)) | (xor << 6);
            }
        }
    }

    fn clock_length(&mut self) {
        if (self.nr4 & 0x40) != 0 && self.length_counter > 0 {
            self.length_counter -= 1;
            if self.length_counter == 0 {
                self.enabled = false;
            }
        }
    }

    fn clock_envelope(&mut self) {
        let period = self.nr2 & 0x07;
        if period == 0 {
            return;
        }
        if self.env_timer > 0 {
            self.env_timer -= 1;
        }
        if self.env_timer == 0 {
            self.env_timer = period;
            if (self.nr2 & 0x08) != 0 {
                if self.volume < 15 {
                    self.volume += 1;
                }
            } else if self.volume > 0 {
                self.volume -= 1;
            }
        }
    }

    fn trigger(&mut self) {
        self.enabled = self.dac_enabled();
        if self.length_counter == 0 {
            self.length_counter = 64;
        }
        self.timer = self.period_t();
        self.lfsr = 0x7FFF;
        self.volume = self.nr2 >> 4;
        let env_p = self.nr2 & 0x07;
        self.env_timer = if env_p == 0 { 8 } else { env_p };
    }

    fn sample_analog(&self) -> f32 {
        if !self.dac_enabled() {
            return 0.0;
        }
        let digital = if self.enabled && (self.lfsr & 1) == 0 {
            self.volume
        } else {
            0
        };
        dac_to_analog(digital)
    }

    fn reset_registers(&mut self) {
        self.enabled = false;
        self.nr1 = 0;
        self.nr2 = 0;
        self.nr3 = 0;
        self.nr4 = 0;
        self.volume = 0;
        self.env_timer = 0;
    }
}

#[inline]
fn dac_to_analog(digital: u8) -> f32 {
    1.0 - (digital as f32) / 7.5
}

/// DMG Audio Processing Unit (`FF10..=FF3F`), outputting stereo `f32` PCM samples.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Apu {
    sample_rate: u32,
    powered: bool,
    nr50: u8,
    nr51: u8,

    frame_seq_clock: u16,
    frame_step: u8,

    ch1: PulseChannel,
    ch2: PulseChannel,
    ch3: WaveChannel,
    ch4: NoiseChannel,

    resample_phase: u64,
    accum_left: f32,
    accum_right: f32,
    accum_count: u32,
    hp_cap_left: f32,
    hp_cap_right: f32,

    #[serde(skip)]
    sample_buf: Vec<f32>,
}

impl Apu {
    /// Creates a DMG APU initialized to DMG-ABC post-boot state for `sample_rate` Hz output.
    pub fn new(sample_rate: u32) -> Self {
        let mut apu = Self {
            sample_rate: sample_rate.max(8_000),
            powered: true,
            nr50: 0x77,
            nr51: 0xF3,
            frame_seq_clock: 0,
            frame_step: 0,
            ch1: PulseChannel::new(true),
            ch2: PulseChannel::new(false),
            ch3: WaveChannel::default(),
            ch4: NoiseChannel::default(),
            resample_phase: 0,
            accum_left: 0.0,
            accum_right: 0.0,
            accum_count: 0,
            hp_cap_left: 0.0,
            hp_cap_right: 0.0,
            sample_buf: Vec::with_capacity(2048),
        };
        apu.ch1.nr0 = 0x80;
        apu.ch1.nr1 = 0xBF;
        apu.ch1.nr2 = 0xF3;
        apu.ch1.nr4 = 0xBF;
        apu.ch2.nr1 = 0x3F;
        apu.ch2.nr4 = 0xBF;
        apu.ch3.nr0 = 0x7F;
        apu.ch3.nr1 = 0xFF;
        apu.ch3.nr2 = 0x9F;
        apu.ch3.nr4 = 0xBF;
        apu.ch4.nr1 = 0xFF;
        apu.ch4.nr4 = 0xBF;
        apu
    }

    /// Advances the APU by `m_cycles` M-cycles (`4 * m_cycles` T-cycles).
    pub fn tick_m(&mut self, m_cycles: u8) {
        let t_cycles = (m_cycles as usize) * 4;
        for _ in 0..t_cycles {
            if self.powered {
                self.frame_seq_clock += 1;
                if self.frame_seq_clock >= FRAME_SEQ_PERIOD_T {
                    self.frame_seq_clock = 0;
                    self.clock_frame_sequencer();
                }

                self.ch1.tick_t();
                self.ch2.tick_t();
                self.ch3.tick_t();
                self.ch4.tick_t();
            }

            let (left, right) = self.mix_stereo();
            self.accum_left += left;
            self.accum_right += right;
            self.accum_count += 1;

            self.resample_phase += self.sample_rate as u64;
            if self.resample_phase >= CPU_CLOCK_HZ {
                self.resample_phase -= CPU_CLOCK_HZ;
                let inv = 1.0 / (self.accum_count as f32);
                let in_l = self.accum_left * inv;
                let in_r = self.accum_right * inv;
                self.accum_left = 0.0;
                self.accum_right = 0.0;
                self.accum_count = 0;

                // DMG high-pass capacitor filter (~20 Hz cutoff at 48 kHz)
                let any_dac = self.powered
                    && (self.ch1.dac_enabled()
                        || self.ch2.dac_enabled()
                        || self.ch3.dac_enabled()
                        || self.ch4.dac_enabled());
                let (out_l, out_r) = if any_dac {
                    let ol = in_l - self.hp_cap_left;
                    self.hp_cap_left = in_l - ol * 0.996;
                    let or = in_r - self.hp_cap_right;
                    self.hp_cap_right = in_r - or * 0.996;
                    (ol.clamp(-1.0, 1.0), or.clamp(-1.0, 1.0))
                } else {
                    (0.0, 0.0)
                };

                self.sample_buf.push(out_l);
                self.sample_buf.push(out_r);
            }
        }
    }

    /// Appends buffered interleaved `[L, R]` samples into `out` and clears the internal queue.
    pub fn drain_samples(&mut self, out: &mut Vec<f32>) {
        out.extend_from_slice(&self.sample_buf);
        self.sample_buf.clear();
    }

    /// Reads an APU register or Wave RAM byte in `0xFF10..=0xFF3F`.
    pub fn read(&self, addr: u16) -> u8 {
        match addr {
            0xFF10 => self.ch1.nr0 | 0x80,
            0xFF11 => self.ch1.nr1 | 0x3F,
            0xFF12 => self.ch1.nr2,
            0xFF13 => 0xFF,
            0xFF14 => self.ch1.nr4 | 0xBF,
            0xFF15 => 0xFF,
            0xFF16 => self.ch2.nr1 | 0x3F,
            0xFF17 => self.ch2.nr2,
            0xFF18 => 0xFF,
            0xFF19 => self.ch2.nr4 | 0xBF,
            0xFF1A => self.ch3.nr0 | 0x7F,
            0xFF1B => 0xFF,
            0xFF1C => self.ch3.nr2 | 0x9F,
            0xFF1D => 0xFF,
            0xFF1E => self.ch3.nr4 | 0xBF,
            0xFF1F => 0xFF,
            0xFF20 => 0xFF,
            0xFF21 => self.ch4.nr2,
            0xFF22 => self.ch4.nr3,
            0xFF23 => self.ch4.nr4 | 0xBF,
            0xFF24 => self.nr50,
            0xFF25 => self.nr51,
            0xFF26 => {
                let p = if self.powered { 0x80 } else { 0x00 };
                let c1 = u8::from(self.ch1.enabled);
                let c2 = u8::from(self.ch2.enabled) << 1;
                let c3 = u8::from(self.ch3.enabled) << 2;
                let c4 = u8::from(self.ch4.enabled) << 3;
                p | 0x70 | c4 | c3 | c2 | c1
            }
            0xFF27..=0xFF2F => 0xFF,
            0xFF30..=0xFF3F => {
                if self.ch3.enabled {
                    self.ch3.wave_ram[(self.ch3.pos / 2) as usize]
                } else {
                    self.ch3.wave_ram[(addr - 0xFF30) as usize]
                }
            }
            _ => 0xFF,
        }
    }

    /// Writes an APU register or Wave RAM byte in `0xFF10..=0xFF3F`.
    pub fn write(&mut self, addr: u16, val: u8) {
        if (0xFF30..=0xFF3F).contains(&addr) {
            if self.ch3.enabled {
                self.ch3.wave_ram[(self.ch3.pos / 2) as usize] = val;
            } else {
                self.ch3.wave_ram[(addr - 0xFF30) as usize] = val;
            }
            return;
        }

        if addr == 0xFF26 {
            let new_power = (val & 0x80) != 0;
            if self.powered && !new_power {
                self.power_off();
            } else if !self.powered && new_power {
                self.powered = true;
                self.frame_step = 0;
                self.frame_seq_clock = 0;
            }
            return;
        }

        if !self.powered {
            // On DMG, length counters remain writable while APU power is off!
            match addr {
                0xFF11 => self.ch1.length_counter = 64 - (val & 0x3F),
                0xFF16 => self.ch2.length_counter = 64 - (val & 0x3F),
                0xFF1B => self.ch3.length_counter = 256 - (val as u16),
                0xFF20 => self.ch4.length_counter = 64 - (val & 0x3F),
                _ => {}
            }
            return;
        }

        match addr {
            0xFF10 => self.ch1.nr0 = val,
            0xFF11 => {
                self.ch1.nr1 = val;
                self.ch1.length_counter = 64 - (val & 0x3F);
            }
            0xFF12 => {
                self.ch1.nr2 = val;
                if !self.ch1.dac_enabled() {
                    self.ch1.enabled = false;
                }
            }
            0xFF13 => self.ch1.nr3 = val,
            0xFF14 => {
                self.ch1.nr4 = val;
                if (val & 0x80) != 0 {
                    self.ch1.trigger();
                }
            }

            0xFF16 => {
                self.ch2.nr1 = val;
                self.ch2.length_counter = 64 - (val & 0x3F);
            }
            0xFF17 => {
                self.ch2.nr2 = val;
                if !self.ch2.dac_enabled() {
                    self.ch2.enabled = false;
                }
            }
            0xFF18 => self.ch2.nr3 = val,
            0xFF19 => {
                self.ch2.nr4 = val;
                if (val & 0x80) != 0 {
                    self.ch2.trigger();
                }
            }

            0xFF1A => {
                self.ch3.nr0 = val;
                if !self.ch3.dac_enabled() {
                    self.ch3.enabled = false;
                }
            }
            0xFF1B => {
                self.ch3.nr1 = val;
                self.ch3.length_counter = 256 - (val as u16);
            }
            0xFF1C => self.ch3.nr2 = val,
            0xFF1D => self.ch3.nr3 = val,
            0xFF1E => {
                self.ch3.nr4 = val;
                if (val & 0x80) != 0 {
                    self.ch3.trigger();
                }
            }

            0xFF20 => {
                self.ch4.nr1 = val;
                self.ch4.length_counter = 64 - (val & 0x3F);
            }
            0xFF21 => {
                self.ch4.nr2 = val;
                if !self.ch4.dac_enabled() {
                    self.ch4.enabled = false;
                }
            }
            0xFF22 => self.ch4.nr3 = val,
            0xFF23 => {
                self.ch4.nr4 = val;
                if (val & 0x80) != 0 {
                    self.ch4.trigger();
                }
            }

            0xFF24 => self.nr50 = val,
            0xFF25 => self.nr51 = val,
            _ => {}
        }
    }

    fn power_off(&mut self) {
        self.powered = false;
        self.nr50 = 0;
        self.nr51 = 0;
        self.ch1.reset_registers();
        self.ch2.reset_registers();
        self.ch3.reset_registers();
        self.ch4.reset_registers();
    }

    fn clock_frame_sequencer(&mut self) {
        match self.frame_step {
            0 | 4 => {
                self.ch1.clock_length();
                self.ch2.clock_length();
                self.ch3.clock_length();
                self.ch4.clock_length();
            }
            2 | 6 => {
                self.ch1.clock_length();
                self.ch2.clock_length();
                self.ch3.clock_length();
                self.ch4.clock_length();
                self.ch1.clock_sweep();
            }
            7 => {
                self.ch1.clock_envelope();
                self.ch2.clock_envelope();
                self.ch4.clock_envelope();
            }
            _ => {}
        }
        self.frame_step = (self.frame_step + 1) & 7;
    }

    fn mix_stereo(&self) -> (f32, f32) {
        if !self.powered {
            return (0.0, 0.0);
        }

        let s1 = self.ch1.sample_analog();
        let s2 = self.ch2.sample_analog();
        let s3 = self.ch3.sample_analog();
        let s4 = self.ch4.sample_analog();

        let mut left = 0.0f32;
        let mut right = 0.0f32;

        if (self.nr51 & 0x10) != 0 {
            left += s1;
        }
        if (self.nr51 & 0x20) != 0 {
            left += s2;
        }
        if (self.nr51 & 0x40) != 0 {
            left += s3;
        }
        if (self.nr51 & 0x80) != 0 {
            left += s4;
        }

        if (self.nr51 & 0x01) != 0 {
            right += s1;
        }
        if (self.nr51 & 0x02) != 0 {
            right += s2;
        }
        if (self.nr51 & 0x04) != 0 {
            right += s3;
        }
        if (self.nr51 & 0x08) != 0 {
            right += s4;
        }

        let vol_l = (((self.nr50 >> 4) & 0x07) + 1) as f32;
        let vol_r = ((self.nr50 & 0x07) + 1) as f32;
        ((left * vol_l) / 32.0, (right * vol_r) / 32.0)
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    #[test]
    fn ch1_440hz_square_wave_peak_spectrum_matches_expected_bin() {
        let sample_rate = 48_000u32;
        let mut apu = Apu::new(sample_rate);

        // Configure CH1: no sweep, 50% duty, full steady volume, period = 1750 (~439.84 Hz)
        apu.write(0xFF26, 0x80); // Power ON
        apu.write(0xFF24, 0x77); // Max L/R volume
        apu.write(0xFF25, 0x11); // Route CH1 to L & R
        apu.write(0xFF10, 0x00); // Sweep off
        apu.write(0xFF11, 0x80); // 50% duty
        apu.write(0xFF12, 0xF0); // Volume 15, no envelope decay
        apu.write(0xFF13, (1750u16 & 0xFF) as u8);
        apu.write(0xFF14, 0x80 | ((1750u16 >> 8) as u8)); // Trigger!

        // Run 1 full second = 1,048,576 M-cycles -> 48,000 stereo frames (96,000 f32 values)
        for _ in 0..16_384 {
            apu.tick_m(64);
        }

        let mut stereo = Vec::new();
        apu.drain_samples(&mut stereo);
        assert_eq!(stereo.len(), (sample_rate as usize) * 2);

        // Extract 8,192 left-channel samples after initial DC settle for 5.86 Hz-bin Goertzel/DFT
        // and evaluate exact 1-Hz DFT bins across 200..=800 Hz over all 48,000 samples!
        let mono: Vec<f64> = stereo.iter().step_by(2).map(|&s| s as f64).collect();
        let n = mono.len() as f64; // 48,000 samples -> 1 Hz exact DFT bin spacing!

        let mut peak_hz = 0u32;
        let mut peak_mag = 0.0f64;
        for freq_hz in 200..=800u32 {
            let omega = TAU * (freq_hz as f64) / n;
            // Goertzel algorithm for exact O(N) single-bin DFT magnitude
            let coeff = 2.0 * omega.cos();
            let mut s0;
            let mut s1 = 0.0f64;
            let mut s2 = 0.0f64;
            for &x in &mono {
                s0 = x + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let mag = (s1 * s1 + s2 * s2 - coeff * s1 * s2).sqrt() / n;
            if mag > peak_mag {
                peak_mag = mag;
                peak_hz = freq_hz;
            }
        }

        assert!(
            (438..=442).contains(&peak_hz),
            "expected ~440 Hz fundamental peak, got {peak_hz} Hz (mag {peak_mag:.4})"
        );
        assert!(
            peak_mag > 0.1,
            "expected strong fundamental amplitude, got {peak_mag}"
        );
    }

    #[test]
    fn nr52_power_off_clears_registers_preserves_wave_ram_and_allows_dmg_length_writes() {
        let mut apu = Apu::new(48_000);
        apu.write(0xFF30, 0xAB);
        apu.write(0xFF12, 0xF0);
        apu.write(0xFF14, 0x80); // Trigger CH1 -> NR52 bit 0 == 1
        assert_eq!(apu.read(0xFF26) & 0x01, 0x01);

        // Power off APU -> clears NR10..NR51 and disables channels, preserves Wave RAM
        apu.write(0xFF26, 0x00);
        assert_eq!(apu.read(0xFF26), 0x70);
        assert_eq!(apu.read(0xFF12), 0x00);
        assert_eq!(apu.read(0xFF24), 0x00);
        assert_eq!(apu.read(0xFF30), 0xAB);

        // Non-length writes while powered off are ignored, DMG length write (NR11) succeeds!
        apu.write(0xFF12, 0xF0);
        assert_eq!(apu.read(0xFF12), 0x00);
        apu.write(0xFF11, 0x3E); // length = 64 - 62 = 2

        // Power back on, enable length expiration, clock 2 length steps (4 frame seq ticks) -> CH1 turns off!
        apu.write(0xFF26, 0x80);
        apu.write(0xFF12, 0xF0);
        apu.write(0xFF14, 0xC0); // Trigger + length enable (keeps length_counter == 2!)
        assert_eq!(apu.read(0xFF26) & 0x01, 0x01);

        // Step 0 clocks length (2 -> 1), Step 1 doesn't, Step 2 clocks length (1 -> 0 -> disabled!)
        // 3 frame sequencer ticks = 3 * 2048 = 6144 M-cycles
        for _ in 0..96 {
            apu.tick_m(64);
        }
        assert_eq!(apu.read(0xFF26) & 0x01, 0x00);
    }
}
