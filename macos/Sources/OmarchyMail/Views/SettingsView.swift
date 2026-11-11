import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// Preferences are edited as the raw JSON object so fields the Mac app does
/// not know about (or newer ones) survive a save.
@MainActor
@Observable
final class PreferencesStore {
    var raw: [String: Any] = [:]
    var message = ""

    func load() async {
        let text = Core.request("preferences.get")
        if let data = try? await Task.detached(operation: { try Core.callRaw(text) }).value,
           let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            raw = object
        }
    }

    func save() async {
        do {
            try await Core.run("preferences.set", ["preferences": raw])
            message = "Saved"
        } catch {
            message = error.localizedDescription
        }
    }

    func binding<T>(_ key: String, default value: T) -> Binding<T> {
        Binding(get: { self.raw[key] as? T ?? value }, set: { self.raw[key] = $0; Task { await self.save() } })
    }
}

struct SettingsView: View {
    @State private var store = PreferencesStore()

    var body: some View {
        TabView {
            GeneralSettings().tabItem { Label("General", systemImage: "gearshape") }
            AccountsSettings().tabItem { Label("Accounts", systemImage: "at") }
            CalendarSettings().tabItem { Label("Calendar", systemImage: "calendar") }
            BackupSettings().tabItem { Label("Backup", systemImage: "externaldrive") }
        }
        .environment(store)
        .frame(width: 640, height: 520)
        .task { await store.load() }
    }
}

struct GeneralSettings: View {
    @Environment(PreferencesStore.self) private var store

    var body: some View {
        Form {
            Section("Reading") {
                Toggle("Block remote images by default", isOn: store.binding("block_remote_images", default: true))
                Toggle("Group messages into conversations", isOn: store.binding("conversation_view", default: true))
            }
            Section("Notifications") {
                Toggle("New mail notifications", isOn: store.binding("notifications_enabled", default: true))
                Picker("Event reminders", selection: Binding(
                    get: { store.raw["reminder_minutes"] as? Int ?? -1 },
                    set: { store.raw["reminder_minutes"] = $0 < 0 ? NSNull() : $0; Task { await store.save() } })
                ) {
                    Text("Off").tag(-1)
                    ForEach([0, 5, 10, 15, 30, 60], id: \.self) { Text($0 == 0 ? "At start time" : "\($0) minutes before").tag($0) }
                }
            }
            Section("Sending") {
                Picker("Compose new messages as", selection: store.binding("compose_rich_text", default: false)) {
                    Text("Plain Text").tag(false)
                    Text("Rich Text (HTML)").tag(true)
                }
                Picker("Undo send window", selection: store.binding("undo_send_seconds", default: 10)) {
                    Text("Off").tag(0)
                    ForEach([5, 10, 20, 30], id: \.self) { Text("\($0) seconds").tag($0) }
                }
            }
        }
        .formStyle(.grouped)
    }
}

// MARK: - Accounts

struct AccountsSettings: View {
    @Environment(AppModel.self) private var model
    @State private var editing: AccountDraft?
    @State private var confirmRemove: Account?
    @State private var signatureFor: Account?

    var body: some View {
        VStack(alignment: .leading) {
            List {
                if model.accounts.isEmpty { Text("No accounts yet.").foregroundStyle(.secondary) }
                ForEach(model.accounts) { account in
                    HStack {
                        VStack(alignment: .leading) {
                            Text(account.label)
                            Text("\(account.email) · \(account.incoming.hostname)").font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button("Signature…") { signatureFor = account }
                        Button("Edit") { editing = AccountDraft(account: account) }
                        Button("Remove", role: .destructive) { confirmRemove = account }
                    }
                }
            }
            HStack {
                Spacer()
                Button("Add Account…") { editing = AccountDraft() }.buttonStyle(.borderedProminent)
            }
        }
        .padding()
        .sheet(item: $editing) { draft in AccountEditor(draft: draft) }
        .sheet(item: $signatureFor) { account in SignatureEditor(account: account) }
        .confirmationDialog("Remove \(confirmRemove?.email ?? "")?", isPresented: Binding(
            get: { confirmRemove != nil }, set: { if !$0 { confirmRemove = nil } })) {
            Button("Remove Account", role: .destructive) {
                guard let id = confirmRemove?.id else { return }
                Task {
                    try? await Core.run("accounts.delete", ["id": id])
                    await model.reloadAccounts()
                    await model.reload()
                }
            }
        } message: {
            Text("Cached mail for this account is removed from this Mac. Nothing is deleted on the server.")
        }
    }
}

/// Edits one account's signature. It is formatted text: the HTML version is
/// used when composing rich text, the plain version otherwise (both shared
/// with the Linux app via preferences).
struct SignatureEditor: View {
    @Environment(PreferencesStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let account: Account
    @State private var editor = RichTextController()

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Signature for \(account.email)").font(.headline)
            Text("Inserted with the Signature button. Formatting and links are kept in Rich Text messages; plain-text messages get the text. Leave empty to use “-- \(account.label)”.")
                .font(.callout).foregroundStyle(.secondary)
            HStack(spacing: 10) {
                Button { editor.toggle(.boldFontMask) } label: { Image(systemName: "bold") }.help("Bold")
                Button { editor.toggle(.italicFontMask) } label: { Image(systemName: "italic") }.help("Italic")
                Button { editor.toggleUnderline() } label: { Image(systemName: "underline") }.help("Underline")
                Button { addLink() } label: { Image(systemName: "link") }.help("Link the selected text")
            }
            .buttonStyle(.borderless)
            RichTextEditor(controller: editor) {}
                .frame(minHeight: 150)
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(.quaternary))
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save") { save() }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 500)
        .onAppear {
            if let html = (store.raw["html_signatures"] as? [String: String])?[account.email], !html.isEmpty {
                editor.pending = .html(html)
            } else {
                editor.pending = .plain((store.raw["signatures"] as? [String: String])?[account.email] ?? "")
            }
            editor.applyPending()
        }
    }

    private func addLink() {
        let alert = NSAlert()
        alert.messageText = "Link the selected text"
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 300, height: 24))
        field.stringValue = "https://"
        alert.accessoryView = field
        alert.addButton(withTitle: "Add")
        alert.addButton(withTitle: "Cancel")
        if alert.runModal() == .alertFirstButtonReturn { _ = editor.link(field.stringValue) }
    }

    private func save() {
        var plain = store.raw["signatures"] as? [String: String] ?? [:]
        var html = store.raw["html_signatures"] as? [String: String] ?? [:]
        let text = editor.plainText
        if text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            plain[account.email] = nil
            html[account.email] = nil
        } else {
            plain[account.email] = text
            html[account.email] = editor.html
        }
        store.raw["signatures"] = plain
        store.raw["html_signatures"] = html
        Task { await store.save() }
        dismiss()
    }
}

struct AccountDraft: Identifiable {
    let id = UUID()
    var account: Account
    var isNew: Bool

    init(account: Account? = nil) {
        isNew = account == nil
        self.account = account ?? Account(
            id: nil, email: "", displayName: "",
            incoming: ServerConfig(hostname: "", port: 993, security: "Tls", username: "", auth: "Password"),
            outgoing: ServerConfig(hostname: "", port: 465, security: "Tls", username: "", auth: "Password"),
            enabled: true, notify: true)
    }
}

struct Discovery: Decodable, Sendable {
    let imapHost: String
    let imapPort: Int
    let smtpHost: String
    let smtpPort: Int
    let oauthProvider: String?
}

struct OAuthStart: Decodable, Sendable {
    let url: String
    let handle: Int64
}

struct AccountEditor: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State var draft: AccountDraft
    @State private var imapSecret = ""
    @State private var smtpSecret = ""
    @State private var oauthProvider: String?
    @State private var status = ""
    @State private var working = false

    private var usesOAuth: Bool { draft.account.incoming.auth == "OAuth2" }

    var body: some View {
        Form {
            Section("Identity") {
                TextField("Email address", text: $draft.account.email)
                    .onSubmit { Task { await discover() } }
                    .disabled(!draft.isNew)
                TextField("Name", text: $draft.account.displayName)
            }
            Section("Incoming (IMAP)") { serverFields($draft.account.incoming) }
            Section("Outgoing (SMTP)") { serverFields($draft.account.outgoing) }
            Section("Sign-in") {
                Picker("Method", selection: Binding(
                    get: { draft.account.incoming.auth ?? "Password" },
                    set: { draft.account.incoming.auth = $0; draft.account.outgoing.auth = $0 })) {
                    Text("Password").tag("Password")
                    Text("Browser sign-in (OAuth)").tag("OAuth2")
                }
                if usesOAuth {
                    Button("Sign in with \(oauthProvider ?? "provider") in Browser…") { Task { await signIn() } }
                        .disabled(oauthProvider == nil || working)
                } else {
                    SecureField(draft.isNew ? "Password" : "Password (leave blank to keep)", text: $imapSecret)
                    SecureField("SMTP password (if different)", text: $smtpSecret)
                }
            }
            if !status.isEmpty { Text(status).foregroundStyle(.secondary) }
            HStack {
                Button("Test Connection") { Task { await test() } }.disabled(working)
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save") { Task { await save() } }.keyboardShortcut(.defaultAction).disabled(working)
            }
        }
        .formStyle(.grouped)
        .frame(width: 520, height: 640)
        .task { if !draft.isNew { await discover(fillServers: false) } }
    }

    private func serverFields(_ server: Binding<ServerConfig>) -> some View {
        Group {
            TextField("Server", text: server.hostname)
            TextField("Port", value: server.port, format: .number.grouping(.never))
            Picker("Security", selection: server.security) {
                Text("TLS").tag("Tls"); Text("STARTTLS").tag("StartTls"); Text("None").tag("None")
            }
            TextField("Username", text: server.username)
        }
    }

    private func discover(fillServers: Bool = true) async {
        let email = draft.account.email.trimmingCharacters(in: .whitespaces)
        guard email.contains("@"), let found = try? await Core.call(Discovery.self, "accounts.discover", ["email": email]) else { return }
        oauthProvider = found.oauthProvider
        guard fillServers else { return }
        draft.account.incoming.hostname = found.imapHost
        draft.account.incoming.port = found.imapPort
        draft.account.outgoing.hostname = found.smtpHost
        draft.account.outgoing.port = found.smtpPort
        draft.account.outgoing.security = found.smtpPort == 587 ? "StartTls" : "Tls"
        if draft.account.incoming.username.isEmpty { draft.account.incoming.username = email }
        if draft.account.outgoing.username.isEmpty { draft.account.outgoing.username = email }
    }

    private func signIn() async {
        working = true
        defer { working = false }
        do {
            let start = try await Core.call(OAuthStart.self, "oauth.begin", ["email": draft.account.email])
            if let url = URL(string: start.url) { NSWorkspace.shared.open(url) }
            status = "Waiting for sign-in in your browser…"
            try await Core.run("oauth.complete", ["handle": start.handle, "email": draft.account.email, "protocols": ["imap", "smtp"]])
            status = "Signed in. Save the account to use it."
        } catch {
            status = error.localizedDescription
        }
    }

    private func test() async {
        working = true
        defer { working = false }
        status = "Checking the IMAP connection…"
        do {
            try await Core.run("accounts.test", ["account": Core.object(draft.account), "imap_secret": imapSecret])
            status = "Connected successfully."
        } catch {
            status = error.localizedDescription
        }
    }

    private func save() async {
        working = true
        defer { working = false }
        do {
            _ = try await Core.call(Int64.self, "accounts.save", [
                "account": Core.object(draft.account), "imap_secret": imapSecret,
                "smtp_secret": smtpSecret.isEmpty ? imapSecret : smtpSecret,
            ])
            await model.reloadAccounts()
            try? await Core.run("sync.start")
            await model.reload()
            dismiss()
        } catch {
            status = error.localizedDescription
        }
    }
}

// MARK: - Calendar

struct RemoteCalendarChoice: Decodable, Sendable, Hashable {
    let id: String
    let name: String
}

struct ICloudCalendar: Decodable, Sendable, Hashable {
    let url: String
    let name: String
}

struct ICloudDiscovery: Decodable, Sendable {
    let calendars: [ICloudCalendar]
}

struct CalendarSettings: View {
    @Environment(PreferencesStore.self) private var store
    @State private var appleId = ""
    @State private var applePassword = ""
    @State private var iCloudChoices: [ICloudCalendar] = []
    @State private var googleEmail = ""
    @State private var googleChoices: [RemoteCalendarChoice] = []
    @State private var taskChoices: [RemoteCalendarChoice] = []
    @State private var feedName = ""
    @State private var feedURL = ""
    @State private var status = ""

    var body: some View {
        Form {
            Section("iCloud") {
                if let icloud = store.raw["icloud_calendar"] as? [String: Any] {
                    connected("\(icloud["calendar_name"] as? String ?? "") (\(icloud["username"] as? String ?? ""))") {
                        store.raw["icloud_calendar"] = NSNull()
                    }
                } else {
                    TextField("Apple Account email", text: $appleId)
                    SecureField("App-specific password", text: $applePassword)
                    Link("How to create an app-specific password", destination: URL(string: "https://support.apple.com/en-gb/102654")!)
                    Button("Find iCloud Calendars") { Task { await findICloud() } }
                    ForEach(iCloudChoices, id: \.url) { calendar in
                        Button("Use “\(calendar.name)”") { useICloud(calendar) }
                    }
                }
            }
            Section("Google") {
                if let google = store.raw["google_calendar"] as? [String: Any] {
                    connected("\(google["calendar_name"] as? String ?? "") (\(google["email"] as? String ?? ""))") {
                        store.raw["google_calendar"] = NSNull()
                    }
                    if let tasks = store.raw["google_tasks"] as? [String: Any] {
                        connected("Todos sync with “\(tasks["list_name"] as? String ?? "")”") { store.raw["google_tasks"] = NSNull() }
                    } else {
                        Button("Sync Todos with Google Tasks…") { Task { await findTaskLists(google["email"] as? String ?? "") } }
                        ForEach(taskChoices, id: \.id) { list in
                            Button("Use “\(list.name)”") {
                                store.raw["google_tasks"] = ["email": google["email"] ?? "", "list_id": list.id, "list_name": list.name]
                                Task { await store.save() }
                            }
                        }
                    }
                } else {
                    TextField("Google account email", text: $googleEmail)
                    Button("Sign in with Google…") { Task { await signInGoogle() } }
                    ForEach(googleChoices, id: \.id) { calendar in
                        Button("Use “\(calendar.name)”") { useGoogle(calendar) }
                    }
                }
            }
            Section("Subscriptions") {
                let feeds = store.raw["calendar_subscriptions"] as? [[String: Any]] ?? []
                ForEach(Array(feeds.enumerated()), id: \.offset) { index, feed in
                    HStack {
                        Toggle(feed["name"] as? String ?? "", isOn: Binding(
                            get: { feed["visible"] as? Bool ?? true },
                            set: { value in
                                var all = feeds
                                all[index]["visible"] = value
                                store.raw["calendar_subscriptions"] = all
                                Task { await store.save() }
                            }))
                        Spacer()
                        Button("Remove") {
                            var all = feeds
                            all.remove(at: index)
                            store.raw["calendar_subscriptions"] = all
                            Task { await store.save() }
                        }
                    }
                }
                TextField("Name", text: $feedName)
                TextField("Calendar URL (webcal:// or https://)", text: $feedURL)
                Button("Add Subscription") { addFeed(feeds) }
                    .disabled(feedName.isEmpty || feedURL.isEmpty)
            }
            if !status.isEmpty { Text(status).foregroundStyle(.secondary) }
        }
        .formStyle(.grouped)
    }

    private func connected(_ text: String, disconnect: @escaping () -> Void) -> some View {
        HStack {
            Label(text, systemImage: "checkmark.circle.fill").foregroundStyle(.green)
            Spacer()
            Button("Disconnect") {
                disconnect()
                Task {
                    await store.save()
                    _ = try? await Core.call(String.self, "calendar.sync")
                }
            }
        }
    }

    private func nextUploadCutoff() async -> Int64 {
        ((try? await Core.call([PlannerEvent].self, "calendar.events")) ?? []).map(\.id).max() ?? 0
    }

    private func findICloud() async {
        status = "Finding iCloud calendars…"
        do {
            let found = try await Core.call(ICloudDiscovery.self, "calendar.engine", ["request": [
                "action": "discover", "username": appleId, "password": applePassword]])
            try await Core.run("secrets.store", ["account": appleId, "slot": "icloud-calendar", "value": applePassword])
            iCloudChoices = found.calendars
            status = "Choose a calendar."
        } catch {
            status = error.localizedDescription
        }
    }

    private func useICloud(_ calendar: ICloudCalendar) {
        Task {
            store.raw["icloud_calendar"] = [
                "username": appleId, "calendar_url": calendar.url, "calendar_name": calendar.name,
                "namespace": UUID().uuidString.lowercased(), "upload_after": await nextUploadCutoff(),
            ]
            await store.save()
            status = (try? await Core.call(String.self, "calendar.sync")) ?? ""
        }
    }

    private func signInGoogle() async {
        do {
            let start = try await Core.call(OAuthStart.self, "oauth.begin", ["email": googleEmail, "scope": "google-calendar"])
            if let url = URL(string: start.url) { NSWorkspace.shared.open(url) }
            status = "Waiting for Google sign-in in your browser…"
            try await Core.run("oauth.complete", ["handle": start.handle, "email": googleEmail, "protocols": ["google-calendar"]])
            googleChoices = try await Core.call([RemoteCalendarChoice].self, "google.discover", ["email": googleEmail])
            status = "Choose a calendar."
        } catch {
            status = error.localizedDescription
        }
    }

    private func useGoogle(_ calendar: RemoteCalendarChoice) {
        Task {
            store.raw["google_calendar"] = [
                "email": googleEmail, "calendar_id": calendar.id, "calendar_name": calendar.name,
                "namespace": UUID().uuidString.lowercased(), "upload_after": await nextUploadCutoff(),
            ]
            await store.save()
            status = (try? await Core.call(String.self, "calendar.sync")) ?? ""
        }
    }

    private func findTaskLists(_ email: String) async {
        do {
            taskChoices = try await Core.call([RemoteCalendarChoice].self, "google.discover", ["email": email, "tasks": true])
        } catch {
            status = error.localizedDescription
        }
    }

    private func addFeed(_ feeds: [[String: Any]]) {
        var url = feedURL.trimmingCharacters(in: .whitespaces)
        if url.lowercased().hasPrefix("webcal://") { url = "https://" + url.dropFirst(9) }
        guard url.lowercased().hasPrefix("https://") else { status = "Subscriptions need an https:// or webcal:// link."; return }
        store.raw["calendar_subscriptions"] = feeds + [["name": feedName, "url": url, "visible": true]]
        feedName = ""
        feedURL = ""
        Task {
            await store.save()
            status = (try? await Core.call(String.self, "calendar.sync")) ?? ""
        }
    }
}

// MARK: - Backup

struct BackupManifest: Decodable, Sendable {
    let createdAt: String
    let accounts: [String]
    let includesSecrets: Bool
}

struct StagedRestore: Decodable, Sendable {
    let manifest: BackupManifest
    let secrets: Int
    let keyringError: String?
}

struct BackupSettings: View {
    @State private var passphrase = ""
    @State private var confirm = ""
    @State private var includeSecrets = true
    @State private var restorePassphrase = ""
    @State private var status = ""
    @State private var staged = false
    @State private var working = false

    var body: some View {
        Form {
            Section("Create a backup") {
                Text("One encrypted file with accounts, settings, cached mail, drafts, the Outbox, calendar events and todos. It restores into Omarchy Mail on Mac or Linux. The passphrase cannot be recovered.")
                    .font(.callout).foregroundStyle(.secondary)
                Toggle("Include passwords and sign-in tokens", isOn: $includeSecrets)
                SecureField("Passphrase (at least 8 characters)", text: $passphrase)
                SecureField("Repeat passphrase", text: $confirm)
                Button("Create Backup…") { Task { await create() } }
                    .disabled(passphrase.count < 8 || passphrase != confirm || working)
            }
            Section("Restore") {
                Text("Replaces this Mac’s accounts, settings and cached data with the backup. Your current data is kept in a recovery folder. The restore finishes when Omarchy Mail restarts.")
                    .font(.callout).foregroundStyle(.secondary)
                SecureField("Backup passphrase", text: $restorePassphrase)
                HStack {
                    Button("Choose Backup and Restore…") { Task { await restore() } }
                        .disabled(restorePassphrase.isEmpty || working)
                    if staged {
                        Button("Restart Now") { relaunch() }.buttonStyle(.borderedProminent)
                    }
                }
            }
            if !status.isEmpty { Text(status).foregroundStyle(.secondary) }
        }
        .formStyle(.grouped)
    }

    private func create() async {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = "omarchy-mail-\(Date().formatted(.iso8601.year().month().day())).omailbackup"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        working = true
        defer { working = false }
        status = "Creating encrypted backup…"
        do {
            let manifest = try await Core.call(BackupManifest.self, "backup.create", [
                "path": url.path, "passphrase": passphrase, "include_secrets": includeSecrets])
            passphrase = ""
            confirm = ""
            status = "Backup saved (\(manifest.accounts.count) account(s))."
        } catch {
            status = "Backup failed: \(error.localizedDescription)"
        }
    }

    private func restore() async {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "omailbackup") ?? .data]
        guard panel.runModal() == .OK, let url = panel.url else { return }
        working = true
        defer { working = false }
        status = "Decrypting and checking the backup…"
        do {
            let result = try await Core.call(StagedRestore.self, "backup.stage", ["path": url.path, "passphrase": restorePassphrase])
            restorePassphrase = ""
            staged = true
            status = "Backup from \(result.manifest.createdAt.prefix(10)) verified: \(result.manifest.accounts.count) account(s)"
                + (result.secrets > 0 ? ", \(result.secrets) credential(s) saved to the keychain" : "")
                + ". Restart to finish restoring."
                + (result.keyringError.map { " \($0)" } ?? "")
        } catch {
            status = "Restore failed: \(error.localizedDescription)"
        }
    }

    private func relaunch() {
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.createsNewApplicationInstance = true
        let path = Bundle.main.bundlePath
        // Start the new copy once this one has quit, so the restore is applied cleanly.
        let script = "while kill -0 \(ProcessInfo.processInfo.processIdentifier) 2>/dev/null; do sleep 0.2; done; open \"\(path)\""
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", script]
        try? process.run()
        NSApp.terminate(nil)
    }
}
