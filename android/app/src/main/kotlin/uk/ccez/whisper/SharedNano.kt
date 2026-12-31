package uk.ccez.whisper

import android.content.Context
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.system.Os
import android.system.OsConstants
import java.security.MessageDigest

private fun ByteArray.hex() = joinToString("") { "%02x".format(it) }

/** Only the existing pinned Nano from signed Keys. Never request a key or a writable handle. */
internal object SharedNano {
    @Suppress("DEPRECATION")
    private fun descriptor(context: Context): ParcelFileDescriptor? {
        val uri = Uri.parse("content://uk.ccez.keys.keyring")
        if (context.packageManager.resolveContentProvider(uri.authority!!, 0)?.packageName != KEYS ||
            !context.trusts(KEYS)) return null
        return context.contentResolver.call(uri, "v1.nano", null, null)?.getParcelable("weights")
    }

    fun available(context: Context): Boolean = runCatching {
        descriptor(context)?.use { it.statSize == Weights.Nano.size } == true
    }.getOrDefault(false)

    fun open(context: Context): Boolean = descriptor(context)?.use { fd ->
        val input = fd.fileDescriptor
        if (fd.statSize != Weights.Nano.size ||
            (Os.fcntlInt(input, OsConstants.F_GETFL, 0) and OsConstants.O_ACCMODE) != OsConstants.O_RDONLY)
            return false
        val digest = MessageDigest.getInstance("SHA-256")
        val bytes = ByteArray(256 * 1024)
        var total = 0L
        while (total < Weights.Nano.size) {
            val count = Os.pread(input, bytes, 0, bytes.size, total)
            if (count <= 0) return false
            digest.update(bytes, 0, count)
            total += count
        }
        if (total != Weights.Nano.size || digest.digest().hex() != Weights.Nano.hash) return false
        // The native reader duplicates the checked descriptor, never reopens its path.
        Cohere.open(context, "/proc/self/fd/${fd.fd}")
    } ?: false
}
