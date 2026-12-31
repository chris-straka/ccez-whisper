package uk.ccez.whisper

import java.io.Closeable
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

internal const val UNSUPPORTED = -1
internal const val READY = 0
internal const val MISSING = 1
internal const val DOWNLOADING = 2
private const val MAX_TEXT = 65_536

internal interface TranslationBackend {
    fun language(tag: String): String?
    fun downloaded(): Set<String>
    fun request(code: String, wifiOnly: Boolean, done: (Boolean) -> Unit)
    fun delete(code: String)
    fun open(from: String, to: String): TranslationPair
}

internal interface TranslationPair : Closeable {
    fun translate(text: String): String
}

/**
 * One model per language. Keep the lock through completion of each translation:
 * overlapping native translators can abort the process. Network waits are always
 * outside this lock and no caller text or results are retained.
 */
internal class TranslationModels(private val backend: TranslationBackend) {
    private val scope = CoroutineScope(Dispatchers.IO)
    private val models = MutableStateFlow<Map<String, Int>>(emptyMap())
    val inventory = models.asStateFlow()
    private var loaded = false
    private var active: Pair<String, String>? = null
    private var client: TranslationPair? = null
    private var expiry: Job? = null

    private fun code(raw: String?) = raw?.takeIf { it.length in 2..64 }
        ?.let { backend.language(it.replace('_', '-')) }

    @Synchronized
    fun refresh() {
        val ready = (backend.downloaded() + "en").associateWith { READY }
        models.value = models.value.filterValues { it != READY } + ready
        loaded = true
    }

    @Synchronized
    fun state(language: String?): Int {
        val tag = code(language) ?: return UNSUPPORTED
        if (tag == "en") return READY
        if (!loaded) refresh()
        return models.value[tag] ?: MISSING
    }

    @Synchronized
    fun request(language: String?, wifiOnly: Boolean): Int {
        val tag = code(language) ?: return UNSUPPORTED
        val current = state(tag)
        if (current != MISSING) return current
        models.value += tag to DOWNLOADING
        try {
            backend.request(tag, wifiOnly) { success ->
                synchronized(this) {
                    if (models.value[tag] == DOWNLOADING)
                        models.value += tag to if (success) READY else MISSING
                }
            }
        } catch (_: Exception) {
            models.value += tag to MISSING
        }
        return state(tag)
    }

    /** Only the local UI may delete, after confirmation. */
    @Synchronized
    fun remove(language: String) {
        val tag = code(language) ?: return
        if (tag == "en" || state(tag) != READY) return
        if (active?.first == tag || active?.second == tag) release()
        backend.delete(tag)
        models.value -= tag
    }

    private fun release() {
        expiry?.cancel()
        expiry = null
        active = null
        val previous = client
        client = null
        previous?.close()
    }

    @Synchronized
    fun translate(text: String?, from: String?, to: String?): String? {
        if (text == null || text.length > MAX_TEXT) return null
        val source = code(from) ?: return null
        val target = code(to) ?: return null
        if (source == target || text.isBlank()) return text
        if (state(source) != READY || state(target) != READY) return null
        val pair = source to target
        if (active != pair) {
            release()
            client = backend.open(source, target)
            active = pair
        }
        expiry?.cancel()
        return try {
            val result = checkNotNull(client).translate(text)
            expiry = scope.launch {
                delay(120_000)
                synchronized(this@TranslationModels) {
                    if (expiry == coroutineContext[Job]) release()
                }
            }
            result.takeIf { it.length <= MAX_TEXT }
        } catch (_: Exception) {
            release()
            loaded = false
            null
        }
    }
}
