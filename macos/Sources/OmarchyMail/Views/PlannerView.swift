import SwiftUI

enum PlannerTab: String, Codable, Hashable, Sendable {
    case calendar, todos
}

struct PlannerView: View {
    @State var tab: PlannerTab

    var body: some View {
        VStack(spacing: 0) {
            Picker("View", selection: $tab) {
                Text("Calendar").tag(PlannerTab.calendar)
                Text("Todo list").tag(PlannerTab.todos)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(maxWidth: 320)
            .padding(12)
            switch tab {
            case .calendar: CalendarPage()
            case .todos: TodoPage()
            }
        }
        .frame(minWidth: 760, minHeight: 560)
    }
}

// MARK: - Calendar

struct CalendarPage: View {
    @State private var events: [PlannerEvent] = []
    @State private var month = Calendar.current.date(from: Calendar.current.dateComponents([.year, .month], from: .now))!
    @State private var agenda = false
    @State private var status = ""
    @State private var editing: CalendarEvent?
    @State private var showing: PlannerEvent?

    private let calendar = Calendar.current

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Button { shift(-1) } label: { Image(systemName: "chevron.left") }
                Button("Today") { month = calendar.date(from: calendar.dateComponents([.year, .month], from: .now))! }
                Button { shift(1) } label: { Image(systemName: "chevron.right") }
                Text(month.formatted(.dateTime.month(.wide).year())).font(.title2.weight(.semibold))
                Spacer()
                Picker("", selection: $agenda) {
                    Text("Month").tag(false)
                    Text("Agenda").tag(true)
                }
                .pickerStyle(.segmented)
                .fixedSize()
                Button { Task { await sync() } } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                Button { editing = newEvent(on: .now) } label: { Label("New Event", systemImage: "plus") }
                    .buttonStyle(.borderedProminent)
            }
            if !status.isEmpty { Text(status).font(.caption).foregroundStyle(.secondary).lineLimit(2) }
            if agenda { agendaList } else { monthGrid }
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 12)
        .task { await load() }
        .sheet(item: $editing) { event in
            EventEditor(event: event) { await load() }
        }
        .sheet(item: $showing) { event in
            EventDetails(event: event, onEdit: { editing = $0 }) { await load() }
        }
    }

    private var days: [Date?] {
        let first = month
        let offset = calendar.component(.weekday, from: first) - calendar.firstWeekday
        let count = calendar.range(of: .day, in: .month, for: first)!.count
        let leading = Array(repeating: Date?.none, count: (offset + 7) % 7)
        return leading + (0..<count).map { calendar.date(byAdding: .day, value: $0, to: first) }
    }

    private var monthGrid: some View {
        let symbols = calendar.shortWeekdaySymbols
        let ordered = Array(symbols[(calendar.firstWeekday - 1)...] + symbols[..<(calendar.firstWeekday - 1)])
        return VStack(spacing: 4) {
            HStack {
                ForEach(ordered, id: \.self) { Text($0).font(.caption.weight(.semibold)).frame(maxWidth: .infinity) }
            }
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 4), count: 7), spacing: 4) {
                ForEach(Array(days.enumerated()), id: \.offset) { _, day in
                    if let day { dayCell(day) } else { Color.clear.frame(height: 92) }
                }
            }
            Spacer(minLength: 0)
        }
    }

    private func dayCell(_ day: Date) -> some View {
        let todays = events.filter { $0.startsAt.hasPrefix(Formatting.plannerText(day).prefix(10)) }
        return VStack(alignment: .leading, spacing: 2) {
            Text("\(calendar.component(.day, from: day))")
                .font(.caption.weight(calendar.isDateInToday(day) ? .bold : .regular))
                .foregroundStyle(calendar.isDateInToday(day) ? Color.accentColor : .primary)
            ForEach(todays.prefix(3)) { event in
                Button { showing = event } label: {
                    Text("\(event.subscription ? "◆" : "●") \(event.title)")
                        .font(.caption2).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.plain)
                .foregroundStyle(event.subscription ? Color.orange : Color.accentColor)
            }
            if todays.count > 3 { Text("+\(todays.count - 3) more").font(.caption2).foregroundStyle(.secondary) }
            Spacer(minLength: 0)
        }
        .padding(4)
        .frame(maxWidth: .infinity, minHeight: 92, maxHeight: 92, alignment: .topLeading)
        .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 6))
        .contentShape(Rectangle())
        .onTapGesture(count: 2) { editing = newEvent(on: day) }
    }

    private var agendaList: some View {
        let start = Formatting.plannerText(month)
        let end = Formatting.plannerText(calendar.date(byAdding: .day, value: 60, to: month)!)
        let upcoming = events.filter { $0.startsAt >= start && $0.startsAt < end }
        let grouped = Dictionary(grouping: upcoming) { String($0.startsAt.prefix(10)) }
        return List {
            if upcoming.isEmpty { Text("No events in the next 60 days.").foregroundStyle(.secondary) }
            ForEach(grouped.keys.sorted(), id: \.self) { day in
                Section(Formatting.plannerDate(day + " 00:00")?.formatted(date: .complete, time: .omitted) ?? day) {
                    ForEach(grouped[day]!) { event in
                        Button { showing = event } label: {
                            HStack {
                                Text(event.startsAt.hasSuffix("00:00") && event.endsAt.hasSuffix("00:00") ? "All day" : String(event.startsAt.suffix(5)))
                                    .monospacedDigit().foregroundStyle(.secondary).frame(width: 56, alignment: .leading)
                                Text(event.title)
                                if !event.location.isEmpty { Text("· \(event.location)").foregroundStyle(.secondary) }
                                Spacer()
                                Text(event.source).font(.caption).foregroundStyle(.secondary)
                            }
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
    }

    private func shift(_ months: Int) {
        month = calendar.date(byAdding: .month, value: months, to: month)!
    }

    private func newEvent(on day: Date) -> CalendarEvent {
        let start = calendar.date(bySettingHour: 9, minute: 0, second: 0, of: day)!
        return CalendarEvent(id: 0, title: "", notes: "", startsAt: Formatting.plannerText(start),
                             endsAt: Formatting.plannerText(start.addingTimeInterval(3600)), location: "", messageId: nil)
    }

    private func load() async {
        events = (try? await Core.call([PlannerEvent].self, "calendar.events")) ?? []
    }

    private func sync() async {
        status = "Refreshing calendars…"
        status = (try? await Core.call(String.self, "calendar.sync")) ?? "Calendar sync failed"
        await load()
    }
}

extension CalendarEvent: Identifiable {}

struct EventDetails: View {
    @Environment(\.dismiss) private var dismiss
    let event: PlannerEvent
    let onEdit: (CalendarEvent) -> Void
    let onChange: () async -> Void
    @State private var confirmDelete = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(event.title).font(.title2.weight(.semibold))
            LabeledContent("Calendar", value: event.source + (event.subscription ? " (read-only)" : ""))
            LabeledContent("Starts", value: event.startsAt)
            LabeledContent("Ends", value: event.endsAt)
            if !event.location.isEmpty { LabeledContent("Location", value: event.location) }
            if !event.notes.isEmpty { Text(event.notes).textSelection(.enabled) }
            HStack {
                Spacer()
                if !event.subscription {
                    Button("Delete", role: .destructive) { confirmDelete = true }
                    Button("Edit") {
                        dismiss()
                        onEdit(CalendarEvent(id: event.id, title: event.title, notes: event.notes, startsAt: event.startsAt,
                                             endsAt: event.endsAt, location: event.location, messageId: event.messageId))
                    }
                }
                Button("Close") { dismiss() }.keyboardShortcut(.cancelAction)
            }
        }
        .padding(20)
        .frame(width: 420)
        .confirmationDialog("Delete “\(event.title)”?", isPresented: $confirmDelete) {
            Button("Delete", role: .destructive) {
                Task {
                    try? await Core.run("calendar.delete", ["id": event.id])
                    _ = try? await Core.call(String.self, "calendar.sync")
                    await onChange()
                    dismiss()
                }
            }
        } message: {
            Text("Synced calendars are updated too. Recurring events are changed in iCloud or Google Calendar.")
        }
    }
}

struct EventEditor: View {
    @Environment(\.dismiss) private var dismiss
    @State var event: CalendarEvent
    let onSave: () async -> Void
    @State private var start = Date()
    @State private var end = Date()
    @State private var error = ""

    var body: some View {
        Form {
            TextField("Title", text: $event.title)
            DatePicker("Starts", selection: $start)
            DatePicker("Ends", selection: $end, in: start...)
            TextField("Location", text: $event.location)
            TextField("Notes", text: $event.notes, axis: .vertical).lineLimit(3...8)
            if !error.isEmpty { Text(error).foregroundStyle(.red) }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save") { Task { await save() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(event.title.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .formStyle(.grouped)
        .frame(width: 460)
        .onAppear {
            start = Formatting.plannerDate(event.startsAt) ?? .now
            end = Formatting.plannerDate(event.endsAt) ?? start.addingTimeInterval(3600)
        }
        .onChange(of: start) { old, new in end = end.addingTimeInterval(new.timeIntervalSince(old)) }
    }

    private func save() async {
        event.startsAt = Formatting.plannerText(start)
        event.endsAt = Formatting.plannerText(end)
        do {
            _ = try await Core.call(Int64.self, "calendar.save", ["event": Core.object(event)])
            _ = try? await Core.call(String.self, "calendar.sync")
            await onSave()
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }
}

// MARK: - Todos

struct TodoPage: View {
    @State private var todos: [TodoItem] = []
    @State private var newTitle = ""
    @State private var editing: TodoItem?

    var body: some View {
        VStack(spacing: 8) {
            HStack {
                TextField("New todo", text: $newTitle).onSubmit { Task { await add() } }
                Button("Add") { Task { await add() } }.disabled(newTitle.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            List {
                if todos.isEmpty { Text("No todos yet. Add one here or create one from an email.").foregroundStyle(.secondary) }
                ForEach(todos) { todo in
                    HStack {
                        Toggle("", isOn: Binding(get: { todo.completed }, set: { value in
                            Task {
                                try? await Core.run("todos.complete", ["id": todo.id, "completed": value])
                                await load()
                            }
                        }))
                        .labelsHidden()
                        Button { editing = todo } label: {
                            HStack {
                                Text(todo.title).strikethrough(todo.completed).foregroundStyle(todo.completed ? .secondary : .primary)
                                Spacer()
                                if let due = todo.dueAt, !due.isEmpty { Text(due).foregroundStyle(.secondary) }
                            }
                        }
                        .buttonStyle(.plain)
                    }
                    .contextMenu {
                        Button("Delete", role: .destructive) {
                            Task {
                                try? await Core.run("todos.delete", ["id": todo.id])
                                await load()
                            }
                        }
                    }
                }
            }
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 12)
        .task { await load() }
        .sheet(item: $editing) { todo in TodoEditor(todo: todo) { await load() } }
    }

    private func load() async {
        todos = (try? await Core.call([TodoItem].self, "todos.list")) ?? []
    }

    private func add() async {
        let title = newTitle.trimmingCharacters(in: .whitespaces)
        guard !title.isEmpty else { return }
        let todo = TodoItem(id: 0, title: title, notes: "", dueAt: nil, completed: false, messageId: nil)
        _ = try? await Core.call(Int64.self, "todos.save", ["todo": Core.object(todo)])
        newTitle = ""
        await load()
    }
}

struct TodoEditor: View {
    @Environment(\.dismiss) private var dismiss
    @State var todo: TodoItem
    let onSave: () async -> Void
    @State private var hasDue = false
    @State private var due = Date()

    var body: some View {
        Form {
            TextField("Title", text: $todo.title)
            TextField("Notes", text: $todo.notes, axis: .vertical).lineLimit(3...8)
            Toggle("Due date", isOn: $hasDue)
            if hasDue { DatePicker("Due", selection: $due, displayedComponents: .date) }
            HStack {
                Button("Delete", role: .destructive) {
                    Task {
                        try? await Core.run("todos.delete", ["id": todo.id])
                        await onSave()
                        dismiss()
                    }
                }
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save") {
                    Task {
                        todo.dueAt = hasDue ? String(Formatting.plannerText(due).prefix(10)) : nil
                        _ = try? await Core.call(Int64.self, "todos.save", ["todo": Core.object(todo)])
                        await onSave()
                        dismiss()
                    }
                }
                .keyboardShortcut(.defaultAction)
            }
        }
        .formStyle(.grouped)
        .frame(width: 420)
        .onAppear {
            if let value = todo.dueAt, let date = Formatting.plannerDate(String(value.prefix(10)) + " 00:00") {
                hasDue = true
                due = date
            }
        }
    }
}
