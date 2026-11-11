package org.omarchy.mail.ui

import android.annotation.SuppressLint
import android.content.Intent
import android.net.Uri
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Forward
import androidx.compose.material.icons.automirrored.filled.Reply
import androidx.compose.material.icons.automirrored.filled.ReplyAll
import androidx.compose.material.icons.filled.Archive
import androidx.compose.material.icons.filled.AttachFile
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.MarkEmailUnread
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.BottomAppBar
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import org.omarchy.mail.core.AttachmentInfo
import org.omarchy.mail.core.CalendarEvent
import org.omarchy.mail.core.Core
import org.omarchy.mail.core.Invite
import org.omarchy.mail.core.MessageDetail
import org.omarchy.mail.core.MessageSummary
import org.omarchy.mail.core.OutboxReport
import org.omarchy.mail.core.PendingSend
import org.omarchy.mail.core.PlannerEvent
import org.omarchy.mail.core.PreparedHtml
import org.omarchy.mail.core.args
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.time.Instant

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ReaderScreen(model: AppViewModel, summary: MessageSummary) {
    if (summary.folder == "Outbox") return OutboxReader(model, summary)
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val dark = isSystemInDarkTheme()
    var detail by remember(summary.id) { mutableStateOf<MessageDetail?>(null) }
    var html by remember(summary.id) { mutableStateOf<PreparedHtml?>(null) }
    var remote by remember(summary.id) { mutableStateOf(false) }
    var invite by remember(summary.id) { mutableStateOf<Pair<Invite, String>?>(null) }
    var inviteStatus by remember(summary.id) { mutableStateOf("") }
    var menu by remember { mutableStateOf(false) }
    var confirmUnsubscribe by remember { mutableStateOf(false) }

    suspend fun loadHtml() {
        html = runCatching {
            Core.get<PreparedHtml>("message.html", args {
                put("id", summary.id); put("allow_remote", remote); put("foreground", if (dark) "#e6e1e5" else "#1c1b1f")
            })
        }.getOrNull()
    }

    LaunchedEffect(summary.id) {
        detail = runCatching { Core.get<MessageDetail?>("message.get", args { put("id", summary.id) }) }.getOrNull()
        if (detail?.bodyHtml != null) {
            val prefs = Core.raw("preferences.get").jsonObject
            val trusted = (prefs["allowed_remote_image_senders"] as? JsonArray)?.map { it.jsonPrimitive.content.lowercase() }.orEmpty()
            remote = !(prefs["block_remote_images"]?.jsonPrimitive?.boolean ?: true) || summary.senderEmail.lowercase() in trusted
            loadHtml()
        }
        detail?.attachments?.firstOrNull { it.contentType.equals("text/calendar", true) || it.filename.endsWith(".ics", true) }
            ?.let { file -> withContext(Dispatchers.IO) { runCatching { File(file.cachePath).readText() }.getOrNull() } }
            ?.let { text ->
                runCatching { Core.get<Invite>("calendar.engine", args { putJsonObject("request") { put("action", "invite"); put("ics", text) } }) }
                    .getOrNull()?.let { invite = it to text }
            }
        if (summary.unread) {
            delay(1500)
            model.setUnread(listOf(summary.id), false)
        }
    }

    fun leave(target: String) {
        val next = model.move(listOf(summary.id), target)
        if (next != null) model.replaceTop(Screen.Reader(next)) else model.back()
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = {},
                navigationIcon = { IconButton(onClick = { model.back() }) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") } },
                actions = {
                    IconButton(onClick = { leave("Archive") }) { Icon(Icons.Default.Archive, "Archive") }
                    IconButton(onClick = { leave("Trash") }) { Icon(Icons.Default.Delete, "Delete") }
                    IconButton(onClick = { model.setUnread(listOf(summary.id), true); model.back() }) {
                        Icon(Icons.Default.MarkEmailUnread, "Mark as unread")
                    }
                    IconButton(onClick = { menu = true }) { Icon(Icons.Default.MoreVert, "More") }
                    DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                        DropdownMenuItem(text = { Text(if (summary.starred) "Remove star" else "Star") },
                            onClick = { menu = false; model.setStarred(listOf(summary.id), !summary.starred) })
                        if (summary.folder == "Snoozed") {
                            DropdownMenuItem(text = { Text("Unsnooze") }, onClick = { menu = false; model.unsnooze(summary.id); model.back() })
                        } else Format.laterChoices().forEach { (label, at) ->
                            DropdownMenuItem(text = { Text("Snooze: $label") }, onClick = {
                                menu = false; model.snooze(listOf(summary.id), at); model.back()
                            })
                        }
                        if (summary.listUnsubscribe != null) {
                            DropdownMenuItem(text = { Text("Unsubscribe…") }, onClick = { menu = false; confirmUnsubscribe = true })
                        }
                        DropdownMenuItem(text = { Text("Add to calendar…") }, onClick = {
                            menu = false
                            val start = java.time.LocalDateTime.now().plusDays(1).withHour(9).withMinute(0)
                            model.open(Screen.Planner(CalendarEvent(title = summary.subject, startsAt = start.format(Format.planner),
                                endsAt = start.plusHours(1).format(Format.planner), messageId = summary.id)))
                        })
                        DropdownMenuItem(text = { Text("Create todo") }, onClick = {
                            menu = false
                            scope.launch {
                                Core.raw("todos.save", args { putJsonObject("todo") { put("id", 0); put("title", summary.subject); put("notes", ""); put("completed", false); put("message_id", summary.id) } })
                                model.status = "Todo created"
                            }
                        })
                    }
                },
            )
        },
        bottomBar = {
            BottomAppBar {
                if (summary.folder == "Drafts") {
                    Button(onClick = { model.replaceTop(Screen.Compose(ComposeRequest.Draft(summary.id))) }, modifier = Modifier.padding(horizontal = 12.dp)) {
                        Text("Edit draft")
                    }
                } else {
                    TextButton(onClick = { model.open(Screen.Compose(ComposeRequest.Reply(summary.id, false))) }, modifier = Modifier.weight(1f)) {
                        Icon(Icons.AutoMirrored.Filled.Reply, null); Spacer(Modifier.width(6.dp)); Text("Reply")
                    }
                    TextButton(onClick = { model.open(Screen.Compose(ComposeRequest.Reply(summary.id, true))) }, modifier = Modifier.weight(1f)) {
                        Icon(Icons.AutoMirrored.Filled.ReplyAll, null); Spacer(Modifier.width(6.dp)); Text("Reply all")
                    }
                    TextButton(onClick = { model.open(Screen.Compose(ComposeRequest.Forward(summary.id))) }, modifier = Modifier.weight(1f)) {
                        Icon(Icons.AutoMirrored.Filled.Forward, null); Spacer(Modifier.width(6.dp)); Text("Forward")
                    }
                }
            }
        },
    ) { padding ->
        Column(Modifier.padding(padding).fillMaxSize()) {
            Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                SelectionContainer { Text(summary.subject.ifBlank { "(no subject)" }, style = MaterialTheme.typography.titleLarge) }
                Text(if (summary.senderName.isBlank()) summary.senderEmail else "${summary.senderName} <${summary.senderEmail}>",
                    style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
                Text("To: ${summary.recipients}", style = MaterialTheme.typography.bodySmall, maxLines = 2,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
                Text(Format.fullDate(summary.receivedAt), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                detail?.attachments?.filter { it.contentId == null }?.takeIf { it.isNotEmpty() }?.let { files ->
                    Row(Modifier.horizontalScroll(rememberScrollState()).padding(top = 6.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        files.forEach { file ->
                            AssistChip(onClick = { scope.launch { openAttachment(context, model, summary.id, file) } },
                                label = { Text("${file.filename} · ${Format.size(file.size)}") },
                                leadingIcon = { Icon(Icons.Default.AttachFile, null) })
                        }
                    }
                }
                invite?.let { (data, ics) ->
                    Card(Modifier.fillMaxWidth().padding(top = 8.dp)) {
                        Column(Modifier.padding(12.dp)) {
                            Text("${if (data.cancelled) "Cancelled" else "Invitation"}: ${data.title}", fontWeight = FontWeight.SemiBold)
                            Text("${data.startsAt} – ${data.endsAt}${if (data.location.isBlank()) "" else " · ${data.location}"}", style = MaterialTheme.typography.bodySmall)
                            if (data.method == "REQUEST" && !data.cancelled && data.organizerEmail.isNotBlank()) {
                                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(top = 6.dp)) {
                                    listOf("Accept" to "ACCEPTED", "Maybe" to "TENTATIVE", "Decline" to "DECLINED").forEach { (label, partstat) ->
                                        OutlinedButton(onClick = { scope.launch { inviteStatus = respond(context, model, summary, data, ics, partstat) } }) { Text(label) }
                                    }
                                }
                            }
                            if (inviteStatus.isNotBlank()) Text(inviteStatus, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                }
                if (html?.hasRemoteImages == true && !remote) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text("Remote images blocked", style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
                        TextButton(onClick = { remote = true; scope.launch { loadHtml() } }) { Text("Load") }
                        TextButton(onClick = { scope.launch { trustSender(model, summary.senderEmail); remote = true; loadHtml() } }) { Text("Always") }
                    }
                }
            }
            HorizontalDivider()
            val page = html
            when {
                page != null -> MailWebView(page.html, Modifier.weight(1f).fillMaxWidth())
                detail != null -> SelectionContainer {
                    Text(detail!!.body, Modifier.verticalScroll(rememberScrollState()).padding(16.dp).fillMaxWidth())
                }
            }
        }
    }

    if (confirmUnsubscribe) {
        AlertDialog(
            onDismissRequest = { confirmUnsubscribe = false },
            title = { Text("Unsubscribe from ${summary.sender}?") },
            text = { Text("Omarchy Mail will ask the sender to stop this mailing list.") },
            confirmButton = { TextButton(onClick = { confirmUnsubscribe = false; scope.launch { model.status = unsubscribe(context, summary) } }) { Text("Unsubscribe") } },
            dismissButton = { TextButton(onClick = { confirmUnsubscribe = false }) { Text("Cancel") } },
        )
    }
}

/** Sanitised mail HTML: no JavaScript, no storage, links open in the browser. */
@SuppressLint("SetJavaScriptEnabled")
@Composable
fun MailWebView(html: String, modifier: Modifier) {
    AndroidView(
        modifier = modifier,
        factory = { context ->
            WebView(context).apply {
                settings.javaScriptEnabled = false
                settings.domStorageEnabled = false
                settings.allowFileAccess = false
                settings.allowContentAccess = false
                settings.loadWithOverviewMode = true
                settings.useWideViewPort = true
                settings.builtInZoomControls = true
                settings.displayZoomControls = false
                setBackgroundColor(android.graphics.Color.TRANSPARENT)
                webViewClient = object : WebViewClient() {
                    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                        val scheme = request.url.scheme?.lowercase()
                        if (scheme in listOf("http", "https", "mailto")) {
                            runCatching { context.startActivity(Intent(Intent.ACTION_VIEW, request.url)) }
                        }
                        return true
                    }
                }
                loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
            }
        },
        update = { view ->
            if (view.tag != html) {
                view.tag = html
                view.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
            }
        },
    )
}

private suspend fun trustSender(model: AppViewModel, email: String) {
    val prefs = Core.raw("preferences.get").jsonObject
    val trusted = ((prefs["allowed_remote_image_senders"] as? JsonArray)?.map { it.jsonPrimitive.content }.orEmpty() + email.lowercase()).distinct().sorted()
    val updated = JsonObject(prefs + ("allowed_remote_image_senders" to JsonArray(trusted.map { JsonPrimitive(it) })))
    runCatching { Core.run("preferences.set", args { put("preferences", updated) }) }
    model.status = "Images from $email will always load"
}

private suspend fun openAttachment(context: android.content.Context, model: AppViewModel, messageId: Long, file: AttachmentInfo) {
    var path = file.cachePath
    if (!File(path).exists()) {
        model.status = "Downloading ${file.filename}…"
        val refreshed = runCatching { Core.get<MessageDetail>("message.fetch", args { put("id", messageId) }) }.getOrNull()
        path = refreshed?.attachments?.firstOrNull { it.filename == file.filename }?.cachePath ?: return run { model.status = "Couldn’t download ${file.filename}" }
    }
    val uri = FileProvider.getUriForFile(context, "org.omarchy.mail.files", File(path))
    val intent = Intent(Intent.ACTION_VIEW).setDataAndType(uri, file.contentType.ifBlank { "*/*" }).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    runCatching { context.startActivity(Intent.createChooser(intent, file.filename)) }.onFailure { model.status = "No app can open ${file.filename}" }
}

private suspend fun respond(context: android.content.Context, model: AppViewModel, summary: MessageSummary, invite: Invite, ics: String, partstat: String): String {
    val account = model.accounts.firstOrNull { it.id == summary.accountId } ?: return "This message is not linked to an account"
    val events = runCatching { Core.get<List<PlannerEvent>>("calendar.events") }.getOrDefault(emptyList())
    val existing = events.firstOrNull { it.title == invite.title && it.startsAt == invite.startsAt && !it.subscription }
    if (partstat == "DECLINED") existing?.let { Core.run("calendar.delete", args { put("id", it.id) }) }
    else if (existing == null) Core.raw("calendar.save", args {
        put("event", Core.json.encodeToJsonElement(CalendarEvent.serializer(),
            CalendarEvent(title = invite.title, notes = invite.notes, startsAt = invite.startsAt, endsAt = invite.endsAt, location = invite.location, messageId = summary.id)))
    })
    val verb = mapOf("ACCEPTED" to "Accepted", "TENTATIVE" to "Tentatively accepted", "DECLINED" to "Declined")[partstat]!!
    return runCatching {
        val reply = Core.raw("calendar.engine", args { putJsonObject("request") {
            put("action", "invite_reply"); put("ics", ics); put("email", account.email); put("name", account.displayName); put("partstat", partstat)
        } }).jsonObject["ics"]!!.jsonPrimitive.content
        val file = File(context.cacheDir, "invite-${System.nanoTime()}/invite-reply.ics").apply { parentFile?.mkdirs(); writeText(reply) }
        val message = Outgoing(account.id!!, invite.organizerEmail, "", "", "$verb: ${invite.title}",
            "${account.label} has ${verb.lowercase()} the invitation: ${invite.title}", listOf(file.absolutePath))
        Core.raw("send.queue", message.arguments(Instant.now()))
        val report = Core.get<OutboxReport>("outbox.send_due", args { put("account_id", account.id) })
        file.parentFile?.deleteRecursively()
        if (report.error == null) "$verb · reply sent" else "$verb · reply waiting in Outbox"
    }.getOrElse { "$verb · couldn’t send the reply: ${it.message}" }
}

private suspend fun unsubscribe(context: android.content.Context, summary: MessageSummary): String {
    val targets = summary.listUnsubscribe.orEmpty().split(',').map { it.trim().trim('<', '>') }
    val https = targets.firstOrNull { it.startsWith("https://", true) }
    val mailto = targets.firstOrNull { it.startsWith("mailto:", true) }
    return when {
        summary.listUnsubscribeOneClick && https != null -> withContext(Dispatchers.IO) {
            runCatching {
                val connection = URL(https).openConnection() as HttpURLConnection
                connection.requestMethod = "POST"
                connection.doOutput = true
                connection.setRequestProperty("Content-Type", "application/x-www-form-urlencoded")
                connection.outputStream.use { it.write("List-Unsubscribe=One-Click".toByteArray()) }
                if (connection.responseCode in 200..299) "Unsubscribed" else "Unsubscribe request failed (${connection.responseCode})"
            }.getOrElse { "Unsubscribe request failed" }
        }
        mailto != null && summary.accountId != null -> {
            val uri = Uri.parse(mailto)
            val address = mailto.removePrefix("mailto:").substringBefore('?')
            val query = Uri.parse("x://x?" + mailto.substringAfter('?', ""))
            Core.raw("send.queue", Outgoing(summary.accountId, address, "", "", query.getQueryParameter("subject") ?: "unsubscribe",
                query.getQueryParameter("body") ?: "unsubscribe", emptyList()).arguments(Instant.now()))
            runCatching { Core.raw("outbox.send_due", args { put("account_id", summary.accountId) }) }
            uri.toString().let { "Unsubscribe email sent" }
        }
        https != null -> { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(https))); "Opened the unsubscribe page" }
        else -> "No usable unsubscribe link"
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun OutboxReader(model: AppViewModel, summary: MessageSummary) {
    val scope = rememberCoroutineScope()
    var send by remember { mutableStateOf<PendingSend?>(null) }
    var confirmDiscard by remember { mutableStateOf(false) }
    LaunchedEffect(summary.id) {
        send = runCatching { Core.get<List<PendingSend>>("outbox.list") }.getOrDefault(emptyList()).firstOrNull { it.id == -summary.id }
    }
    Scaffold(topBar = {
        TopAppBar(title = { Text("Outbox") },
            navigationIcon = { IconButton(onClick = { model.back() }) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") } })
    }) { padding ->
        Column(Modifier.padding(padding).padding(16.dp).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val item = send ?: return@Column Text("This message has already been sent.")
            Text(item.subject.ifBlank { "(no subject)" }, style = MaterialTheme.typography.titleLarge)
            Text("To: ${item.to}", color = MaterialTheme.colorScheme.onSurfaceVariant)
            Card(Modifier.fillMaxWidth()) {
                Text(when {
                    item.scheduled -> "Scheduled to send ${item.nextAttemptAt?.let { Format.instant(it) }?.let(Format::dayTime) ?: ""}"
                    item.lastError != null -> "Not sent yet: ${item.lastError}"
                    else -> "Waiting to send"
                }, Modifier.padding(12.dp))
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(onClick = {
                    scope.launch {
                        runCatching { Core.run("outbox.retry", args { put("id", item.id) }) }
                        val report = runCatching { Core.get<OutboxReport>("outbox.send_due", args { put("account_id", item.accountId) }) }.getOrNull()
                        model.status = report?.error?.let { "Still not sent: $it" } ?: "Message sent"
                        model.reload(); model.back()
                    }
                }) { Text(if (item.scheduled) "Send now" else "Retry now") }
                OutlinedButton(onClick = {
                    scope.launch {
                        val pulled = runCatching { Core.get<PendingSend?>("outbox.cancel", args { put("id", item.id) }) }.getOrNull() ?: return@launch
                        model.reload()
                        model.replaceTop(Screen.Compose(ComposeRequest.Prefill(pulled.accountId, pulled.to, pulled.cc.joinToString(", "),
                            pulled.bcc.joinToString(", "), pulled.subject, pulled.body, pulled.attachments.map { it.path }, pulled.bodyHtml)))
                    }
                }) { Text("Edit") }
                OutlinedButton(onClick = { confirmDiscard = true }) { Text("Discard") }
            }
            HorizontalDivider()
            Text(item.body)
        }
    }
    if (confirmDiscard) AlertDialog(
        onDismissRequest = { confirmDiscard = false },
        title = { Text("Discard this message?") },
        text = { Text("It will not be sent, and it can’t be recovered.") },
        confirmButton = { TextButton(onClick = {
            confirmDiscard = false
            scope.launch { runCatching { Core.run("outbox.discard", args { put("id", -summary.id) }) }; model.reload(); model.back() }
        }) { Text("Discard") } },
        dismissButton = { TextButton(onClick = { confirmDiscard = false }) { Text("Cancel") } },
    )
}
