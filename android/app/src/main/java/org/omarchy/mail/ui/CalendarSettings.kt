package org.omarchy.mail.ui

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.json.putJsonObject
import org.omarchy.mail.core.Core
import org.omarchy.mail.core.OAuthStart
import org.omarchy.mail.core.PlannerEvent
import org.omarchy.mail.core.args
import java.util.UUID

@Serializable private data class RemoteChoice(val id: String = "", val url: String = "", val name: String = "")
@Serializable private data class ICloudDiscovery(val calendars: List<RemoteChoice> = emptyList())

private sealed interface CalendarDialog {
    data object ICloud : CalendarDialog
    data object Google : CalendarDialog
    data class Tasks(val email: String) : CalendarDialog
    data object Subscription : CalendarDialog
}

/** Settings → Calendars: the same connections the desktop apps offer. */
@Composable
fun CalendarSettings(prefs: JsonObject?, update: (String, JsonElement) -> Unit, report: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    var dialog by remember { mutableStateOf<CalendarDialog?>(null) }
    fun obj(key: String) = prefs?.get(key) as? JsonObject
    fun JsonObject.text(key: String) = this[key]?.jsonPrimitive?.contentOrNull.orEmpty()
    fun sync() = scope.launch { runCatching { Core.raw("calendar.sync") }.onFailure { report(it.message ?: "Calendar sync failed") } }
    fun disconnect(key: String) { update(key, JsonNull); sync() }

    val icloud = obj("icloud_calendar")
    val google = obj("google_calendar")
    val tasks = obj("google_tasks")
    if (icloud != null) Connected("iCloud · ${icloud.text("calendar_name")}", icloud.text("username")) { disconnect("icloud_calendar") }
    else ListItem(headlineContent = { Text("Connect iCloud Calendar") }, leadingContent = { Icon(Icons.Default.Add, null) },
        modifier = Modifier.clickable { dialog = CalendarDialog.ICloud })
    if (google != null) {
        Connected("Google · ${google.text("calendar_name")}", google.text("email")) { disconnect("google_calendar") }
        if (tasks != null) Connected("Todos sync with “${tasks.text("list_name")}”", "Google Tasks") { disconnect("google_tasks") }
        else ListItem(headlineContent = { Text("Sync todos with Google Tasks") }, leadingContent = { Icon(Icons.Default.Add, null) },
            modifier = Modifier.clickable { dialog = CalendarDialog.Tasks(google.text("email")) })
    } else ListItem(headlineContent = { Text("Connect Google Calendar") }, leadingContent = { Icon(Icons.Default.Add, null) },
        modifier = Modifier.clickable { dialog = CalendarDialog.Google })

    if (icloud != null && google != null) {
        var open by remember { mutableStateOf(false) }
        val choices = listOf(null to "Automatic (iCloud first)", "icloud" to "iCloud", "google" to "Google")
        val current = prefs?.get("new_event_calendar")?.jsonPrimitive?.contentOrNull
        ListItem(
            headlineContent = { Text("New events upload to") },
            supportingContent = { Text(choices.firstOrNull { it.first == current }?.second ?: choices[0].second) },
            modifier = Modifier.clickable { open = true },
            trailingContent = {
                DropdownMenu(open, { open = false }) {
                    choices.forEach { (value, label) ->
                        DropdownMenuItem(text = { Text(label) }, onClick = { open = false; update("new_event_calendar", value?.let(::JsonPrimitive) ?: JsonNull) })
                    }
                }
            },
        )
    }

    val feeds = (prefs?.get("calendar_subscriptions") as? JsonArray)?.map { it.jsonObject } ?: emptyList()
    feeds.forEachIndexed { index, feed ->
        ListItem(
            headlineContent = { Text(feed.text("name")) },
            supportingContent = { Text("Subscription", maxLines = 1) },
            trailingContent = {
                Row {
                    Switch(feed["visible"]?.jsonPrimitive?.booleanOrNull ?: true, { on ->
                        update("calendar_subscriptions", JsonArray(feeds.mapIndexed { i, f -> if (i == index) JsonObject(f + ("visible" to JsonPrimitive(on))) else f }))
                    })
                    IconButton(onClick = { update("calendar_subscriptions", JsonArray(feeds.filterIndexed { i, _ -> i != index })); sync() }) {
                        Icon(Icons.Default.Delete, "Remove subscription")
                    }
                }
            },
        )
    }
    ListItem(headlineContent = { Text("Subscribe to a calendar…") }, leadingContent = { Icon(Icons.Default.Add, null) },
        modifier = Modifier.clickable { dialog = CalendarDialog.Subscription })

    suspend fun uploadCutoff() = runCatching { Core.get<List<PlannerEvent>>("calendar.events") }.getOrDefault(emptyList()).maxOfOrNull { it.id } ?: 0L
    when (val current = dialog) {
        null -> {}
        CalendarDialog.ICloud -> ICloudDialog(onDismiss = { dialog = null }) { username, calendar ->
            dialog = null
            scope.launch {
                update("icloud_calendar", buildJsonObject {
                    put("username", username); put("calendar_url", calendar.url); put("calendar_name", calendar.name)
                    put("namespace", UUID.randomUUID().toString()); put("upload_after", uploadCutoff())
                })
                sync()
            }
        }
        CalendarDialog.Google -> GoogleDialog(onDismiss = { dialog = null }) { email, calendar ->
            dialog = null
            scope.launch {
                update("google_calendar", buildJsonObject {
                    put("email", email); put("calendar_id", calendar.id); put("calendar_name", calendar.name)
                    put("namespace", UUID.randomUUID().toString()); put("upload_after", uploadCutoff())
                })
                sync()
            }
        }
        is CalendarDialog.Tasks -> ChoiceDialog("Google Tasks list", { dialog = null }, {
            Core.get<List<RemoteChoice>>("google.discover", args { put("email", current.email); put("tasks", true) })
        }) { list ->
            dialog = null
            update("google_tasks", buildJsonObject { put("email", current.email); put("list_id", list.id); put("list_name", list.name) })
            sync()
        }
        CalendarDialog.Subscription -> SubscriptionDialog({ dialog = null }) { name, url ->
            dialog = null
            update("calendar_subscriptions", JsonArray(feeds + buildJsonObject { put("name", name); put("url", url); put("visible", true) }))
            sync()
        }
    }
}

@Composable
private fun Connected(title: String, detail: String, onDisconnect: () -> Unit) {
    ListItem(
        headlineContent = { Text(title) },
        supportingContent = { Text(detail) },
        leadingContent = { Icon(Icons.Default.CheckCircle, null, tint = MaterialTheme.colorScheme.primary) },
        trailingContent = { TextButton(onClick = onDisconnect) { Text("Disconnect") } },
    )
}

@Composable
private fun ICloudDialog(onDismiss: () -> Unit, onChoose: (String, RemoteChoice) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var appleId by remember { mutableStateOf("") }
    var password by remember { mutableStateOf("") }
    var choices by remember { mutableStateOf<List<RemoteChoice>>(emptyList()) }
    var status by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("iCloud Calendar") },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (choices.isEmpty()) {
                    OutlinedTextField(appleId, { appleId = it }, label = { Text("Apple Account email") }, singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Email), modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(password, { password = it }, label = { Text("App-specific password") }, singleLine = true,
                        visualTransformation = PasswordVisualTransformation(), modifier = Modifier.fillMaxWidth())
                    Text("How to create an app-specific password", color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.clickable { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://support.apple.com/en-gb/102654"))) })
                } else {
                    Text("Choose a calendar")
                    choices.forEach { calendar -> OutlinedButton(onClick = { onChoose(appleId.trim(), calendar) }, Modifier.fillMaxWidth()) { Text(calendar.name) } }
                }
                status?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
        },
        confirmButton = {
            if (choices.isEmpty()) TextButton(enabled = !busy && appleId.contains('@') && password.isNotBlank(), onClick = {
                busy = true; status = "Finding iCloud calendars…"
                scope.launch {
                    runCatching {
                        val found = Core.get<ICloudDiscovery>("calendar.engine", args {
                            putJsonObject("request") { put("action", "discover"); put("username", appleId.trim()); put("password", password.trim()) }
                        })
                        Core.run("secrets.store", args { put("account", appleId.trim()); put("slot", "icloud-calendar"); put("value", password.trim()) })
                        found.calendars
                    }.onSuccess { choices = it; status = if (it.isEmpty()) "No calendars found." else null }
                        .onFailure { status = it.message }
                    busy = false
                }
            }) { Text("Find calendars") }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

@Composable
private fun GoogleDialog(onDismiss: () -> Unit, onChoose: (String, RemoteChoice) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var email by remember { mutableStateOf("") }
    var choices by remember { mutableStateOf<List<RemoteChoice>>(emptyList()) }
    var status by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Google Calendar") },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (choices.isEmpty()) {
                    OutlinedTextField(email, { email = it }, label = { Text("Google account email") }, singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Email), modifier = Modifier.fillMaxWidth())
                    Text("You’ll sign in with Google in your browser, then come back here.")
                } else {
                    Text("Choose a calendar")
                    choices.forEach { calendar -> OutlinedButton(onClick = { onChoose(email.trim(), calendar) }, Modifier.fillMaxWidth()) { Text(calendar.name) } }
                }
                status?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
        },
        confirmButton = {
            if (choices.isEmpty()) TextButton(enabled = !busy && email.contains('@'), onClick = {
                busy = true
                scope.launch {
                    runCatching {
                        val start = Core.get<OAuthStart>("oauth.begin", args { put("email", email.trim()); put("scope", "google-calendar") })
                        context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(start.url)))
                        status = "Waiting for Google sign-in in your browser…"
                        Core.run("oauth.complete", args {
                            put("handle", start.handle); put("email", email.trim())
                            putJsonArray("protocols") { add(JsonPrimitive("google-calendar")) }
                        })
                        Core.get<List<RemoteChoice>>("google.discover", args { put("email", email.trim()) })
                    }.onSuccess { choices = it; status = if (it.isEmpty()) "No calendars found." else null }
                        .onFailure { status = it.message }
                    busy = false
                }
            }) { Text("Sign in with Google") }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

@Composable
private fun ChoiceDialog(title: String, onDismiss: () -> Unit, load: suspend () -> List<RemoteChoice>, onChoose: (RemoteChoice) -> Unit) {
    var choices by remember { mutableStateOf<List<RemoteChoice>?>(null) }
    var status by remember { mutableStateOf<String?>("Loading…") }
    androidx.compose.runtime.LaunchedEffect(Unit) {
        runCatching { load() }.onSuccess { choices = it; status = if (it.isEmpty()) "Nothing found." else null }.onFailure { status = it.message }
    }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                choices?.forEach { choice -> OutlinedButton(onClick = { onChoose(choice) }, Modifier.fillMaxWidth()) { Text(choice.name) } }
                status?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
        },
        confirmButton = {},
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

@Composable
private fun SubscriptionDialog(onDismiss: () -> Unit, onAdd: (String, String) -> Unit) {
    var name by remember { mutableStateOf("") }
    var url by remember { mutableStateOf("") }
    val normalized = url.trim().let { if (it.lowercase().startsWith("webcal://")) "https://" + it.substring(9) else it }
    val valid = name.isNotBlank() && normalized.lowercase().startsWith("https://")
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Subscribe to a calendar") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(name, { name = it }, label = { Text("Name") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                OutlinedTextField(url, { url = it }, label = { Text("Calendar link (webcal:// or https://)") }, singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri), modifier = Modifier.fillMaxWidth())
            }
        },
        confirmButton = { TextButton(enabled = valid, onClick = { onAdd(name.trim(), normalized) }) { Text("Add") } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}
