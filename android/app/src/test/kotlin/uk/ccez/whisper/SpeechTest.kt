package uk.ccez.whisper

import org.junit.Assert.*
import org.junit.Test

class SpeechTest {
    @Test fun existingWhisperStorageAndDistinctOptionalModels() {
        assertEquals("model", Weights.Whisper.preferences)
        assertEquals("ggml-large-v3-turbo-q8_0.bin", Weights.Whisper.filename)
        assertEquals(874_188_075L, Weights.Whisper.size)
        assertEquals(2_352_361_856L, Weights.Full.size)
        assertTrue(Weights.Full.url.endsWith("/cohere-transcribe-2.0-Q8_0.gguf"))
        assertTrue(Weights.Nano.url.endsWith("/cohere-transcribe-2.0-nano-Q8_0.gguf"))
        assertEquals(3, Weights.entries.map { it.preferences }.distinct().size)
        assertNull(Weights.find("auto"))
        assertNull(Weights.find(null))
    }

    @Test fun languageAndTimingAreExplicit() {
        for (w in listOf(Weights.Nano, Weights.Full)) {
            assertTrue(w.accepts("fr"))
            assertTrue(w.accepts("ja"))
            assertTrue(w.accepts(""))
            assertFalse(w.accepts("tr"))
            assertFalse(w.accepts("cs"))
            assertEquals("word", w.alignment)
            assertEquals(35 * 32_000, w.limit(true))
            assertEquals(600 * 32_000, w.limit(false))
        }
        assertEquals("dtw", Weights.Whisper.alignment)
        assertTrue(Weights.Whisper.accepts("tr"))
        assertTrue(Weights.Whisper.accepts("yue"))
    }

    @Test fun signedAppAndPackageMustBothMatch() {
        val signer = speechSigners.getValue(KEYS)
        assertTrue(trustedClient(KEYS, signer))
        assertFalse(trustedClient("uk.ccez.tube", signer))
        assertFalse(trustedClient("other", signer))
        assertFalse(trustedClient(KEYS, null))
        assertFalse(trustedClient("unknown", null))
    }

    @Test fun audioMustBeCompleteAndBounded() {
        assertNull(ByteArray(0).inputStream().pcm(8))
        assertNull(ByteArray(3).inputStream().pcm(8))
        assertNull(ByteArray(10).inputStream().pcm(8))
        val bytes = byteArrayOf(0, -128, -1, 127)
        assertArrayEquals(bytes, bytes.inputStream().pcm(4))
        assertArrayEquals(floatArrayOf(-1f, 32767f / 32768f), samples(bytes), 0.00001f)
    }

    @Test fun aBrokenPipeIsNotAShorterClip() {
        val broken = object : java.io.InputStream() {
            var left = 4
            override fun read() = if (left-- > 0) 1 else throw java.io.IOException("write failed")
            override fun read(b: ByteArray, off: Int, len: Int): Int {
                b[off] = read().toByte()
                return 1
            }
        }
        assertThrows(java.io.IOException::class.java) { broken.pcm(8) }
        assertNull(ByteArray(9).inputStream().bytes(8))
        // A WAV may have an odd length.
        assertEquals(7, ByteArray(7).inputStream().bytes(8)?.size)
    }

    @Test fun aFailedLoadOrDecodeStartsClean() {
        val closed = mutableListOf<String>()
        val engine = Loaded<String> { closed += it }
        assertFalse(engine.open("nano") { false })
        assertThrows(IllegalStateException::class.java) { engine.open("nano") { error("load") } }
        assertNull(engine.current)
        assertEquals(listOf("nano", "nano"), closed)

        assertTrue(engine.open("nano") { true })
        assertTrue(engine.open("nano") { error("already loaded") })
        assertEquals("text", engine.use { "text" })
        assertThrows(IllegalArgumentException::class.java) { engine.use { require(false) } }
        assertEquals("nano", engine.current)
        assertEquals(2, closed.size)

        assertThrows(IllegalStateException::class.java) { engine.use { error("engine error") } }
        assertNull(engine.current)
        assertEquals(3, closed.size)
        assertTrue(engine.open("nano") { true })
        assertTrue(engine.open("whisper") { true })
        engine.release()
        engine.release()
        assertEquals(listOf("nano", "whisper"), closed.drop(3))
    }

    @Test fun legacyWaveStillWorksAndMalformedLengthsStop() {
        val wav = "RIFF....WAVEdata".encodeToByteArray() + byteArrayOf(2, 0, 0, 0, 0, -128)
        assertArrayEquals(floatArrayOf(-1f), samples(wav), 0f)
        wav[19] = -1
        assertTrue(samples(wav).isEmpty())
        wav[12] = 0
        assertTrue(samples(wav).isEmpty())
    }
}
