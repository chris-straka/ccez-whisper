package uk.ccez.whisper

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.net.Uri
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.system.Os
import android.system.OsConstants
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow

private val publishers = speechSigners.filterKeys { it == KEYS }
private val id = Regex("deepseek-[A-Za-z0-9._-]{1,87}")

/** A pair of direct provider IDs. Never a URL, API key or prompt. */
internal data class ProviderNames(val flash: String, val pro: String) {
    companion object {
        fun validated(flash: String?, pro: String?): ProviderNames? {
            if (flash == null || pro == null || flash == pro || !id.matches(flash) || !id.matches(pro)) return null
            return ProviderNames(flash, pro)
        }
    }
}

internal fun selectNames(current: ProviderNames?, incoming: ProviderNames?, publish: Boolean) =
    if (publish || current == null) incoming ?: current else current

/** The complete pair is one preference. A startup seed cannot replace newer data. */
internal object ProviderDefaults {
    private val names = MutableStateFlow<ProviderNames?>(null)
    val active = names.asStateFlow()

    @Synchronized
    fun exchange(context: Context, incoming: ProviderNames? = null, publish: Boolean = false): ProviderNames? {
        val prefs = context.getSharedPreferences("provider-defaults", Context.MODE_PRIVATE)
        val old = prefs.getString("deepseek", null)?.split('\n')?.takeIf { it.size == 2 }
            ?.let { ProviderNames.validated(it[0], it[1]) }
        val selected = selectNames(old, incoming, publish) ?: return null
        if (old != selected && !prefs.edit().putString("deepseek", selected.flash + "\n" + selected.pro).commit()) return null
        names.value = selected
        return selected
    }
}

/** Signed clients can read the offline defaults. Only Keys can forward a
 * sync result, request Nano on unmetered networks or import existing weights. */
class ModelProvider : ContentProvider() {
    override fun onCreate() = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle {
        val app = context ?: return Bundle.EMPTY
        val readOnly = method == "v1.deepseek" && arg == null && extras == null
        return app.signedCall(if (readOnly) translationSigners else publishers, Bundle.EMPTY) {
            when (method) {
                "v1.deepseek" -> {
                    val incoming = if (readOnly) null else {
                        if (arg != "seed" && arg != "publish") return@signedCall Bundle.EMPTY
                        ProviderNames.validated(extras?.getString("flash"), extras?.getString("pro"))
                            ?: return@signedCall Bundle.EMPTY
                    }
                    val names = ProviderDefaults.exchange(app, incoming, arg == "publish")
                        ?: return@signedCall Bundle.EMPTY
                    Bundle().apply {
                        putString("flash", names.flash)
                        putString("pro", names.pro)
                    }
                }
                "v1.nano" -> nano(app, arg, extras)
                else -> Bundle.EMPTY
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun nano(app: Context, arg: String?, extras: Bundle?): Bundle {
        val model = Model(app, Weights.Nano)
        when (arg) {
            "adopt" -> {
                val fd = extras?.getParcelable<ParcelFileDescriptor>("weights") ?: return Bundle.EMPTY
                ParcelFileDescriptor.AutoCloseInputStream(fd).use { input ->
                    if (fd.statSize != Weights.Nano.size ||
                        (Os.fcntlInt(fd.fileDescriptor, OsConstants.F_GETFL, 0) and OsConstants.O_ACCMODE) != OsConstants.O_RDONLY ||
                        !model.adopt(input)) return Bundle.EMPTY
                }
                return Bundle().apply { putString("adopted", Weights.Nano.hash) }
            }
            "check", "download" -> {
                model.progress()
                if (arg == "download") model.download(unmetered = true)
                return Bundle().apply {
                    putInt("state", when {
                        model.ready -> 0
                        model.downloading -> 2
                        else -> 1
                    })
                }
            }
            else -> return Bundle.EMPTY
        }
    }

    override fun query(uri: Uri, p: Array<out String>?, s: String?, a: Array<out String>?, o: String?): Cursor? = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, s: String?, a: Array<out String>?) = 0
    override fun update(uri: Uri, v: ContentValues?, s: String?, a: Array<out String>?) = 0
}
