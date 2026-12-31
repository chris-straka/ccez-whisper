package uk.ccez.whisper

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.google.mlkit.nl.translate.TranslateLanguage
import java.text.Collator
import java.util.Locale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@Composable
internal fun TranslationPanel() {
    val languages = remember {
        val collator = Collator.getInstance()
        TranslateLanguage.getAllLanguages().filter { it != "en" }
            .associateWith { Locale.forLanguageTag(it).displayLanguage }
            .entries.sortedWith { a, b -> collator.compare(a.value, b.value) }
    }
    val models by translations.inventory.collectAsState()
    var choosing by remember { mutableStateOf(false) }
    var removing by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    fun update(action: () -> Unit) {
        error = null
        scope.launch {
            try {
                withContext(Dispatchers.IO) { action() }
            } catch (_: Exception) {
                error = "Language unavailable"
            }
        }
    }
    fun download(code: String) {
        choosing = false
        update { translations.request(code, wifiOnly = false) }
    }
    LaunchedEffect(Unit) { update { translations.refresh() } }

    Text("Offline translation", style = MaterialTheme.typography.labelLarge)
    error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    val (listed, available) = languages.partition { it.key in models }
    for ((code, name) in listed) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(name, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
            when (models[code]) {
                READY -> TextButton(onClick = { removing = code }) { Text("Remove") }
                DOWNLOADING -> CircularProgressIndicator(Modifier.size(24.dp))
                else -> TextButton(onClick = { download(code) }) { Text("Retry") }
            }
        }
    }
    if (available.isNotEmpty()) {
        Button(onClick = { choosing = true }) { Text("Add language") }
    }
    if (choosing) {
        AlertDialog(
            onDismissRequest = { choosing = false },
            title = { Text("Download language") },
            text = {
                LazyColumn(Modifier.heightIn(max = 440.dp)) {
                    items(available, key = { it.key }) { (code, name) ->
                        TextButton(onClick = { download(code) }, modifier = Modifier.fillMaxWidth()) {
                            Text(name, Modifier.fillMaxWidth())
                        }
                    }
                }
            },
            confirmButton = { TextButton(onClick = { choosing = false }) { Text("Cancel") } },
        )
    }
    removing?.let { code ->
        AlertDialog(
            onDismissRequest = { removing = null },
            title = { Text("Remove ${Locale.forLanguageTag(code).displayLanguage} for all apps?") },
            confirmButton = {
                TextButton(onClick = {
                    removing = null
                    update { translations.remove(code) }
                }) { Text("Remove") }
            },
            dismissButton = { TextButton(onClick = { removing = null }) { Text("Cancel") } },
        )
    }
}
