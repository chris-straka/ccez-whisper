package uk.ccez.whisper

import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.ParcelFileDescriptor
import android.util.Log
import org.json.JSONObject
import java.io.IOException
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.TimeUnit

/** Opt-in interface for signed clients. The original IWhisper contract stays public. */
class ModelsService : Service() {
    private fun <T> call(failure: T, model: String?, action: (Weights) -> T): T {
        val weights = Weights.find(model) ?: return failure
        return signedCall(speechSigners, failure) { action(weights) }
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
                    if (!weights.accepts(language)) return@call failed("unsupported language")
                    // Never hold the model lock while waiting for a caller to close its pipe.
                    // At the end of a reliable pipe this stream throws the writer's error.
                    val pcm = try {
                        input.pcm(weights.limit(timed))
                    } catch (_: IOException) {
                        return@call failed("broken pipe")
                    } ?: return@call failed("bad size")
                    Speech.hear(applicationContext, weights, pcm, language, timed)
                }
            }
    }

    override fun onBind(intent: Intent) = binder
}

/** Why a clip came back null, with its length. Never its words. */
internal fun failed(reason: String, bytes: Int? = null): Nothing? {
    Log.w("ccez-whisper", "not heard: $reason" + bytes?.let { ", ${it / 32} ms" }.orEmpty())
    return null
}

/** The one loaded engine. A failed load or decode closes it, so the next call starts clean. */
internal class Loaded<K : Any>(private val close: (K) -> Unit) {
    var current: K? = null
        private set

    fun open(key: K, load: () -> Boolean): Boolean {
        if (current == key) return true
        release()
        var loaded = false
        try {
            loaded = load()
        } finally {
            if (loaded) current = key else close(key)
        }
        return loaded
    }

    /** IllegalArgumentException refuses one clip and keeps the engine. */
    fun <T> use(decode: () -> T): T {
        var broken = true
        try {
            return decode().also { broken = false }
        } catch (e: IllegalArgumentException) {
            broken = false
            throw e
        } finally {
            if (broken) release()
        }
    }

    fun release() {
        val key = current ?: return
        current = null
        close(key)
    }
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
    private val engine = Loaded<Weights> {
        if (it == Weights.Whisper) {
            Native.free(whisper)
            whisper = 0L
        } else Cohere.close()
    }

    fun state(context: Context, weights: Weights): Int {
        val model = Model(context, weights)
        if (model.ready) return 0
        if (model.progress() != null) return 2
        return if (model.ready || (weights == Weights.Nano && SharedNano.available(context))) 0 else 1
    }

    private fun load(context: Context, weights: Weights): Boolean {
        val file = if (weights == Weights.Nano || weights == engine.current) null else {
            val model = Model(context, weights)
            if (!model.ready) return false
            model.file ?: return false
        }
        return engine.open(weights) {
            when (weights) {
                Weights.Whisper -> {
                    whisper = Native.load(checkNotNull(file).path)
                    whisper != 0L
                }
                Weights.Full -> Cohere.open(context, checkNotNull(file).path)
                Weights.Nano -> {
                    val nano = Model(context, weights)
                    if (nano.ready) Cohere.open(context, checkNotNull(nano.file).path)
                    else SharedNano.open(context)
                }
            }
        }
    }

    /** Null, with the reason logged, when the model or the clip failed. */
    @Synchronized
    fun <T : Any> run(context: Context, weights: Weights, bytes: Int? = null, decode: () -> T): T? = try {
        if (!load(context, weights)) failed("${weights.id} not loaded", bytes)
        else {
            expiry?.cancel(false)
            val request = ++generation
            try {
                engine.use(decode)
            } finally {
                if (engine.current != null) expiry = timer.schedule({
                    synchronized(this) {
                        if (request == generation) engine.release()
                    }
                }, 2, TimeUnit.MINUTES)
            }
        }
    } catch (e: Exception) {
        // Only the engines' own fixed messages: a subclass could quote the words.
        val fixed = e.javaClass == IllegalArgumentException::class.java || e.javaClass == IllegalStateException::class.java
        failed(e.message?.takeIf { fixed } ?: e.javaClass.simpleName, bytes)
    }

    private fun whisper(audio: FloatArray, lang: String) =
        checkNotNull(Native.hear(whisper, audio, lang)) { "engine error" }.decodeToString()

    fun legacy(context: Context, audio: FloatArray, lang: String): String? =
        run(context, Weights.Whisper, audio.size * 2) { whisper(audio, lang) }

    fun hear(context: Context, weights: Weights, pcm: ByteArray, lang: String, timed: Boolean): String? =
        run(context, weights, pcm.size) {
            val text = when (weights) {
                Weights.Whisper -> whisper(samples(pcm), lang.takeUnless { it == "auto" }.orEmpty())
                else -> Cohere.decode(pcm, lang, timed).decodeToString()
            }
            if (!timed && weights != Weights.Whisper) return@run text.trim()
            val response = JSONObject(text)
            if (timed) response.put("model", weights.id).put("alignment", weights.alignment).toString()
            else {
                val lines = response.getJSONArray("segments")
                (0 until lines.length()).joinToString("") { lines.getJSONObject(it).getString("text") }.trim()
            }
        }
}
