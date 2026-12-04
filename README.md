# Maketendo Game Boy (DMG) Emulator

A cross-platform, cycle-accurate Game Boy (DMG-01). Processor emulators written in 100% pure Rust. It runs as a native desktop application on Windows and as a standalone `.apk` on Android with a classic retro handheld touch interface.

> ⚠️ **Disclaimer:** This was built as a fun weekend project! I do not plan to update(might) , maintain, or continue developing it. It is provided completely "as is". It's fully open-source. Feel free to fork it, modify it, learn from it, and enjoy it!

## Features

- **Cycle-Accurate CPU & PPU**: Passes the rigorous `dmg-acid2` hardware rendering test (pixel-perfect) and all 11 Blargg `cpu_instrs` tests.
- **Full Audio (APU)**: Supports all 4 DMG sound channels (Pulse with Sweep, Pulse, Wave, and LFSR Noise) with low-latency stereo output.
- **Save States**: Instantly save and resume your progress.
- **Android App**: A fully native Android `.apk` featuring a hardware-accelerated "Maketendo" retro shell, multi-touch tactile controls, haptic feedback, and an integrated ROM file picker.
- **Deeply Modular**: The codebase is designed with clean boundaries (`bus`, `cpu`, `ppu`, `apu`, `timer`, `cartridge`, `joypad`), making it easy to read and test in isolation.

## Pre-compiled downloads

* Prebuilt binaries are available on the [**Releases Page**](https://github.com) for Windows (`gameboy-dmg-emulator.exe`) and Android (`gameboy-dmg-emulator.apk`).

## Controls

### Windows (Desktop)
- **D-Pad**: `Arrow Keys`
- **A Button**: `Z`
- **B Button**: `X`
- **Start**: `A`
- **Select**: `S`
- **Save State**: `F5`
- **Load State**: `F9`

*To load a game, simply drag and drop a `.gb` ROM file onto the emulator window.*

*Save state and load state using emulator*

### Android
- **Touch Controls**: Use the on-screen D-Pad and A/B buttons (supports multi-touch for running and jumping simultaneously).
- **Menu**: Tap the `≡ MENU` button (or tap the screen when idle) to open the ROM picker, access recent games, save/load states, or mute audio.

*Built-in game saves aren't available. Save stste and load state using emulator*

## Building from Source

### Windows (.exe)
You will need [Rust](https://rustup.rs/) installed.
```bash
cargo run --release
```
*(Or `cargo build --release` to generate the executable in `target/release/gameboy-dmg-emulator.exe`)*

### Android (.apk)
To build the Android app, you need Rust, the Android SDK/NDK, and `cargo-ndk`.

1. Install the `aarch64-linux-android` Rust target:
   ```bash
   rustup target add aarch64-linux-android
   cargo install cargo-ndk
   ```
2. Ensure you have JDK 17 and the Android SDK/NDK installed and your environment variables (`JAVA_HOME`, `ANDROID_HOME`, `ANDROID_NDK_HOME`) configured.
3. Run the included PowerShell build script:
   ```powershell
   .\build-android.ps1
   ```
This will compile the Rust core, assemble the Android UI via Gradle, and output a signed `gameboy-dmg-emulator.apk` in the root directory.

## Testing

The emulator includes a comprehensive test suite that runs against embedded JSON vectors and actual hardware test ROMs.

```bash
cargo test --release
```
*(Note: To run the hardware ROM tests, you must place the `gb-test-roms` and `dmg-acid2` ROMs in a `test-roms/` directory at the project root).*

## License

This project is licensed under the MIT License - see the [LICENSE](LICENSE) file for details. Free to share, modify, and distribute!
