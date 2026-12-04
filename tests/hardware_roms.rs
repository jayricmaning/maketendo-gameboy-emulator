use std::fs::{self, File};
use std::path::Path;

use dmg_core::emulator::Emulator;
use dmg_core::ppu::{FRAME_PIXELS, SCREEN_HEIGHT, SCREEN_WIDTH};

const DMG_PALETTE: [u32; 4] = [
    0xFF9B_BC0F, // Shade 0 (White / Lightest)
    0xFF8B_AC0F, // Shade 1 (Light Gray)
    0xFF30_6230, // Shade 2 (Dark Gray)
    0xFF0F_380F, // Shade 3 (Black / Darkest)
];

fn load_reference_dmg_png(path: &Path) -> [u32; FRAME_PIXELS] {
    let mut decoder = png::Decoder::new(File::open(path).expect("open reference-dmg.png"));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().expect("read png info");
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).expect("decode png frame");

    assert_eq!(info.width as usize, SCREEN_WIDTH);
    assert_eq!(info.height as usize, SCREEN_HEIGHT);

    let bytes = &buf[..info.buffer_size()];
    let mut expected = [0u32; FRAME_PIXELS];

    let step = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        other => panic!("unexpected PNG color type: {other:?}"),
    };

    for i in 0..FRAME_PIXELS {
        let luma = bytes[i * step];
        let shade = match luma {
            200..=255 => 0,
            128..=199 => 1,
            64..=127 => 2,
            _ => 3,
        };
        expected[i] = DMG_PALETTE[shade];
    }

    expected
}

#[test]
fn dmg_acid2_matches_reference_image_pixel_exact() {
    let rom_path = Path::new("test-roms/dmg-acid2/dmg-acid2.gb");
    let ref_path = Path::new("test-roms/dmg-acid2/reference-dmg.png");
    if !rom_path.exists() || !ref_path.exists() {
        return;
    }

    let expected = load_reference_dmg_png(ref_path);
    let rom_bytes = fs::read(rom_path).expect("read dmg-acid2.gb");
    let mut emu = Emulator::from_rom(rom_bytes, 48_000).expect("boot dmg-acid2");

    let mut audio = Vec::new();
    let mut last_frame = [0u32; FRAME_PIXELS];
    for _ in 0..30 {
        let fb = emu.run_frame(&mut audio);
        last_frame.copy_from_slice(fb);
        audio.clear();
    }

    let mut mismatches = Vec::new();
    for y in 0..SCREEN_HEIGHT {
        for x in 0..SCREEN_WIDTH {
            let idx = y * SCREEN_WIDTH + x;
            if last_frame[idx] != expected[idx] {
                mismatches.push((x, y, last_frame[idx], expected[idx]));
            }
        }
    }

    assert!(
        mismatches.is_empty(),
        "dmg-acid2 had {} / {} mismatched pixels; first 15: {:?}",
        mismatches.len(),
        FRAME_PIXELS,
        &mismatches[..mismatches.len().min(15)]
    );

    // Verification milestone: save state at frame 30, advance to frame 90, load state,
    // advance 60 frames, and assert frame 90 output and state bytes match bit-for-bit.
    let saved_30 = emu.save_state().expect("save dmg-acid2 at frame 30");
    for _ in 0..59 {
        let _ = emu.run_frame(&mut audio);
        audio.clear();
    }
    let frame_90_a = *emu.run_frame(&mut audio);
    let state_90_a = emu.save_state().expect("save dmg-acid2 at frame 90 (a)");

    emu.load_state(&saved_30)
        .expect("restore dmg-acid2 frame 30");
    audio.clear();
    for _ in 0..59 {
        let _ = emu.run_frame(&mut audio);
        audio.clear();
    }
    let frame_90_b = *emu.run_frame(&mut audio);
    let state_90_b = emu.save_state().expect("save dmg-acid2 at frame 90 (b)");

    assert_eq!(frame_90_a, frame_90_b);
    assert_eq!(frame_90_a, expected);
    assert_eq!(state_90_a, state_90_b);
}
