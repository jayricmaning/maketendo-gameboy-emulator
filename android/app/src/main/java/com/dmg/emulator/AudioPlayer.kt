package com.dmg.emulator

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import kotlin.math.max

class AudioPlayer(val sampleRate: Int) {
    private var track: AudioTrack? = null
    var muted: Boolean = false
        set(value) {
            field = value
            if (value) {
                track?.pause()
                track?.flush()
            } else {
                track?.play()
            }
        }

    init {
        try {
            val minBuf = AudioTrack.getMinBufferSize(
                sampleRate,
                AudioFormat.CHANNEL_OUT_STEREO,
                AudioFormat.ENCODING_PCM_FLOAT
            )
            // ~85 ms stereo float buffer to absorb Choreographer jitter without audible lag.
            val targetBytes = (sampleRate / 12) * 2 * 4
            val bufferBytes = max(minBuf, targetBytes)

            val built = AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_GAME)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build()
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setSampleRate(sampleRate)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                        .setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
                        .build()
                )
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                .setBufferSizeInBytes(bufferBytes)
                .build()

            built.play()
            track = built
        } catch (_: Throwable) {
            track = null
        }
    }

    fun writeStereo(samples: FloatArray?) {
        if (muted || samples == null || samples.isEmpty()) return
        val t = track ?: return
        if (t.playState == AudioTrack.PLAYSTATE_PLAYING) {
            t.write(samples, 0, samples.size, AudioTrack.WRITE_NON_BLOCKING)
        }
    }

    fun pause() {
        try {
            track?.pause()
            track?.flush()
        } catch (_: Throwable) {
        }
    }

    fun resume() {
        if (muted) return
        try {
            track?.play()
        } catch (_: Throwable) {
        }
    }

    fun release() {
        try {
            track?.stop()
            track?.release()
        } catch (_: Throwable) {
        }
        track = null
    }
}
