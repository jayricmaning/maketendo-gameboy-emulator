use std::fs;
use std::path::Path;

use serde::Deserialize;

use super::*;
use crate::bus::Bus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CycleOp {
    Read(u16, u8),
    Write(u16, u8),
    Idle,
}

/// 20-line flat 64 KB mock `Bus` recording per-M-cycle bus activity.
struct MockBus {
    ram: Box<[u8; 65536]>,
    cycles: Vec<CycleOp>,
}

impl MockBus {
    fn new() -> Self {
        Self {
            ram: Box::new([0; 65536]),
            cycles: Vec::new(),
        }
    }

    fn load(&mut self, start: u16, bytes: &[u8]) {
        for (i, &b) in bytes.iter().enumerate() {
            self.ram[start.wrapping_add(i as u16) as usize] = b;
        }
    }
}

impl Bus for MockBus {
    fn read_m(&mut self, addr: u16) -> u8 {
        let val = self.ram[addr as usize];
        self.cycles.push(CycleOp::Read(addr, val));
        val
    }

    fn write_m(&mut self, addr: u16, val: u8) {
        self.ram[addr as usize] = val;
        self.cycles.push(CycleOp::Write(addr, val));
    }

    fn idle_m(&mut self) {
        self.cycles.push(CycleOp::Idle);
    }

    fn pending_irqs(&self) -> u8 {
        self.ram[0xFFFF] & self.ram[0xFF0F] & 0x1F
    }

    fn ack_irq(&mut self, mask: u8) {
        self.ram[0xFF0F] &= !mask;
    }
}

#[derive(Deserialize)]
struct Sm83State {
    pc: u16,
    sp: u16,
    a: u8,
    b: u8,
    c: u8,
    d: u8,
    e: u8,
    f: u8,
    h: u8,
    l: u8,
    ime: u8,
    #[serde(default)]
    ei: Option<u8>,
    ram: Vec<(u16, u8)>,
}

#[derive(Deserialize)]
struct Sm83Vector {
    name: String,
    initial: Sm83State,
    #[serde(rename = "final")]
    expected: Sm83State,
    cycles: Vec<Option<(u16, Option<u8>, String)>>,
}

fn run_sm83_vector(vec: &Sm83Vector) {
    let mut cpu = Cpu {
        a: vec.initial.a,
        f: vec.initial.f & 0xF0,
        b: vec.initial.b,
        c: vec.initial.c,
        d: vec.initial.d,
        e: vec.initial.e,
        h: vec.initial.h,
        l: vec.initial.l,
        sp: vec.initial.sp,
        pc: vec.initial.pc,
        ime: vec.initial.ime != 0,
        ime_scheduled: vec.initial.ei.unwrap_or(0) != 0,
        halted: false,
        halt_bug: false,
        jammed: false,
    };

    let mut bus = MockBus::new();
    for &(addr, val) in &vec.initial.ram {
        bus.ram[addr as usize] = val;
    }

    cpu.step(&mut bus);

    assert_eq!(cpu.a, vec.expected.a, "{}: A mismatch", vec.name);
    assert_eq!(cpu.f, vec.expected.f & 0xF0, "{}: F mismatch", vec.name);
    assert_eq!(cpu.b, vec.expected.b, "{}: B mismatch", vec.name);
    assert_eq!(cpu.c, vec.expected.c, "{}: C mismatch", vec.name);
    assert_eq!(cpu.d, vec.expected.d, "{}: D mismatch", vec.name);
    assert_eq!(cpu.e, vec.expected.e, "{}: E mismatch", vec.name);
    assert_eq!(cpu.h, vec.expected.h, "{}: H mismatch", vec.name);
    assert_eq!(cpu.l, vec.expected.l, "{}: L mismatch", vec.name);
    assert_eq!(cpu.sp, vec.expected.sp, "{}: SP mismatch", vec.name);
    assert_eq!(cpu.pc, vec.expected.pc, "{}: PC mismatch", vec.name);
    if let Some(expected_ei) = vec.expected.ei {
        assert_eq!(
            u8::from(cpu.ime),
            vec.expected.ime,
            "{}: IME mismatch",
            vec.name
        );
        assert_eq!(
            u8::from(cpu.ime_scheduled),
            expected_ei,
            "{}: EI delay mismatch",
            vec.name
        );
    } else {
        assert_eq!(
            u8::from(cpu.ime || cpu.ime_scheduled),
            vec.expected.ime,
            "{}: IME mismatch",
            vec.name
        );
    }

    for &(addr, expected_val) in &vec.expected.ram {
        assert_eq!(
            bus.ram[addr as usize], expected_val,
            "{}: RAM[{:#06X}] mismatch",
            vec.name, addr
        );
    }

    assert_eq!(
        bus.cycles.len(),
        vec.cycles.len(),
        "{}: M-cycle count mismatch ({:?})",
        vec.name,
        bus.cycles
    );

    for (idx, (got, exp)) in bus.cycles.iter().zip(&vec.cycles).enumerate() {
        match (got, exp) {
            (CycleOp::Idle, None) => {}
            (CycleOp::Idle, Some((_, _, kind))) if kind == "---" => {}
            (CycleOp::Read(a, v), Some((ea, Some(ev), kind))) if kind.starts_with('r') => {
                assert_eq!(*a, *ea, "{}: cycle {} read addr", vec.name, idx);
                assert_eq!(*v, *ev, "{}: cycle {} read val", vec.name, idx);
            }
            (CycleOp::Write(a, v), Some((ea, Some(ev), kind))) if kind.starts_with('w') => {
                assert_eq!(*a, *ea, "{}: cycle {} write addr", vec.name, idx);
                assert_eq!(*v, *ev, "{}: cycle {} write val", vec.name, idx);
            }
            _ => panic!(
                "{}: cycle {} mismatch: got {:?}, expected {:?}",
                vec.name, idx, got, exp
            ),
        }
    }
}

#[test]
fn embedded_singlestep_json_vectors() {
    let json = r#"[
        {
            "name": "34 inc (hl) 3m read-modify-write",
            "initial": {
                "pc": 256, "sp": 65534,
                "a": 1, "b": 0, "c": 19, "d": 0, "e": 216, "f": 16, "h": 192, "l": 0,
                "ime": 0, "ei": 0,
                "ram": [[256, 52], [49152, 15]]
            },
            "final": {
                "pc": 257, "sp": 65534,
                "a": 1, "b": 0, "c": 19, "d": 0, "e": 216, "f": 48, "h": 192, "l": 0,
                "ime": 0, "ei": 0,
                "ram": [[256, 52], [49152, 16]]
            },
            "cycles": [
                [256, 52, "r-m"],
                [49152, 15, "r-m"],
                [49152, 16, "w-m"]
            ]
        },
        {
            "name": "cd call a16 6m exact stack order",
            "initial": {
                "pc": 256, "sp": 65534,
                "a": 1, "b": 0, "c": 0, "d": 0, "e": 0, "f": 0, "h": 0, "l": 0,
                "ime": 0, "ei": 0,
                "ram": [[256, 205], [257, 52], [258, 18]]
            },
            "final": {
                "pc": 4660, "sp": 65532,
                "a": 1, "b": 0, "c": 0, "d": 0, "e": 0, "f": 0, "h": 0, "l": 0,
                "ime": 0, "ei": 0,
                "ram": [[256, 205], [257, 52], [258, 18], [65533, 1], [65532, 3]]
            },
            "cycles": [
                [256, 205, "r-m"],
                [257, 52, "r-m"],
                [258, 18, "r-m"],
                null,
                [65533, 1, "w-m"],
                [65532, 3, "w-m"]
            ]
        },
        {
            "name": "cb 46 bit 0,(hl) 3m without writeback",
            "initial": {
                "pc": 512, "sp": 65534,
                "a": 0, "b": 0, "c": 0, "d": 0, "e": 0, "f": 16, "h": 192, "l": 16,
                "ime": 0, "ei": 0,
                "ram": [[512, 203], [513, 70], [49168, 254]]
            },
            "final": {
                "pc": 514, "sp": 65534,
                "a": 0, "b": 0, "c": 0, "d": 0, "e": 0, "f": 176, "h": 192, "l": 16,
                "ime": 0, "ei": 0,
                "ram": [[512, 203], [513, 70], [49168, 254]]
            },
            "cycles": [
                [512, 203, "r-m"],
                [513, 70, "r-m"],
                [49168, 254, "r-m"]
            ]
        }
    ]"#;

    let vectors: Vec<Sm83Vector> = serde_json::from_str(json).expect("valid vectors");
    for vec in &vectors {
        run_sm83_vector(vec);
    }
}

#[test]
fn external_singlestep_sm83_suite_if_configured() {
    let Ok(dir) = std::env::var("SM83_TESTS_DIR") else {
        return;
    };
    let path = Path::new(&dir);
    let mut files: Vec<_> = fs::read_dir(path)
        .expect("failed to read SM83_TESTS_DIR")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no .json files found in {}", dir);

    for file in files {
        let data = fs::read_to_string(&file).expect("failed reading vector file");
        let vectors: Vec<Sm83Vector> =
            serde_json::from_str(&data).expect("failed parsing vector file");
        for vec in &vectors {
            run_sm83_vector(vec);
        }
    }
}

#[test]
fn pop_af_masks_low_nibble_of_f() {
    let mut cpu = Cpu::new_dmg();
    let mut bus = MockBus::new();
    // LD BC, 0x12FF; PUSH BC; POP AF
    bus.load(0x0100, &[0x01, 0xFF, 0x12, 0xC5, 0xF1]);

    cpu.step(&mut bus);
    cpu.step(&mut bus);
    cpu.step(&mut bus);

    assert_eq!(cpu.a, 0x12);
    assert_eq!(cpu.f, 0xF0);
}

#[test]
fn daa_bcd_addition_and_subtraction_edges() {
    let mut cpu = Cpu::new_dmg();
    let mut bus = MockBus::new();
    // LD A, 0x45; ADD A, 0x38; DAA -> 0x83 (C=0)
    // SUB 0x48 -> 0x3B (N=1, H=1); DAA -> 0x35
    // ADD A, 0x67 -> 0x9C; DAA -> 0x02 (C=1, Z=0)
    bus.load(
        0x0100,
        &[
            0x3E, 0x45, // LD A, 0x45
            0xC6, 0x38, // ADD A, 0x38
            0x27, // DAA -> 0x83
            0xD6, 0x48, // SUB 0x48
            0x27, // DAA -> 0x35
            0xC6, 0x67, // ADD A, 0x67
            0x27, // DAA -> 0x02, C=1
        ],
    );

    for _ in 0..3 {
        cpu.step(&mut bus);
    }
    assert_eq!(cpu.a, 0x83);
    assert!(!cpu.flag_c());
    assert!(!cpu.flag_h());

    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(cpu.a, 0x35);
    assert!(cpu.flag_n());
    assert!(!cpu.flag_h());

    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(cpu.a, 0x02);
    assert!(cpu.flag_c());
    assert!(!cpu.flag_z());
}

#[test]
fn add_sp_e8_and_ld_hl_sp_e8_low_byte_flags() {
    let mut cpu = Cpu::new_dmg();
    cpu.sp = 0xFFF8;
    let mut bus = MockBus::new();
    // LD HL, SP + 0x08 (3M): 0xFFF8 + 8 = 0x0000, Z=0, N=0, H=1, C=1
    // ADD SP, -2 (0xFE) (4M): SP = 0xFFF8 + (-2) = 0xFFF6; low: 0xF8 + 0xFE = 0x1F6 -> H=1, C=1
    bus.load(0x0100, &[0xF8, 0x08, 0xE8, 0xFE]);

    cpu.step(&mut bus);
    assert_eq!(cpu.hl(), 0x0000);
    assert_eq!(cpu.f, FLAG_H | FLAG_C);
    assert_eq!(bus.cycles.len(), 3);

    bus.cycles.clear();
    cpu.step(&mut bus);
    assert_eq!(cpu.sp, 0xFFF6);
    assert_eq!(cpu.f, FLAG_H | FLAG_C);
    assert_eq!(bus.cycles.len(), 4);
}

#[test]
fn ei_one_instruction_delay_and_ei_di_cancellation() {
    let mut cpu = Cpu::new_dmg();
    let mut bus = MockBus::new();
    bus.ram[0xFFFF] = 0x01; // IE: VBlank
    bus.ram[0xFF0F] = 0x01; // IF: VBlank

    // Case 1: EI; DI; NOP -> interrupt must NOT fire
    bus.load(0x0100, &[0xFB, 0xF3, 0x00]);
    cpu.step(&mut bus); // EI
    cpu.step(&mut bus); // DI
    cpu.step(&mut bus); // NOP
    assert_eq!(cpu.pc, 0x0103);
    assert_eq!(bus.ram[0xFF0F], 0x01);

    // Case 2: EI; INC B; INC B -> first INC B runs before ISR jumps to 0x0040
    bus.load(0x0103, &[0xFB, 0x04, 0x04]);
    cpu.step(&mut bus); // EI
    assert_eq!(cpu.b, 0);
    cpu.step(&mut bus); // INC B runs prior to ISR!
    assert_eq!(cpu.b, 1);
    assert_eq!(cpu.pc, 0x0105);

    bus.cycles.clear();
    cpu.step(&mut bus); // 5 M-cycle interrupt dispatch
    assert_eq!(cpu.pc, 0x0040);
    assert_eq!(bus.cycles.len(), 5);
    assert_eq!(bus.ram[0xFF0F], 0x00);
    assert!(!cpu.ime);
}

#[test]
fn halt_bug_duplicates_byte_after_halt() {
    let mut cpu = Cpu::new_dmg();
    cpu.ime = false;
    let mut bus = MockBus::new();
    bus.ram[0xFFFF] = 0x04; // Timer enabled
    bus.ram[0xFF0F] = 0x04; // Timer pending while IME=0 -> triggers HALT bug!

    // 0x0100: HALT (0x76), 0x0101: INC B (0x04), 0x0102: NOP (0x00)
    bus.load(0x0100, &[0x76, 0x04, 0x00]);

    cpu.step(&mut bus); // HALT sets halt_bug without halting
    assert!(!cpu.halted);
    assert_eq!(cpu.pc, 0x0101);

    cpu.step(&mut bus); // First INC B (PC fails to increment!)
    assert_eq!(cpu.b, 1);
    assert_eq!(cpu.pc, 0x0101);

    cpu.step(&mut bus); // Second INC B (PC increments normally)
    assert_eq!(cpu.b, 2);
    assert_eq!(cpu.pc, 0x0102);
}

#[test]
fn ie_push_cancellation_vectors_to_0000_without_clearing_if() {
    let mut cpu = Cpu::new_dmg();
    cpu.ime = true;
    cpu.pc = 0x0234; // Upper PC byte is 0x02, which overwrites IE at 0xFFFF!
    cpu.sp = 0x0000; // First push decrements SP to 0xFFFF!

    let mut bus = MockBus::new();
    bus.ram[0xFFFF] = 0x01; // VBlank enabled (bit 0)
    bus.ram[0xFF0F] = 0x01; // VBlank requested (bit 0)

    cpu.step(&mut bus);

    // Upper byte 0x02 written to 0xFFFF cleared IE bit 0 -> dispatch cancelled to 0x0000!
    assert_eq!(cpu.pc, 0x0000);
    assert_eq!(cpu.sp, 0xFFFE);
    assert_eq!(bus.ram[0xFFFF], 0x02);
    assert_eq!(bus.ram[0xFFFE], 0x34);
    assert_eq!(bus.ram[0xFF0F], 0x01); // IF bit 0 NOT cleared!
    assert_eq!(bus.cycles.len(), 5);
}

#[test]
fn cpu_serde_roundtrip_preserves_private_state() {
    let mut cpu = Cpu::new_dmg();
    let mut bus = MockBus::new();
    bus.load(0x0100, &[0x3E, 0x99, 0xFB]); // LD A, 0x99; EI
    cpu.step(&mut bus);
    cpu.step(&mut bus);

    let json = serde_json::to_string(&cpu).expect("serialize cpu");
    let restored: Cpu = serde_json::from_str(&json).expect("deserialize cpu");
    assert_eq!(cpu, restored);
}
