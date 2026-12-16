import SwiftUI

struct MessageListView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openWindow) private var openWindow
    @State private var confirmEmptyTrash = false

    var body: some View {
        @Bindable var model = model
        List(selection: $model.selection) {
            ForEach(model.messages) { message in
                MessageRow(message: message)
                    .tag(message.id)
                    .contextMenu { MessageMenu(ids: menuTargets(message)) }
                    .swipeActions(edge: .trailing) {
                        Button(role: .destructive) { model.move([message.id], to: "Trash") } label: {
                            Label("Trash", systemImage: "trash")
                        }
                        Button { model.move([message.id], to: "Archive") } label: {
                            Label("Archive", systemImage: "archivebox")
                        }
                        .tint(.indigo)
                    }
                    .swipeActions(edge: .leading) {
                        Button { model.setUnread([message.id], !message.unread) } label: {
                            Label(message.unread ? "Read" : "Unread",
                                  systemImage: message.unread ? "envelope.open" : "envelope.badge")
                        }
                        .tint(.blue)
                    }
            }
            if model.hasMore {
                Button("Load more messages") { Task { await model.loadMore() } }
                    .frame(maxWidth: .infinity)
                    .buttonStyle(.borderless)
                    .onAppear { Task { await model.loadMore() } }
            }
            if !model.searchText.isEmpty {
                Button("Search all mail on the server") { Task { await model.searchServer() } }
                    .frame(maxWidth: .infinity)
                    .buttonStyle(.borderless)
                    .help("Find older messages that are not cached on this Mac")
            }
        }
        .overlay {
            if model.messages.isEmpty && !model.isLoading {
                ContentUnavailableView(model.searchText.isEmpty ? (model.filter == .all ? "No messages" : "No \(model.filter.rawValue.lowercased()) messages") : "No results",
                                       systemImage: model.searchText.isEmpty ? "tray" : "magnifyingglass")
            }
        }
        .safeAreaInset(edge: .top, spacing: 0) {
            HStack {
                Picker("Show", selection: $model.filter) {
                    ForEach(ListFilter.allCases) { Text($0.rawValue).tag($0) }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                if model.scope.folder == "Trash" && !model.messages.isEmpty {
                    Button("Empty Trash…", role: .destructive) { confirmEmptyTrash = true }
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(.bar)
        }
        .confirmationDialog(model.scope.accountId == nil ? "Empty Trash in all accounts?" : "Empty Trash?",
                            isPresented: $confirmEmptyTrash) {
            Button("Empty Trash", role: .destructive) { Task { await model.emptyTrash(accountId: model.scope.accountId) } }
        } message: {
            Text("Messages in Trash are permanently deleted from the mail server. This can’t be undone.")
        }
        .navigationTitle(model.scope.folder)
        .onDeleteCommand { model.move(model.selection, to: "Trash") }
        .onKeyPress("a") { model.move(model.selection, to: "Archive"); return .handled }
        .onKeyPress("u") {
            let unread = !(model.messages.first { model.selection.contains($0.id) }?.unread ?? false)
            model.setUnread(model.selection, unread)
            return .handled
        }
        .onKeyPress("s") {
            let starred = !(model.messages.first { model.selection.contains($0.id) }?.starred ?? false)
            model.setStarred(model.selection, starred)
            return .handled
        }
        .background(MessageListDoubleClickHandler { row in
            guard model.messages.indices.contains(row) else { return }
            let message = model.messages[row]
            model.selection = [message.id]
            openWindow(id: "message", value: message)
        })
    }

    /// Right-clicking inside a multi-selection acts on all of it.
    private func menuTargets(_ message: MessageSummary) -> Set<Int64> {
        model.selection.contains(message.id) ? model.selection : [message.id]
    }
}

struct MessageRow: View {
    let message: MessageSummary

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Circle()
                .fill(message.unread ? Color.accentColor : .clear)
                .frame(width: 8, height: 8)
                .padding(.top, 5)
            VStack(alignment: .leading, spacing: 2) {
                HStack {
                    Text(message.folder == "Outbox" ? "To: \(message.recipients)" : message.sender)
                        .fontWeight(message.unread ? .semibold : .regular)
                        .lineLimit(1)
                    Spacer()
                    if message.answered { Image(systemName: "arrowshape.turn.up.left.fill").foregroundStyle(.secondary).imageScale(.small) }
                    if message.starred { Image(systemName: "star.fill").foregroundStyle(.yellow).imageScale(.small) }
                    if message.hasAttachments { Image(systemName: "paperclip").foregroundStyle(.secondary).imageScale(.small) }
                    Text(Formatting.listDate(message.receivedAt))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Text(message.subject.isEmpty ? "(no subject)" : message.subject)
                    .lineLimit(1)
                Text(message.preview)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
        }
        .padding(.vertical, 3)
        .accessibilityElement(children: .combine)
    }
}

/// Actions shared by the list's context menu and the reader.
struct MessageMenu: View {
    @Environment(AppModel.self) private var model
    let ids: Set<Int64>

    var body: some View {
        let messages = model.messages.filter { ids.contains($0.id) }
        let anyUnread = messages.contains { $0.unread }
        let anyStarred = messages.contains { $0.starred }
        Button(anyUnread ? "Mark as Read" : "Mark as Unread") { model.setUnread(ids, !anyUnread) }
        Button(anyStarred ? "Remove Star" : "Star") { model.setStarred(ids, !anyStarred) }
        Divider()
        Button("Archive") { model.move(ids, to: "Archive") }
        Button("Move to Trash") { model.move(ids, to: "Trash") }
        Menu("Move to") {
            ForEach(destinations, id: \.self) { folder in
                Button(folder) { model.move(ids, to: folder) }
            }
        }
        SnoozeMenu(ids: ids)
        if ids.count == 1, let id = ids.first {
            Divider()
            Button("Print…") { Task { await model.printMessage(id: id) } }
        }
    }

    private var destinations: [String] {
        let accountIds = Set(model.messages.filter { ids.contains($0.id) }.compactMap(\.accountId))
        let names = model.folders.filter { accountIds.contains($0.accountId) }.map(\.name)
        return Array(Set(names + ["Inbox", "Archive", "Spam", "Trash"])).sorted()
    }
}

struct SnoozeMenu: View {
    @Environment(AppModel.self) private var model
    let ids: Set<Int64>

    var body: some View {
        Menu("Snooze") {
            ForEach(Formatting.laterChoices(), id: \.0) { label, date in
                Button("\(label) · \(Formatting.dayTime(date))") { model.snooze(ids, until: date) }
            }
        }
    }
}
