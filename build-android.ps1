$ErrorActionPreference = "Stop"

$env:JAVA_HOME = "$env:LOCALAPPDATA\Android\jdk-17.0.21.1+2"
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:ANDROID_NDK_HOME = "$env:ANDROID_HOME\ndk\26.3.11579264"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:JAVA_HOME\bin;$env:ANDROID_HOME\platform-tools;$env:PATH"

$jniDir = Join-Path $PSScriptRoot "android\app\src\main\jniLibs"
if (Test-Path $jniDir) { Remove-Item -Recurse -Force $jniDir }

Write-Host "==> Compiling Rust core (arm64-v8a) via cargo-ndk..."
cargo ndk -t arm64-v8a -o $jniDir build --release --no-default-features --features android

Push-Location (Join-Path $PSScriptRoot "android")
try {
    Write-Host "==> Assembling signed Android APK..."
    .\gradlew.bat assembleRelease
} finally {
    Pop-Location
}

$apkOut = Join-Path $PSScriptRoot "gameboy-dmg-emulator.apk"
Copy-Item -Force (Join-Path $PSScriptRoot "android\app\build\outputs\apk\release\app-release.apk") $apkOut
Write-Host "==> Ready: $apkOut"
