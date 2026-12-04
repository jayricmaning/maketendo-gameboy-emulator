use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

use crate::emulator::Emulator;
use crate::joypad::Button;
use crate::ppu::{FRAME_PIXELS, SCREEN_HEIGHT, SCREEN_WIDTH};

const DEFAULT_SCALE: u32 = 4;
const DEFAULT_SAMPLE_RATE: u32 = 48_000;
/// Exact DMG frame interval: `70,224 / 4,194,304` s ≈ 16.742706 ms (59.7275 Hz).
const FRAME_DURATION: Duration = Duration::from_nanos(16_742_706);
const BORDER_COLOR: u32 = 0x000A_180A;

struct AudioOutput {
    sample_rate: u32,
    producer: HeapProd<f32>,
    _stream: Option<Stream>,
}

impl AudioOutput {
    fn init() -> Self {
        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            eprintln!("audio warning: no default output device found; running muted");
            return Self::muted();
        };
        let Ok(supported_cfg) = device.default_output_config() else {
            eprintln!("audio warning: failed querying output config; running muted");
            return Self::muted();
        };

        let sample_rate = supported_cfg.sample_rate().0;
        let channels = supported_cfg.channels() as usize;
        let sample_format = supported_cfg.sample_format();
        let config: StreamConfig = supported_cfg.into();

        // ~80 ms stereo SPSC ring buffer to absorb OS scheduling jitter without audible lag.
        let ring_len = ((sample_rate as usize) / 12).max(2048) * 2;
        let (producer, consumer) = HeapRb::<f32>::new(ring_len).split();

        let stream_res = match sample_format {
            SampleFormat::F32 => build_stream::<f32>(&device, &config, channels, consumer, |s| s),
            SampleFormat::I16 => build_stream::<i16>(&device, &config, channels, consumer, |s| {
                (s.clamp(-1.0, 1.0) * (i16::MAX as f32)) as i16
            }),
            SampleFormat::U16 => build_stream::<u16>(&device, &config, channels, consumer, |s| {
                (((s.clamp(-1.0, 1.0) + 1.0) * 0.5) * (u16::MAX as f32)) as u16
            }),
            _ => {
                eprintln!(
                    "audio warning: unsupported sample format {sample_format:?}; running muted"
                );
                return Self::muted();
            }
        };

        match stream_res {
            Ok(stream) => {
                if let Err(err) = stream.play() {
                    eprintln!(
                        "audio warning: failed starting output stream ({err}); running muted"
                    );
                    Self::muted()
                } else {
                    Self {
                        sample_rate,
                        producer,
                        _stream: Some(stream),
                    }
                }
            }
            Err(err) => {
                eprintln!("audio warning: failed building output stream ({err}); running muted");
                Self::muted()
            }
        }
    }

    fn muted() -> Self {
        let (producer, _consumer) = HeapRb::<f32>::new(2048).split();
        Self {
            sample_rate: DEFAULT_SAMPLE_RATE,
            producer,
            _stream: None,
        }
    }

    fn push_stereo_samples(&mut self, samples: &[f32]) {
        if self._stream.is_none() || samples.is_empty() {
            return;
        }
        // Keep stereo L/R pairs aligned by pushing an even number of f32 values.
        let vacant = self.producer.vacant_len() & !1;
        let count = samples.len().min(vacant) & !1;
        if count > 0 {
            let _ = self.producer.push_slice(&samples[..count]);
        }
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    channels: usize,
    mut consumer: HeapCons<f32>,
    mut from_f32: impl FnMut(f32) -> T + Send + 'static,
) -> Result<Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample,
{
    let err_fn = |err| eprintln!("audio stream error: {err}");
    device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let ch = channels.max(1);
            for frame in data.chunks_mut(ch) {
                let (l, r) = if consumer.occupied_len() >= 2 {
                    (
                        consumer.try_pop().unwrap_or(0.0),
                        consumer.try_pop().unwrap_or(0.0),
                    )
                } else {
                    (0.0, 0.0)
                };

                if ch == 1 {
                    frame[0] = from_f32((l + r) * 0.5);
                } else {
                    frame[0] = from_f32(l);
                    frame[1] = from_f32(r);
                    for extra in &mut frame[2..] {
                        *extra = from_f32(0.0);
                    }
                }
            }
        },
        err_fn,
        None,
    )
}

struct App {
    window: Option<Arc<Window>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
    audio: AudioOutput,
    emulator: Option<Emulator>,
    rom_path: Option<PathBuf>,
    sav_path: Option<PathBuf>,
    frame_fb: Box<[u32; FRAME_PIXELS]>,
    audio_scratch: Vec<f32>,
    next_frame_at: Instant,
    initial_rom: Option<PathBuf>,
}

impl App {
    fn new(initial_rom: Option<PathBuf>) -> Self {
        let mut frame_fb = Box::new([0u32; FRAME_PIXELS]);
        render_standby_screen(&mut frame_fb);
        Self {
            window: None,
            surface: None,
            audio: AudioOutput::init(),
            emulator: None,
            rom_path: None,
            sav_path: None,
            frame_fb,
            audio_scratch: Vec::with_capacity(2048),
            next_frame_at: Instant::now() + FRAME_DURATION,
            initial_rom,
        }
    }

    fn set_title(&self, msg: &str) {
        if let Some(win) = &self.window {
            win.set_title(msg);
        }
    }

    fn load_rom_from_path(&mut self, path: PathBuf) {
        self.save_sram_to_disk();

        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(err) => {
                self.set_title(&format!("DMG Emulator — Failed reading file: {err}"));
                return;
            }
        };

        match Emulator::from_rom(bytes, self.audio.sample_rate) {
            Ok(mut emu) => {
                let sav_path = path.with_extension("sav");
                if let Ok(sram) = fs::read(&sav_path) {
                    emu.load_sram(&sram);
                }

                let title = format!(
                    "DMG Emulator — {} (F5: Save, F9: Load)",
                    path.file_name().and_then(|s| s.to_str()).unwrap_or("ROM")
                );
                self.emulator = Some(emu);
                self.rom_path = Some(path);
                self.sav_path = Some(sav_path);
                self.next_frame_at = Instant::now();
                self.set_title(&title);
            }
            Err(err) => {
                self.set_title(&format!("DMG Emulator — Invalid ROM: {err}"));
            }
        }
    }

    fn save_sram_to_disk(&self) {
        let (Some(emu), Some(sav_path)) = (&self.emulator, &self.sav_path) else {
            return;
        };
        let sram = emu.sram();
        if !sram.is_empty() {
            let _ = fs::write(sav_path, sram);
        }
    }

    fn close_rom(&mut self) {
        self.save_sram_to_disk();
        self.emulator = None;
        self.rom_path = None;
        self.sav_path = None;
        render_standby_screen(&mut self.frame_fb);
        self.set_title("DMG Emulator — Drop a .gb ROM file to play");
        if let Some(win) = &self.window {
            win.request_redraw();
        }
    }

    fn save_state_to_disk(&mut self) {
        let (Some(emu), Some(rom_path)) = (&self.emulator, &self.rom_path) else {
            return;
        };
        let state_bytes = match emu.save_state() {
            Ok(b) => b,
            Err(err) => {
                let title = format!("DMG Emulator — Save failed: {err}");
                self.set_title(&title);
                return;
            }
        };

        let dst = save_state_path_for(rom_path);
        let tmp = dst.with_extension("ss.tmp");
        if let Err(err) = fs::write(&tmp, &state_bytes).and_then(|()| fs::rename(&tmp, &dst)) {
            let _ = fs::remove_file(&tmp);
            let title = format!("DMG Emulator — Save write error: {err}");
            self.set_title(&title);
            return;
        }

        let title = format!(
            "DMG Emulator — {} [State Saved]",
            rom_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("ROM")
        );
        self.set_title(&title);
    }

    fn load_state_from_disk(&mut self) {
        let (Some(emu), Some(rom_path)) = (&mut self.emulator, &self.rom_path) else {
            return;
        };
        let src = save_state_path_for(rom_path);
        let bytes = match fs::read(&src) {
            Ok(b) => b,
            Err(err) => {
                let title = format!("DMG Emulator — No save state ({err})");
                self.set_title(&title);
                return;
            }
        };

        let name = rom_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("ROM")
            .to_owned();
        let title = match emu.load_state(&bytes) {
            Ok(()) => format!("DMG Emulator — {name} [State Loaded]"),
            Err(err) => format!("DMG Emulator — Load failed: {err}"),
        };
        self.set_title(&title);
    }

    fn present_frame(&mut self) {
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else {
            return;
        };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return; // Window is minimized (0x0 on Win32)
        };

        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };

        scale_nearest_letterbox(
            &self.frame_fb,
            &mut buffer,
            w.get() as usize,
            h.get() as usize,
        );
        let _ = buffer.present();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let attrs = Window::default_attributes()
            .with_title("DMG Emulator — Drop a .gb ROM file to play")
            .with_inner_size(LogicalSize::new(
                (SCREEN_WIDTH as u32) * DEFAULT_SCALE,
                (SCREEN_HEIGHT as u32) * DEFAULT_SCALE,
            ));

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                eprintln!("fatal: failed creating window: {err}");
                event_loop.exit();
                return;
            }
        };

        let context = match Context::new(Arc::clone(&window)) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("fatal: failed creating softbuffer context: {err}");
                event_loop.exit();
                return;
            }
        };

        let surface = match Surface::new(&context, Arc::clone(&window)) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("fatal: failed creating window surface: {err}");
                event_loop.exit();
                return;
            }
        };

        self.window = Some(window);
        self.surface = Some(surface);

        if let Some(initial) = self.initial_rom.take() {
            self.load_rom_from_path(initial);
        }
        self.present_frame();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                self.save_sram_to_disk();
                event_loop.exit();
            }
            WindowEvent::DroppedFile(path) => self.load_rom_from_path(path),
            WindowEvent::Resized(_) | WindowEvent::RedrawRequested => self.present_frame(),
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(code),
                        state,
                        repeat,
                        ..
                    },
                ..
            } => {
                let pressed = state == ElementState::Pressed;
                if let Some(btn) = map_keycode_to_button(code) {
                    if let Some(emu) = &mut self.emulator {
                        emu.set_button(btn, pressed);
                    }
                } else if pressed && !repeat {
                    match code {
                        KeyCode::F5 => self.save_state_to_disk(),
                        KeyCode::F9 => self.load_state_from_disk(),
                        KeyCode::Escape => self.close_rom(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if now >= self.next_frame_at {
            if let Some(emu) = &mut self.emulator {
                self.audio_scratch.clear();
                let fb = emu.run_frame(&mut self.audio_scratch);
                self.frame_fb.copy_from_slice(fb);
                self.audio.push_stereo_samples(&self.audio_scratch);
                if let Some(win) = &self.window {
                    win.request_redraw();
                }
            }

            self.next_frame_at += FRAME_DURATION;
            if now > self.next_frame_at + Duration::from_millis(100) {
                self.next_frame_at = now + FRAME_DURATION;
            }
        }

        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame_at));
    }
}

/// Launches the native Win32 DMG emulator window, audio stream, and event loop.
pub fn run() -> Result<(), Box<dyn Error>> {
    let initial_rom = std::env::args_os().nth(1).map(PathBuf::from);
    let event_loop = EventLoop::new()?;
    let mut app = App::new(initial_rom);
    event_loop.run_app(&mut app)?;
    Ok(())
}

fn map_keycode_to_button(code: KeyCode) -> Option<Button> {
    match code {
        KeyCode::ArrowUp => Some(Button::Up),
        KeyCode::ArrowDown => Some(Button::Down),
        KeyCode::ArrowLeft => Some(Button::Left),
        KeyCode::ArrowRight => Some(Button::Right),
        KeyCode::KeyZ => Some(Button::A),
        KeyCode::KeyX => Some(Button::B),
        KeyCode::KeyA => Some(Button::Start),
        KeyCode::KeyS => Some(Button::Select),
        _ => None,
    }
}

fn save_state_path_for(rom_path: &Path) -> PathBuf {
    let mut os: OsString = rom_path.as_os_str().to_owned();
    os.push(".ss");
    PathBuf::from(os)
}

fn scale_nearest_letterbox(src: &[u32; FRAME_PIXELS], dst: &mut [u32], dst_w: usize, dst_h: usize) {
    if dst_w == 0 || dst_h == 0 {
        return;
    }

    // Preserve exact 160:144 (10:9) aspect ratio inside arbitrary window dimensions.
    let (view_w, view_h) = if dst_w * SCREEN_HEIGHT <= dst_h * SCREEN_WIDTH {
        (dst_w, (dst_w * SCREEN_HEIGHT) / SCREEN_WIDTH)
    } else {
        ((dst_h * SCREEN_WIDTH) / SCREEN_HEIGHT, dst_h)
    };
    let view_w = view_w.max(1);
    let view_h = view_h.max(1);
    let off_x = (dst_w - view_w) / 2;
    let off_y = (dst_h - view_h) / 2;

    if view_w != dst_w || view_h != dst_h {
        dst.fill(BORDER_COLOR);
    }

    for y in 0..view_h {
        let sy = (y * SCREEN_HEIGHT) / view_h;
        let src_row = &src[sy * SCREEN_WIDTH..(sy + 1) * SCREEN_WIDTH];
        let dst_row_start = (off_y + y) * dst_w + off_x;
        let dst_row = &mut dst[dst_row_start..dst_row_start + view_w];
        for (x, pixel) in dst_row.iter_mut().enumerate() {
            let sx = (x * SCREEN_WIDTH) / view_w;
            *pixel = src_row[sx];
        }
    }
}

fn render_standby_screen(fb: &mut [u32; FRAME_PIXELS]) {
    const LIGHT: u32 = 0x009B_BC0F;
    const MID: u32 = 0x008B_AC0F;
    const DARK: u32 = 0x000F_380F;

    fb.fill(LIGHT);
    // Crisp DMG frame border indicating active drop target
    for y in 6..SCREEN_HEIGHT - 6 {
        for x in 6..SCREEN_WIDTH - 6 {
            if y == 6 || y == SCREEN_HEIGHT - 7 || x == 6 || x == SCREEN_WIDTH - 7 {
                fb[y * SCREEN_WIDTH + x] = DARK;
            } else if y == 8 || y == SCREEN_HEIGHT - 9 || x == 8 || x == SCREEN_WIDTH - 9 {
                fb[y * SCREEN_WIDTH + x] = MID;
            }
        }
    }

    draw_pixel_text(fb, 32, 62, "DROP .GB ROM", DARK);
    draw_pixel_text(fb, 26, 76, "F5 SAVE F9 LOAD", MID);
}

fn draw_pixel_text(
    fb: &mut [u32; FRAME_PIXELS],
    start_x: usize,
    start_y: usize,
    text: &str,
    color: u32,
) {
    let mut cx = start_x;
    for ch in text.chars() {
        let glyph = glyph_5x5(ch);
        for (row, &bits) in glyph.iter().enumerate() {
            for col in 0..5usize {
                if ((bits >> (4 - col)) & 1) != 0 {
                    let px = cx + col;
                    let py = start_y + row;
                    if px < SCREEN_WIDTH && py < SCREEN_HEIGHT {
                        fb[py * SCREEN_WIDTH + px] = color;
                    }
                }
            }
        }
        cx += 8;
    }
}

const fn glyph_5x5(ch: char) -> [u8; 5] {
    match ch {
        'A' => [0b01110, 0b10001, 0b11111, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b11110, 0b10001, 0b11110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b11110, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b11110, 0b10000, 0b10000],
        'G' => [0b01111, 0b10000, 0b10011, 0b10001, 0b01111],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b11110, 0b10000, 0b10000],
        'R' => [0b11110, 0b10001, 0b11110, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b01110, 0b00001, 0b11110],
        'V' => [0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b11110],
        '9' => [0b01110, 0b10001, 0b01111, 0b00001, 0b01110],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100],
        _ => [0; 5],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_matches_dmg_controls() {
        assert_eq!(map_keycode_to_button(KeyCode::ArrowUp), Some(Button::Up));
        assert_eq!(
            map_keycode_to_button(KeyCode::ArrowDown),
            Some(Button::Down)
        );
        assert_eq!(
            map_keycode_to_button(KeyCode::ArrowLeft),
            Some(Button::Left)
        );
        assert_eq!(
            map_keycode_to_button(KeyCode::ArrowRight),
            Some(Button::Right)
        );
        assert_eq!(map_keycode_to_button(KeyCode::KeyZ), Some(Button::A));
        assert_eq!(map_keycode_to_button(KeyCode::KeyX), Some(Button::B));
        assert_eq!(map_keycode_to_button(KeyCode::KeyA), Some(Button::Start));
        assert_eq!(map_keycode_to_button(KeyCode::KeyS), Some(Button::Select));
        assert_eq!(map_keycode_to_button(KeyCode::F5), None);
        assert_eq!(map_keycode_to_button(KeyCode::F9), None);
    }

    #[test]
    fn save_state_path_appends_ss_extension() {
        let p = Path::new("C:\\roms\\tetris.gb");
        assert_eq!(
            save_state_path_for(p),
            PathBuf::from("C:\\roms\\tetris.gb.ss")
        );
    }

    #[test]
    fn nearest_letterbox_preserves_aspect_and_adds_bars() {
        let mut src = [0x0011_2233u32; FRAME_PIXELS];
        src[0] = 0x00AA_BBCC;
        // Wide 400x144 target -> 160x144 centered at off_x = (400 - 160) / 2 = 120
        let mut dst = vec![0u32; 400 * 144];
        scale_nearest_letterbox(&src, &mut dst, 400, 144);
        assert_eq!(dst[0], BORDER_COLOR);
        assert_eq!(dst[120], 0x00AA_BBCC);
        assert_eq!(dst[121], 0x0011_2233);
        assert_eq!(dst[399], BORDER_COLOR);
    }
}
