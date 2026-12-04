use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use jni::objects::{JByteArray, JClass, JIntArray};
use jni::sys::{jboolean, jbyteArray, jfloatArray, jint, jlong, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;

use crate::emulator::Emulator;
use crate::joypad::Button;
use crate::ppu::FRAME_PIXELS;

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn set_last_error(msg: impl Into<String>) {
    LAST_ERROR.with(|cell| {
        *cell.borrow_mut() = msg.into();
    });
}

fn take_last_error() -> String {
    LAST_ERROR.with(|cell| cell.borrow().clone())
}

const BUTTON_ORDER: [Button; 8] = [
    Button::Right,  // bit 0
    Button::Left,   // bit 1
    Button::Up,     // bit 2
    Button::Down,   // bit 3
    Button::A,      // bit 4
    Button::B,      // bit 5
    Button::Select, // bit 6
    Button::Start,  // bit 7
];

/// Stateful wrapper owned behind an opaque JNI handle (`jlong`).
struct AndroidSession {
    emulator: Emulator,
    rom_bytes: Vec<u8>,
    sample_rate: u32,
    audio_scratch: Vec<f32>,
}

impl AndroidSession {
    fn new(rom_bytes: Vec<u8>, sample_rate: u32) -> Result<Self, String> {
        let sr = sample_rate.max(8_000);
        let emulator = Emulator::from_rom(rom_bytes.clone(), sr).map_err(|e| e.to_string())?;
        Ok(Self {
            emulator,
            rom_bytes,
            sample_rate: sr,
            audio_scratch: Vec::with_capacity(2048),
        })
    }

    fn reset(&mut self) -> Result<(), String> {
        self.emulator = Emulator::from_rom(self.rom_bytes.clone(), self.sample_rate)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn set_buttons_mask(&mut self, mask: u8) {
        for (bit, &btn) in BUTTON_ORDER.iter().enumerate() {
            let pressed = ((mask >> bit) & 1) != 0;
            self.emulator.set_button(btn, pressed);
        }
    }

    fn step_frame_slices(&mut self) -> (&[i32], &[f32]) {
        self.audio_scratch.clear();
        let fb = self.emulator.run_frame(&mut self.audio_scratch);
        // SAFETY: `u32` and `i32` have identical size, alignment, and two's-complement bit layout.
        let fb_i32 = unsafe { std::slice::from_raw_parts(fb.as_ptr().cast::<i32>(), FRAME_PIXELS) };
        (fb_i32, &self.audio_scratch)
    }
}

/// # Safety
/// `handle` must be a non-zero pointer previously returned by `nativeCreate` and not yet destroyed.
unsafe fn with_session_mut<R>(
    handle: jlong,
    f: impl FnOnce(&mut AndroidSession) -> R,
) -> Option<R> {
    if handle == 0 {
        set_last_error("null emulator session handle");
        return None;
    }
    let ptr = handle as *mut AndroidSession;
    // SAFETY: Caller guarantees handle validity on the UI/emulation thread.
    let session = unsafe { &mut *ptr };
    match catch_unwind(AssertUnwindSafe(|| f(session))) {
        Ok(res) => Some(res),
        Err(_) => {
            set_last_error("internal panic in Rust emulator core");
            None
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeCreate<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    rom_bytes: JByteArray<'local>,
    sample_rate: jint,
) -> jlong {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let bytes = env
            .convert_byte_array(&rom_bytes)
            .map_err(|e| format!("JNI byte array read failed: {e}"))?;
        let session = AndroidSession::new(bytes, sample_rate.max(8_000) as u32)?;
        Ok::<jlong, String>(Box::into_raw(Box::new(session)) as jlong)
    }));

    match result {
        Ok(Ok(handle)) => {
            set_last_error("");
            handle
        }
        Ok(Err(err)) => {
            set_last_error(err);
            0
        }
        Err(_) => {
            set_last_error("panic while initializing ROM");
            0
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeLastError<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let msg = take_last_error();
    match env.new_string(msg) {
        Ok(s) => s.into_raw(),
        Err(_) => ptr::null_mut(),
    }
}

/// # Safety
/// `handle` must be 0 or a valid pointer returned by `nativeCreate`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeRomHash(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) -> jlong {
    // SAFETY: `handle` comes from `EmulatorBridge` owning the session lifecycle.
    unsafe { with_session_mut(handle, |s| s.emulator.rom_hash() as jlong).unwrap_or(0) }
}

/// # Safety
/// `handle` must be 0 or a valid pointer returned by `nativeCreate`, called at most once.
#[no_mangle]
pub unsafe extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeDestroy(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) {
    if handle != 0 {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: Reclaims Box allocated in `nativeCreate`.
            unsafe { drop(Box::from_raw(handle as *mut AndroidSession)) };
        }));
    }
}

/// # Safety
/// `handle` must be 0 or a valid pointer returned by `nativeCreate`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeReset(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
) -> jboolean {
    // SAFETY: `handle` is owned by `EmulatorBridge`.
    let res = unsafe { with_session_mut(handle, |s| s.reset()) };
    match res {
        Some(Ok(())) => JNI_TRUE,
        Some(Err(err)) => {
            set_last_error(err);
            JNI_FALSE
        }
        None => JNI_FALSE,
    }
}

/// # Safety
/// `handle` must be 0 or a valid pointer returned by `nativeCreate`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeSetButtons(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    handle: jlong,
    mask: jint,
) {
    // SAFETY: `handle` is owned by `EmulatorBridge`.
    let _ = unsafe { with_session_mut(handle, |s| s.set_buttons_mask(mask as u8)) };
}

/// # Safety
/// `handle` must be 0 or a valid pointer returned by `nativeCreate`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeStepFrame<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    out_pixels: JIntArray<'local>,
) -> jfloatArray {
    // SAFETY: `handle` is owned by `EmulatorBridge`.
    let stepped = unsafe {
        with_session_mut(handle, |session| {
            let (fb_i32, audio) = session.step_frame_slices();
            let _ = env.set_int_array_region(&out_pixels, 0, fb_i32);

            match env.new_float_array(audio.len() as jint) {
                Ok(arr) => {
                    let _ = env.set_float_array_region(&arr, 0, audio);
                    arr.into_raw()
                }
                Err(_) => ptr::null_mut(),
            }
        })
    };
    stepped.unwrap_or(ptr::null_mut())
}

/// # Safety
/// `handle` must be 0 or a valid pointer returned by `nativeCreate`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeSaveState<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jbyteArray {
    // SAFETY: `handle` is owned by `EmulatorBridge`.
    let saved = unsafe {
        with_session_mut(handle, |session| match session.emulator.save_state() {
            Ok(bytes) => env
                .byte_array_from_slice(&bytes)
                .map(|b| b.into_raw())
                .unwrap_or(ptr::null_mut()),
            Err(err) => {
                set_last_error(err.to_string());
                ptr::null_mut()
            }
        })
    };
    saved.unwrap_or(ptr::null_mut())
}

/// # Safety
/// `handle` must be 0 or a valid pointer returned by `nativeCreate`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeLoadState<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    state_bytes: JByteArray<'local>,
) -> jboolean {
    let Ok(bytes) = env.convert_byte_array(&state_bytes) else {
        set_last_error("failed reading state byte array");
        return JNI_FALSE;
    };

    // SAFETY: `handle` is owned by `EmulatorBridge`.
    let loaded = unsafe {
        with_session_mut(handle, |session| {
            match session.emulator.load_state(&bytes) {
                Ok(()) => JNI_TRUE,
                Err(err) => {
                    set_last_error(err.to_string());
                    JNI_FALSE
                }
            }
        })
    };
    loaded.unwrap_or(JNI_FALSE)
}

/// # Safety
/// `handle` must be 0 or a valid pointer returned by `nativeCreate`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeGetSram<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jbyteArray {
    // SAFETY: `handle` is owned by `EmulatorBridge`.
    let sram = unsafe {
        with_session_mut(handle, |session| {
            let bytes = session.emulator.sram();
            if bytes.is_empty() {
                ptr::null_mut()
            } else {
                env.byte_array_from_slice(bytes)
                    .map(|b| b.into_raw())
                    .unwrap_or(ptr::null_mut())
            }
        })
    };
    sram.unwrap_or(ptr::null_mut())
}

/// # Safety
/// `handle` must be 0 or a valid pointer returned by `nativeCreate`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_dmg_emulator_EmulatorBridge_nativeLoadSram<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    sram_bytes: JByteArray<'local>,
) {
    let Ok(bytes) = env.convert_byte_array(&sram_bytes) else {
        return;
    };
    // SAFETY: `handle` is owned by `EmulatorBridge`.
    let _ = unsafe {
        with_session_mut(handle, |session| {
            session.emulator.load_sram(&bytes);
        })
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_session_steps_opaque_argb_pixels_buttons_reset_and_save_state() {
        let mut rom = vec![0u8; 0x8000];
        // Simple loop incrementing SCX every instruction: LDH A,(SCX); INC A; LDH (SCX),A; JR -7
        rom[0x0100..0x0107].copy_from_slice(&[0xF0, 0x43, 0x3C, 0xE0, 0x43, 0x18, 0xF9]);

        let mut session = AndroidSession::new(rom, 48_000).expect("valid session");

        session.set_buttons_mask(0b0011_0001); // Right + A + B pressed
        let (pixels, samples) = session.step_frame_slices();
        assert_eq!(pixels.len(), FRAME_PIXELS);
        assert!(!samples.is_empty());
        // Every ARGB_8888 pixel must have 0xFF opaque alpha channel
        assert!(pixels.iter().all(|&px| ((px as u32) >> 24) == 0xFF));

        let saved = session.emulator.save_state().unwrap();
        session.reset().expect("reset succeeds");
        session
            .emulator
            .load_state(&saved)
            .expect("load state after reset");
    }
}
