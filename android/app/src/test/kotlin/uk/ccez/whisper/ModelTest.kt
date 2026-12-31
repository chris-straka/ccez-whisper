package uk.ccez.whisper

import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ModelTest {
    @get:Rule val dir = TemporaryFolder()

    @Test fun aCompletedNanoDownloadCanRetryAfterLosingItsStagingFile() {
        val target = dir.newFile("nano").apply { writeText("kept") }
        val part = dir.root.resolve("nano.part")
        assertFalse(installNanoDownload(part, target, 3, "invalid"))
        assertEquals("kept", target.readText())
        part.writeText("abc")
        val hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        assertTrue(installNanoDownload(part, target, 3, hash))
        assertFalse(part.exists())
        assertEquals("abc", target.readText())
    }

    @Test fun missingDamagedAndUnwritableFilesDoNotBecomeReady() {
        val target = dir.newFolder("target")
        val part = dir.root.resolve("part")
        assertFalse(installModel(part, target) { true })
        part.writeText("fixture")
        assertFalse(installModel(part, target) { false })
        assertFalse(part.exists())
        part.writeText("fixture")
        assertFalse(installModel(part, target) { throw java.io.IOException() })
        assertFalse(installModel(part, target) { true })
        assertTrue(target.delete())
        assertTrue(installModel(part, target) { true })
        assertEquals("fixture", target.readText())
    }
}
