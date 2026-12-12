package uk.ccez.whisper

import android.app.DownloadManager
import android.content.Context
import android.net.Uri
import java.io.File
import java.security.MessageDigest

/**
 * The model: Whisper large-v3-turbo, 8-bit (874 MB), from whisper.cpp's
 * own model page (MIT). On the S24 it hears a minute of speech in about
 * 35 s with near-perfect French; the 4-bit one is no faster and the
 * small model garbles. Fetched by Android's download manager, so it goes
 * on with the app closed, then checked against its hash.
 */
class Model(private val context: Context) {
    val file: File? get() = context.getExternalFilesDir(null)?.resolve(NAME)
    private val prefs = context.getSharedPreferences("model", Context.MODE_PRIVATE)
    private val downloads = context.getSystemService(DownloadManager::class.java)

    val ready: Boolean get() = file?.let { it.isFile && it.length() > 0 } == true
    val problem: String? get() = prefs.getString("problem", null)

    private fun finishRequest(problem: String?): Pair<Long, Long>? {
        prefs.edit().remove("download").putString("problem", problem).apply()
        return null
    }

    /** Both the activity and service can observe a completed request. Finalize it once. */
    fun progress(): Pair<Long, Long>? = synchronized(downloadLock) {
        val id = prefs.getLong("download", -1L).takeIf { it >= 0 } ?: return null
        try {
            val target = file ?: return finishRequest("Storage unavailable")
            val cursor = downloads.query(DownloadManager.Query().setFilterById(id))
                ?: return finishRequest("Download unavailable")
            cursor.use { c ->
                if (!c.moveToFirst()) return finishRequest("Download interrupted")
                when (c.getInt(c.getColumnIndexOrThrow(DownloadManager.COLUMN_STATUS))) {
                    DownloadManager.STATUS_FAILED -> finishRequest("Download failed")
                    DownloadManager.STATUS_SUCCESSFUL -> {
                        val part = File(target.path + ".part")
                        val ok = ready || installModel(part, target) { sha256(it) == SHA256 }
                        finishRequest(if (ok) null else "Couldn’t verify or save model")
                    }
                    else -> {
                        val done = c.getLong(c.getColumnIndexOrThrow(DownloadManager.COLUMN_BYTES_DOWNLOADED_SO_FAR))
                        val total = c.getLong(c.getColumnIndexOrThrow(DownloadManager.COLUMN_TOTAL_SIZE_BYTES))
                        done.coerceAtLeast(0) to total.coerceAtLeast(SIZE)
                    }
                }
            }
        } catch (_: Exception) {
            // A transient query failure is not permission to start a second writer.
            prefs.edit().putString("problem", "Can’t check download").apply()
            null
        }
    }

    fun download() = synchronized(downloadLock) {
        if (ready || prefs.getLong("download", -1L) >= 0) return@synchronized
        try {
            val target = checkNotNull(file)
            val part = File(target.path + ".part")
            check(!part.exists() || part.delete())
            val request = DownloadManager.Request(Uri.parse(URL))
                .setTitle("Whisper model")
                .setDestinationUri(Uri.fromFile(part))
                .setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE)
            val id = downloads.enqueue(request)
            check(id >= 0)
            prefs.edit().putLong("download", id).remove("problem").apply()
        } catch (_: Exception) {
            finishRequest("Couldn’t start download")
        }
        Unit
    }

    private fun sha256(f: File): String {
        val md = MessageDigest.getInstance("SHA-256")
        f.inputStream().use { input ->
            val buf = ByteArray(1 shl 20)
            while (true) {
                val n = input.read(buf)
                if (n < 0) break
                md.update(buf, 0, n)
            }
        }
        return md.digest().joinToString("") { "%02x".format(it) }
    }

    companion object {
        private val downloadLock = Any()
        const val NAME = "ggml-large-v3-turbo-q8_0.bin"
        const val URL = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/$NAME"
        const val SHA256 = "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1"
        const val SIZE = 874_188_075L
    }
}

internal fun installModel(part: File, file: File, verified: (File) -> Boolean): Boolean = try {
    if (!part.isFile || part.length() == 0L) false
    else if (!verified(part)) {
        part.delete()
        false
    } else part.renameTo(file)
} catch (_: Exception) {
    false
}
