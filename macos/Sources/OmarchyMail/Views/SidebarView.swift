import SwiftUI

/// A pending folder prompt in the sidebar.
struct FolderPrompt: Identifiable {
    enum Kind { case create, rename, delete, emptyTrash }
    let id = UUID()
    let kind: Kind
    let accountId: Int64?
    let folder: MailFolder?
}

struct SidebarView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openWindow) private var openWindow
    @State private var prompt: FolderPrompt?
    @State private var folderName = ""

    private static let icons = [
        "Inbox": "tray", "Starred": "star", "Sent": "paperplane", "Drafts": "doc",
        "Outbox": "tray.and.arrow.up", "Snoozed": "clock", "Archive": "archivebox", "Trash": "trash",
        "Spam": "xmark.bin",
    ]

    var body: some View {
        let selection = Binding<Scope?>(get: { model.scope }, set: { if let scope = $0 { model.select(scope) } })
        List(selection: selection) {
            Section("Mailboxes") {
                ForEach(AppModel.unifiedFolders, id: \.self) { folder in
                    row(folder, count: count(for: folder))
                        .tag(Scope.unified(folder))
                        .contextMenu {
                            if folder == "Spam" {
                                Button("Delete All Spam", role: .destructive) { Task { await model.deleteAllSpam() } }
                            }
                            if folder == "Trash" {
                                Button("Empty Trash in All Accounts…") { ask(.emptyTrash, nil, nil) }
                            }
                        }
                }
            }
            Section("Planner") {
                Button { openWindow(id: "planner", value: PlannerTab.calendar) } label: {
                    Label("Calendar", systemImage: "calendar")
                }
                .buttonStyle(.plain)
                Button { openWindow(id: "planner", value: PlannerTab.todos) } label: {
                    Label("Todo list", systemImage: "checklist")
                }
                .buttonStyle(.plain)
            }
            Section("Accounts") {
                ForEach(model.accounts) { account in
                    if let id = account.id {
                        let expanded = !model.collapsedAccounts.contains(account.email.lowercased())
                        // An ordinary row (not a collapsible section header), so macOS adds
                        // no hover chevron of its own; the whole row toggles the account.
                        Button { model.toggleCollapsed(account.email) } label: {
                            HStack(spacing: 6) {
                                Image(systemName: "chevron.right")
                                    .font(.caption2.weight(.semibold))
                                    .rotationEffect(.degrees(expanded ? 90 : 0))
                                    .frame(width: 12)
                                    .foregroundStyle(.secondary)
                                Text(account.label).fontWeight(.medium).lineLimit(1)
                                Spacer(minLength: 4)
                                let unread = folders(for: id).first { $0.name == "Inbox" }?.unreadCount ?? 0
                                if !expanded && unread > 0 {
                                    Text("\(unread)").font(.caption).foregroundStyle(.secondary).monospacedDigit()
                                }
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .help(expanded ? "Collapse \(account.label)" : "Expand \(account.label)")
                        .contextMenu {
                            Button("Check for New Mail") { Task { await model.check(accountId: id) } }
                                .disabled(model.syncing)
                            Divider()
                            Button("New Folder…") { ask(.create, id, nil) }
                            if let trash = folders(for: id).first(where: { $0.kind == "trash" || $0.name == "Trash" }) {
                                Button("Empty Trash…", role: .destructive) { ask(.emptyTrash, id, trash) }
                            }
                        }
                        if expanded {
                            ForEach(folders(for: id), id: \.remoteName) { folder in
                                row(folder.name, count: folder.unreadCount, icon: Self.icons[folder.name] ?? "folder")
                                    .padding(.leading, 14)
                                    .tag(Scope.account(id, folder.name))
                                    .contextMenu {
                                        Button("Check This Folder") { Task { await model.check(accountId: id, folder: folder.name) } }
                                            .disabled(model.syncing)
                                        Divider()
                                        Button("New Folder…") { ask(.create, id, nil) }
                                        if folder.kind == "custom" {
                                            Button("Rename “\(folder.name)”…") { ask(.rename, id, folder) }
                                            Button("Delete “\(folder.name)”…", role: .destructive) { ask(.delete, id, folder) }
                                        }
                                        if folder.kind == "trash" || folder.name == "Trash" {
                                            Divider()
                                            Button("Empty Trash…", role: .destructive) { ask(.emptyTrash, id, folder) }
                                        }
                                    }
                            }
                        }
                    }
                }
            }
        }
        .listStyle(.sidebar)
        .alert(promptTitle, isPresented: Binding(get: { prompt != nil }, set: { if !$0 { prompt = nil } }), presenting: prompt) { prompt in
            switch prompt.kind {
            case .create, .rename:
                TextField("Folder name", text: $folderName)
                Button(prompt.kind == .create ? "Create" : "Rename") {
                    let name = folderName
                    Task {
                        await model.folderOperation(prompt.kind == .create ? "folders.create" : "folders.rename",
                                                    accountId: prompt.accountId ?? 0, remoteName: prompt.folder?.remoteName, name: name)
                    }
                }
            case .delete:
                Button("Delete Folder", role: .destructive) {
                    Task { await model.folderOperation("folders.delete", accountId: prompt.accountId ?? 0, remoteName: prompt.folder?.remoteName) }
                }
            case .emptyTrash:
                Button("Empty Trash", role: .destructive) { Task { await model.emptyTrash(accountId: prompt.accountId) } }
            }
            Button("Cancel", role: .cancel) {}
        } message: { prompt in
            switch prompt.kind {
            case .create: Text("The folder is created on the mail server.")
            case .rename: Text("The folder is renamed on the mail server.")
            case .delete: Text("The folder and the messages in it are deleted from the mail server. This can’t be undone.")
            case .emptyTrash: Text("Messages in Trash are permanently deleted from the mail server. This can’t be undone.")
            }
        }
    }

    private var promptTitle: String {
        switch prompt?.kind {
        case .create: "New Folder"
        case .rename: "Rename Folder"
        case .delete: "Delete “\(prompt?.folder?.name ?? "")”?"
        case .emptyTrash: prompt?.accountId == nil ? "Empty Trash in all accounts?" : "Empty Trash?"
        case nil: ""
        }
    }

    private func ask(_ kind: FolderPrompt.Kind, _ accountId: Int64?, _ folder: MailFolder?) {
        folderName = kind == .rename ? folder?.name ?? "" : ""
        prompt = FolderPrompt(kind: kind, accountId: accountId, folder: folder)
    }

    private func count(for folder: String) -> Int {
        switch folder {
        case "Inbox": model.unifiedUnread["Inbox"] ?? 0
        case "Spam": model.unifiedUnread["Spam"] ?? 0
        case "Outbox": model.outboxCount
        case "Snoozed": model.snoozedCount
        default: 0
        }
    }

    private func folders(for accountId: Int64) -> [MailFolder] {
        var list = model.folders.filter { $0.accountId == accountId }
        for standard in ["Inbox", "Drafts", "Sent", "Archive", "Spam", "Trash"]
        where !list.contains(where: { $0.name.caseInsensitiveCompare(standard) == .orderedSame }) {
            list.append(MailFolder(accountId: accountId, name: standard, remoteName: standard, kind: standard.lowercased(), unreadCount: 0))
        }
        let order = ["Inbox", "Drafts", "Sent", "Archive", "Spam", "Trash"]
        return list.sorted {
            let (a, b) = (order.firstIndex(of: $0.name) ?? 99, order.firstIndex(of: $1.name) ?? 99)
            return a == b ? $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending : a < b
        }
    }

    private func row(_ name: String, count: Int, icon: String? = nil) -> some View {
        Label(name, systemImage: icon ?? Self.icons[name] ?? "folder")
            .badge(count)
    }
}
