package com.dmg.emulator

object EmulatorBridge {
    const val BTN_RIGHT = 1 shl 0
    const val BTN_LEFT = 1 shl 1
    const val BTN_UP = 1 shl 2
    const val BTN_DOWN = 1 shl 3
    const val BTN_A = 1 shl 4
    const val BTN_B = 1 shl 5
    const val BTN_SELECT = 1 shl 6
    const val BTN_START = 1 shl 7

    init {
        System.loadLibrary("dmg_core")
    }

    @JvmStatic
    external fun nativeCreate(romBytes: ByteArray, sampleRate: Int): Long

    @JvmStatic
    external fun nativeLastError(): String

    @JvmStatic
    external fun nativeRomHash(handle: Long): Long

    @JvmStatic
    external fun nativeDestroy(handle: Long)

    @JvmStatic
    external fun nativeReset(handle: Long): Boolean

    @JvmStatic
    external fun nativeSetButtons(handle: Long, mask: Int)

    @JvmStatic
    external fun nativeStepFrame(handle: Long, outPixels: IntArray): FloatArray?

    @JvmStatic
    external fun nativeSaveState(handle: Long): ByteArray?

    @JvmStatic
    external fun nativeLoadState(handle: Long, stateBytes: ByteArray): Boolean

    @JvmStatic
    external fun nativeGetSram(handle: Long): ByteArray?

    @JvmStatic
    external fun nativeLoadSram(handle: Long, sramBytes: ByteArray)
}
