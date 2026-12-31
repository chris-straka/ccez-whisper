package uk.ccez.whisper

import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.Binder
import android.os.ParcelFileDescriptor
import android.os.Process
import org.json.JSONObject
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.TimeUnit

/** Opt-in interface for signed clients. The original IWhisper contract stays public. */
class ModelsService : Service() {
    private fun <T> call(failure: T, model: String?, action: (Weights) -> T): T {
        val weights = Weights.find(model) ?: return failure
        val uid = Binder.getCallingUid()
        if (uid != Process.myUid()) {
            val pkg = packageManager.getPackagesForUid(uid)?.singleOrNull() ?: return failure
            if (!trusts(pkg)) return failure
        }
        val token = Binder.clearCallingIdentity()
        return try {
            action(weights)
        } catch (_: Exception) {
            failure
        } catch (_: LinkageError) {
            failure
        } finally {
            Binder.restoreCallingIdentity(token)
        }
    }

    private val binder = object : ISpeech.Stub() {
        override fun state(model: String?): Int = call(1, model) {
            Speech.state(applicationContext, it)
        }

        override fun prepare(model: String?): Boolean = call(false, model) { weights ->
            Speech.run(applicationContext, weights) { true } == true
        }

        override fun hear(sound: ParcelFileDescriptor?, lang: String?, model: String?, timed: Boolean): String? =
            sound?.let { ParcelFileDescriptor.AutoCloseInputStream(it) }?.use { input ->
                call<String?>(null, model) { weights ->
                    val language = lang.orEmpty()
                    if (!weights.accepts(language)) return@call null
                    // Never hold the model lock while waiting for a caller to close its pipe.
                    val pcm = input.pcm(weights.limit(timed)) ?: return@call null
                    Speech.hear(applicationContext, weights, pcm, language, timed)
                }
            }
    }

    override fun onBind(intent: Intent) = binder
}

/** Both Binder interfaces share one process, queue, native session and idle timeout. */
internal object Speech {
    private val timer = ScheduledThreadPoolExecutor(1).apply {
        removeOnCancelPolicy = true
        setKeepAliveTime(15, TimeUnit.SECONDS)
        allowCoreThreadTimeOut(true)
    }
    private var expiry: ScheduledFuture<*>? = null
    private var generation = 0L
    private var whisper = 0L
    private var current: Weights? = null

    fun state(context: Context, weights: Weights): Int {
        if (weights == Weights.Nano) return if (SharedNano.available(context)) 0 else 1
        val model = Model(context, weights)
        if (model.ready) return 0
        if (model.progress() != null) return 2
        return if (model.ready) 0 else 1
    }

    private fun release() {
        when (current) {
            Weights.Whisper -> Native.free(whisper)
            Weights.Full, Weights.Nano -> Cohere.close()
            null -> return
        }
        current = null
        whisper = 0L
    }

    private fun load(context: Context, weights: Weights): Boolean {
        if (current == weights) return true
        val file = if (weights == Weights.Nano) null else {
            val model = Model(context, weights)
            if (!model.ready) return false
            model.file ?: return false
        }
        release()
        val loaded = when (weights) {
            Weights.Whisper -> {
                whisper = Native.load(checkNotNull(file).path)
                whisper != 0L
            }
            Weights.Full -> Cohere.open(context, checkNotNull(file).path)
            Weights.Nano -> SharedNano.open(context)
        }
        if (loaded) current = weights
        return loaded
    }

    @Synchronized
    fun <T> run(context: Context, weights: Weights, decode: () -> T): T? {
        if (!load(context, weights)) return null
        expiry?.cancel(false)
        val request = ++generation
        return try {
            decode()
        } finally {
            expiry = timer.schedule({
                synchronized(this) {
                    if (request == generation) release()
                }
            }, 2, TimeUnit.MINUTES)
        }
    }

    fun legacy(context: Context, audio: FloatArray, lang: String): String? =
        run(context, Weights.Whisper) { Native.hear(whisper, audio, lang)?.decodeToString() }

    fun hear(context: Context, weights: Weights, pcm: ByteArray, lang: String, timed: Boolean): String? =
        run(context, weights) {
            val text = when (weights) {
                Weights.Whisper -> Native.hear(whisper, samples(pcm), lang.takeUnless { it == "auto" }.orEmpty())
                else -> Cohere.decode(pcm, lang, timed)
            }?.decodeToString() ?: return@run null
            if (!timed && weights != Weights.Whisper) return@run text.trim()
            val response = JSONObject(text)
            if (timed) response.put("model", weights.id).put("alignment", weights.alignment).toString()
            else {
                val lines = response.getJSONArray("segments")
                (0 until lines.length()).joinToString("") { lines.getJSONObject(it).getString("text") }.trim()
            }
        }
}
