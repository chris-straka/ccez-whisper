package uk.ccez.whisper

import android.app.DownloadManager
import android.content.Context
import android.net.Uri
import java.io.File
import java.io.InputStream
import java.security.MessageDigest

/** Keep the existing Whisper file and download ID across the in-place upgrade. */
internal class Model(private val context: Context, val weights: Weights = Weights.Whisper) {
    private val staged: File? get() = context.getExternalFilesDir(null)?.resolve(weights.filename + ".part")
    val file: File? get() = if (weights == Weights.Nano) context.noBackupFilesDir.resolve(weights.filename)
        else context.getExternalFilesDir(null)?.resolve(weights.filename)
    private val prefs = context.getSharedPreferences(weights.preferences, Context.MODE_PRIVATE)
    private val downloads = context.getSystemService(DownloadManager::class.java)

    val ready: Boolean get() = file?.let { it.isFile && it.length() == weights.size } == true
    val problem: String? get() = prefs.getString("problem", null)

    private fun finishRequest(problem: String?): Pair<Long, Long>? {
        prefs.edit().remove("download").putString("problem", problem).apply()
        return null
    }

    /** Both the activity and service can observe a completed request. Finalize it once. */
    fun progress(): Pair<Long, Long>? = synchronized(downloadLock) {
        val id = prefs.getLong("download", -1L).takeIf { it >= 0 } ?: return null
        try {
            // Unavailable storage or a null cursor says nothing about the
            // DownloadManager job. Keep its ID so a retry checks the same job.
            val target = checkNotNull(file)
            val cursor = checkNotNull(downloads.query(DownloadManager.Query().setFilterById(id)))
            cursor.use { c ->
                if (!c.moveToFirst()) return finishRequest("Download interrupted")
                when (c.getInt(c.getColumnIndexOrThrow(DownloadManager.COLUMN_STATUS))) {
                    DownloadManager.STATUS_FAILED -> finishRequest("Download failed")
                    DownloadManager.STATUS_SUCCESSFUL -> {
                        val part = checkNotNull(staged)
                        val ok = ready || if (weights == Weights.Nano) {
                            installNanoDownload(part, target, weights.size, weights.hash)
                        } else installModel(part, target) { it.length() == weights.size && sha256(it) == weights.hash }
                        finishRequest(if (ok) null else "Couldn’t verify or save model")
                    }
                    else -> {
                        val done = c.getLong(c.getColumnIndexOrThrow(DownloadManager.COLUMN_BYTES_DOWNLOADED_SO_FAR))
                        val total = c.getLong(c.getColumnIndexOrThrow(DownloadManager.COLUMN_TOTAL_SIZE_BYTES))
                        done.coerceAtLeast(0) to total.coerceAtLeast(weights.size)
                    }
                }
            }
        } catch (_: Exception) {
            // A transient query failure is not permission to start a second writer.
            prefs.edit().putString("problem", "Can’t check download").apply()
            null
        }
    }

    fun legacyNano() = SharedNano.legacy(context)

    val downloading: Boolean get() = prefs.getLong("download", -1L) >= 0

    /** Call only with an existing read-only file from signed Keys. A lost reply
     * can retry the handoff and obtain a fresh receipt without copying again. */
    fun adopt(input: InputStream): Boolean = synchronized(downloadLock) {
        check(weights == Weights.Nano)
        val target = checkNotNull(file)
        val valid = ready && sha256(target) == weights.hash
        if (!valid && !importNano(input, target, weights.size, weights.hash)) return false
        // If a manual download overlapped a keyboard upgrade, retire its
        // staging file only after a complete, verified file is in place.
        val id = prefs.getLong("download", -1L)
        if (id >= 0) downloads.remove(id)
        finishRequest(null)
        true
    }

    fun download(unmetered: Boolean = false) = synchronized(downloadLock) {
        if (ready || prefs.getLong("download", -1L) >= 0) return@synchronized
        try {
            val part = checkNotNull(staged)
            check(!part.exists() || part.delete())
            val request = DownloadManager.Request(Uri.parse(weights.url))
                .setTitle(weights.title)
                .setDestinationUri(Uri.fromFile(part))
                .setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE)
            if (unmetered) request.setAllowedOverMetered(false)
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
    }
}

internal fun installModel(part: File, file: File, verified: (File) -> Boolean): Boolean = try {
    if (!part.isFile || part.length() == 0L) false
    else if (!verified(part)) {
        part.delete()
        false
    } else !file.isDirectory && part.renameTo(file)
} catch (_: Exception) {
    false
}

/** A completed download has no active writer. Report a failed import as
 * terminal so Retry can replace a missing or damaged staging file. */
internal fun installNanoDownload(part: File, target: File, size: Long, hash: String): Boolean = try {
    part.inputStream().use { importNano(it, target, size, hash) }
} catch (_: java.io.IOException) {
    false
} finally {
    part.delete()
}

/** A source app may retire its copy only after the entire file is verified and
 * atomically published. Never modify an already mapped file in place. */
internal fun importNano(input: InputStream, target: File, size: Long, hash: String): Boolean {
    if (target.isDirectory) return false
    val part = File(target.path + ".import")
    return try {
        val digest = MessageDigest.getInstance("SHA-256")
        var count = 0L
        part.outputStream().use { out ->
            val bytes = ByteArray(256 * 1024)
            while (true) {
                val n = input.read(bytes)
                if (n < 0) break
                if (n == 0 || n > size - count) return false
                digest.update(bytes, 0, n)
                out.write(bytes, 0, n)
                count += n
            }
            if (count != size || digest.digest().joinToString("") { "%02x".format(it) } != hash) return false
            out.fd.sync()
        }
        part.renameTo(target)
    } finally {
        part.delete()
    }
}
