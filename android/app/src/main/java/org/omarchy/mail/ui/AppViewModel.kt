package org.omarchy.mail.ui

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import org.omarchy.mail.UnreadBadge
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import org.omarchy.mail.App
import org.omarchy.mail.Notifier
import org.omarchy.mail.core.Account
import org.omarchy.mail.core.CheckResult
import org.omarchy.mail.core.Core
import org.omarchy.mail.core.CoreListener
import org.omarchy.mail.core.FetchResult
import org.omarchy.mail.core.MailFolder
import org.omarchy.mail.core.MessageSummary
import org.omarchy.mail.core.OutboxReport
import org.omarchy.mail.core.PendingSend
import org.omarchy.mail.core.args
import java.time.Instant

/** Which mailbox the list shows. */
data class Scope(val accountId: Long?, val folder: String)

enum class ListFilter(val label: String) { All("All"), Unread("Unread"), Starred("Starred"), Attachments("Files") }

/** What the composer opens with. */
sealed interface ComposeRequest {
    data object New : ComposeRequest
    data class Reply(val id: Long, val all: Boolean) : ComposeRequest
    data class Forward(val id: Long) : ComposeRequest
    data class Draft(val id: Long) : ComposeRequest
    data class Prefill(val accountId: Long?, val to: String, val cc: String = "", val bcc: String = "",
                       val subject: String = "", val body: String = "", val attachments: List<String> = emptyList(),
                       val bodyHtml: String? = null, val replyToMessageId: Long? = null,
                       val inReplyTo: String? = null, val references: String? = null) : ComposeRequest
}

sealed interface Screen {
    data object Mailbox : Screen
    data class Reader(val message: MessageSummary) : Screen
    data class Compose(val request: ComposeRequest) : Screen
    data object Settings : Screen
    data class AccountEditor(val account: Account?) : Screen
    data class Planner(val newEvent: org.omarchy.mail.core.CalendarEvent? = null) : Screen
}

/** A message ready to queue. */
data class Outgoing(val accountId: Long, val to: String, val cc: String, val bcc: String, val subject: String,
                    val body: String, val attachments: List<String>, val bodyHtml: String? = null,
                    val replyToMessageId: Long? = null, val inReplyTo: String? = null,
                    val references: String? = null) {
    fun arguments(sendAt: Instant) = args {
        put("account_id", accountId); put("to", to); put("cc", cc); put("bcc", bcc)
        put("subject", subject); put("body", body); put("send_at", sendAt.toString())
        bodyHtml?.let { put("body_html", it) }
        replyToMessageId?.let { put("reply_to_message_id", it) }
        inReplyTo?.let { put("in_reply_to", it) }
        references?.let { put("references", it) }
        put("attachments", JsonArray(attachments.map { JsonPrimitive(it) }))
    }
}

class AppViewModel(application: Application) : AndroidViewModel(application) {
    companion object {
        const val PAGE = 100
        val unifiedFolders = listOf("Inbox", "Starred", "Sent", "Drafts", "Outbox", "Snoozed", "Archive", "Trash")
    }

    val stack = mutableStateListOf<Screen>(Screen.Mailbox)
    val screen: Screen get() = stack.last()

    var accounts by mutableStateOf<List<Account>>(emptyList()); private set
    var folders by mutableStateOf<List<MailFolder>>(emptyList()); private set
    var scope by mutableStateOf(Scope(null, "Inbox")); private set
    var messages by mutableStateOf<List<MessageSummary>>(emptyList()); private set
    var hasMore by mutableStateOf(false); private set
    var filter by mutableStateOf(ListFilter.All); private set
    var query by mutableStateOf(""); private set
    var refreshing by mutableStateOf(false); private set
    var status by mutableStateOf<String?>(null)
    var inboxUnread by mutableStateOf(0); private set
    var outboxCount by mutableStateOf(0); private set
    var snoozedCount by mutableStateOf(0); private set
    var collapsed by mutableStateOf<Set<String>>(emptySet()); private set
    /** A message in its undo window: (send id, account id). */
    var pendingUndo by mutableStateOf<Pair<Long, Long>?>(null); private set
    /** Messages (id to original folder) the last move can put back. */
    var undoableMove by mutableStateOf<List<Pair<Long, String>>?>(null); private set
    var loaded by mutableStateOf(false); private set

    private var loadJob: Job? = null
    private var searchJob: Job? = null
    private var undoGeneration = 0

    init {
        Core.setListener(CoreListener { text -> viewModelScope.launch { handleEvent(text) } })
        viewModelScope.launch {
            reloadAccounts()
            collapsed = (Core.raw("preferences.get").jsonObject["collapsed_accounts"] as? JsonArray)
                ?.map { it.jsonPrimitive.content.lowercase() }?.toSet().orEmpty()
            reload()
            loaded = true
            if (accounts.isNotEmpty()) runCatching { Core.run("sync.start") }
        }
    }

    // ---------------------------------------------------------- navigation

    fun open(screen: Screen) { stack.add(screen) }
    fun back(): Boolean = if (stack.size > 1) { stack.removeAt(stack.lastIndex); true } else false
    fun replaceTop(screen: Screen) { stack[stack.lastIndex] = screen }

    // ---------------------------------------------------------- lists

    suspend fun reloadAccounts() {
        accounts = runCatching { Core.get<List<Account>>("accounts.list") }.getOrDefault(emptyList())
        folders = runCatching { Core.get<List<MailFolder>>("folders.list") }.getOrDefault(folders)
    }

    fun select(newScope: Scope) {
        if (newScope == scope && query.isEmpty()) return
        scope = newScope
        query = ""
        if (filter == ListFilter.Starred && newScope.folder == "Starred") filter = ListFilter.All
        messages = emptyList()
        viewModelScope.launch { reload() }
    }

    fun chooseFilter(value: ListFilter) {
        if (value == filter) return
        filter = value
        viewModelScope.launch {
            reload()
            // Unread mail older than the cached window is fetched so every
            // message counted by the unread badges can be found.
            if (value == ListFilter.Unread && scope.folder !in listOf("Outbox", "Snoozed") && accounts.isNotEmpty()) {
                refreshing = true
                val result = runCatching {
                    Core.get<FetchResult>("fetch.unread", args {
                        put("folder", serverFolder)
                        scope.accountId?.let { put("account_id", it) }
                    })
                }.getOrNull()
                refreshing = false
                status = result?.errors?.firstOrNull()
                reload()
            }
        }
    }

    private val serverFolder get() = if (scope.folder in listOf("Starred", "Outbox", "Snoozed")) "Inbox" else scope.folder

    suspend fun reload() {
        loadJob?.cancel()
        val limit = maxOf(messages.size, PAGE)
        val page = runCatching { fetch(0, limit) }.onFailure { status = it.message }.getOrNull() ?: return
        if (query.isNotEmpty()) return
        messages = page
        hasMore = page.size == limit
        refreshCounts()
    }

    fun loadMore() {
        if (!hasMore || query.isNotEmpty() || loadJob?.isActive == true) return
        loadJob = viewModelScope.launch {
            val page = runCatching { fetch(messages.size, PAGE) }.getOrNull() ?: return@launch
            messages = messages + page
            hasMore = page.size == PAGE
        }
    }

    private suspend fun fetch(offset: Int, limit: Int): List<MessageSummary> {
        if (scope.folder == "Outbox") {
            return Core.get<List<PendingSend>>("outbox.list")
                .filter { scope.accountId == null || it.accountId == scope.accountId }
                .map { send ->
                    MessageSummary(id = -send.id, accountId = send.accountId, folder = "Outbox", recipients = send.to,
                        senderName = "To: ${send.to}", subject = send.subject.ifBlank { "(no subject)" },
                        preview = (if (send.scheduled) "Scheduled · " else send.lastError?.let { "Not sent: $it · " } ?: "") + send.body.take(160),
                        receivedAt = send.nextAttemptAt ?: send.createdAt, hasAttachments = send.attachments.isNotEmpty())
                }
        }
        return Core.get("messages.page", args {
            if (scope.folder == "Starred" && scope.accountId == null) put("starred", true) else put("folder", scope.folder)
            scope.accountId?.let { put("account_id", it) }
            put("offset", offset); put("limit", limit)
            when (filter) {
                ListFilter.Unread -> put("unread", true)
                ListFilter.Starred -> put("starred", true)
                ListFilter.Attachments -> put("attachments", true)
                ListFilter.All -> {}
            }
        })
    }

    /**
     * Runs a folder operation (empty Trash, create/rename/delete folder) in the
     * view model's scope so it outlives the dialog that started it, then shows
     * its result and reloads.
     */
    fun runFolderAction(progress: String, action: suspend () -> String) {
        viewModelScope.launch {
            status = progress
            status = runCatching { action() }.getOrElse { it.message ?: "Something went wrong" }
            reloadAccounts()
            reload()
        }
    }

    suspend fun refreshCounts() {
        inboxUnread = runCatching { Core.raw("unread.count", args { put("folder", "Inbox") }).jsonPrimitive.content.toInt() }.getOrDefault(0)
        UnreadBadge.update(getApplication(), inboxUnread)
        outboxCount = runCatching { Core.get<List<PendingSend>>("outbox.list").size }.getOrDefault(0)
        snoozedCount = runCatching { Core.get<List<MessageSummary>>("messages.page", args { put("folder", "Snoozed"); put("limit", 500) }).size }.getOrDefault(0)
        folders = runCatching { Core.get<List<MailFolder>>("folders.list") }.getOrDefault(folders)
    }

    fun search(text: String) {
        query = text
        searchJob?.cancel()
        searchJob = viewModelScope.launch {
            delay(250)
            if (text.isBlank()) { reload(); return@launch }
            messages = runCatching { Core.get<List<MessageSummary>>("messages.search", args { put("query", text.trim()); put("limit", 200) }) }
                .getOrDefault(emptyList())
            hasMore = false
        }
    }

    fun searchServer() {
        val text = query.trim()
        if (text.isEmpty()) return
        viewModelScope.launch {
            refreshing = true
            status = runCatching {
                val result = Core.raw("search.server", args {
                    put("query", text); put("folder", serverFolder); scope.accountId?.let { put("account_id", it) }
                }).jsonObject
                "Server search found ${result["found"]?.jsonPrimitive?.content ?: 0} message(s)"
            }.getOrElse { it.message }
            refreshing = false
            search(text)
        }
    }

    // ---------------------------------------------------------- actions

    fun setUnread(ids: Collection<Long>, unread: Boolean) {
        messages = messages.map { if (it.id in ids) it.copy(unread = unread) else it }
        viewModelScope.launch {
            ids.filter { it > 0 }.forEach { id -> runCatching { Core.run("message.flag", args { put("id", id); put("unread", unread) }) } }
            refreshCounts()
        }
    }

    fun setStarred(ids: Collection<Long>, starred: Boolean) {
        messages = messages.map { if (it.id in ids) it.copy(starred = starred) else it }
        viewModelScope.launch {
            ids.filter { it > 0 }.forEach { id -> runCatching { Core.run("message.flag", args { put("id", id); put("starred", starred) }) } }
        }
    }

    /** Moves messages; returns the message that takes the first one's place, so the reader can continue. */
    fun move(ids: Collection<Long>, target: String): MessageSummary? {
        val moving = ids.filter { it > 0 }.toSet()
        val index = messages.indexOfFirst { it.id in moving }
        val sources = messages.filter { it.id in moving && !it.folder.equals(target, ignoreCase = true) }
            .map { it.id to it.folder }
        messages = messages.filterNot { it.id in moving }
        viewModelScope.launch {
            val moved = sources.filter { (id, _) ->
                runCatching { Core.run("message.move", args { put("id", id); put("target", target) }) }
                    .onFailure { status = it.message }.isSuccess
            }
            if (moved.isEmpty()) { reload(); return@launch }
            undoableMove = moved
            status = if (moved.size == 1) "Moved to $target" else "Moved ${moved.size} messages to $target"
            refreshCounts()
        }
        return if (index >= 0 && messages.isNotEmpty()) messages[minOf(index, messages.lastIndex)] else null
    }

    /** Puts the last moved messages back, if their move has not reached the server yet. */
    fun undoMove() {
        val moves = undoableMove ?: return
        undoableMove = null
        viewModelScope.launch {
            val undone = moves.count { (id, source) ->
                runCatching {
                    Core.raw("message.undo_move", args { put("id", id); put("source", source) }).jsonPrimitive.content == "true"
                }.getOrDefault(false)
            }
            status = if (undone == moves.size) "Move undone" else "Too late to undo: the move already reached the server"
            reload()
            refreshCounts()
        }
    }

    fun forgetUndoableMove() { undoableMove = null }

    fun snooze(ids: Collection<Long>, until: Instant) {
        messages = messages.filterNot { it.id in ids }
        viewModelScope.launch {
            ids.forEach { id -> runCatching { Core.run("snooze", args { put("id", id); put("until", until.toString()) }) } }
            status = "Snoozed until ${Format.dayTime(until)}"
            refreshCounts()
        }
    }

    fun unsnooze(id: Long) = viewModelScope.launch {
        runCatching { Core.run("snooze.cancel", args { put("id", id) }) }
        reload()
    }

    fun toggleCollapsed(email: String) {
        val key = email.lowercase()
        collapsed = if (key in collapsed) collapsed - key else collapsed + key
        viewModelScope.launch {
            val prefs = Core.raw("preferences.get").jsonObject
            val updated = JsonObject(prefs + ("collapsed_accounts" to JsonArray(collapsed.sorted().map { JsonPrimitive(it) })))
            runCatching { Core.run("preferences.set", args { put("preferences", updated) }) }
        }
    }

    /** Checks the current folder on every account (or one account / folder). */
    fun refresh(accountId: Long? = scope.accountId, folder: String = serverFolder) {
        if (refreshing || accounts.isEmpty()) return
        viewModelScope.launch {
            refreshing = true
            runCatching { Core.run("sync.start") }
            status = runCatching {
                val result = Core.get<CheckResult>("sync.check", args { put("folder", folder); accountId?.let { put("account_id", it) } })
                val errors = result.results.mapNotNull { report -> report.error?.let { "${report.email}: $it" } }
                val new = result.results.sumOf { it.newMessages }
                errors.firstOrNull() ?: "Checked ${result.accounts} account(s) · ${if (new == 0) "no new mail" else "$new new"}"
            }.getOrElse { it.message }
            refreshing = false
            reload()
        }
    }

    // ---------------------------------------------------------- sending

    /** Queues a message. Without `sendAt` it waits for the undo window first. */
    fun send(message: Outgoing, sendAt: Instant? = null) {
        viewModelScope.launch {
            val undoSeconds = runCatching {
                Core.raw("preferences.get").jsonObject["undo_send_seconds"]?.jsonPrimitive?.content?.toInt()
            }.getOrNull() ?: 10
            val at = sendAt ?: Instant.now().plusSeconds(undoSeconds.toLong())
            val id = runCatching { Core.raw("send.queue", message.arguments(at)).jsonPrimitive.content.toLong() }
                .getOrElse { status = "Couldn’t send: ${it.message}"; return@launch }
            if (sendAt != null) {
                status = "Scheduled for ${Format.dayTime(sendAt)}"
                refreshCounts()
                return@launch
            }
            val generation = ++undoGeneration
            pendingUndo = id to message.accountId
            status = if (undoSeconds > 0) "Sending…" else null
            delay(undoSeconds * 1000L)
            if (undoGeneration == generation) pendingUndo = null
            val report = runCatching { Core.get<OutboxReport>("outbox.send_due", args { put("account_id", message.accountId) }) }.getOrNull()
            status = when {
                report?.error != null -> "Message waiting in Outbox: ${report.error}"
                (report?.sent ?: 0) > 0 -> {
                    reload()
                    "Message sent"
                }
                else -> status
            }
            refreshCounts()
        }
    }

    /** Pulls the message in its undo window back into a composer. */
    fun undoSend() {
        val (sendId, _) = pendingUndo ?: return
        pendingUndo = null
        undoGeneration++
        viewModelScope.launch {
            val send = runCatching { Core.get<PendingSend?>("outbox.cancel", args { put("id", sendId) }) }.getOrNull()
            if (send == null) { status = "Too late to undo · the message was already sent"; return@launch }
            status = "Sending undone"
            open(Screen.Compose(ComposeRequest.Prefill(send.accountId, send.to, send.cc.joinToString(", "),
                send.bcc.joinToString(", "), send.subject, send.body, send.attachments.map { it.path }, send.bodyHtml,
                send.replyToMessageId, send.inReplyTo, send.references)))
            refreshCounts()
        }
    }

    // ---------------------------------------------------------- events

    private suspend fun handleEvent(text: String) {
        val event = runCatching { Core.json.parseToJsonElement(text).jsonObject }.getOrNull() ?: return
        when (event["event"]?.jsonPrimitive?.content) {
            "sync" -> {
                event["error"]?.jsonPrimitive?.content?.takeIf { it != "null" && it.isNotBlank() }?.let { status = it }
                val initial = event["initial"]?.jsonPrimitive?.booleanOrNull ?: true
                val new = event["new_messages"]?.jsonPrimitive?.content?.toIntOrNull() ?: 0
                val newest = event["newest"] as? JsonObject
                if (!initial && new > 0 && newest != null) {
                    Notifier.post(getApplication(), App.CHANNEL_MAIL, UnreadBadge.APP_MAIL_NOTIFICATION, newest["sender"]?.jsonPrimitive?.content ?: "New mail",
                        newest["subject"]?.jsonPrimitive?.content ?: "", number = inboxUnread + new)
                }
                if (query.isEmpty()) reload()
            }
            "outbox" -> refreshCounts()
        }
    }
}
