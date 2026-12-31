package uk.ccez.whisper

import android.app.Service
import android.content.Intent
import com.google.android.gms.tasks.Tasks
import com.google.mlkit.common.model.DownloadConditions
import com.google.mlkit.common.model.RemoteModelManager
import com.google.mlkit.nl.translate.TranslateLanguage
import com.google.mlkit.nl.translate.TranslateRemoteModel
import com.google.mlkit.nl.translate.Translation
import com.google.mlkit.nl.translate.TranslatorOptions
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.asExecutor

class TranslationService : Service() {
    private val binder = object : ITranslation.Stub() {
        override fun state(language: String?) =
            signedCall(translationSigners, UNSUPPORTED) { translations.state(language) }

        override fun request(language: String?, wifiOnly: Boolean) =
            signedCall(translationSigners, UNSUPPORTED) { translations.request(language, wifiOnly) }

        override fun translate(text: String?, from: String?, to: String?) =
            signedCall<String?>(translationSigners, null) { translations.translate(text, from, to) }
    }

    override fun onBind(intent: Intent) = binder
}

internal val translations = TranslationModels(MlKit)

private object MlKit : TranslationBackend {
    private val manager get() = RemoteModelManager.getInstance()
    private fun model(code: String) = TranslateRemoteModel.Builder(code).build()

    override fun language(tag: String): String? =
        TranslateLanguage.fromLanguageTag(tag) ?: TranslateLanguage.fromLanguageTag(tag.substringBefore('-'))

    override fun downloaded() =
        Tasks.await(manager.getDownloadedModels(TranslateRemoteModel::class.java)).map { it.language }.toSet()

    override fun request(code: String, wifiOnly: Boolean, done: (Boolean) -> Unit) {
        val conditions = DownloadConditions.Builder().apply { if (wifiOnly) requireWifi() }.build()
        manager.download(model(code), conditions).addOnCompleteListener(Dispatchers.IO.asExecutor()) {
            done(it.isSuccessful)
        }
    }

    override fun delete(code: String) {
        Tasks.await(manager.deleteDownloadedModel(model(code)))
    }

    override fun open(from: String, to: String): TranslationPair {
        // Fail closed if the process-local ML Kit log filter cannot be installed.
        System.loadLibrary("translation_privacy")
        val client = Translation.getClient(
            TranslatorOptions.Builder().setSourceLanguage(from).setTargetLanguage(to).build()
        )
        return object : TranslationPair {
            override fun translate(text: String): String = Tasks.await(client.translate(text))
            override fun close() = client.close()
        }
    }
}
