import SwiftUI

struct SidebarView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openWindow) private var openWindow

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
            ForEach(model.accounts) { account in
                if let id = account.id {
                    let expanded = Binding(
                        get: { !model.collapsedAccounts.contains(account.email.lowercased()) },
                        set: { if $0 == model.collapsedAccounts.contains(account.email.lowercased()) { model.toggleCollapsed(account.email) } })
                    Section(isExpanded: expanded) {
                        ForEach(folders(for: id), id: \.remoteName) { folder in
                            row(folder.name, count: folder.unreadCount, icon: Self.icons[folder.name] ?? "folder")
                                .tag(Scope.account(id, folder.name))
                        }
                    } header: {
                        // The whole name toggles the account, not just the small arrow.
                        Button { model.toggleCollapsed(account.email) } label: {
                            HStack {
                                Text(account.label)
                                Spacer()
                                let unread = folders(for: id).first { $0.name == "Inbox" }?.unreadCount ?? 0
                                if !expanded.wrappedValue && unread > 0 {
                                    Text("\(unread)").font(.caption).foregroundStyle(.secondary)
                                }
                                Image(systemName: expanded.wrappedValue ? "chevron.down" : "chevron.right")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .help(expanded.wrappedValue ? "Collapse \(account.label)" : "Expand \(account.label)")
                    }
                }
            }
        }
        .listStyle(.sidebar)
    }

    private func count(for folder: String) -> Int {
        switch folder {
        case "Inbox": model.unifiedUnread["Inbox"] ?? 0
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
