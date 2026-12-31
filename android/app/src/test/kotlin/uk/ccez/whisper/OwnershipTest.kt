package uk.ccez.whisper

import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.IOException
import java.security.MessageDigest

class OwnershipTest {
    @get:Rule val folder = TemporaryFolder()

    @Test fun onlyCompleteDistinctProviderIdsAreAccepted() {
        val valid = "deepseek-flash"
        for (bad in listOf(null, "", valid, "deepseek-", "x-deepseek-pro", "deepseek-x\n", "deepseek-x/y",
            "deepseek-x?url", "deepseek-é", "https://api.invalid", "deepseek-" + "p".repeat(88))) {
            assertNull(ProviderNames.validated(valid, bad))
            assertNull(ProviderNames.validated(bad, valid))
        }
        assertNotNull(ProviderNames.validated("deepseek-v4.1-flash", "deepseek-v4-pro"))
    }

    @Test fun onlyASyncMayReplaceTheExistingPair() {
        val old = ProviderNames("deepseek-1", "deepseek-2")
        val fresh = ProviderNames("deepseek-3", "deepseek-4")
        assertEquals(old, selectNames(null, old, false))
        assertEquals(fresh, selectNames(fresh, old, false))
        assertEquals(fresh, selectNames(old, fresh, true))
        assertEquals(fresh, selectNames(fresh, null, true))
    }

    @Test fun aDamagedOrInterruptedTransferLeavesTheOldFileAlone() {
        val target = folder.newFile("nano").apply { writeText("kept") }
        val bytes = ByteArray(600_000) { it.toByte() }
        val hash = MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }
        val length = bytes.size.toLong()
        for (bad in listOf(bytes + 1.toByte(), bytes.copyOf(bytes.size - 1), ByteArray(bytes.size))) {
            assertFalse(importNano(bad.inputStream(), target, length, hash))
            assertEquals("kept", target.readText())
        }
        val failed = object : java.io.InputStream() {
            override fun read(): Int = throw IOException()
        }
        assertThrows(IOException::class.java) { importNano(failed, target, length, hash) }
        assertEquals("kept", target.readText())
        assertEquals(1, folder.root.listFiles()!!.size)
        assertTrue(importNano(bytes.inputStream(), target, length, hash))
        assertArrayEquals(bytes, target.readBytes())
        assertEquals(1, folder.root.listFiles()!!.size)
    }
}
