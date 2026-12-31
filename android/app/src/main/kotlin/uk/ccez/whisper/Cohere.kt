package uk.ccez.whisper

/** The service serializes model selection and decoding across Binder calls. */
internal object Cohere {
    init {
        System.loadLibrary("ccez_cohere")
    }

    external fun open(path: String): Boolean

    /** Mono PCM16 LE at 16 kHz. UTF-8 word JSON or plain dictation, null on failure. */
    external fun decode(pcm: ByteArray, lang: String, timed: Boolean): ByteArray?

    external fun close()
}
