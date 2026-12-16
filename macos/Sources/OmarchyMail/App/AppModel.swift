import AppKit
import Foundation
import Observation
import UserNotifications

/// Which mailbox the message list shows.
enum Scope: Hashable, Sendable {
    case unified(String)
    case account(Int64, String)

    var folder: String {
        switch self {
        case .unified(let folder), .account(_, let folder): folder
        }
    }

    var accountId: Int64? {
        if case .account(let id, _) = self { return id }
        return nil
    }
}

/// Narrows the message list.
enum ListFilter: String, CaseIterable, Identifiable, Sendable {
    case all = "All", unread = "Unread", starred = "Starred", attachments = "Attachments"
    var id: String { rawValue }
}

/// App-wide state for the main window. All mutation happens on the main actor;
/// work runs in the Rust core off the main thread via `Core`.
@MainActor
@Observable
final class AppModel {
    static let pageSize = 100
    static let unifiedFolders = ["Inbox", "Starred", "Sent", "Drafts", "Outbox", "Snoozed", "Archive", "Spam", "Trash"]

    var accounts: [Account] = []
    var folders: [MailFolder] = []
    var scope: Scope = .unified("Inbox")
    var messages: [MessageSummary] = []
    var hasMore = false
    var selection: Set<Int64> = []
    var searchText = "" {
        didSet { scheduleSearch() }
    }
    var status = "" {
        didSet { scheduleStatusClear() }
    }
    var unifiedUnread: [String: Int] = [:]
    var snoozedCount = 0
    var outboxCount = 0
    var isLoading = false
    var undoSend: PendingUndo?
    var filter: ListFilter = .all {
        didSet { if filter != oldValue { filterChanged() } }
    }
    var syncing = false
    var lastChecked: Date?
    var collapsedAccounts: Set<String> = []
    var allowedRemoteImageIds: Set<Int64> = []
    private var statusGeneration = 0

    struct PendingUndo: Equatable {
        let sendId: Int64
        let accountId: Int64
        let generation: Int
    }

    private var loadGeneration = 0
    private var searchGeneration = 0
    private var undoGeneration = 0
    private var started = false

    var selectedMessage: MessageSummary? {
        guard selection.count == 1, let id = selection.first else { return nil }
        return messages.first { $0.id == id }
    }

    private func scheduleStatusClear() {
        guard !status.isEmpty else { return }
        statusGeneration += 1
        let generation = statusGeneration
        Task {
            try? await Task.sleep(for: .seconds(12))
            if generation == statusGeneration, !syncing, undoSend == nil { status = "" }
        }
    }

    // MARK: - Start up

    func start() async {
        guard !started else { return }
        started = true
        if let notice = try? await Core.call(String?.self, "restore.apply_pending") {
            status = notice
        }
        CoreEvents.shared.listen { [weak self] event in self?.handle(event) }
        await reloadAccounts()
        await loadCollapsed()
        await reload()
        if !accounts.isEmpty {
            try? await Core.run("sync.start")
        }
        if Bundle.main.bundleIdentifier != nil {
            _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge])
        }
        Task { await self.backgroundLoop() }
    }

    /// Minute timer: wake snoozed mail; every five minutes refresh calendars.
    private func backgroundLoop() async {
        var minutes = 0
        while !Task.isCancelled {
            await wakeSnoozed()
            await remindUpcomingEvents()
            if minutes % 5 == 0 { _ = try? await Core.call(String.self, "calendar.sync") }
            minutes += 1
            try? await Task.sleep(for: .seconds(60))
        }
    }

    /// Desktop reminders for timed events starting within the chosen lead
    /// time. Each reminder is claimed in the shared database so it is never
    /// repeated (even across restarts or with the Linux app on the same data).
    private func remindUpcomingEvents() async {
        let text = Core.request("preferences.get")
        guard let data = try? await Task.detached(operation: { try Core.callRaw(text) }).value,
              let prefs = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              prefs["notifications_enabled"] as? Bool ?? true,
              let lead = prefs["reminder_minutes"] as? Int else { return }
        let includeSubscriptions = prefs["remind_subscriptions"] as? Bool ?? false
        let events = (try? await Core.call([PlannerEvent].self, "calendar.events")) ?? []
        let now = Date()
        for event in events where includeSubscriptions || !event.subscription {
            guard !(event.startsAt.hasSuffix(" 00:00") && event.endsAt.hasSuffix(" 00:00")),
                  let start = Formatting.plannerDate(event.startsAt),
                  start >= now.addingTimeInterval(-60),
                  start <= now.addingTimeInterval(TimeInterval(lead * 60)) else { continue }
            let key = "\(event.source)|\(event.id)|\(event.title)|\(event.startsAt)"
            guard (try? await Core.call(Bool.self, "reminders.claim", ["key": key])) == true else { continue }
            let minutes = max(0, Int(start.timeIntervalSince(now) / 60))
            let when = minutes == 0 ? "Starting now" : "In \(minutes) min · \(event.startsAt.suffix(5))"
            notify(title: event.title, body: event.location.isEmpty ? when : "\(when) · \(event.location)")
        }
    }

    func preferencesObject() async -> [String: Any] {
        let text = Core.request("preferences.get")
        guard let data = try? await Task.detached(operation: { try Core.callRaw(text) }).value,
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return [:] }
        return object
    }

    func remoteImagesAllowed(for messageId: Int64, senderEmail: String) async -> Bool {
        if allowedRemoteImageIds.contains(messageId) { return true }
        let prefs = await preferencesObject()
        if !(prefs["block_remote_images"] as? Bool ?? true) { return true }
        let trusted = (prefs["allowed_remote_image_senders"] as? [String] ?? []).map { $0.lowercased() }
        return trusted.contains(senderEmail.trimmingCharacters(in: .whitespaces).lowercased())
    }

    private func loadCollapsed() async {
        let list = await preferencesObject()["collapsed_accounts"] as? [String] ?? []
        collapsedAccounts = Set(list.map { $0.lowercased() })
    }

    /// Expands or collapses an account in the sidebar (remembered, shared with Linux).
    func toggleCollapsed(_ email: String) {
        let key = email.lowercased()
        if collapsedAccounts.contains(key) { collapsedAccounts.remove(key) } else { collapsedAccounts.insert(key) }
        let list = collapsedAccounts.sorted()
        Task {
            var prefs = await preferencesObject()
            prefs["collapsed_accounts"] = list
            try? await Core.run("preferences.set", ["preferences": prefs])
        }
    }

    func reloadAccounts() async {
        accounts = (try? await Core.call([Account].self, "accounts.list")) ?? []
        folders = (try? await Core.call([MailFolder].self, "folders.list")) ?? []
    }

    // MARK: - Lists

    func select(_ scope: Scope) {
        guard scope != self.scope else { return }
        self.scope = scope
        selection = []
        searchText = ""
        if filter == .starred && scope == .unified("Starred") { filter = .all }
        Task { await reload() }
    }

    func reload() async {
        loadGeneration += 1
        let generation = loadGeneration
        isLoading = true
        defer { if generation == loadGeneration { isLoading = false } }
        let limit = max(messages.count, Self.pageSize)
        let page: [MessageSummary]
        do {
            page = try await fetchPage(offset: 0, limit: limit)
        } catch {
            status = error.localizedDescription
            return
        }
        guard generation == loadGeneration, searchText.isEmpty else { return }
        messages = page
        hasMore = page.count == limit
        selection = selection.filter { id in page.contains { $0.id == id } }
        await refreshCounts()
    }

    func loadMore() async {
        guard hasMore, searchText.isEmpty else { return }
        let generation = loadGeneration
        guard let page = try? await fetchPage(offset: messages.count, limit: Self.pageSize),
              generation == loadGeneration else { return }
        messages += page
        hasMore = page.count == Self.pageSize
    }

    private func fetchPage(offset: Int, limit: Int) async throws -> [MessageSummary] {
        switch scope {
        case .unified("Outbox"), .account(_, "Outbox"):
            let sends = try await Core.call([PendingSend].self, "outbox.list")
            return sends.filter { scope.accountId == nil || $0.accountId == scope.accountId }.map(\.asSummary)
        case .unified("Starred"):
            return try await Core.call([MessageSummary].self, "messages.page",
                                       Self.withFilter(["starred": true, "offset": offset, "limit": limit], filter))
        case .unified(let folder):
            return try await Core.call([MessageSummary].self, "messages.page",
                                       Self.withFilter(["folder": folder, "offset": offset, "limit": limit], filter))
        case .account(let id, let folder):
            return try await Core.call([MessageSummary].self, "messages.page",
                                       Self.withFilter(["account_id": id, "folder": folder, "offset": offset, "limit": limit], filter))
        }
    }

    nonisolated private static func withFilter(_ base: [String: Any], _ filter: ListFilter) -> [String: Any] {
        var arguments = base
        switch filter {
        case .all: break
        case .unread: arguments["unread"] = true
        case .starred: arguments["starred"] = true
        case .attachments: arguments["attachments"] = true
        }
        return arguments
    }

    /// Server mailbox name for the current scope's folder.
    private var serverFolder: String {
        ["Starred", "Outbox", "Snoozed"].contains(scope.folder) ? "Inbox" : scope.folder
    }

    private func filterChanged() {
        Task {
            await reload()
            // Unread mail older than the cached window is fetched so that every
            // message the unread badges count can be found.
            guard filter == .unread, !["Outbox", "Snoozed"].contains(scope.folder), !accounts.isEmpty else { return }
            syncing = true
            status = "Fetching unread mail from the server…"
            var arguments: [String: Any] = ["folder": serverFolder]
            if let id = scope.accountId { arguments["account_id"] = id }
            let result = try? await Core.call(FetchResult.self, "fetch.unread", arguments)
            syncing = false
            status = result.map { $0.errors.isEmpty ? "Unread mail is up to date" : $0.errors.joined(separator: "; ") }
                ?? "Couldn’t reach the server"
            await reload()
        }
    }

    func refreshCounts() async {
        for folder in ["Inbox", "Spam"] {
            unifiedUnread[folder] = (try? await Core.call(Int.self, "unread.count", ["folder": folder])) ?? 0
        }
        outboxCount = ((try? await Core.call([PendingSend].self, "outbox.list")) ?? []).count
        snoozedCount = ((try? await Core.call([MessageSummary].self, "messages.page",
                                              ["folder": "Snoozed", "limit": 500])) ?? []).count
        folders = (try? await Core.call([MailFolder].self, "folders.list")) ?? folders
        NSApp?.dockTile.badgeLabel = (unifiedUnread["Inbox"] ?? 0) > 0 ? "\(unifiedUnread["Inbox"] ?? 0)" : nil
    }

    private func scheduleSearch() {
        searchGeneration += 1
        let generation = searchGeneration
        let query = searchText.trimmingCharacters(in: .whitespaces)
        Task {
            try? await Task.sleep(for: .milliseconds(250))
            guard generation == searchGeneration else { return }
            if query.isEmpty {
                await reload()
                return
            }
            let results = (try? await Core.call([MessageSummary].self, "messages.search",
                                                ["query": query, "limit": 200])) ?? []
            guard generation == searchGeneration else { return }
            messages = results
            hasMore = false
        }
    }

    func searchServer() async {
        let query = searchText.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return }
        status = "Searching the server for “\(query)”…"
        let folder = ["Starred", "Outbox", "Snoozed"].contains(scope.folder) ? "Inbox" : scope.folder
        do {
            let result = try await Core.call(ServerSearchResult.self, "search.server",
                                             ["query": query, "folder": folder, "account_id": scope.accountId as Any])
            status = "Server search found \(result.found) message(s)"
                + (result.errors.isEmpty ? "" : " · " + result.errors.joined(separator: "; "))
            let text = searchText
            searchText = text // re-run the local search with the new cache
        } catch {
            status = error.localizedDescription
        }
    }

    // MARK: - Message actions

    func setUnread(_ ids: Set<Int64>, _ unread: Bool) {
        for id in ids where id > 0 {
            if let index = messages.firstIndex(where: { $0.id == id }) { messages[index].unread = unread }
            Task { try? await Core.run("message.flag", ["id": id, "unread": unread]) }
        }
        Task { await refreshCounts() }
    }

    func setStarred(_ ids: Set<Int64>, _ starred: Bool) {
        for id in ids where id > 0 {
            if let index = messages.firstIndex(where: { $0.id == id }) { messages[index].starred = starred }
            Task { try? await Core.run("message.flag", ["id": id, "starred": starred]) }
        }
    }

    func move(_ ids: Set<Int64>, to target: String) {
        let moving = ids.filter { $0 > 0 }
        // Like the Linux app, keep reading: select the message that takes the
        // removed one's place (or the one before it at the end of the list).
        let firstIndex = messages.firstIndex { moving.contains($0.id) }
        messages.removeAll { moving.contains($0.id) }
        selection.subtract(moving)
        if selection.isEmpty, let firstIndex, !messages.isEmpty {
            selection = [messages[min(firstIndex, messages.count - 1)].id]
        }
        Task {
            for id in moving {
                do { try await Core.run("message.move", ["id": id, "target": target]) }
                catch { status = error.localizedDescription }
            }
            status = moving.count == 1 ? "Moved to \(target)" : "Moved \(moving.count) messages to \(target)"
            await refreshCounts()
        }
    }

    func snooze(_ ids: Set<Int64>, until date: Date) {
        let until = ISO8601DateFormatter().string(from: date)
        let firstIndex = messages.firstIndex { ids.contains($0.id) }
        messages.removeAll { ids.contains($0.id) }
        selection.subtract(ids)
        if selection.isEmpty, let firstIndex, !messages.isEmpty {
            selection = [messages[min(firstIndex, messages.count - 1)].id]
        }
        Task {
            for id in ids { try? await Core.run("snooze", ["id": id, "until": until]) }
            status = "Snoozed until \(Formatting.dayTime(date))"
            await refreshCounts()
        }
    }

    func unsnooze(_ id: Int64) {
        Task {
            try? await Core.run("snooze.cancel", ["id": id])
            await reload()
        }
    }

    func printSelectedMessage() async {
        guard let message = selectedMessage else { return }
        await printMessage(id: message.id)
    }

    func printMessage(id: Int64) async {
        let summary = messages.first { $0.id == id }
        let isOutbox = summary?.folder == "Outbox"
        var senderEmail = summary?.senderEmail ?? ""
        var receivedAt = summary?.receivedAt ?? ""
        if summary == nil,
           let detail = try? await Core.call(MessageDetail.self, "message.get", ["id": id]) {
            senderEmail = detail.senderEmail
            receivedAt = detail.receivedAt
        }
        let allowRemote = isOutbox ? true : await remoteImagesAllowed(for: id, senderEmail: senderEmail)
        let dateText = receivedAt.isEmpty ? "" : Formatting.fullDate(receivedAt)
        status = "Preparing to print…"
        do {
            let doc = try await Core.call(PrintDocument.self, "message.print_html", [
                "id": id,
                "outbox": isOutbox,
                "allow_remote": allowRemote,
                "date_text": dateText,
            ])
            MessagePrinter.print(html: doc.html, jobTitle: doc.jobTitle) { [weak self] success, error in
                guard let self else { return }
                if let error {
                    self.status = "Couldn’t print: \(error)"
                } else if success {
                    self.status = "Print complete"
                } else {
                    self.status = ""
                }
            }
        } catch {
            status = "Couldn’t prepare message for printing: \(error.localizedDescription)"
        }
    }

    private func wakeSnoozed() async {
        guard let woke = try? await Core.call([WokenMessage].self, "snooze.wake"), !woke.isEmpty else { return }
        status = "\(woke.count) snoozed message(s) are back"
        notify(title: woke[0].sender.isEmpty ? "Snoozed message" : woke[0].sender, body: woke[0].subject)
        await reload()
    }

    // MARK: - Folders

    /// Creates, renames or deletes a custom folder on the server, then refreshes.
    func folderOperation(_ command: String, accountId: Int64, remoteName: String? = nil, name: String? = nil) async {
        syncing = true
        status = "Updating folders on the server…"
        var arguments: [String: Any] = ["account_id": accountId]
        if let remoteName { arguments["remote_name"] = remoteName }
        if let name { arguments["name"] = name }
        do {
            try await Core.run(command, arguments)
            status = command == "folders.create" ? "Folder created" : command == "folders.rename" ? "Folder renamed" : "Folder deleted"
            if command == "folders.delete" || command == "folders.rename", scope.accountId == accountId { select(.account(accountId, "Inbox")) }
        } catch {
            status = error.localizedDescription
        }
        syncing = false
        folders = (try? await Core.call([MailFolder].self, "folders.list")) ?? folders
    }

    /// Permanently deletes every message in Spam on the server for all accounts.
    func deleteAllSpam() async {
        syncing = true
        status = "Deleting all Spam…"
        do {
            let result = try await Core.call(TrashResult.self, "spam.delete_all")
            status = result.errors.isEmpty ? "All Spam deleted" : result.errors.joined(separator: " · ")
        } catch {
            status = error.localizedDescription
        }
        syncing = false
        await reload()
    }

    /// Permanently empties Trash on the server for one account or all of them.
    func emptyTrash(accountId: Int64?) async {
        syncing = true
        status = "Emptying Trash…"
        var arguments: [String: Any] = [:]
        if let accountId { arguments["account_id"] = accountId }
        do {
            let result = try await Core.call(TrashResult.self, "trash.empty", arguments)
            status = result.errors.isEmpty ? "Trash emptied" : result.errors.joined(separator: " · ")
        } catch {
            status = error.localizedDescription
        }
        syncing = false
        await reload()
    }

    // MARK: - Sending

    /// Queues a message. With an undo window it waits that long (Undo can pull
    /// it back); `sendAt` schedules it for later instead.
    func send(_ draft: OutgoingMessage, at sendAt: Date? = nil) async throws {
        let undoSeconds = (try? await Core.call(Preferences.self, "preferences.get"))?.undoSendSeconds ?? 0
        let when = sendAt ?? Date().addingTimeInterval(TimeInterval(undoSeconds))
        var arguments = draft.arguments
        arguments["send_at"] = ISO8601DateFormatter().string(from: when)
        let id = try await Core.call(Int64.self, "send.queue", arguments)
        if let sendAt {
            status = "Scheduled for \(Formatting.dayTime(sendAt)) · it waits in Outbox until then"
            await refreshCounts()
            return
        }
        undoGeneration += 1
        let generation = undoGeneration
        undoSend = PendingUndo(sendId: id, accountId: draft.accountId, generation: generation)
        status = undoSeconds > 0 ? "Sending in \(undoSeconds) seconds…" : "Sending…"
        try? await Task.sleep(for: .seconds(undoSeconds))
        if undoSend?.generation == generation { undoSend = nil }
        let report = try? await Core.call(OutboxReport.self, "outbox.send_due", ["account_id": draft.accountId])
        if let error = report?.error {
            status = "Message waiting in Outbox: \(error)"
        } else if (report?.sent ?? 0) > 0 {
            status = "Message sent"
            await reload()
        }
        await refreshCounts()
    }

    /// Pulls back the message in its undo window; returns it for editing.
    func undoLastSend() async -> PendingSend? {
        guard let pending = undoSend else { return nil }
        undoSend = nil
        undoGeneration += 1
        guard let send = try? await Core.call(PendingSend?.self, "outbox.cancel", ["id": pending.sendId]) else {
            status = "Too late to undo · the message was already sent"
            return nil
        }
        status = "Sending undone"
        await refreshCounts()
        return send
    }

    // MARK: - Events

    private func handle(_ event: [String: Any]) {
        switch event["event"] as? String {
        case "sync":
            lastChecked = Date()
            if let error = event["error"] as? String, !error.isEmpty {
                status = "\(event["email"] as? String ?? "Account"): \(error)"
            }
            let initial = event["initial"] as? Bool ?? true
            let new = event["new_messages"] as? Int ?? 0
            if !initial, new > 0, let newest = event["newest"] as? [String: Any] {
                notify(title: newest["sender"] as? String ?? "New mail", body: newest["subject"] as? String ?? "")
            }
            Task {
                folders = (try? await Core.call([MailFolder].self, "folders.list")) ?? folders
                if searchText.isEmpty { await reload() }
            }
        case "outbox":
            if let error = event["error"] as? String, !error.isEmpty { status = error }
            Task { await refreshCounts() }
        default:
            break
        }
    }

    func notify(title: String, body: String) {
        guard Bundle.main.bundleIdentifier != nil else { return }
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        UNUserNotificationCenter.current().add(
            UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil))
    }

    /// Checks one account (its Inbox, or the given folder) now, from the sidebar.
    func check(accountId: Int64, folder: String = "Inbox") async {
        guard !syncing, let account = accounts.first(where: { $0.id == accountId }) else { return }
        syncing = true
        status = "Checking \(account.label)\(folder == "Inbox" ? "" : " · \(folder)")…"
        try? await Core.run("sync.start")
        do {
            let result = try await Core.call(CheckResult.self, "sync.check", ["account_id": accountId, "folder": folder])
            let new = result.results.reduce(0) { $0 + $1.newMessages }
            if let error = result.results.compactMap(\.error).first {
                status = "\(account.label): \(error)"
            } else {
                lastChecked = Date()
                status = "\(account.label) checked · \(new == 0 ? "no new mail" : "\(new) new")"
            }
        } catch {
            status = error.localizedDescription
        }
        syncing = false
        await reload()
    }

    /// Checks the current folder on every account (or the selected one) now.
    func syncNow() async {
        guard !syncing, !accounts.isEmpty else { return }
        syncing = true
        let enabled = accounts.filter(\.enabled).count
        status = scope.accountId == nil ? "Checking \(enabled) account(s)…" : "Checking \(scope.folder)…"
        try? await Core.run("sync.start")
        var arguments: [String: Any] = ["folder": serverFolder]
        if let id = scope.accountId { arguments["account_id"] = id }
        do {
            let result = try await Core.call(CheckResult.self, "sync.check", arguments)
            let new = result.results.reduce(0) { $0 + $1.newMessages }
            let errors = result.results.compactMap { report in report.error.map { "\(report.email): \($0)" } }
            lastChecked = Date()
            status = errors.isEmpty
                ? "Checked \(result.accounts) account(s) · \(new == 0 ? "no new mail" : "\(new) new")"
                : errors.joined(separator: " · ")
        } catch {
            status = error.localizedDescription
        }
        syncing = false
        await reload()
    }
}

struct TrashResult: Decodable, Sendable {
    let emptied: Int
    let errors: [String]
}

struct PrintDocument: Decodable, Sendable {
    let html: String
    let jobTitle: String
}

struct CheckResult: Decodable, Sendable {
    struct Report: Decodable, Sendable {
        let email: String
        let newMessages: Int
        let error: String?
    }
    let accounts: Int
    let results: [Report]
}

struct FetchResult: Decodable, Sendable {
    let fetched: Int
    let errors: [String]
}

struct ServerSearchResult: Decodable, Sendable {
    let found: Int
    let errors: [String]
}

struct FolderSyncResult: Decodable, Sendable {
    let fetched: Int
}

struct WokenMessage: Decodable, Sendable {
    let id: Int64
    let subject: String
    let sender: String
}

struct OutboxReport: Decodable, Sendable {
    let sent: Int
    let remaining: Int
    let error: String?
}

struct OutgoingAttachment: Codable, Sendable, Hashable {
    let filename: String
    let path: String
}

struct PendingSend: Codable, Sendable, Identifiable {
    let id: Int64
    let accountId: Int64
    let to: String
    let cc: [String]
    let bcc: [String]
    let subject: String
    let body: String
    let bodyHtml: String?
    let attachments: [OutgoingAttachment]
    let createdAt: String
    let nextAttemptAt: String?
    let lastError: String?
    let scheduled: Bool?
    let inReplyTo: String?
    let references: String?
    let replyToMessageId: Int64?

    var asSummary: MessageSummary {
        MessageSummary(
            id: -id, accountId: accountId, folder: "Outbox", threadKey: nil,
            senderName: "", senderEmail: "", recipients: to,
            subject: subject.isEmpty ? "(no subject)" : subject,
            preview: (scheduled == true ? "Scheduled · " : lastError.map { "Not sent: \($0) · " } ?? "")
                + body.prefix(160).replacingOccurrences(of: "\n", with: " "),
            receivedAt: nextAttemptAt ?? createdAt, unread: false, starred: false, answered: false,
            hasAttachments: !attachments.isEmpty, attachments: [], listUnsubscribe: nil,
            listUnsubscribeOneClick: nil)
    }
}

/// A message ready to queue.
struct OutgoingMessage: Sendable {
    var accountId: Int64
    var to: String
    var cc: String
    var bcc: String
    var subject: String
    var body: String
    var attachments: [String]
    var bodyHtml: String? = nil
    var replyToMessageId: Int64? = nil
    var inReplyTo: String? = nil
    var references: String? = nil

    var arguments: [String: Any] {
        var arguments: [String: Any] = ["account_id": accountId, "to": to, "cc": cc, "bcc": bcc, "subject": subject,
                                        "body": body, "attachments": attachments]
        if let bodyHtml { arguments["body_html"] = bodyHtml }
        if let replyToMessageId { arguments["reply_to_message_id"] = replyToMessageId }
        if let inReplyTo { arguments["in_reply_to"] = inReplyTo }
        if let references { arguments["references"] = references }
        return arguments
    }
}
