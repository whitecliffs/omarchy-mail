package org.omarchy.mail.ui

import android.content.Intent
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Switch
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
import androidx.compose.ui.composed
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import org.omarchy.mail.core.Account
import org.omarchy.mail.core.BackupManifest
import org.omarchy.mail.core.Core
import org.omarchy.mail.core.Discovery
import org.omarchy.mail.core.OAuthStart
import org.omarchy.mail.core.ServerConfig
import org.omarchy.mail.core.StagedRestore
import org.omarchy.mail.core.args
import java.io.File
import kotlin.system.exitProcess

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(model: AppViewModel) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    var prefs by remember { mutableStateOf<JsonObject?>(null) }
    val saveLock = remember { kotlinx.coroutines.sync.Mutex() }
    var passphrase by remember { mutableStateOf<PassphraseRequest?>(null) }
    var restartPrompt by remember { mutableStateOf<String?>(null) }
    var signatureFor by remember { mutableStateOf<Account?>(null) }
    BackHandler { model.back() }

    LaunchedEffect(Unit) { prefs = runCatching { Core.raw("preferences.get").jsonObject }.getOrNull() }

    fun update(key: String, value: JsonElement) {
        val current = prefs ?: return
        val next = JsonObject(current + (key to value))
        prefs = next
        // Saves run one at a time, in order, so a quick second change can't be lost.
        scope.launch {
            saveLock.withLock { runCatching { Core.run("preferences.set", args { put("preferences", next) }) } }
                .onFailure { snackbar.showSnackbar(it.message ?: "Couldn’t save settings") }
        }
    }
    fun flag(key: String, default: Boolean) = prefs?.get(key)?.jsonPrimitive?.booleanOrNull ?: default
    fun number(key: String) = prefs?.get(key)?.let { runCatching { it.jsonPrimitive.intOrNull }.getOrNull() }

    // Backups are written to the cache, then copied to wherever the user picks.
    val backupFile = File(context.cacheDir, "backup/omarchy-mail.omailbackup")
    val saveBackup = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            runCatching {
                withContext(Dispatchers.IO) { context.contentResolver.openOutputStream(uri)!!.use { out -> backupFile.inputStream().use { it.copyTo(out) } } }
            }.onSuccess { snackbar.showSnackbar("Backup saved") }.onFailure { snackbar.showSnackbar("Couldn’t save backup: ${it.message}") }
            backupFile.delete()
        }
    }
    val openBackup = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) passphrase = PassphraseRequest.Restore(uri)
    }

    Scaffold(
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            TopAppBar(title = { Text("Settings") },
                navigationIcon = { IconButton(onClick = { model.back() }) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") } })
        },
    ) { padding ->
        Column(Modifier.padding(padding).fillMaxSize().verticalScroll(rememberScrollState())) {
            Section("Accounts")
            model.accounts.forEach { account ->
                ListItem(
                    headlineContent = { Text(account.label) },
                    supportingContent = { Text(account.email + if (account.enabled) "" else " · disabled") },
                    modifier = Modifier.clickable { model.open(Screen.AccountEditor(account)) },
                )
            }
            ListItem(
                headlineContent = { Text("Add account") },
                leadingContent = { Icon(Icons.Default.Add, null) },
                modifier = Modifier.clickable { model.open(Screen.AccountEditor(null)) },
            )
            HorizontalDivider()

            Section("General")
            ToggleRow("New mail notifications", flag("notifications_enabled", true)) { update("notifications_enabled", JsonPrimitive(it)) }
            ToggleRow("Block remote images", flag("block_remote_images", true)) { update("block_remote_images", JsonPrimitive(it)) }
            ChoiceRow("Undo send", number("undo_send_seconds") ?: 10, listOf(0, 5, 10, 20, 30), { if (it == 0) "Off" else "$it seconds" }) {
                update("undo_send_seconds", JsonPrimitive(it))
            }
            ChoiceRow("Event reminders", number("reminder_minutes") ?: 0, listOf(0, 5, 10, 15, 30, 60), { if (it == 0) "Off" else "$it minutes before" }) {
                update("reminder_minutes", if (it == 0) kotlinx.serialization.json.JsonNull else JsonPrimitive(it))
            }
            ToggleRow("Write formatted (HTML) messages", flag("compose_rich_text", false)) { update("compose_rich_text", JsonPrimitive(it)) }
            model.accounts.forEach { account ->
                ListItem(headlineContent = { Text("Signature") }, supportingContent = { Text(account.email) },
                    modifier = Modifier.clickable { signatureFor = account })
            }
            HorizontalDivider()

            Section("Calendars")
            CalendarSettings(prefs, ::update) { message -> scope.launch { snackbar.showSnackbar(message) } }
            HorizontalDivider()

            Section("Backup")
            ListItem(
                headlineContent = { Text("Create encrypted backup") },
                supportingContent = { Text("Accounts, passwords, settings and calendars") },
                modifier = Modifier.clickable { passphrase = PassphraseRequest.Create },
            )
            ListItem(
                headlineContent = { Text("Restore from backup") },
                supportingContent = { Text("Use a backup made on Linux, macOS or another phone") },
                modifier = Modifier.clickable { openBackup.launch(arrayOf("*/*")) },
            )
            Spacer(Modifier.height(24.dp))
        }
    }

    passphrase?.let { request ->
        PassphraseDialog(request, onDismiss = { passphrase = null }) { secret ->
            passphrase = null
            scope.launch {
                when (request) {
                    PassphraseRequest.Create -> runCatching {
                        backupFile.parentFile?.mkdirs(); backupFile.delete()
                        Core.get<BackupManifest>("backup.create", args { put("path", backupFile.absolutePath); put("passphrase", secret) })
                    }.onSuccess {
                        saveBackup.launch("omarchy-mail-${java.time.LocalDate.now()}.omailbackup")
                    }.onFailure { snackbar.showSnackbar("Backup failed: ${it.message}") }
                    is PassphraseRequest.Restore -> runCatching {
                        val copy = File(context.cacheDir, "restore.omailbackup")
                        withContext(Dispatchers.IO) { context.contentResolver.openInputStream(request.uri)!!.use { input -> copy.outputStream().use { input.copyTo(it) } } }
                        try { Core.get<StagedRestore>("backup.stage", args { put("path", copy.absolutePath); put("passphrase", secret) }) } finally { copy.delete() }
                    }.onSuccess { staged ->
                        restartPrompt = "Restoring ${staged.manifest.accounts.size} account(s)" +
                            (staged.keyringError?.let { ". Passwords couldn’t be saved: $it" } ?: "") + ". The app will restart to finish."
                    }.onFailure { snackbar.showSnackbar("Restore failed: ${it.message}") }
                }
            }
        }
    }

    restartPrompt?.let { text ->
        AlertDialog(
            onDismissRequest = {},
            title = { Text("Restore ready") },
            text = { Text(text) },
            confirmButton = {
                TextButton(onClick = {
                    val intent = context.packageManager.getLaunchIntentForPackage(context.packageName)!!
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)
                    context.startActivity(intent)
                    exitProcess(0)
                }) { Text("Restart now") }
            },
        )
    }

    signatureFor?.let { account ->
        val signatures = prefs?.get("signatures") as? JsonObject ?: JsonObject(emptyMap())
        val htmlSignatures = prefs?.get("html_signatures") as? JsonObject ?: JsonObject(emptyMap())
        var text by remember(account) { mutableStateOf(signatures[account.email]?.jsonPrimitive?.content ?: "") }
        val savedHtml = htmlSignatures[account.email]?.jsonPrimitive?.content.orEmpty()
        var formatted by remember(account) { mutableStateOf(savedHtml.isNotBlank()) }
        val editor = rememberRichEditorState(savedHtml.ifBlank { plainToHtml(text) })
        AlertDialog(
            onDismissRequest = { signatureFor = null },
            title = { Text("Signature") },
            text = {
                Column {
                    Text(account.email, style = MaterialTheme.typography.bodySmall)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(vertical = 8.dp)) {
                        FilterChip(!formatted, { formatted = false }, label = { Text("Plain") })
                        FilterChip(formatted, { formatted = true }, label = { Text("Formatted") })
                    }
                    if (formatted) RichEditor(editor, Modifier.fillMaxWidth(), minHeight = 160.dp, placeholder = "Signature")
                    else OutlinedTextField(text, { text = it }, minLines = 4, modifier = Modifier.fillMaxWidth())
                    Text("Formatted signatures are used when writing formatted messages.",
                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(top = 8.dp))
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    if (formatted) {
                        val html = if (editor.text.isBlank()) null else editor.html
                        update("html_signatures", JsonObject(if (html == null) htmlSignatures - account.email else htmlSignatures + (account.email to JsonPrimitive(html))))
                        if (text.isBlank()) update("signatures", JsonObject(signatures + (account.email to JsonPrimitive(editor.text.trim()))))
                    } else {
                        update("signatures", JsonObject(signatures + (account.email to JsonPrimitive(text))))
                    }
                    signatureFor = null
                }) { Text("Save") }
            },
            dismissButton = { TextButton(onClick = { signatureFor = null }) { Text("Cancel") } },
        )
    }
}

private sealed interface PassphraseRequest {
    data object Create : PassphraseRequest
    data class Restore(val uri: Uri) : PassphraseRequest
}

@Composable
private fun PassphraseDialog(request: PassphraseRequest, onDismiss: () -> Unit, onConfirm: (String) -> Unit) {
    var first by remember { mutableStateOf("") }
    var second by remember { mutableStateOf("") }
    val creating = request == PassphraseRequest.Create
    val valid = if (creating) first.length >= 8 && first == second else first.isNotEmpty()
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (creating) "Backup passphrase" else "Enter backup passphrase") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (creating) Text("At least 8 characters. You’ll need it to restore.")
                OutlinedTextField(first, { first = it }, label = { Text("Passphrase") }, singleLine = true,
                    visualTransformation = PasswordVisualTransformation(), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
                if (creating) OutlinedTextField(second, { second = it }, label = { Text("Repeat") }, singleLine = true,
                    visualTransformation = PasswordVisualTransformation(), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
            }
        },
        confirmButton = { TextButton(enabled = valid, onClick = { onConfirm(first) }) { Text(if (creating) "Create" else "Restore") } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

@Composable
private fun Section(title: String) {
    Text(title, style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(start = 16.dp, top = 20.dp, bottom = 4.dp))
}

@Composable
private fun ToggleRow(title: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    ListItem(headlineContent = { Text(title) }, trailingContent = { Switch(checked, onChange) },
        modifier = Modifier.clickable { onChange(!checked) })
}

@Composable
private fun <T> ChoiceRow(title: String, value: T, choices: List<T>, label: (T) -> String, onChange: (T) -> Unit) {
    var open by remember { mutableStateOf(false) }
    ListItem(
        headlineContent = { Text(title) },
        supportingContent = { Text(label(value)) },
        modifier = Modifier.clickable { open = true },
        trailingContent = {
            DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                choices.forEach { choice -> DropdownMenuItem(text = { Text(label(choice)) }, onClick = { open = false; onChange(choice) }) }
            }
        },
    )
}

// ---------------------------------------------------------------- account editor

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AccountEditorScreen(model: AppViewModel, account: Account?) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    var email by remember { mutableStateOf(account?.email ?: "") }
    var name by remember { mutableStateOf(account?.displayName ?: "") }
    var imapHost by remember { mutableStateOf(account?.incoming?.hostname ?: "") }
    var imapPort by remember { mutableStateOf((account?.incoming?.port ?: 993).toString()) }
    var imapSecurity by remember { mutableStateOf(account?.incoming?.security ?: "Tls") }
    var smtpHost by remember { mutableStateOf(account?.outgoing?.hostname ?: "") }
    var smtpPort by remember { mutableStateOf((account?.outgoing?.port ?: 465).toString()) }
    var smtpSecurity by remember { mutableStateOf(account?.outgoing?.security ?: "Tls") }
    var username by remember { mutableStateOf(account?.incoming?.username ?: "") }
    var auth by remember { mutableStateOf(account?.incoming?.auth ?: "Password") }
    var password by remember { mutableStateOf("") }
    var enabled by remember { mutableStateOf(account?.enabled ?: true) }
    var notify by remember { mutableStateOf(account?.notify ?: true) }
    var oauthProvider by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf<String?>(null) }
    var confirmDelete by remember { mutableStateOf(false) }
    BackHandler { model.back() }

    fun built() = Account(
        id = account?.id, email = email.trim(), displayName = name.trim(),
        incoming = ServerConfig(imapHost.trim(), imapPort.toIntOrNull() ?: 993, imapSecurity, username.ifBlank { email }.trim(), auth),
        outgoing = ServerConfig(smtpHost.trim(), smtpPort.toIntOrNull() ?: 465, smtpSecurity, username.ifBlank { email }.trim(), auth),
        enabled = enabled, notify = notify,
    )
    fun discover() {
        if (!email.contains('@') || imapHost.isNotBlank()) return
        scope.launch {
            runCatching { Core.get<Discovery>("accounts.discover", args { put("email", email.trim()) }) }.onSuccess {
                imapHost = it.imapHost; imapPort = it.imapPort.toString(); smtpHost = it.smtpHost; smtpPort = it.smtpPort.toString()
                smtpSecurity = if (it.smtpPort == 587) "StartTls" else "Tls"
                oauthProvider = it.oauthProvider
                if (it.oauthProvider != null) auth = "OAuth2"
            }
        }
    }
    fun accountJson() = Core.json.encodeToJsonElement(built())
    fun save() = scope.launch {
        busy = "Saving…"
        runCatching {
            Core.run("accounts.save", args {
                put("account", accountJson())
                if (auth == "Password" && password.isNotEmpty()) { put("imap_secret", password); put("smtp_secret", password) }
            })
        }.onSuccess {
            model.reloadAccounts()
            model.refresh(null, "Inbox")
            model.back()
        }.onFailure { snackbar.showSnackbar(it.message ?: "Couldn’t save") }
        busy = null
    }

    Scaffold(
        modifier = Modifier.imePadding(),
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            TopAppBar(
                title = { Text(if (account == null) "Add account" else account.label) },
                navigationIcon = { IconButton(onClick = { model.back() }) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") } },
                actions = {
                    if (account != null) IconButton(onClick = { confirmDelete = true }) { Icon(Icons.Default.Delete, "Remove account") }
                    TextButton(enabled = busy == null && email.contains('@') && imapHost.isNotBlank(), onClick = { save() }) { Text("Save") }
                },
            )
        },
    ) { padding ->
        Column(Modifier.padding(padding).fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)) {
            OutlinedTextField(email, { email = it }, label = { Text("Email address") }, singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Email),
                modifier = Modifier.fillMaxWidth().onFocusLost { discover() })
            OutlinedTextField(name, { name = it }, label = { Text("Your name") }, singleLine = true, modifier = Modifier.fillMaxWidth())
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Sign in with", Modifier.weight(1f))
                ChoiceButton(auth, listOf("Password", "OAuth2"), { if (it == "OAuth2") "Browser (OAuth)" else "Password" }) { auth = it }
            }
            if (auth == "Password") {
                OutlinedTextField(password, { password = it }, singleLine = true, modifier = Modifier.fillMaxWidth(),
                    label = { Text(if (account == null) "Password or app password" else "Password (leave blank to keep)") },
                    visualTransformation = PasswordVisualTransformation(), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
            } else {
                OutlinedButton(enabled = busy == null && email.contains('@'), onClick = {
                    scope.launch {
                        runCatching {
                            val start = Core.get<OAuthStart>("oauth.begin", args { put("email", email.trim()) })
                            context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(start.url)))
                            busy = "Waiting for browser sign-in…"
                            Core.run("oauth.complete", args {
                                put("handle", start.handle); put("email", email.trim())
                                putJsonArray("protocols") { add(JsonPrimitive("imap")); add(JsonPrimitive("smtp")) }
                            })
                        }.onSuccess { snackbar.showSnackbar("Signed in") }.onFailure { snackbar.showSnackbar(it.message ?: "Sign-in failed") }
                        busy = null
                    }
                }) { Text("Sign in with ${oauthProvider ?: "browser"}") }
            }
            Text("Incoming (IMAP)", style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
            ServerFields(imapHost, { imapHost = it }, imapPort, { imapPort = it }, imapSecurity, { imapSecurity = it })
            OutlinedTextField(username, { username = it }, label = { Text("Username (defaults to email)") }, singleLine = true, modifier = Modifier.fillMaxWidth())
            Text("Outgoing (SMTP)", style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
            ServerFields(smtpHost, { smtpHost = it }, smtpPort, { smtpPort = it }, smtpSecurity, { smtpSecurity = it })
            Row(verticalAlignment = Alignment.CenterVertically) { Text("Enabled", Modifier.weight(1f)); Switch(enabled, { enabled = it }) }
            Row(verticalAlignment = Alignment.CenterVertically) { Text("Notify about new mail", Modifier.weight(1f)); Switch(notify, { notify = it }) }
            Button(enabled = busy == null && imapHost.isNotBlank(), onClick = {
                scope.launch {
                    busy = "Testing…"
                    runCatching {
                        Core.run("accounts.test", args {
                            put("account", accountJson())
                            if (auth == "Password" && password.isNotEmpty()) put("imap_secret", password)
                        })
                    }.onSuccess { snackbar.showSnackbar("Connection works") }.onFailure { snackbar.showSnackbar(it.message ?: "Test failed") }
                    busy = null
                }
            }) { Text("Test connection") }
            busy?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
    }

    if (confirmDelete && account?.id != null) {
        AlertDialog(
            onDismissRequest = { confirmDelete = false },
            title = { Text("Remove ${account.email}?") },
            text = { Text("Its downloaded mail and saved password are removed from this phone. Nothing is deleted on the server.") },
            confirmButton = {
                TextButton(onClick = {
                    confirmDelete = false
                    scope.launch {
                        runCatching { Core.run("accounts.delete", args { put("id", account.id) }) }
                            .onSuccess { model.reloadAccounts(); model.select(Scope(null, "Inbox")); model.back() }
                            .onFailure { snackbar.showSnackbar(it.message ?: "Couldn’t remove") }
                    }
                }) { Text("Remove") }
            },
            dismissButton = { TextButton(onClick = { confirmDelete = false }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun ServerFields(host: String, onHost: (String) -> Unit, port: String, onPort: (String) -> Unit, security: String, onSecurity: (String) -> Unit) {
    OutlinedTextField(host, onHost, label = { Text("Server") }, singleLine = true, modifier = Modifier.fillMaxWidth(),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri))
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        OutlinedTextField(port, { onPort(it.filter(Char::isDigit)) }, label = { Text("Port") }, singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number), modifier = Modifier.weight(1f))
        ChoiceButton(security, listOf("Tls", "StartTls", "None"), { mapOf("Tls" to "SSL/TLS", "StartTls" to "STARTTLS", "None" to "None")[it] ?: it }, onSecurity)
    }
}

@Composable
private fun ChoiceButton(value: String, choices: List<String>, label: (String) -> String, onChange: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    androidx.compose.foundation.layout.Box {
        OutlinedButton(onClick = { open = true }) { Text(label(value)) }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            choices.forEach { choice -> DropdownMenuItem(text = { Text(label(choice)) }, onClick = { open = false; onChange(choice) }) }
        }
    }
}

private fun Modifier.onFocusLost(action: () -> Unit): Modifier = composed {
    var had by remember { mutableStateOf(false) }
    this.then(Modifier.onFocusChanged { state -> if (had && !state.isFocused) action(); had = state.isFocused })
}
