# Android DMG-01 Handheld APK Design Spec

## Goal
Package the existing Rust Game Boy DMG emulator as a sideloadable Android `.apk` (`arm64-v8a`) featuring a portrait DMG-01 handheld shell overlay, multi-touch tactile controls with haptics, low-latency audio, and a compact menu with Android's system file picker and per-ROM save states—without altering the pure-Rust emulator core or breaking the Windows desktop `.exe`.

## Architecture & Cargo Feature Split

- **`Cargo.toml` targets & features**:
  - `crate-type = ["rlib", "cdylib"]` so Cargo produces both the Rust library/binary on Windows and `libgameboy_dmg_emulator.so` for Android.
  - `default = ["desktop"]`: enables `winit`, `softbuffer`, `cpal`, and `ringbuf` (`src/platform.rs` and `src/main.rs`). Running `cargo build --release` on Windows remains unchanged.
  - `android = ["dep:jni"]`: compiles `src/android_jni.rs` with `--no-default-features --features android`, linking only `serde`, `postcard`, `jni`, and the core modules (`bus`, `cpu`, `cartridge`, `timer`, `joypad`, `ppu`, `apu`, `interconnect`, `emulator`).
- **Pixel format & ROM hash**:
  - Update `DMG_PALETTE` in `src/emulator.rs` from `0x00RRGGBB` to `0xFFRRGGBB` (opaque alpha) and add `Emulator::rom_hash(&self) -> u64`. `softbuffer` ignores the top 8 bits (`0xFF` vs `0x00`), while Android `Bitmap.Config.ARGB_8888` requires `0xFF` alpha for opaque rendering.

## Components & Interfaces

### 1. `src/android_jni.rs` (Rust JNI Bridge)
- Owns `AndroidSession { emulator: Emulator, rom_bytes: Vec<u8>, sample_rate: u32, audio_scratch: Vec<f32> }` behind an opaque `jlong` pointer.
- Catches Rust panics at every JNI boundary via `std::panic::catch_unwind` and records human-readable errors in a thread-local string.
- Exposes 9 JNI functions to `com.dmg.emulator.EmulatorBridge`:
  - `nativeCreate(romBytes: ByteArray, sampleRate: Int): Long` (returns `0` on error)
  - `nativeLastError(): String`
  - `nativeRomHash(handle: Long): Long`
  - `nativeDestroy(handle: Long)`
  - `nativeReset(handle: Long): Boolean`
  - `nativeSetButtons(handle: Long, mask: Int)` (bit `0..7` = `Right, Left, Up, Down, A, B, Select, Start`)
  - `nativeStepFrame(handle: Long, outPixels: IntArray): FloatArray` (writes 23,040 `0xFFRRGGBB` pixels into `outPixels` and returns interleaved stereo `f32` PCM samples)
  - `nativeSaveState(handle: Long): ByteArray?`
  - `nativeLoadState(handle: Long, stateBytes: ByteArray): Boolean`

### 2. `android/` Gradle Project (`com.dmg.emulator`)
- **`EmulatorBridge.kt`**: `external fun` declarations loading `System.loadLibrary("gameboy_dmg_emulator")`.
- **`AudioPlayer.kt`**: Low-latency Android `AudioTrack` (`ENCODING_PCM_FLOAT`, `CHANNEL_OUT_STEREO`, `PERFORMANCE_MODE_LOW_LATENCY`, `TRANSFER_MODE_STREAM`) using non-blocking writes (`WRITE_NON_BLOCKING`) capped to ~80 ms buffer depth, plus a `muted: Boolean` flag.
- **`DmgShellView.kt`**: Portrait hardware-accelerated custom `View`:
  - Top utility bar displaying active ROM name and `≡ MENU` tap target.
  - Upper shell: Classic DMG-01 warm-grey casing (`#C4C1B7`), dark lens bezel (`#575965`) with chamfered bottom-right corner, `"DOT MATRIX WITH STEREO SOUND"` header stripe, glowing red `BATTERY` LED, and centered nearest-neighbor `160 × 144` LCD `Bitmap`. Tapping the LCD while idle triggers `onRequestOpenRom`.
  - Lower shell: Recessed cross D-pad (8-way radial thumb zone supporting thumb sliding and diagonals), angled magenta **B** and **A** circular buttons (independent multi-touch hit-testing), slanted rubber **SELECT** and **START** pills, and 6 diagonal speaker slots.
  - Visual & haptic feedback: Pressed controls shift `2dp` down, darken, and fire `HapticFeedbackConstants.KEYBOARD_TAP` on press transitions.
- **`MainActivity.kt`**:
  - Locks orientation to portrait and runs a `Choreographer.FrameCallback` loop accumulating elapsed nanoseconds in `16,742,706 ns` (`59.7275 Hz`) steps (clamped to max 2 catch-up steps after frame stalls).
  - Pauses emulation + `AudioPlayer` in `onPause()` and resumes in `onResume()`; frees native handle in `onDestroy()`.
  - Popup menu on `≡ MENU`:
    1. **Open ROM…** (`ActivityResultContracts.OpenDocument` with `*/*` filter so `.gb` files in `Downloads` are always selectable).
    2. **Recent ROMs** submenu (up to 5 cached copies in `filesDir/roms/`, auto-booting the most recent ROM on cold start).
    3. **Save State** (`filesDir/states/<rom_hash_hex>.ss`, atomic `.tmp` rename + Toast).
    4. **Load State** (`filesDir/states/<rom_hash_hex>.ss` + Toast).
    5. **Reset** (`nativeReset`).
    6. **Mute Audio** (checkable item).

## Build Toolchain & Verification Milestones

1. **Toolchain installation (CLI)**:
   - Eclipse Temurin JDK 17 via `winget`.
   - Android Command-Line Tools in `%LOCALAPPDATA%\Android\Sdk` (`platform-tools`, `platforms;android-34`, `build-tools;34.0.0`, `ndk;26.3.11579264`).
   - `rustup target add aarch64-linux-android` and `cargo install cargo-ndk`.
2. **Verification**:
   - **Desktop regression**: `cargo test --release` (including `dmg-acid2` pixel-exact check with updated `0xFFRRGGBB` palette) and `cargo build --release` succeed with 0 warnings.
   - **JNI bridge unit tests**: `cargo test --no-default-features --features android` verifies session lifecycle, 8-bit button mask application, `0xFFRRGGBB` pixel buffer fill, and save/load state round-trip.
   - **Android NDK + Gradle APK build**: `cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build --release --no-default-features --features android` followed by `gradlew.bat assembleDebug` produces a signed, installable `android/app/build/outputs/apk/debug/app-debug.apk`.
