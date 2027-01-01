package uk.ccez.whisper

/** Stable files and pinned downloads for the shared speech engines. */
internal enum class Weights(
    val id: String, val title: String, val size: Long, val hash: String,
    val filename: String, private val source: String,
) {
    Whisper(
        "whisper", "Whisper large-v3-turbo", 874_188_075L,
        "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
        "ggml-large-v3-turbo-q8_0.bin", "ggerganov/whisper.cpp/resolve/main",
    ),
    Full(
        "cohere", "Cohere Transcribe 2", 2_352_361_856L,
        "5541edf296d1c2eac72aa299d653ad750dc1161c8986e1a3df560c3f1507d9ca",
        "cohere-transcribe-2.0-Q8_0.gguf",
        "handy-computer/cohere-transcribe-2.0-gguf/resolve/c5ee570b152bafdede71a08da15a10526d889209",
    ),
    Nano(
        "cohere-nano", "Cohere Transcribe 2 Nano", 527_797_280L,
        "2afb16bce03e75f2c25aefc3dbc0eaba8734a98a6ddb3bba50147d6b6fcbcd89",
        "cohere-transcribe-2.0-nano-Q8_0.gguf",
        "handy-computer/cohere-transcribe-2.0-nano-gguf/resolve/e964315c3683c5c767418452ccce0819f455ac11",
    );

    val preferences get() = if (this == Whisper) "model" else id
    val url get() = "https://huggingface.co/$source/$filename"
    val alignment get() = if (this == Whisper) "dtw" else "word"
    fun limit(timed: Boolean) = 32_000 * if (timed || this == Whisper) 35 else 600
    fun accepts(lang: String) = lang.isEmpty() || lang == "auto" ||
        if (this == Whisper) lang.matches(Regex("[a-z]{2,3}")) else lang in cohere
    companion object {
        private val cohere = setOf("en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi", "ar")
        fun find(id: String?) = entries.firstOrNull { it.id == id }
    }
}

/** Everything a caller sends, or null beyond [limit]. A broken pipe throws instead of looking like its end. */
internal fun java.io.InputStream.bytes(limit: Int): ByteArray? {
    val result = java.io.ByteArrayOutputStream()
    val buf = ByteArray(16_384)
    while (true) {
        val n = read(buf)
        if (n < 0) break
        if (n > limit - result.size()) return null
        result.write(buf, 0, n)
    }
    return result.toByteArray()
}

internal fun java.io.InputStream.pcm(limit: Int): ByteArray? = bytes(limit)?.takeIf { it.isNotEmpty() && it.size % 2 == 0 }
