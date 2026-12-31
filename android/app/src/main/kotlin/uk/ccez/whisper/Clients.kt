package uk.ccez.whisper

import android.content.Context
import android.content.pm.PackageManager
import android.os.Binder
import android.os.Process
import java.security.MessageDigest

internal const val KEYS = "uk.ccez.keys"
internal val speechSigners = mapOf(
    KEYS to "449b9e3e085e083fdcf904e0f7ae84f9236665e888f0ca4a38dc2a5dbd372c3a",
    "uk.ccez.tube" to "ab1fc83b71bc0740ca41d31f65e35675ee38ff9550b45e8c2ecd1b423e229d57",
)
internal fun trustedClient(pkg: String, sha: String?, allowed: Map<String, String> = speechSigners) =
    sha != null && allowed[pkg] == sha

internal val translationSigners = speechSigners + mapOf(
    "uk.ccez.launcher" to "0874cfb18081c6dd2849bbc847f16af9a6ca256a8562d86897ac2a496dce0864",
    "uk.ccez.translate" to "561d6b27097a3fb9762b7f4c9c4274591b0985c0758742b861fb360f3509daa5",
)

@Suppress("DEPRECATION")
internal fun Context.trusts(pkg: String, allowed: Map<String, String> = speechSigners): Boolean = runCatching {
    if (pkg !in allowed) return false
    val info = packageManager.getPackageInfo(pkg, PackageManager.GET_SIGNING_CERTIFICATES)
    val cert = info.signingInfo?.apkContentsSigners?.singleOrNull() ?: return false
    val digest = MessageDigest.getInstance("SHA-256").digest(cert.toByteArray())
    trustedClient(pkg, digest.joinToString("") { "%02x".format(it) }, allowed)
}.getOrDefault(false)

/** Check each transaction, including calls made through a forwarded Binder. */
internal inline fun <T> Context.signedCall(allowed: Map<String, String>, failure: T, action: () -> T): T {
    val uid = Binder.getCallingUid()
    if (uid != Process.myUid()) {
        val pkg = packageManager.getPackagesForUid(uid)?.singleOrNull() ?: return failure
        if (!trusts(pkg, allowed)) return failure
    }
    val token = Binder.clearCallingIdentity()
    return try {
        action()
    } catch (_: Exception) {
        failure
    } catch (_: LinkageError) {
        failure
    } finally {
        Binder.restoreCallingIdentity(token)
    }
}
