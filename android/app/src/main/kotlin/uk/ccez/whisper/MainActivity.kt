package uk.ccez.whisper

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.material3.Button
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import kotlinx.coroutines.launch
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val whisper = Model(this)
        val full = Model(this, Weights.Full)
        val nano = Model(this, Weights.Nano)
        setContent {
            MaterialTheme(colorScheme = if (isSystemInDarkTheme()) darkColorScheme() else lightColorScheme()) {
                Surface(Modifier.fillMaxSize()) {
                    Column(
                        Modifier.systemBarsPadding().verticalScroll(rememberScrollState()).padding(24.dp),
                        verticalArrangement = Arrangement.spacedBy(16.dp),
                        horizontalAlignment = Alignment.Start,
                    ) {
                        Text("Models", style = MaterialTheme.typography.headlineLarge)
                        Text("Speech recognition", style = MaterialTheme.typography.labelLarge)
                        Download(whisper)
                        HorizontalDivider()
                        Download(nano)
                        HorizontalDivider()
                        Download(full)
                        HorizontalDivider()
                        TranslationPanel()
                        val names by ProviderDefaults.active.collectAsState()
                        LaunchedEffect(Unit) {
                            withContext(Dispatchers.IO) { ProviderDefaults.exchange(applicationContext) }
                        }
                        names?.let {
                            HorizontalDivider()
                            Text("DeepSeek", style = MaterialTheme.typography.labelLarge)
                            Text("Flash · ${it.flash}")
                            Text("Pro · ${it.pro}")
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun Download(model: Model) {
    var ready by remember { mutableStateOf(model.ready) }
    var legacy by remember { mutableStateOf<SharedNano.Legacy?>(null) }
    var problem by remember { mutableStateOf(model.problem) }
    var progress by remember { mutableStateOf<Pair<Long, Long>?>(null) }
    var attempt by remember { mutableStateOf(0) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(model, attempt) {
        var waiting: Boolean
        do {
            val state = withContext(Dispatchers.IO) { Triple(model.progress(), model.ready, model.problem) }
            progress = state.first
            ready = state.second
            problem = state.third
            if (model.weights == Weights.Nano && !ready && progress == null) {
                legacy = withContext(Dispatchers.IO) { model.legacyNano() }
            }
            waiting = progress != null || (legacy == SharedNano.Legacy.PENDING && !ready)
            if (waiting) delay(1500)
        } while (waiting)
    }
    Text(model.weights.title, style = MaterialTheme.typography.titleLarge)
    val p = progress
    when {
        ready -> Text("Ready", color = MaterialTheme.colorScheme.primary)
        p != null -> {
            LinearProgressIndicator(progress = { p.first.toFloat() / p.second }, modifier = Modifier.fillMaxWidth())
            Text("${p.first / 1_000_000} of ${p.second / 1_000_000} MB", style = MaterialTheme.typography.bodySmall)
        }
        model.weights == Weights.Nano && legacy != SharedNano.Legacy.NONE ->
            Text(when (legacy) {
                SharedNano.Legacy.READY -> "Ready · Keys"
                SharedNano.Legacy.PENDING -> "Waiting for Keys"
                else -> "Checking…"
            }, color = MaterialTheme.colorScheme.primary)
        else -> {
            problem?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            Button(onClick = {
                scope.launch {
                    withContext(Dispatchers.IO) { model.download() }
                    attempt++
                }
            }) {
                Text(if (problem == null) "Download · ${model.weights.size / 1_000_000} MB" else "Retry")
            }
        }
    }
}
