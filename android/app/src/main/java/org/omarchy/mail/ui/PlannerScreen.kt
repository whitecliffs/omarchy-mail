package org.omarchy.mail.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.PrimaryTabRow
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import org.omarchy.mail.core.CalendarEvent
import org.omarchy.mail.core.Core
import org.omarchy.mail.core.PlannerEvent
import org.omarchy.mail.core.TodoItem
import org.omarchy.mail.core.args
import java.time.LocalDate
import java.time.format.DateTimeFormatter

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PlannerScreen(model: AppViewModel, newEvent: CalendarEvent?) {
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    var tab by remember { mutableIntStateOf(0) }
    var events by remember { mutableStateOf<List<PlannerEvent>>(emptyList()) }
    var todos by remember { mutableStateOf<List<TodoItem>>(emptyList()) }
    var editing by remember { mutableStateOf(newEvent) }
    var editingTodo by remember { mutableStateOf<TodoItem?>(null) }
    var syncing by remember { mutableStateOf(false) }
    BackHandler { model.back() }

    suspend fun load() {
        events = runCatching { Core.get<List<PlannerEvent>>("calendar.events") }.getOrDefault(events)
        todos = runCatching { Core.get<List<TodoItem>>("todos.list") }.getOrDefault(todos)
    }
    fun sync() = scope.launch {
        syncing = true
        runCatching { Core.raw("calendar.sync") }.onFailure { snackbar.showSnackbar(it.message ?: "Sync failed") }
        load(); syncing = false
    }
    LaunchedEffect(Unit) { load(); sync() }

    Scaffold(
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            TopAppBar(
                title = { Text("Calendar & todos") },
                navigationIcon = { IconButton(onClick = { model.back() }) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") } },
                actions = { IconButton(enabled = !syncing, onClick = { sync() }) { Icon(Icons.Default.Refresh, "Sync") } },
            )
        },
        floatingActionButton = {
            FloatingActionButton(onClick = {
                if (tab == 0) {
                    val start = java.time.LocalDateTime.now().plusHours(1).withMinute(0)
                    editing = CalendarEvent(startsAt = start.format(Format.planner), endsAt = start.plusHours(1).format(Format.planner))
                } else editingTodo = TodoItem()
            }) { Icon(Icons.Default.Add, if (tab == 0) "New event" else "New todo") }
        },
    ) { padding ->
        Column(Modifier.padding(padding).fillMaxSize()) {
            PrimaryTabRow(selectedTabIndex = tab) {
                Tab(tab == 0, { tab = 0 }, text = { Text("Agenda") })
                Tab(tab == 1, { tab = 1 }, text = { Text("Todos (${todos.count { !it.completed }})") })
            }
            if (tab == 0) Agenda(events) { event ->
                if (event.subscription) scope.launch { snackbar.showSnackbar("Subscribed calendars are read-only") }
                else editing = CalendarEvent(event.id, event.title, event.notes, event.startsAt, event.endsAt, event.location, event.messageId)
            } else Todos(todos, onOpen = { editingTodo = it }, onToggle = { todo ->
                scope.launch {
                    runCatching { Core.run("todos.complete", args { put("id", todo.id); put("completed", !todo.completed) }) }
                    load()
                }
            })
        }
    }

    editing?.let { event ->
        EventDialog(event, onDismiss = { editing = null }, onDelete = if (event.id > 0) ({
            editing = null
            scope.launch { runCatching { Core.run("calendar.delete", args { put("id", event.id) }) }; load(); sync() }
        }) else null) { saved ->
            editing = null
            scope.launch {
                runCatching { Core.run("calendar.save", args { put("event", Core.json.encodeToJsonElement(saved)) }) }
                    .onFailure { snackbar.showSnackbar(it.message ?: "Couldn’t save") }
                load(); sync()
            }
        }
    }
    editingTodo?.let { todo ->
        TodoDialog(todo, onDismiss = { editingTodo = null }, onDelete = if (todo.id > 0) ({
            editingTodo = null
            scope.launch { runCatching { Core.run("todos.delete", args { put("id", todo.id) }) }; load() }
        }) else null) { saved ->
            editingTodo = null
            scope.launch {
                runCatching { Core.run("todos.save", args { put("todo", Core.json.encodeToJsonElement(saved)) }) }
                    .onFailure { snackbar.showSnackbar(it.message ?: "Couldn’t save") }
                load()
            }
        }
    }
}

@Composable
private fun Agenda(events: List<PlannerEvent>, onOpen: (PlannerEvent) -> Unit) {
    val today = LocalDate.now()
    val upcoming = events.mapNotNull { e -> Format.plannerDate(e.startsAt)?.let { it to e } }
        .filter { (start, e) -> !start.toLocalDate().isBefore(today) || (Format.plannerDate(e.endsAt)?.toLocalDate()?.isBefore(today) == false) }
        .sortedBy { it.first }
        .groupBy { it.first.toLocalDate() }
    if (upcoming.isEmpty()) {
        Box(Modifier.fillMaxSize().padding(32.dp)) { Text("No upcoming events", color = MaterialTheme.colorScheme.onSurfaceVariant) }
        return
    }
    val dayFormat = DateTimeFormatter.ofPattern("EEEE d MMMM")
    LazyColumn(Modifier.fillMaxSize()) {
        upcoming.forEach { (day, list) ->
            item(key = day.toString()) {
                Text(when (day) { today -> "Today"; today.plusDays(1) -> "Tomorrow"; else -> day.format(dayFormat) },
                    style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.padding(start = 16.dp, top = 16.dp, bottom = 4.dp))
            }
            items(list, key = { "${day}-${it.second.id}-${it.second.startsAt}" }) { (start, event) ->
                val end = Format.plannerDate(event.endsAt)
                val allDay = start.hour == 0 && start.minute == 0 && end != null && end.hour == 0 && end.minute == 0 && end.isAfter(start)
                ListItem(
                    headlineContent = { Text(event.title.ifBlank { "(No title)" }) },
                    supportingContent = {
                        Text(listOfNotNull(
                            if (allDay) "All day" else start.format(DateTimeFormatter.ofPattern("HH:mm")) + (end?.let { "–" + it.format(DateTimeFormatter.ofPattern("HH:mm")) } ?: ""),
                            event.location.takeIf { it.isNotBlank() }, event.source.takeIf { it.isNotBlank() },
                        ).joinToString(" · "))
                    },
                    modifier = Modifier.clickable { onOpen(event) },
                )
            }
        }
    }
}

@Composable
private fun Todos(todos: List<TodoItem>, onOpen: (TodoItem) -> Unit, onToggle: (TodoItem) -> Unit) {
    if (todos.isEmpty()) {
        Box(Modifier.fillMaxSize().padding(32.dp)) { Text("Nothing to do", color = MaterialTheme.colorScheme.onSurfaceVariant) }
        return
    }
    LazyColumn(Modifier.fillMaxSize()) {
        items(todos.sortedWith(compareBy<TodoItem> { it.completed }.thenBy { it.dueAt ?: "9999" }), key = { it.id }) { todo ->
            ListItem(
                leadingContent = { Checkbox(todo.completed, { onToggle(todo) }) },
                headlineContent = { Text(todo.title, textDecoration = if (todo.completed) TextDecoration.LineThrough else null) },
                supportingContent = todo.dueAt?.let { { Text("Due ${it.take(16)}") } },
                modifier = Modifier.clickable { onOpen(todo) },
            )
        }
    }
}

@Composable
private fun EventDialog(event: CalendarEvent, onDismiss: () -> Unit, onDelete: (() -> Unit)?, onSave: (CalendarEvent) -> Unit) {
    var title by remember { mutableStateOf(event.title) }
    var starts by remember { mutableStateOf(event.startsAt) }
    var ends by remember { mutableStateOf(event.endsAt) }
    var location by remember { mutableStateOf(event.location) }
    var notes by remember { mutableStateOf(event.notes) }
    val valid = title.isNotBlank() && Format.plannerDate(starts) != null && Format.plannerDate(ends)?.let { e -> !e.isBefore(Format.plannerDate(starts)) } == true
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (event.id > 0) "Edit event" else "New event") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(title, { title = it }, label = { Text("Title") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                OutlinedTextField(starts, { starts = it }, label = { Text("Starts (yyyy-mm-dd hh:mm)") }, singleLine = true, modifier = Modifier.fillMaxWidth(),
                    isError = Format.plannerDate(starts) == null)
                OutlinedTextField(ends, { ends = it }, label = { Text("Ends") }, singleLine = true, modifier = Modifier.fillMaxWidth(),
                    isError = Format.plannerDate(ends) == null)
                OutlinedTextField(location, { location = it }, label = { Text("Location") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                OutlinedTextField(notes, { notes = it }, label = { Text("Notes") }, minLines = 2, modifier = Modifier.fillMaxWidth())
            }
        },
        confirmButton = {
            TextButton(enabled = valid, onClick = { onSave(event.copy(title = title.trim(), startsAt = starts.trim(), endsAt = ends.trim(), location = location.trim(), notes = notes)) }) { Text("Save") }
        },
        dismissButton = {
            Row {
                onDelete?.let { IconButton(onClick = it) { Icon(Icons.Default.Delete, "Delete") } }
                TextButton(onClick = onDismiss) { Text("Cancel") }
            }
        },
    )
}

@Composable
private fun TodoDialog(todo: TodoItem, onDismiss: () -> Unit, onDelete: (() -> Unit)?, onSave: (TodoItem) -> Unit) {
    var title by remember { mutableStateOf(todo.title) }
    var due by remember { mutableStateOf(todo.dueAt?.take(16) ?: "") }
    var notes by remember { mutableStateOf(todo.notes) }
    val dueValid = due.isBlank() || Format.plannerDate(due) != null
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (todo.id > 0) "Edit todo" else "New todo") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(title, { title = it }, label = { Text("Title") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                OutlinedTextField(due, { due = it }, label = { Text("Due (yyyy-mm-dd hh:mm, optional)") }, singleLine = true,
                    isError = !dueValid, modifier = Modifier.fillMaxWidth())
                OutlinedTextField(notes, { notes = it }, label = { Text("Notes") }, minLines = 2, modifier = Modifier.fillMaxWidth())
            }
        },
        confirmButton = {
            TextButton(enabled = title.isNotBlank() && dueValid, onClick = { onSave(todo.copy(title = title.trim(), dueAt = due.trim().ifBlank { null }, notes = notes)) }) { Text("Save") }
        },
        dismissButton = {
            Row {
                onDelete?.let { IconButton(onClick = it) { Icon(Icons.Default.Delete, "Delete") } }
                TextButton(onClick = onDismiss) { Text("Cancel") }
            }
        },
    )
}
