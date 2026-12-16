package org.omarchy.mail.ui

import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.AttachFile
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.InputChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import org.omarchy.mail.core.Contact
import org.omarchy.mail.core.Core
import org.omarchy.mail.core.MessageDetail
import org.omarchy.mail.core.args
import java.io.File

@OptIn(ExperimentalMaterial3Api::class, FlowPreview::class)
@Composable
fun ComposeScreen(model: AppViewModel, request: ComposeRequest) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var accountId by remember { mutableStateOf(model.accounts.firstOrNull()?.id) }
    var to by remember { mutableStateOf("") }
    var cc by remember { mutableStateOf("") }
    var bcc by remember { mutableStateOf("") }
    var showCc by remember { mutableStateOf(false) }
    var subject by remember { mutableStateOf("") }
    var body by remember { mutableStateOf("") }
    val attachments = remember { mutableStateListOf<String>() }
    var draftId by remember { mutableStateOf<Long?>(null) }
    var openedDraft by remember { mutableStateOf(false) }
    var replyToMessageId by remember { mutableStateOf<Long?>(null) }
    var inReplyTo by remember { mutableStateOf<String?>(null) }
    var references by remember { mutableStateOf<String?>(null) }
    var contacts by remember { mutableStateOf<List<Contact>>(emptyList()) }
    var focused by remember { mutableStateOf<String?>(null) }
    var fromMenu by remember { mutableStateOf(false) }
    var moreMenu by remember { mutableStateOf(false) }
    var ready by remember { mutableStateOf(false) }
    var rich by remember { mutableStateOf(false) }
    val editor = rememberRichEditorState()
    val currentBody: () -> String = { if (rich) editor.text else body }
    val currentHtml: () -> String? = { if (rich) editor.html else null }

    LaunchedEffect(Unit) {
        contacts = runCatching { Core.get<List<Contact>>("contacts.list") }.getOrDefault(emptyList())
        val prefersRich = runCatching {
            Core.raw("preferences.get").jsonObject["compose_rich_text"]?.jsonPrimitive?.content == "true"
        }.getOrDefault(false)
        var quote: String? = null
        suspend fun detail(id: Long) = runCatching { Core.get<MessageDetail>("message.get", args { put("id", id) }) }.getOrNull()
        when (request) {
            ComposeRequest.New -> {}
            is ComposeRequest.Prefill -> {
                accountId = request.accountId ?: accountId
                to = request.to; cc = request.cc; bcc = request.bcc; subject = request.subject; body = request.body
                replyToMessageId = request.replyToMessageId
                inReplyTo = request.inReplyTo
                references = request.references
                attachments += request.attachments
                request.bodyHtml?.let { html -> rich = true; editor.setHtml(html) }
            }
            is ComposeRequest.Reply -> detail(request.id)?.let { message ->
                replyToMessageId = request.id
                accountId = message.accountId ?: accountId
                to = message.senderEmail
                if (request.all) {
                    val own = model.accounts.firstOrNull { it.id == message.accountId }?.email?.lowercase().orEmpty()
                    cc = message.recipients.split(',', ';').map { it.trim() }.filter { it.isNotBlank() && (own.isEmpty() || !it.lowercase().contains(own)) }.joinToString(", ")
                }
                subject = if (message.subject.lowercase().startsWith("re:")) message.subject else "Re: ${message.subject}"
                val intro = "On ${Format.fullDate(message.receivedAt)}, ${message.senderName.ifBlank { message.senderEmail }} wrote:"
                body = "\n\n$intro\n" + message.body.lines().joinToString("\n") { "> $it" }
                quote = "<br><br><div>${plainToHtml(intro)}</div><blockquote>${plainToHtml(message.body)}</blockquote>"
            }
            is ComposeRequest.Forward -> detail(request.id)?.let { message ->
                accountId = message.accountId ?: accountId
                subject = if (message.subject.lowercase().startsWith("fwd:")) message.subject else "Fwd: ${message.subject}"
                val header = "---------- Forwarded message ----------\nFrom: ${message.senderName} <${message.senderEmail}>\n" +
                    "Date: ${Format.fullDate(message.receivedAt)}\nSubject: ${message.subject}"
                body = "\n\n$header\n\n${message.body}"
                quote = "<br><br><div>${plainToHtml(header)}</div><br>" + (message.bodyHtml ?: plainToHtml(message.body))
                attachments += message.attachments.filter { it.contentId == null && File(it.cachePath).exists() }.map { it.cachePath }
            }
            is ComposeRequest.Draft -> detail(request.id)?.let { message ->
                draftId = request.id; openedDraft = true
                accountId = message.accountId ?: accountId
                message.recipients.lines().forEach { line ->
                    when {
                        line.startsWith("Cc:") -> cc = line.removePrefix("Cc:").trim()
                        line.startsWith("Bcc:") -> bcc = line.removePrefix("Bcc:").trim()
                        line.isNotBlank() -> to = line
                    }
                }
                subject = message.subject; body = message.body
                message.bodyHtml?.let { html -> rich = true; editor.setHtml(html) }
                attachments += message.attachments.filter { File(it.cachePath).exists() }.map { it.cachePath }
            }
        }
        if (prefersRich && !rich) {
            rich = true
            editor.setHtml(quote ?: plainToHtml(body))
        }
        showCc = cc.isNotBlank() || bcc.isNotBlank()
        ready = true
    }

    suspend fun saveDraft(): Boolean {
        if ((to + cc + bcc + subject + currentBody()).isBlank()) return false
        draftId = runCatching {
            Core.raw("drafts.save", args {
                accountId?.let { put("account_id", it) }; draftId?.let { put("id", it) }
                put("to", to); put("cc", cc); put("bcc", bcc); put("subject", subject); put("body", currentBody())
                currentHtml()?.let { put("body_html", it) }
            }).jsonPrimitive.content.toLong()
        }.getOrDefault(draftId)
        return true
    }

    // Autosave a few seconds after typing stops.
    LaunchedEffect(ready) {
        if (!ready) return@LaunchedEffect
        snapshotFlow { listOf(to, cc, bcc, subject, body, editor.html) }.debounce(3000).collect { saveDraft() }
    }

    fun close(keepDraft: Boolean) {
        scope.launch {
            if (keepDraft) { if (saveDraft()) model.status = "Draft saved" }
            else draftId?.let { id -> if (!openedDraft || true) runCatching { Core.run("drafts.delete", args { put("id", id) }) } }
            model.back()
        }
    }
    BackHandler { close(keepDraft = true) }

    fun send(at: java.time.Instant?) {
        val account = accountId ?: return run { model.status = "Add an account before sending" }
        if (to.isBlank()) return run { model.status = "Add at least one recipient" }
        val draft = draftId
        model.send(Outgoing(account, to, cc, bcc, subject, currentBody(), attachments.toList(), currentHtml(),
            replyToMessageId, inReplyTo, references), at)
        scope.launch { draft?.let { runCatching { Core.run("drafts.delete", args { put("id", it) }) } } }
        model.back()
    }

    val pick = rememberLauncherForActivityResult(ActivityResultContracts.GetMultipleContents()) { uris ->
        uris.forEach { uri -> copyToCache(context, uri)?.let { attachments += it } }
    }

    Scaffold(
        modifier = Modifier.imePadding(),
        topBar = {
            TopAppBar(
                title = { Text(if (openedDraft) "Edit draft" else "New message") },
                navigationIcon = { IconButton(onClick = { close(keepDraft = true) }) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Save draft and close") } },
                actions = {
                    IconButton(onClick = { pick.launch("*/*") }) { Icon(Icons.Default.AttachFile, "Attach") }
                    IconButton(onClick = { send(null) }) { Icon(Icons.AutoMirrored.Filled.Send, "Send") }
                    IconButton(onClick = { moreMenu = true }) { Icon(Icons.Default.MoreVert, "More") }
                    DropdownMenu(expanded = moreMenu, onDismissRequest = { moreMenu = false }) {
                        Format.laterChoices(includeLaterToday = false).forEach { (label, at) ->
                            DropdownMenuItem(text = { Text("Send later: $label · ${Format.dayTime(at)}") }, onClick = { moreMenu = false; send(at) })
                        }
                        DropdownMenuItem(text = { Text(if (rich) "Switch to plain text" else "Switch to formatted text") }, onClick = {
                            moreMenu = false
                            if (rich) { body = editor.text.trimEnd(); rich = false }
                            else { editor.setHtml(plainToHtml(body)); rich = true }
                        })
                        DropdownMenuItem(text = { Text(if (showCc) "Hide Cc/Bcc" else "Show Cc/Bcc") }, onClick = { moreMenu = false; showCc = !showCc })
                        DropdownMenuItem(text = { Text("Insert signature") }, onClick = {
                            moreMenu = false
                            scope.launch {
                                val account = model.accounts.firstOrNull { it.id == accountId } ?: return@launch
                                val prefs = Core.raw("preferences.get").jsonObject
                                val saved = (prefs["signatures"] as? JsonObject)?.get(account.email)?.jsonPrimitive?.content?.trim().orEmpty()
                                val signature = saved.ifBlank { "-- \n${account.label}" }
                                val htmlSignature = (prefs["html_signatures"] as? JsonObject)?.get(account.email)?.jsonPrimitive?.content?.trim().orEmpty()
                                if (rich) {
                                    editor.appendHtml("<br><br>" + htmlSignature.ifBlank { plainToHtml(signature) })
                                } else if (!body.contains(signature)) {
                                    body += (if (body.isBlank()) "" else "\n\n") + signature
                                }
                            }
                        })
                        DropdownMenuItem(text = { Text("Discard") }, onClick = { moreMenu = false; close(keepDraft = false) })
                    }
                },
            )
        },
    ) { padding ->
        Column(Modifier.padding(padding).fillMaxSize().verticalScroll(rememberScrollState())) {
            Row(Modifier.fillMaxWidth().clickable { fromMenu = true }.padding(horizontal = 16.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Text("From", color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(80.dp))
                Text(model.accounts.firstOrNull { it.id == accountId }?.let { "${it.label} <${it.email}>" } ?: "No account")
                DropdownMenu(expanded = fromMenu, onDismissRequest = { fromMenu = false }) {
                    model.accounts.forEach { account ->
                        DropdownMenuItem(text = { Text("${account.label} <${account.email}>") }, onClick = { accountId = account.id; fromMenu = false })
                    }
                }
            }
            HorizontalDivider()
            AddressRow("To", to, { to = it }, contacts, focused == "to") { focused = if (it) "to" else focused.takeIf { f -> f != "to" } }
            if (showCc) {
                AddressRow("Cc", cc, { cc = it }, contacts, focused == "cc") { focused = if (it) "cc" else focused.takeIf { f -> f != "cc" } }
                AddressRow("Bcc", bcc, { bcc = it }, contacts, focused == "bcc") { focused = if (it) "bcc" else focused.takeIf { f -> f != "bcc" } }
            }
            HeaderField("Subject", subject, { subject = it }, KeyboardOptions(capitalization = KeyboardCapitalization.Sentences))
            if (attachments.isNotEmpty()) {
                Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp, vertical = 6.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    attachments.forEach { path ->
                        InputChip(selected = false, onClick = { attachments.remove(path) }, label = { Text(File(path).name) },
                            trailingIcon = { Icon(Icons.Default.Close, "Remove") })
                    }
                }
            }
            if (rich) RichEditor(editor, Modifier.fillMaxWidth()) else TextField(
                value = body, onValueChange = { body = it },
                placeholder = { Text("Message") },
                modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp),
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                colors = clearFieldColors(),
                minLines = 12,
            )
        }
    }
}

@Composable
private fun clearFieldColors() = TextFieldDefaults.colors(
    focusedContainerColor = Color.Transparent, unfocusedContainerColor = Color.Transparent,
    focusedIndicatorColor = Color.Transparent, unfocusedIndicatorColor = Color.Transparent,
)

@Composable
private fun HeaderField(label: String, value: String, onChange: (String) -> Unit, options: KeyboardOptions = KeyboardOptions.Default,
                        onFocus: (Boolean) -> Unit = {}) {
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(start = 16.dp)) {
        Text(label, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, softWrap = false, modifier = Modifier.width(64.dp))
        TextField(value, onChange, singleLine = true, keyboardOptions = options, colors = clearFieldColors(),
            modifier = Modifier.fillMaxWidth().onFocusChanged { onFocus(it.isFocused) })
    }
    HorizontalDivider()
}

/** A recipients field with suggestions from people you have emailed. */
@Composable
private fun AddressRow(label: String, value: String, onChange: (String) -> Unit, contacts: List<Contact>, focused: Boolean, onFocus: (Boolean) -> Unit) {
    HeaderField(label, value, onChange, KeyboardOptions(keyboardType = KeyboardType.Email), onFocus)
    val done = value.substringBeforeLast(',', "").let { if (value.contains(',')) "$it," else "" }
    val typed = value.substringAfterLast(',').trim().lowercase()
    if (!focused || typed.length < 2) return
    val prefix = contacts.filter { c -> c.email.lowercase().startsWith(typed) || c.name.lowercase().split(' ').any { it.startsWith(typed) } }
    val inner = contacts.filter { c -> (c.email.lowercase().contains(typed) || c.name.lowercase().contains(typed)) && c !in prefix }
    (prefix + inner).take(5).forEach { contact ->
        Text(contact.formatted, modifier = Modifier.fillMaxWidth()
            .clickable { onChange((if (done.isBlank()) "" else "$done ") + contact.formatted + ", ") }
            .padding(start = 96.dp, end = 16.dp, top = 10.dp, bottom = 10.dp))
    }
    HorizontalDivider()
}

/** Copies a picked file into the app cache so the core can read it. */
private fun copyToCache(context: android.content.Context, uri: Uri): String? = runCatching {
    val name = context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
        if (cursor.moveToFirst()) cursor.getString(0) else null
    } ?: "attachment"
    val folder = File(context.cacheDir, "compose/${System.nanoTime()}").apply { mkdirs() }
    val target = File(folder, name.replace('/', '_'))
    context.contentResolver.openInputStream(uri)!!.use { input -> target.outputStream().use { input.copyTo(it) } }
    target.absolutePath
}.getOrNull()
