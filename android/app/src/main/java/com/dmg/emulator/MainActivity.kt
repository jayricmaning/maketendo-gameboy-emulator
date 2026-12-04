package com.dmg.emulator

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.media.AudioManager
import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import android.view.Choreographer
import android.view.Gravity
import android.view.Menu
import android.view.View
import android.widget.FrameLayout
import android.widget.PopupMenu
import android.widget.Toast
import java.io.File

class MainActivity : Activity(), Choreographer.FrameCallback {

    companion object {
        private const val REQ_OPEN_ROM = 1001
        private const val DMG_FRAME_NS = 16_742_706L // 70,224 / 4,194,304 s (~59.7275 Hz)
        private const val PREFS_NAME = "dmg_prefs"
        private const val KEY_RECENT_PATHS = "recent_paths"
        private const val KEY_MUTED = "muted"
    }

    private lateinit var shellView: DmgShellView
    private lateinit var menuAnchor: View
    private lateinit var audioPlayer: AudioPlayer

    private var sessionHandle: Long = 0L
    private var currentRomFile: File? = null
    private val pixelBuffer = IntArray(160 * 144)

    private var loopRunning = false
    private var lastFrameNs = 0L
    private var accumNs = 0L

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        window.statusBarColor = 0xFF18191D.toInt()
        window.navigationBarColor = 0xFF18191D.toInt()

        val nativeRate = (getSystemService(Context.AUDIO_SERVICE) as? AudioManager)
            ?.getProperty(AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE)
            ?.toIntOrNull()
            ?: 48_000
        audioPlayer = AudioPlayer(nativeRate)
        audioPlayer.muted = prefs().getBoolean(KEY_MUTED, false)

        val root = FrameLayout(this)
        shellView = DmgShellView(this).apply {
            onMenuTapped = { ax, ay -> showEmulatorMenu(ax, ay) }
            onEmptyScreenTapped = { launchRomPicker() }
            onButtonsChanged = { mask ->
                if (sessionHandle != 0L) {
                    EmulatorBridge.nativeSetButtons(sessionHandle, mask)
                }
            }
        }
        menuAnchor = View(this)

        root.addView(
            shellView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
        )
        root.addView(menuAnchor, FrameLayout.LayoutParams(1, 1, Gravity.TOP or Gravity.START))
        setContentView(root)

        // Auto-load most recently played ROM if cached in internal storage
        val mostRecent = loadRecentList().firstOrNull { it.exists() }
        if (mostRecent != null) {
            bootRomFile(mostRecent, showToast = false)
        }
    }

    override fun onResume() {
        super.onResume()
        audioPlayer.resume()
        startEmulationLoop()
    }

    override fun onPause() {
        saveSram()
        stopEmulationLoop()
        shellView.releaseAllButtons()
        audioPlayer.pause()
        super.onPause()
    }

    override fun onDestroy() {
        stopEmulationLoop()
        if (sessionHandle != 0L) {
            EmulatorBridge.nativeDestroy(sessionHandle)
            sessionHandle = 0L
        }
        audioPlayer.release()
        super.onDestroy()
    }

    override fun doFrame(frameTimeNanos: Long) {
        if (!loopRunning) return

        if (lastFrameNs == 0L) {
            lastFrameNs = frameTimeNanos
        }
        val elapsed = (frameTimeNanos - lastFrameNs).coerceIn(0L, DMG_FRAME_NS * 3)
        lastFrameNs = frameTimeNanos
        accumNs += elapsed

        if (sessionHandle != 0L) {
            var stepped = 0
            while (accumNs >= DMG_FRAME_NS && stepped < 2) {
                accumNs -= DMG_FRAME_NS
                val audio = EmulatorBridge.nativeStepFrame(sessionHandle, pixelBuffer)
                audioPlayer.writeStereo(audio)
                stepped++
            }
            if (stepped > 0) {
                shellView.updateLcdPixels(pixelBuffer)
            }
        } else {
            accumNs = 0L
        }

        Choreographer.getInstance().postFrameCallback(this)
    }

    private fun startEmulationLoop() {
        if (loopRunning) return
        loopRunning = true
        lastFrameNs = 0L
        accumNs = 0L
        Choreographer.getInstance().postFrameCallback(this)
    }

    private fun stopEmulationLoop() {
        loopRunning = false
        Choreographer.getInstance().removeFrameCallback(this)
    }

    private fun showEmulatorMenu(anchorX: Float, anchorY: Float) {
        menuAnchor.translationX = anchorX
        menuAnchor.translationY = anchorY

        val popup = PopupMenu(this, menuAnchor)
        val menu = popup.menu
        val hasRom = sessionHandle != 0L

        menu.add(Menu.NONE, 1, 1, "Open ROM…")

        val recents = loadRecentList().filter { it.exists() }
        if (recents.isNotEmpty()) {
            val sub = menu.addSubMenu(Menu.NONE, 2, 2, "Recent ROMs")
            recents.forEachIndexed { idx, file ->
                sub.add(Menu.NONE, 100 + idx, idx, displayNameForCachedRom(file))
            }
        }

        menu.add(Menu.NONE, 3, 3, "Save State").isEnabled = hasRom
        val stateExists = hasRom && stateFileForCurrentRom()?.exists() == true
        menu.add(Menu.NONE, 4, 4, "Load State").isEnabled = stateExists
        menu.add(Menu.NONE, 5, 5, "Reset").isEnabled = hasRom
        menu.add(Menu.NONE, 7, 7, "Close Game").isEnabled = hasRom
        menu.add(Menu.NONE, 6, 6, "Mute Audio").apply {
            isCheckable = true
            isChecked = audioPlayer.muted
        }

        popup.setOnMenuItemClickListener { item ->
            when (item.itemId) {
                1 -> launchRomPicker()
                3 -> saveState()
                4 -> loadState()
                5 -> resetRom()
                7 -> closeGame()
                6 -> {
                    audioPlayer.muted = !audioPlayer.muted
                    prefs().edit().putBoolean(KEY_MUTED, audioPlayer.muted).apply()
                }

                in 100..109 -> {
                    val idx = item.itemId - 100
                    recents.getOrNull(idx)?.let { bootRomFile(it, showToast = true) }
                }
            }
            true
        }
        popup.show()
    }

    private fun launchRomPicker() {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            // Use */* so Android Downloads providers never grey out .gb files.
            type = "*/*"
        }
        try {
            startActivityForResult(intent, REQ_OPEN_ROM)
        } catch (err: Throwable) {
            toast("Unable to open file picker: ${err.message}")
        }
    }

    @Deprecated("Standard Android framework Activity result callback")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_OPEN_ROM && resultCode == RESULT_OK) {
            val uri = data?.data ?: return
            importAndBootUri(uri)
        }
    }

    private fun importAndBootUri(uri: Uri) {
        val rawName = queryDisplayName(uri) ?: "game.gb"
        val bytes = try {
            contentResolver.openInputStream(uri)?.use { it.readBytes() }
        } catch (err: Throwable) {
            toast("Failed reading ROM: ${err.message}")
            return
        }
        if (bytes == null || bytes.isEmpty()) {
            toast("Selected file is empty")
            return
        }

        // Validate by creating a native session BEFORE replacing any running game.
        val newHandle = EmulatorBridge.nativeCreate(bytes, audioPlayer.sampleRate)
        if (newHandle == 0L) {
            toast("Invalid ROM: ${EmulatorBridge.nativeLastError()}")
            return
        }

        val hashHex = java.lang.Long.toUnsignedString(EmulatorBridge.nativeRomHash(newHandle), 16)
            .padStart(16, '0')
        val safeName = rawName.replace(Regex("[^A-Za-z0-9._ -]"), "_").take(48)
        val romsDir = File(filesDir, "roms").apply { mkdirs() }
        val cachedFile = File(romsDir, "${hashHex}__${safeName}")
        try {
            cachedFile.writeBytes(bytes)
        } catch (_: Throwable) {
        }

        swapActiveSession(newHandle, cachedFile, displayNameForRaw(rawName))
        pushRecent(cachedFile)
    }

    private fun bootRomFile(file: File, showToast: Boolean) {
        val bytes = try {
            file.readBytes()
        } catch (err: Throwable) {
            if (showToast) toast("Failed reading ROM: ${err.message}")
            return
        }
        val newHandle = EmulatorBridge.nativeCreate(bytes, audioPlayer.sampleRate)
        if (newHandle == 0L) {
            if (showToast) toast("Invalid ROM: ${EmulatorBridge.nativeLastError()}")
            return
        }

        val title = displayNameForCachedRom(file)
        swapActiveSession(newHandle, file, title)
        pushRecent(file)
    }

    private fun swapActiveSession(newHandle: Long, file: File, title: String) {
        saveSram()
        if (sessionHandle != 0L) {
            EmulatorBridge.nativeDestroy(sessionHandle)
        }
        sessionHandle = newHandle
        currentRomFile = file

        val sramFile = sramFileForCurrentRom()
        if (sramFile?.exists() == true) {
            try {
                val bytes = sramFile.readBytes()
                EmulatorBridge.nativeLoadSram(sessionHandle, bytes)
            } catch (_: Throwable) {
            }
        }

        shellView.releaseAllButtons()
        shellView.romTitle = title
        shellView.isPoweredOn = true
        lastFrameNs = 0L
        accumNs = 0L
    }

    private fun closeGame() {
        saveSram()
        if (sessionHandle != 0L) {
            EmulatorBridge.nativeDestroy(sessionHandle)
            sessionHandle = 0L
        }
        currentRomFile = null
        shellView.releaseAllButtons()
        shellView.romTitle = "No Cartridge"
        shellView.isPoweredOn = false
        shellView.clearLcdToOlive()
        stopEmulationLoop()
    }

    private fun sramFileForCurrentRom(): File? {
        if (sessionHandle == 0L) return null
        val hashHex = java.lang.Long.toUnsignedString(EmulatorBridge.nativeRomHash(sessionHandle), 16)
            .padStart(16, '0')
        val dir = File(filesDir, "saves").apply { mkdirs() }
        return File(dir, "$hashHex.sav")
    }

    private fun saveSram() {
        if (sessionHandle == 0L) return
        val sram = EmulatorBridge.nativeGetSram(sessionHandle) ?: return
        if (sram.isEmpty()) return
        val file = sramFileForCurrentRom() ?: return
        try {
            file.writeBytes(sram)
        } catch (_: Throwable) {
        }
    }

    private fun saveState() {
        if (sessionHandle == 0L) return
        val dst = stateFileForCurrentRom() ?: return
        val stateBytes = EmulatorBridge.nativeSaveState(sessionHandle)
        if (stateBytes == null) {
            toast("Save failed: ${EmulatorBridge.nativeLastError()}")
            return
        }

        val tmp = File(dst.parentFile, "${dst.name}.tmp")
        try {
            tmp.writeBytes(stateBytes)
            if (!tmp.renameTo(dst)) {
                dst.writeBytes(stateBytes)
                tmp.delete()
            }
            toast("State saved")
        } catch (err: Throwable) {
            tmp.delete()
            toast("Save error: ${err.message}")
        }
    }

    private fun loadState() {
        if (sessionHandle == 0L) return
        val src = stateFileForCurrentRom() ?: return
        if (!src.exists()) {
            toast("No save state found")
            return
        }
        val bytes = try {
            src.readBytes()
        } catch (err: Throwable) {
            toast("Load error: ${err.message}")
            return
        }

        if (EmulatorBridge.nativeLoadState(sessionHandle, bytes)) {
            toast("State loaded")
        } else {
            toast("Load failed: ${EmulatorBridge.nativeLastError()}")
        }
    }

    private fun resetRom() {
        if (sessionHandle == 0L) return
        if (EmulatorBridge.nativeReset(sessionHandle)) {
            shellView.releaseAllButtons()
            toast("Game reset")
        } else {
            toast("Reset failed: ${EmulatorBridge.nativeLastError()}")
        }
    }

    private fun stateFileForCurrentRom(): File? {
        if (sessionHandle == 0L) return null
        val hashHex = java.lang.Long.toUnsignedString(EmulatorBridge.nativeRomHash(sessionHandle), 16)
            .padStart(16, '0')
        val dir = File(filesDir, "states").apply { mkdirs() }
        return File(dir, "$hashHex.ss")
    }

    private fun queryDisplayName(uri: Uri): String? {
        return try {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                ?.use { cursor ->
                    if (cursor.moveToFirst()) cursor.getString(0) else null
                }
        } catch (_: Throwable) {
            uri.lastPathSegment
        }
    }

    private fun displayNameForRaw(name: String): String =
        name.removeSuffix(".gb").removeSuffix(".GB")

    private fun displayNameForCachedRom(file: File): String {
        val raw = file.name.substringAfter("__", file.name)
        return displayNameForRaw(raw)
    }

    private fun prefs() = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    private fun loadRecentList(): List<File> {
        val joined = prefs().getString(KEY_RECENT_PATHS, "") ?: ""
        if (joined.isBlank()) return emptyList()
        return joined.split('\n').filter { it.isNotBlank() }.map { File(it) }
    }

    private fun pushRecent(file: File) {
        val updated = (listOf(file) + loadRecentList().filter { it.absolutePath != file.absolutePath })
            .filter { it.exists() }
            .take(5)
        prefs().edit()
            .putString(KEY_RECENT_PATHS, updated.joinToString("\n") { it.absolutePath })
            .apply()
    }

    private fun toast(msg: String) {
        Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
    }
}
