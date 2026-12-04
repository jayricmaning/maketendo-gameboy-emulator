use serde::{Deserialize, Serialize};

use crate::bus::Bus;

const FLAG_Z: u8 = 1 << 7;
const FLAG_N: u8 = 1 << 6;
const FLAG_H: u8 = 1 << 5;
const FLAG_C: u8 = 1 << 4;

/// Sharp SM83 CPU core for the original Game Boy (DMG).
///
/// Registers, flags, and opcode decoding are completely private to this module;
/// external callers only construct post-boot DMG state, step one instruction,
/// and serialize/deserialize snapshots via `serde`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cpu {
    a: u8,
    f: u8,
    b: u8,
    c: u8,
    d: u8,
    e: u8,
    h: u8,
    l: u8,
    sp: u16,
    pc: u16,
    ime: bool,
    ime_scheduled: bool,
    halted: bool,
    halt_bug: bool,
    jammed: bool,
}

impl Cpu {
    /// Creates a CPU initialized to the standard DMG-ABC post-boot state (`PC = 0x0100`).
    pub fn new_dmg() -> Self {
        Self {
            a: 0x01,
            f: 0xB0,
            b: 0x00,
            c: 0x13,
            d: 0x00,
            e: 0xD8,
            h: 0x01,
            l: 0x4D,
            sp: 0xFFFE,
            pc: 0x0100,
            ime: false,
            ime_scheduled: false,
            halted: false,
            halt_bug: false,
            jammed: false,
        }
    }

    /// Executes one CPU step (interrupt service, 1 idle `HALT` M-cycle, or 1 instruction).
    pub fn step(&mut self, bus: &mut impl Bus) {
        if self.jammed {
            bus.idle_m();
            return;
        }

        let pending = bus.pending_irqs();
        if pending != 0 {
            self.halted = false;
            if self.ime {
                self.dispatch_interrupt(bus);
                return;
            }
        }

        if self.halted {
            bus.idle_m();
            return;
        }

        let ei_promoted = self.ime_scheduled;
        if ei_promoted {
            self.ime = true;
            self.ime_scheduled = false;
        }

        let opcode = self.fetch_byte(bus);
        self.execute(bus, opcode, ei_promoted);
    }

    fn dispatch_interrupt(&mut self, bus: &mut impl Bus) {
        self.ime = false;
        self.ime_scheduled = false;

        bus.idle_m();
        bus.idle_m();

        self.sp = self.sp.wrapping_sub(1);
        bus.write_m(self.sp, (self.pc >> 8) as u8);

        // Re-evaluate pending interrupts after upper-PC push to model IE push cancellation.
        let pending = bus.pending_irqs();
        let vector = if pending != 0 {
            let bit = pending.trailing_zeros() as u8;
            bus.ack_irq(1 << bit);
            0x0040 + ((bit as u16) << 3)
        } else {
            0x0000
        };

        self.sp = self.sp.wrapping_sub(1);
        bus.write_m(self.sp, self.pc as u8);

        bus.idle_m();
        self.pc = vector;
    }

    #[inline]
    fn fetch_byte(&mut self, bus: &mut impl Bus) -> u8 {
        let byte = bus.read_m(self.pc);
        if self.halt_bug {
            self.halt_bug = false;
        } else {
            self.pc = self.pc.wrapping_add(1);
        }
        byte
    }

    #[inline]
    fn fetch_u16(&mut self, bus: &mut impl Bus) -> u16 {
        let lo = self.fetch_byte(bus) as u16;
        let hi = self.fetch_byte(bus) as u16;
        (hi << 8) | lo
    }

    #[inline]
    fn bc(&self) -> u16 {
        ((self.b as u16) << 8) | (self.c as u16)
    }

    #[inline]
    fn set_bc(&mut self, val: u16) {
        self.b = (val >> 8) as u8;
        self.c = val as u8;
    }

    #[inline]
    fn de(&self) -> u16 {
        ((self.d as u16) << 8) | (self.e as u16)
    }

    #[inline]
    fn set_de(&mut self, val: u16) {
        self.d = (val >> 8) as u8;
        self.e = val as u8;
    }

    #[inline]
    fn hl(&self) -> u16 {
        ((self.h as u16) << 8) | (self.l as u16)
    }

    #[inline]
    fn set_hl(&mut self, val: u16) {
        self.h = (val >> 8) as u8;
        self.l = val as u8;
    }

    #[inline]
    fn af(&self) -> u16 {
        ((self.a as u16) << 8) | ((self.f & 0xF0) as u16)
    }

    #[inline]
    fn set_af(&mut self, val: u16) {
        self.a = (val >> 8) as u8;
        self.f = (val as u8) & 0xF0;
    }

    #[inline]
    fn flag_z(&self) -> bool {
        (self.f & FLAG_Z) != 0
    }

    #[inline]
    fn flag_n(&self) -> bool {
        (self.f & FLAG_N) != 0
    }

    #[inline]
    fn flag_h(&self) -> bool {
        (self.f & FLAG_H) != 0
    }

    #[inline]
    fn flag_c(&self) -> bool {
        (self.f & FLAG_C) != 0
    }

    #[inline]
    fn set_flags(&mut self, z: bool, n: bool, h: bool, c: bool) {
        self.f = (if z { FLAG_Z } else { 0 })
            | (if n { FLAG_N } else { 0 })
            | (if h { FLAG_H } else { 0 })
            | (if c { FLAG_C } else { 0 });
    }

    #[inline]
    fn check_cond(&self, cc: u8) -> bool {
        match cc & 3 {
            0 => !self.flag_z(),
            1 => self.flag_z(),
            2 => !self.flag_c(),
            _ => self.flag_c(),
        }
    }

    #[inline]
    fn read_r8(&self, bus: &mut impl Bus, idx: u8) -> u8 {
        match idx & 7 {
            0 => self.b,
            1 => self.c,
            2 => self.d,
            3 => self.e,
            4 => self.h,
            5 => self.l,
            6 => bus.read_m(self.hl()),
            _ => self.a,
        }
    }

    #[inline]
    fn write_r8(&mut self, bus: &mut impl Bus, idx: u8, val: u8) {
        match idx & 7 {
            0 => self.b = val,
            1 => self.c = val,
            2 => self.d = val,
            3 => self.e = val,
            4 => self.h = val,
            5 => self.l = val,
            6 => bus.write_m(self.hl(), val),
            _ => self.a = val,
        }
    }

    #[inline]
    fn read_rp(&self, idx: u8) -> u16 {
        match idx & 3 {
            0 => self.bc(),
            1 => self.de(),
            2 => self.hl(),
            _ => self.sp,
        }
    }

    #[inline]
    fn write_rp(&mut self, idx: u8, val: u16) {
        match idx & 3 {
            0 => self.set_bc(val),
            1 => self.set_de(val),
            2 => self.set_hl(val),
            _ => self.sp = val,
        }
    }

    #[inline]
    fn read_rp2(&self, idx: u8) -> u16 {
        match idx & 3 {
            0 => self.bc(),
            1 => self.de(),
            2 => self.hl(),
            _ => self.af(),
        }
    }

    #[inline]
    fn write_rp2(&mut self, idx: u8, val: u16) {
        match idx & 3 {
            0 => self.set_bc(val),
            1 => self.set_de(val),
            2 => self.set_hl(val),
            _ => self.set_af(val),
        }
    }

    fn push_u16(&mut self, bus: &mut impl Bus, val: u16) {
        self.sp = self.sp.wrapping_sub(1);
        bus.write_m(self.sp, (val >> 8) as u8);
        self.sp = self.sp.wrapping_sub(1);
        bus.write_m(self.sp, val as u8);
    }

    fn pop_u16(&mut self, bus: &mut impl Bus) -> u16 {
        let lo = bus.read_m(self.sp) as u16;
        self.sp = self.sp.wrapping_add(1);
        let hi = bus.read_m(self.sp) as u16;
        self.sp = self.sp.wrapping_add(1);
        (hi << 8) | lo
    }

    fn sp_plus_e8(&mut self, imm: u8) -> u16 {
        let offset = imm as i8 as i16 as u16;
        let h = ((self.sp & 0x000F) + ((imm as u16) & 0x000F)) > 0x000F;
        let c = ((self.sp & 0x00FF) + (imm as u16)) > 0x00FF;
        self.set_flags(false, false, h, c);
        self.sp.wrapping_add(offset)
    }

    fn alu_op(&mut self, op: u8, val: u8) {
        match op & 7 {
            0 => {
                // ADD A, val
                let res = self.a.wrapping_add(val);
                let h = ((self.a & 0x0F) + (val & 0x0F)) > 0x0F;
                let c = (self.a as u16 + val as u16) > 0xFF;
                self.a = res;
                self.set_flags(res == 0, false, h, c);
            }
            1 => {
                // ADC A, val
                let carry = u8::from(self.flag_c());
                let res = self.a.wrapping_add(val).wrapping_add(carry);
                let h = ((self.a & 0x0F) + (val & 0x0F) + carry) > 0x0F;
                let c = (self.a as u16 + val as u16 + carry as u16) > 0xFF;
                self.a = res;
                self.set_flags(res == 0, false, h, c);
            }
            2 => {
                // SUB A, val
                let res = self.a.wrapping_sub(val);
                let h = (self.a & 0x0F) < (val & 0x0F);
                let c = self.a < val;
                self.a = res;
                self.set_flags(res == 0, true, h, c);
            }
            3 => {
                // SBC A, val
                let carry = u8::from(self.flag_c());
                let res = self.a.wrapping_sub(val).wrapping_sub(carry);
                let h = (self.a & 0x0F) < ((val & 0x0F) + carry);
                let c = (self.a as u16) < (val as u16 + carry as u16);
                self.a = res;
                self.set_flags(res == 0, true, h, c);
            }
            4 => {
                // AND A, val
                self.a &= val;
                self.set_flags(self.a == 0, false, true, false);
            }
            5 => {
                // XOR A, val
                self.a ^= val;
                self.set_flags(self.a == 0, false, false, false);
            }
            6 => {
                // OR A, val
                self.a |= val;
                self.set_flags(self.a == 0, false, false, false);
            }
            _ => {
                // CP A, val
                let res = self.a.wrapping_sub(val);
                let h = (self.a & 0x0F) < (val & 0x0F);
                let c = self.a < val;
                self.set_flags(res == 0, true, h, c);
            }
        }
    }

    fn execute(&mut self, bus: &mut impl Bus, opcode: u8, ei_promoted: bool) {
        let x = opcode >> 6;
        let y = (opcode >> 3) & 7;
        let z = opcode & 7;
        let p = y >> 1;
        let q = y & 1;

        match x {
            0 => match z {
                0 => match y {
                    0 => {} // NOP
                    1 => {
                        // LD (a16), SP
                        let addr = self.fetch_u16(bus);
                        bus.write_m(addr, self.sp as u8);
                        bus.write_m(addr.wrapping_add(1), (self.sp >> 8) as u8);
                    }
                    2 => {
                        // STOP
                    }
                    3 => {
                        // JR e8
                        let e8 = self.fetch_byte(bus) as i8;
                        bus.idle_m();
                        self.pc = self.pc.wrapping_add_signed(e8 as i16);
                    }
                    _ => {
                        // JR cc, e8
                        let e8 = self.fetch_byte(bus) as i8;
                        if self.check_cond(y - 4) {
                            bus.idle_m();
                            self.pc = self.pc.wrapping_add_signed(e8 as i16);
                        }
                    }
                },
                1 => {
                    if q == 0 {
                        // LD rp, d16
                        let val = self.fetch_u16(bus);
                        self.write_rp(p, val);
                    } else {
                        // ADD HL, rp
                        let hl = self.hl();
                        let rr = self.read_rp(p);
                        bus.idle_m();
                        let h = ((hl & 0x0FFF) + (rr & 0x0FFF)) > 0x0FFF;
                        let c = (hl as u32 + rr as u32) > 0xFFFF;
                        self.set_hl(hl.wrapping_add(rr));
                        self.set_flags(self.flag_z(), false, h, c);
                    }
                }
                2 => match (q, p) {
                    (0, 0) => bus.write_m(self.bc(), self.a),
                    (0, 1) => bus.write_m(self.de(), self.a),
                    (0, 2) => {
                        let hl = self.hl();
                        bus.write_m(hl, self.a);
                        self.set_hl(hl.wrapping_add(1));
                    }
                    (0, _) => {
                        let hl = self.hl();
                        bus.write_m(hl, self.a);
                        self.set_hl(hl.wrapping_sub(1));
                    }
                    (1, 0) => self.a = bus.read_m(self.bc()),
                    (1, 1) => self.a = bus.read_m(self.de()),
                    (1, 2) => {
                        let hl = self.hl();
                        self.a = bus.read_m(hl);
                        self.set_hl(hl.wrapping_add(1));
                    }
                    (_, _) => {
                        let hl = self.hl();
                        self.a = bus.read_m(hl);
                        self.set_hl(hl.wrapping_sub(1));
                    }
                },
                3 => {
                    // INC / DEC rp
                    let val = self.read_rp(p);
                    bus.idle_m();
                    if q == 0 {
                        self.write_rp(p, val.wrapping_add(1));
                    } else {
                        self.write_rp(p, val.wrapping_sub(1));
                    }
                }
                4 => {
                    // INC r8
                    let val = self.read_r8(bus, y);
                    let res = val.wrapping_add(1);
                    let h = (val & 0x0F) == 0x0F;
                    self.set_flags(res == 0, false, h, self.flag_c());
                    self.write_r8(bus, y, res);
                }
                5 => {
                    // DEC r8
                    let val = self.read_r8(bus, y);
                    let res = val.wrapping_sub(1);
                    let h = (val & 0x0F) == 0x00;
                    self.set_flags(res == 0, true, h, self.flag_c());
                    self.write_r8(bus, y, res);
                }
                6 => {
                    // LD r8, d8
                    let val = self.fetch_byte(bus);
                    self.write_r8(bus, y, val);
                }
                _ => match y {
                    0 => {
                        // RLCA
                        let c = (self.a >> 7) != 0;
                        self.a = self.a.rotate_left(1);
                        self.set_flags(false, false, false, c);
                    }
                    1 => {
                        // RRCA
                        let c = (self.a & 1) != 0;
                        self.a = self.a.rotate_right(1);
                        self.set_flags(false, false, false, c);
                    }
                    2 => {
                        // RLA
                        let old_c = u8::from(self.flag_c());
                        let c = (self.a >> 7) != 0;
                        self.a = (self.a << 1) | old_c;
                        self.set_flags(false, false, false, c);
                    }
                    3 => {
                        // RRA
                        let old_c = u8::from(self.flag_c());
                        let c = (self.a & 1) != 0;
                        self.a = (self.a >> 1) | (old_c << 7);
                        self.set_flags(false, false, false, c);
                    }
                    4 => {
                        // DAA
                        let mut adjust = 0u8;
                        let mut carry = self.flag_c();
                        if self.flag_h() || (!self.flag_n() && (self.a & 0x0F) > 0x09) {
                            adjust |= 0x06;
                        }
                        if carry || (!self.flag_n() && self.a > 0x99) {
                            adjust |= 0x60;
                            carry = true;
                        }
                        self.a = if self.flag_n() {
                            self.a.wrapping_sub(adjust)
                        } else {
                            self.a.wrapping_add(adjust)
                        };
                        self.set_flags(self.a == 0, self.flag_n(), false, carry);
                    }
                    5 => {
                        // CPL
                        self.a = !self.a;
                        self.set_flags(self.flag_z(), true, true, self.flag_c());
                    }
                    6 => {
                        // SCF
                        self.set_flags(self.flag_z(), false, false, true);
                    }
                    _ => {
                        // CCF
                        self.set_flags(self.flag_z(), false, false, !self.flag_c());
                    }
                },
            },
            1 => {
                if opcode == 0x76 {
                    // HALT
                    let pending = bus.pending_irqs();
                    if !self.ime && pending != 0 {
                        self.halt_bug = true;
                    } else if ei_promoted && pending != 0 {
                        // EI immediately followed by HALT with pending IRQ services ISR first
                        // and returns to HALT.
                        self.pc = self.pc.wrapping_sub(1);
                    } else {
                        self.halted = true;
                    }
                } else {
                    let val = self.read_r8(bus, z);
                    self.write_r8(bus, y, val);
                }
            }
            2 => {
                let val = self.read_r8(bus, z);
                self.alu_op(y, val);
            }
            _ => match z {
                0 => match y {
                    0..=3 => {
                        // RET cc
                        bus.idle_m();
                        if self.check_cond(y) {
                            let target = self.pop_u16(bus);
                            bus.idle_m();
                            self.pc = target;
                        }
                    }
                    4 => {
                        // LDH (a8), A
                        let offset = self.fetch_byte(bus) as u16;
                        bus.write_m(0xFF00 | offset, self.a);
                    }
                    5 => {
                        // ADD SP, e8
                        let imm = self.fetch_byte(bus);
                        bus.idle_m();
                        bus.idle_m();
                        self.sp = self.sp_plus_e8(imm);
                    }
                    6 => {
                        // LDH A, (a8)
                        let offset = self.fetch_byte(bus) as u16;
                        self.a = bus.read_m(0xFF00 | offset);
                    }
                    _ => {
                        // LD HL, SP + e8
                        let imm = self.fetch_byte(bus);
                        bus.idle_m();
                        let res = self.sp_plus_e8(imm);
                        self.set_hl(res);
                    }
                },
                1 => {
                    if q == 0 {
                        // POP rp2
                        let val = self.pop_u16(bus);
                        self.write_rp2(p, val);
                    } else {
                        match p {
                            0 => {
                                // RET
                                let target = self.pop_u16(bus);
                                bus.idle_m();
                                self.pc = target;
                            }
                            1 => {
                                // RETI
                                let target = self.pop_u16(bus);
                                bus.idle_m();
                                self.pc = target;
                                self.ime = true;
                                self.ime_scheduled = false;
                            }
                            2 => {
                                // JP HL
                                self.pc = self.hl();
                            }
                            _ => {
                                // LD SP, HL
                                bus.idle_m();
                                self.sp = self.hl();
                            }
                        }
                    }
                }
                2 => match y {
                    0..=3 => {
                        // JP cc, a16
                        let target = self.fetch_u16(bus);
                        if self.check_cond(y) {
                            bus.idle_m();
                            self.pc = target;
                        }
                    }
                    4 => {
                        // LDH (C), A
                        bus.write_m(0xFF00 | (self.c as u16), self.a);
                    }
                    5 => {
                        // LD (a16), A
                        let addr = self.fetch_u16(bus);
                        bus.write_m(addr, self.a);
                    }
                    6 => {
                        // LDH A, (C)
                        self.a = bus.read_m(0xFF00 | (self.c as u16));
                    }
                    _ => {
                        // LD A, (a16)
                        let addr = self.fetch_u16(bus);
                        self.a = bus.read_m(addr);
                    }
                },
                3 => match y {
                    0 => {
                        // JP a16
                        let target = self.fetch_u16(bus);
                        bus.idle_m();
                        self.pc = target;
                    }
                    1 => {
                        // CB prefix
                        let cb = self.fetch_byte(bus);
                        self.execute_cb(bus, cb);
                    }
                    6 => {
                        // DI
                        self.ime = false;
                        self.ime_scheduled = false;
                    }
                    7 => {
                        // EI
                        if !self.ime {
                            self.ime_scheduled = true;
                        }
                    }
                    _ => self.jammed = true,
                },
                4 => match y {
                    0..=3 => {
                        // CALL cc, a16
                        let target = self.fetch_u16(bus);
                        if self.check_cond(y) {
                            bus.idle_m();
                            self.push_u16(bus, self.pc);
                            self.pc = target;
                        }
                    }
                    _ => self.jammed = true,
                },
                5 => {
                    if q == 0 {
                        // PUSH rp2
                        let val = self.read_rp2(p);
                        bus.idle_m();
                        self.push_u16(bus, val);
                    } else if p == 0 {
                        // CALL a16
                        let target = self.fetch_u16(bus);
                        bus.idle_m();
                        self.push_u16(bus, self.pc);
                        self.pc = target;
                    } else {
                        self.jammed = true;
                    }
                }
                6 => {
                    // ALU A, d8
                    let imm = self.fetch_byte(bus);
                    self.alu_op(y, imm);
                }
                _ => {
                    // RST vec
                    bus.idle_m();
                    self.push_u16(bus, self.pc);
                    self.pc = (y as u16) << 3;
                }
            },
        }
    }

    fn execute_cb(&mut self, bus: &mut impl Bus, cb: u8) {
        let x = cb >> 6;
        let y = (cb >> 3) & 7;
        let z = cb & 7;

        let val = self.read_r8(bus, z);
        match x {
            0 => {
                let res = match y {
                    0 => {
                        // RLC
                        let c = (val >> 7) != 0;
                        let r = val.rotate_left(1);
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    1 => {
                        // RRC
                        let c = (val & 1) != 0;
                        let r = val.rotate_right(1);
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    2 => {
                        // RL
                        let old_c = u8::from(self.flag_c());
                        let c = (val >> 7) != 0;
                        let r = (val << 1) | old_c;
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    3 => {
                        // RR
                        let old_c = u8::from(self.flag_c());
                        let c = (val & 1) != 0;
                        let r = (val >> 1) | (old_c << 7);
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    4 => {
                        // SLA
                        let c = (val >> 7) != 0;
                        let r = val << 1;
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    5 => {
                        // SRA
                        let c = (val & 1) != 0;
                        let r = ((val as i8) >> 1) as u8;
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    6 => {
                        // SWAP
                        let r = val.rotate_left(4);
                        self.set_flags(r == 0, false, false, false);
                        r
                    }
                    _ => {
                        // SRL
                        let c = (val & 1) != 0;
                        let r = val >> 1;
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                };
                self.write_r8(bus, z, res);
            }
            1 => {
                // BIT y, r8 (no writeback!)
                let zero = (val & (1 << y)) == 0;
                self.set_flags(zero, false, true, self.flag_c());
            }
            2 => {
                // RES y, r8
                self.write_r8(bus, z, val & !(1 << y));
            }
            _ => {
                // SET y, r8
                self.write_r8(bus, z, val | (1 << y));
            }
        }
    }
}

#[cfg(test)]
mod tests;
