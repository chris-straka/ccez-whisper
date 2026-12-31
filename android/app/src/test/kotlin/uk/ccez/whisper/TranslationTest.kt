package uk.ccez.whisper

import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import org.junit.Assert.*
import org.junit.Test

class TranslationTest {
    private class Fake : TranslationBackend {
        val installed = mutableSetOf<String>()
        val downloads = mutableListOf<Pair<String, Boolean>>()
        lateinit var complete: (Boolean) -> Unit
        var opens = 0
        var closes = 0
        var convert: (String) -> String = { it.uppercase() }

        override fun language(tag: String) = tag.substringBefore('-').lowercase()
            .takeIf { it in setOf("fr", "de", "en") }

        override fun downloaded() = installed.toSet()

        override fun request(code: String, wifiOnly: Boolean, done: (Boolean) -> Unit) {
            downloads += code to wifiOnly
            complete = { success ->
                if (success) installed += code
                done(success)
            }
        }

        override fun delete(code: String) {
            installed.remove(code)
        }

        override fun open(from: String, to: String): TranslationPair {
            assertEquals(opens, closes)
            opens++
            return object : TranslationPair {
                override fun translate(text: String) = convert(text)
                override fun close() { closes++ }
            }
        }
    }

    private val backend = Fake()
    private val models = TranslationModels(backend)

    @Test fun accessIsSeparateFromSpeech() {
        for (pkg in listOf("uk.ccez.translate", "uk.ccez.launcher")) {
            val signer = translationSigners.getValue(pkg)
            assertTrue(trustedClient(pkg, signer, translationSigners))
            assertFalse(trustedClient(pkg, signer, speechSigners))
            assertFalse(trustedClient(KEYS, signer, translationSigners))
            assertFalse(trustedClient(pkg, null, translationSigners))
        }
        assertTrue(translationSigners.entries.containsAll(speechSigners.entries))
    }

    @Test fun onlyAnExplicitRequestDownloadsAndOneJobServesEachLanguage() {
        assertEquals(READY, models.request("en-US", true))
        assertEquals(UNSUPPORTED, models.request("zz", true))
        assertEquals(UNSUPPORTED, models.state(null))
        assertEquals(MISSING, models.state("fr"))
        assertNull(models.translate("hello", "en", "fr"))
        assertTrue(backend.downloads.isEmpty())
        assertEquals(DOWNLOADING, models.request("FR_ca", true))
        assertEquals(DOWNLOADING, models.request("fr", false))
        assertEquals(listOf("fr" to true), backend.downloads)
        assertNull(models.translate("hello", "fr", "en"))
        backend.complete(false)
        assertEquals(MISSING, models.state("fr"))
        assertEquals(DOWNLOADING, models.request("fr", false))
        backend.complete(true)
        assertEquals(READY, models.request("fr", true))
        assertEquals(2, backend.downloads.size)
        assertEquals(READY, TranslationModels(backend).state("fr"))
    }

    @Test fun bothHalvesRequiredAndRemovalClosesLoadedPair() {
        backend.installed += "fr"
        assertNull(models.translate("hello", "fr", "de"))
        assertEquals("HELLO", models.translate("hello", "fr", "en"))
        assertEquals("HELLO", models.translate("hello", "fr-FR", "en"))
        assertEquals(1, backend.opens)
        assertEquals("HELLO", models.translate("hello", "en", "fr"))
        assertEquals(2, backend.opens)
        assertEquals(1, backend.closes)
        models.remove("fr")
        assertEquals(2, backend.closes)
        assertEquals(MISSING, models.state("fr"))
        assertTrue(backend.installed.isEmpty())
        assertNull(models.translate("hello", "en", "fr"))
    }

    @Test fun failuresReleaseAndResultsAreNeverCachedAcrossClients() {
        backend.installed += "fr"
        backend.convert = { throw IllegalStateException() }
        assertNull(models.translate("hello", "fr", "en"))
        backend.convert = { "first" }
        assertEquals("first", models.translate("hello", "fr", "en"))
        backend.convert = { "second" }
        assertEquals("second", models.translate("hello", "fr", "en"))
        backend.convert = { "a".repeat(65_537) }
        assertNull(models.translate("hello", "fr", "en"))
        assertNull(models.translate("x".repeat(65_537), "fr", "fr"))
        assertNull(models.translate(null, "en", "fr"))
        assertNull(models.translate("x", "zz", "zz"))
        assertEquals("x", models.translate("x", "fr", "fr"))
        assertEquals(2, backend.opens)
    }

    @Test fun translatorRunsSeriallyAcrossCallers() {
        backend.installed += "fr"
        val simultaneous = AtomicInteger()
        val started = CountDownLatch(4)
        backend.convert = {
            try {
                assertEquals(1, simultaneous.incrementAndGet())
                Thread.sleep(5)
                it
            } finally {
                simultaneous.decrementAndGet()
            }
        }
        val workers = Executors.newFixedThreadPool(4)
        try {
            val results = (1..4).map { number ->
                workers.submit<String?> {
                    started.countDown()
                    assertTrue(started.await(5, TimeUnit.SECONDS))
                    models.translate(number.toString(), "en", "fr")
                }
            }
            assertEquals(listOf("1", "2", "3", "4"), results.map { it.get(5, TimeUnit.SECONDS) })
            assertEquals(1, backend.opens)
        } finally {
            workers.shutdownNow()
        }
    }
}
