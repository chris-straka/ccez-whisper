package uk.ccez.whisper

import android.content.Context
import android.os.ParcelFileDescriptor
import android.system.Os

/** The service serializes model selection and decoding across Binder calls. */
internal object Cohere {
    init {
        System.loadLibrary("ccez_cohere")
    }

    private external fun load(path: String, vad: String): Boolean

    // The native GGUF reader needs a path. Keep the verified APK asset in
    // anonymous memory during loading, without a second file in app storage.
    fun open(context: Context, path: String): Boolean {
        val ram = Os.memfd_create("silero-vad", 0)
        try {
            context.assets.open("silero-vad-v6.2-F32.gguf").use { input ->
                ParcelFileDescriptor.AutoCloseOutputStream(ParcelFileDescriptor.dup(ram)).use {
                    input.copyTo(it)
                }
            }
            return ParcelFileDescriptor.dup(ram).use { load(path, "/proc/self/fd/${it.fd}") }
        } finally {
            Os.close(ram)
        }
    }

    /**
     * Mono PCM16 LE at 16 kHz. UTF-8 word JSON or plain dictation. Throws
     * IllegalArgumentException for a clip it can't do, IllegalStateException
     * when the engine itself broke.
     */
    external fun decode(pcm: ByteArray, lang: String, timed: Boolean): ByteArray

    external fun close()
}
