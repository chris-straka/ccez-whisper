package uk.ccez.whisper

import android.app.Service
import android.content.Intent
import android.os.ParcelFileDescriptor
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** Legacy public endpoint. Keep the original model, PCM/WAV input and JSON shape. */
class WhisperService : Service() {
    private val binder = object : IWhisper.Stub() {
        override fun state(): Int = Speech.state(applicationContext, Weights.Whisper)

        override fun hear(sound: ParcelFileDescriptor, lang: String?): String? {
            val bytes = try {
                ParcelFileDescriptor.AutoCloseInputStream(sound).use { it.bytes(LIMIT) }
            } catch (_: IOException) {
                return failed("broken pipe")
            } ?: return failed("bad size")
            val audio = samples(bytes)
            if (audio.isEmpty()) return failed("bad size", bytes.size)
            return Speech.legacy(applicationContext, audio, lang.orEmpty())
        }
    }

    override fun onBind(intent: Intent) = binder

    private companion object {
        // 45 minutes and room for a WAV header. More never fitted the app's memory.
        const val LIMIT = 45 * 60 * 32_000 + 65_536
    }
}

/** 16-bit little-endian samples (a WAV's data chunk, or raw) as floats. */
fun samples(bytes: ByteArray): FloatArray {
    var from = 0
    var until = bytes.size
    if (bytes.size >= 12 && String(bytes, 0, 4, Charsets.US_ASCII) == "RIFF" && String(bytes, 8, 4, Charsets.US_ASCII) == "WAVE") {
        var at = 12
        from = bytes.size
        while (at <= bytes.size - 8) {
            val id = String(bytes, at, 4, Charsets.US_ASCII)
            val size = ByteBuffer.wrap(bytes, at + 4, 4).order(ByteOrder.LITTLE_ENDIAN).int
            if (size < 0) return FloatArray(0)
            if (id == "data") {
                from = at + 8
                until = from + size.coerceAtMost(bytes.size - from)
                break
            }
            if (size >= bytes.size - at - 8) break
            at += 8 + size + (size and 1)
        }
    }
    val shorts = ByteBuffer.wrap(bytes, from, until - from).order(ByteOrder.LITTLE_ENDIAN).asShortBuffer()
    return FloatArray(shorts.remaining()) { shorts.get(it) / 32768f }
}
