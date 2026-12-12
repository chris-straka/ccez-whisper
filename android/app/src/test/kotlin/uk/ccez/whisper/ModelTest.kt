package uk.ccez.whisper

import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ModelTest {
    @get:Rule val dir = TemporaryFolder()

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
