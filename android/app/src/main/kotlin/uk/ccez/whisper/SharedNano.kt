package uk.ccez.whisper

import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.system.Os
import android.system.OsConstants
import java.security.MessageDigest

@Suppress("DEPRECATION")
internal fun Context.trusts(pkg: String): Boolean = runCatching {
    val info = packageManager.getPackageInfo(pkg, PackageManager.GET_SIGNING_CERTIFICATES)
    val cert = info.signingInfo?.apkContentsSigners?.singleOrNull() ?: return false
    trustedSpeechApp(pkg, MessageDigest.getInstance("SHA-256").digest(cert.toByteArray()).hex())
}.getOrDefault(false)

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
        // Reopen the same inode by handle where permitted. On Android builds that
        // restrict procfs reopening across apps, use an anonymous RAM file only
        // during loading. The pinned model never gets a second on-disk path.
        val direct = "/proc/self/fd/${fd.fd}"
        val ram = if (runCatching { Os.open(direct, OsConstants.O_RDONLY, 0).also { Os.close(it) } }.isSuccess)
            null else Os.memfd_create("nano", 0)
        try {
            val digest = MessageDigest.getInstance("SHA-256")
            val bytes = ByteArray(256 * 1024)
            var total = 0L
            while (total < Weights.Nano.size) {
                val count = Os.pread(input, bytes, 0, bytes.size, total)
                if (count <= 0) return false
                digest.update(bytes, 0, count)
                if (ram != null) {
                    var offset = 0
                    while (offset < count) {
                        val n = Os.write(ram, bytes, offset, count - offset)
                        if (n <= 0) return false
                        offset += n
                    }
                }
                total += count
            }
            if (total != Weights.Nano.size || digest.digest().hex() != Weights.Nano.hash) return false
            if (ram == null) Cohere.open(context, direct)
            else ParcelFileDescriptor.dup(ram).use { Cohere.open(context, "/proc/self/fd/${it.fd}") }
        } finally {
            if (ram != null) Os.close(ram)
        }
    } ?: false
}
