package org.omarchy.mail.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Reply
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.Archive
import androidx.compose.material.icons.filled.AttachFile
import androidx.compose.material.icons.filled.CalendarMonth
import androidx.compose.material.icons.filled.Checklist
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.DeleteSweep
import androidx.compose.material.icons.filled.Drafts
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Inbox
import androidx.compose.material.icons.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.MarkEmailRead
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material.icons.filled.Outbox
import androidx.compose.material.icons.filled.Report
import androidx.compose.material.icons.filled.Schedule
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Badge
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.NavigationDrawerItem
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.SwipeToDismissBox
import kotlin.math.abs
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.material3.SwipeToDismissBoxState
import androidx.compose.material3.SwipeToDismissBoxValue
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.rememberDrawerState
import androidx.compose.material3.rememberSwipeToDismissBoxState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import org.omarchy.mail.core.Core
import org.omarchy.mail.core.MailFolder
import org.omarchy.mail.core.MessageSummary
import org.omarchy.mail.core.args

fun folderIcon(name: String): ImageVector = when (name) {
    "Inbox" -> Icons.Default.Inbox
    "Starred" -> Icons.Default.Star
    "Sent" -> Icons.AutoMirrored.Filled.Send
    "Drafts" -> Icons.Default.Drafts
    "Outbox" -> Icons.Default.Outbox
    "Snoozed" -> Icons.Default.Schedule
    "Archive" -> Icons.Default.Archive
    "Trash" -> Icons.Default.Delete
    "Spam" -> Icons.Default.Report
    else -> Icons.Default.Folder
}

fun accountFolders(model: AppViewModel, accountId: Long): List<MailFolder> {
    val list = model.folders.filter { it.accountId == accountId }.toMutableList()
    for (standard in listOf("Inbox", "Drafts", "Sent", "Archive", "Spam", "Trash")) {
        if (list.none { it.name.equals(standard, true) }) list += MailFolder(accountId, standard, standard, standard.lowercase())
    }
    val order = listOf("Inbox", "Drafts", "Sent", "Archive", "Spam", "Trash")
    return list.sortedWith(compareBy({ order.indexOf(it.name).let { i -> if (i < 0) 99 else i } }, { it.name.lowercase() }))
}

/** A folder prompt: create / rename / delete / empty trash. */
private data class FolderPrompt(val kind: String, val accountId: Long?, val folder: MailFolder?)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MailboxScreen(model: AppViewModel) {
    val drawer = rememberDrawerState(androidx.compose.material3.DrawerValue.Closed)
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    var searching by remember { mutableStateOf(false) }
    var prompt by remember { mutableStateOf<FolderPrompt?>(null) }

    LaunchedEffect(model.status, model.pendingUndo, model.undoableMove) {
        val message = model.status ?: return@LaunchedEffect
        val undoable = model.pendingUndo != null || model.undoableMove != null
        val result = snackbar.showSnackbar(message, actionLabel = if (undoable) "Undo" else null,
            withDismissAction = !undoable)
        if (result == SnackbarResult.ActionPerformed) {
            if (model.pendingUndo != null) model.undoSend() else model.undoMove()
        } else {
            model.forgetUndoableMove()
        }
        model.status = null
    }

    ModalNavigationDrawer(drawerState = drawer, drawerContent = {
        ModalDrawerSheet {
            Drawer(model, close = { scope.launch { drawer.close() } }, ask = { prompt = it })
        }
    }) {
        Scaffold(
            topBar = {
                TopAppBar(
                    navigationIcon = {
                        IconButton(onClick = { scope.launch { drawer.open() } }) { Icon(Icons.Default.Menu, "Mailboxes") }
                    },
                    title = {
                        if (searching) {
                            TextField(
                                value = model.query, onValueChange = model::search, singleLine = true,
                                placeholder = { Text("Search mail") }, modifier = Modifier.fillMaxWidth(),
                                colors = TextFieldDefaults.colors(focusedContainerColor = Color.Transparent, unfocusedContainerColor = Color.Transparent),
                            )
                        } else {
                            Column {
                                Text(model.scope.folder)
                                model.scope.accountId?.let { id ->
                                    Text(model.accounts.firstOrNull { it.id == id }?.label.orEmpty(),
                                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                }
                            }
                        }
                    },
                    actions = {
                        if (!searching && model.scope.folder == "Trash" && model.messages.isNotEmpty()) {
                            IconButton(onClick = { prompt = FolderPrompt("emptyTrash", model.scope.accountId, null) }) {
                                Icon(Icons.Default.DeleteSweep, "Empty Trash")
                            }
                        }
                        IconButton(onClick = { searching = !searching; if (!searching) model.search("") }) {
                            Icon(if (searching) Icons.Default.Close else Icons.Default.Search, if (searching) "Close search" else "Search")
                        }
                    },
                )
            },
            floatingActionButton = {
                FloatingActionButton(onClick = { model.open(Screen.Compose(ComposeRequest.New)) }) {
                    Icon(Icons.Default.Edit, "New message")
                }
            },
            snackbarHost = { SnackbarHost(snackbar) },
        ) { padding ->
            Column(Modifier.padding(padding).fillMaxSize()) {
                Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    ListFilter.entries.forEach { filter ->
                        FilterChip(selected = model.filter == filter, onClick = { model.chooseFilter(filter) }, label = { Text(filter.label) })
                    }
                }
                PullToRefreshBox(isRefreshing = model.refreshing, onRefresh = { model.refresh() }, modifier = Modifier.fillMaxSize()) {
                    MessageList(model)
                }
            }
        }
    }
    prompt?.let { FolderDialog(model, it) { prompt = null } }
}

@Composable
private fun Drawer(model: AppViewModel, close: () -> Unit, ask: (FolderPrompt) -> Unit) {
    Column(Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 12.dp, vertical = 16.dp)) {
        Text("Omarchy Mail", style = MaterialTheme.typography.titleLarge, modifier = Modifier.padding(start = 16.dp, bottom = 12.dp))
        AppViewModel.unifiedFolders.forEach { folder ->
            val count = when (folder) { "Inbox" -> model.inboxUnread; "Outbox" -> model.outboxCount; "Snoozed" -> model.snoozedCount; else -> 0 }
            NavigationDrawerItem(
                icon = { Icon(folderIcon(folder), null) }, label = { Text(folder) },
                badge = { if (count > 0) Text("$count") },
                selected = model.scope == Scope(null, folder),
                onClick = { model.select(Scope(null, folder)); close() },
            )
        }
        HorizontalDivider(Modifier.padding(vertical = 8.dp))
        NavigationDrawerItem(icon = { Icon(Icons.Default.CalendarMonth, null) }, label = { Text("Calendar & todos") },
            selected = false, onClick = { close(); model.open(Screen.Planner()) })
        NavigationDrawerItem(icon = { Icon(Icons.Default.Settings, null) }, label = { Text("Settings") },
            selected = false, onClick = { close(); model.open(Screen.Settings) })
        HorizontalDivider(Modifier.padding(vertical = 8.dp))
        model.accounts.forEach { account ->
            val id = account.id ?: return@forEach
            val expanded = account.email.lowercase() !in model.collapsed
            var menu by remember { mutableStateOf(false) }
            Box {
                @OptIn(ExperimentalFoundationApi::class)
                Row(
                    Modifier.fillMaxWidth()
                        .combinedClickable(onClick = { model.toggleCollapsed(account.email) }, onLongClick = { menu = true })
                        .padding(horizontal = 16.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(if (expanded) Icons.Default.ExpandMore else Icons.Default.KeyboardArrowRight, null, Modifier.size(20.dp))
                    Spacer(Modifier.width(8.dp))
                    Text(account.label, fontWeight = FontWeight.Medium, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                    val unread = accountFolders(model, id).firstOrNull { it.name == "Inbox" }?.unreadCount ?: 0
                    if (!expanded && unread > 0) Text("$unread", style = MaterialTheme.typography.labelMedium)
                }
                DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                    DropdownMenuItem(text = { Text("Check for new mail") }, onClick = { menu = false; close(); model.refresh(id, "Inbox") })
                    DropdownMenuItem(text = { Text("New folder…") }, onClick = { menu = false; ask(FolderPrompt("create", id, null)) })
                    DropdownMenuItem(text = { Text("Empty Trash…") }, onClick = { menu = false; ask(FolderPrompt("emptyTrash", id, null)) })
                }
            }
            if (expanded) {
                accountFolders(model, id).forEach { folder ->
                    var folderMenu by remember { mutableStateOf(false) }
                    Box {
                        @OptIn(ExperimentalFoundationApi::class)
                        Row(
                            Modifier.fillMaxWidth()
                                .background(if (model.scope == Scope(id, folder.name)) MaterialTheme.colorScheme.secondaryContainer else Color.Transparent, CircleShape)
                                .combinedClickable(onClick = { model.select(Scope(id, folder.name)); close() }, onLongClick = { folderMenu = true })
                                .padding(start = 44.dp, end = 16.dp, top = 10.dp, bottom = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(folderIcon(folder.name), null, Modifier.size(20.dp))
                            Spacer(Modifier.width(12.dp))
                            Text(folder.name, modifier = Modifier.weight(1f))
                            if (folder.unreadCount > 0) Text("${folder.unreadCount}", style = MaterialTheme.typography.labelMedium)
                        }
                        DropdownMenu(expanded = folderMenu, onDismissRequest = { folderMenu = false }) {
                            DropdownMenuItem(text = { Text("Check this folder") }, onClick = { folderMenu = false; close(); model.refresh(id, folder.name) })
                            DropdownMenuItem(text = { Text("New folder…") }, onClick = { folderMenu = false; ask(FolderPrompt("create", id, null)) })
                            if (folder.kind == "custom") {
                                DropdownMenuItem(text = { Text("Rename…") }, onClick = { folderMenu = false; ask(FolderPrompt("rename", id, folder)) })
                                DropdownMenuItem(text = { Text("Delete…") }, onClick = { folderMenu = false; ask(FolderPrompt("delete", id, folder)) })
                            }
                            if (folder.kind == "trash" || folder.name == "Trash") {
                                DropdownMenuItem(text = { Text("Empty Trash…") }, onClick = { folderMenu = false; ask(FolderPrompt("emptyTrash", id, folder)) })
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun FolderDialog(model: AppViewModel, prompt: FolderPrompt, dismiss: () -> Unit) {
    var name by remember { mutableStateOf(if (prompt.kind == "rename") prompt.folder?.name.orEmpty() else "") }
    val title = when (prompt.kind) {
        "create" -> "New folder"; "rename" -> "Rename folder"; "delete" -> "Delete “${prompt.folder?.name}”?"
        else -> if (prompt.accountId == null) "Empty Trash in all accounts?" else "Empty Trash?"
    }
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(title) },
        text = {
            when (prompt.kind) {
                "create", "rename" -> OutlinedTextField(name, { name = it }, label = { Text("Folder name") }, singleLine = true)
                "delete" -> Text("The folder and its messages are deleted from the mail server. This can’t be undone.")
                else -> Text("Messages in Trash are permanently deleted from the mail server. This can’t be undone.")
            }
        },
        confirmButton = {
            TextButton(onClick = {
                dismiss()
                // The dialog leaves the composition as soon as it is dismissed, so the
                // work runs in the view model's scope; the dialog's own scope would be
                // cancelled part-way through.
                val progress = when (prompt.kind) {
                    "emptyTrash" -> "Emptying Trash…"; "create" -> "Creating folder…"
                    "rename" -> "Renaming folder…"; else -> "Deleting folder…"
                }
                model.runFolderAction(progress) {
                    if (prompt.kind == "emptyTrash") {
                        val result = Core.raw("trash.empty", args { prompt.accountId?.let { put("account_id", it) } }).jsonObject
                        val errors = result["errors"]?.jsonArray?.map { it.jsonPrimitive.content }.orEmpty()
                        if (errors.isEmpty()) "Trash emptied" else errors.joinToString("\n")
                    } else {
                        Core.run("folders.${prompt.kind}", args {
                            put("account_id", prompt.accountId ?: 0)
                            prompt.folder?.let { put("remote_name", it.remoteName) }
                            if (prompt.kind != "delete") put("name", name)
                        })
                        when (prompt.kind) { "create" -> "Folder created"; "rename" -> "Folder renamed"; else -> "Folder deleted" }
                    }
                }
            }) { Text(if (prompt.kind in listOf("delete", "emptyTrash")) "Delete" else "OK") }
        },
        dismissButton = { TextButton(onClick = dismiss) { Text("Cancel") } },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun MessageList(model: AppViewModel) {
    val state = rememberLazyListState()
    LaunchedEffect(state, model.messages.size) {
        snapshotFlow { state.layoutInfo.visibleItemsInfo.lastOrNull()?.index }.collect { last ->
            if (last != null && last >= model.messages.size - 5) model.loadMore()
        }
    }
    if (model.messages.isEmpty() && model.loaded) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text(when {
                    model.accounts.isEmpty() -> "Add an account or restore a backup in Settings"
                    model.query.isNotEmpty() -> "No results"
                    model.filter != ListFilter.All -> "No ${model.filter.label.lowercase()} messages"
                    else -> "No messages"
                }, color = MaterialTheme.colorScheme.onSurfaceVariant)
                if (model.query.isNotEmpty()) TextButton(onClick = model::searchServer) { Text("Search all mail on the server") }
                if (model.accounts.isEmpty()) TextButton(onClick = { model.open(Screen.Settings) }) { Text("Open Settings") }
            }
        }
        return
    }
    LazyColumn(state = state, contentPadding = PaddingValues(bottom = 88.dp)) {
        items(model.messages, key = { it.id }) { message -> SwipeRow(model, message) }
        if (model.query.isNotEmpty()) item {
            TextButton(onClick = model::searchServer, modifier = Modifier.fillMaxWidth()) { Text("Search all mail on the server") }
        }
    }
}

private const val SWIPE_FRACTION = 0.4f

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SwipeRow(model: AppViewModel, message: MessageSummary) {
    // A swipe only counts once the row has been dragged 40% of its width and
    // let go there: a quick flick of a few pixels is not enough, however fast.
    var rowWidth by remember { mutableFloatStateOf(0f) }
    lateinit var swipe: SwipeToDismissBoxState
    swipe = rememberSwipeToDismissBoxState(
        confirmValueChange = { value ->
            value == SwipeToDismissBoxValue.Settled ||
                (rowWidth > 0f && abs(swipe.requireOffset()) >= rowWidth * SWIPE_FRACTION)
        },
        positionalThreshold = { distance -> distance * SWIPE_FRACTION },
    )
    LaunchedEffect(swipe.currentValue) {
        when (swipe.currentValue) {
            SwipeToDismissBoxValue.StartToEnd -> model.move(listOf(message.id), "Archive")
            SwipeToDismissBoxValue.EndToStart -> model.move(listOf(message.id), "Trash")
            SwipeToDismissBoxValue.Settled -> {}
        }
    }
    SwipeToDismissBox(
        state = swipe,
        modifier = Modifier.onSizeChanged { rowWidth = it.width.toFloat() },
        enableDismissFromStartToEnd = message.id > 0 && !message.folder.equals("Archive", ignoreCase = true),
        enableDismissFromEndToStart = message.id > 0 && !message.folder.equals("Trash", ignoreCase = true),
        backgroundContent = {
            val toTrash = swipe.dismissDirection == SwipeToDismissBoxValue.EndToStart
            Box(Modifier.fillMaxSize().background(if (toTrash) MaterialTheme.colorScheme.errorContainer else MaterialTheme.colorScheme.tertiaryContainer)
                .padding(horizontal = 24.dp), contentAlignment = if (toTrash) Alignment.CenterEnd else Alignment.CenterStart) {
                Icon(if (toTrash) Icons.Default.Delete else Icons.Default.Archive, if (toTrash) "Trash" else "Archive")
            }
        },
    ) { MessageRow(model, message) }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun MessageRow(model: AppViewModel, message: MessageSummary) {
    var menu by remember { mutableStateOf(false) }
    Box {
        Row(
            Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surface)
                .combinedClickable(onClick = { model.open(Screen.Reader(message)) }, onLongClick = { menu = true })
                .padding(horizontal = 16.dp, vertical = 10.dp),
        ) {
            Box(Modifier.padding(top = 6.dp).size(8.dp).background(if (message.unread) MaterialTheme.colorScheme.primary else Color.Transparent, CircleShape))
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(message.sender, fontWeight = if (message.unread) FontWeight.SemiBold else FontWeight.Normal,
                        maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                    if (message.answered) Icon(Icons.AutoMirrored.Filled.Reply, "Replied", Modifier.size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                    if (message.starred) Icon(Icons.Default.Star, "Starred", Modifier.size(16.dp), tint = Color(0xFFE5B100))
                    if (message.hasAttachments) Icon(Icons.Default.AttachFile, "Attachment", Modifier.size(16.dp))
                    Spacer(Modifier.width(6.dp))
                    Text(Format.listDate(message.receivedAt), style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                Text(message.subject.ifBlank { "(no subject)" }, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    fontWeight = if (message.unread) FontWeight.Medium else FontWeight.Normal)
                Text(message.preview, maxLines = 2, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        if (message.id > 0) DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
            DropdownMenuItem(text = { Text(if (message.unread) "Mark as read" else "Mark as unread") },
                leadingIcon = { Icon(Icons.Default.MarkEmailRead, null) },
                onClick = { menu = false; model.setUnread(listOf(message.id), !message.unread) })
            DropdownMenuItem(text = { Text(if (message.starred) "Remove star" else "Star") },
                onClick = { menu = false; model.setStarred(listOf(message.id), !message.starred) })
            DropdownMenuItem(text = { Text("Archive") }, onClick = { menu = false; model.move(listOf(message.id), "Archive") })
            DropdownMenuItem(text = { Text("Move to Trash") }, onClick = { menu = false; model.move(listOf(message.id), "Trash") })
            message.accountId?.let { accountId ->
                accountFolders(model, accountId).filter { it.name != message.folder }.forEach { folder ->
                    DropdownMenuItem(text = { Text("Move to ${folder.name}") }, onClick = { menu = false; model.move(listOf(message.id), folder.name) })
                }
            }
            Format.laterChoices().forEach { (label, at) ->
                DropdownMenuItem(text = { Text("Snooze: $label") }, onClick = { menu = false; model.snooze(listOf(message.id), at) })
            }
        }
    }
    HorizontalDivider(Modifier.padding(start = 34.dp), color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.4f))
}
