import SwiftUI
import UniformTypeIdentifiers

struct ComposePrefill: Codable, Hashable, Sendable {
    var accountId: Int64?
    var to = ""
    var cc = ""
    var bcc = ""
    var subject = ""
    var body = ""
    var bodyHtml: String?
    var attachments: [String] = []
    var replyToMessageId: Int64? = nil
    var inReplyTo: String? = nil
    var references: String? = nil
}

/// What a composer window opens with.
enum ComposeRequest: Codable, Hashable, Sendable {
    case new
    case reply(Int64, all: Bool)
    case forward(Int64)
    case draft(Int64)
    case prefill(ComposePrefill)

    static func restore(_ send: PendingSend) -> ComposeRequest {
        .prefill(ComposePrefill(accountId: send.accountId, to: send.to, cc: send.cc.joined(separator: ", "),
                                bcc: send.bcc.joined(separator: ", "), subject: send.subject, body: send.body,
                                bodyHtml: send.bodyHtml, attachments: send.attachments.map(\.path),
                                replyToMessageId: send.replyToMessageId, inReplyTo: send.inReplyTo,
                                references: send.references))
    }
}

struct ComposeView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let request: ComposeRequest

    @State private var accountId: Int64?
    @State private var to = ""
    @State private var cc = ""
    @State private var bcc = ""
    @State private var showCc = false
    @State private var subject = ""
    @State private var messageBody = ""
    @State private var attachments: [String] = []
    @State private var draftId: Int64?
    @State private var openedDraft = false
    @State private var replyToMessageId: Int64?
    @State private var inReplyTo: String?
    @State private var references: String?
    @State private var error = ""
    @State private var contacts: [Contact] = []
    @State private var importing = false
    @State private var pickingTime = false
    @State private var customTime = Date().addingTimeInterval(3600)
    @State private var loaded = false
    @State private var autosave: Task<Void, Never>?
    @State private var rich = false
    @State private var editor = RichTextController()
    @State private var linking = false
    @State private var linkAddress = "https://"
    /// Set while the app (not the user) switches formats, so the switch
    /// does not overwrite content that is already being loaded.
    @State private var settingFormat = false
    @FocusState private var focus: Field?

    enum Field: Hashable { case to, cc, bcc, subject, body }
    static let sideMargin: CGFloat = 16
    static let labelWidth: CGFloat = 64

    var body: some View {
        VStack(spacing: 0) {
            // Mail-style header: labels on the left, fields filling the row.
            VStack(spacing: 0) {
                HeaderRow(label: "From") {
                    Picker("From", selection: $accountId) {
                        ForEach(model.accounts) { account in
                            Text("\(account.label) <\(account.email)>").tag(account.id)
                        }
                    }
                    .labelsHidden()
                    .fixedSize()
                    Spacer()
                    Toggle("Cc/Bcc", isOn: $showCc).toggleStyle(.button).controlSize(.small)
                }
                AddressField(label: "To", text: $to, contacts: contacts, focus: $focus, field: .to)
                if showCc {
                    AddressField(label: "Cc", text: $cc, contacts: contacts, focus: $focus, field: .cc)
                    AddressField(label: "Bcc", text: $bcc, contacts: contacts, focus: $focus, field: .bcc)
                }
                HeaderRow(label: "Subject") {
                    TextField("", text: $subject)
                        .textFieldStyle(.plain)
                        .focused($focus, equals: .subject)
                }
            }
            .padding(.top, 8)

            formatBar
            Divider()
            if rich {
                RichTextEditor(controller: editor) { scheduleAutosave() }
                    .padding(.horizontal, ComposeView.sideMargin - 8)
            } else {
                TextEditor(text: $messageBody)
                    .font(.body)
                    .focused($focus, equals: .body)
                    .padding(.horizontal, ComposeView.sideMargin - 5)
                    .padding(.top, 8)
                    .scrollContentBackground(.hidden)
            }

            if !attachments.isEmpty {
                ScrollView(.horizontal) {
                    HStack {
                        ForEach(attachments, id: \.self) { path in
                            HStack(spacing: 4) {
                                Image(systemName: "paperclip")
                                Text(URL(fileURLWithPath: path).lastPathComponent).lineLimit(1)
                                Button { attachments.removeAll { $0 == path } } label: { Image(systemName: "xmark.circle.fill") }
                                    .buttonStyle(.borderless)
                            }
                            .padding(.horizontal, 8).padding(.vertical, 4)
                            .background(.quaternary, in: Capsule())
                        }
                    }
                    .padding(.horizontal, 12)
                }
                .frame(height: 34)
            }

            HStack {
                Button { importing = true } label: { Label("Attach", systemImage: "paperclip") }
                Text(error).foregroundStyle(.red).lineLimit(2)
                Spacer()
                Button("Save Draft") { Task { await saveDraft() } }
                Button("Cancel", role: .cancel) { Task { await cancel() } }
                    .keyboardShortcut(.cancelAction)
                Menu("Send Later") {
                    ForEach(Formatting.laterChoices(includeLaterToday: false), id: \.0) { label, date in
                        Button("\(label) · \(Formatting.dayTime(date))") { Task { await send(at: date) } }
                    }
                    Divider()
                    Button("Pick Date and Time…") { pickingTime = true }
                }
                .fixedSize()
                Button("Send") { Task { await send(at: nil) } }
                    .keyboardShortcut(.return, modifiers: .command)
                    .buttonStyle(.borderedProminent)
            }
            .padding(12)
        }
        .frame(minWidth: 620, minHeight: 480)
        .onChange(of: rich) { _, nowRich in
            if settingFormat {
                settingFormat = false
                return
            }
            if nowRich {
                editor.pending = .plain(messageBody)
            } else {
                messageBody = editor.plainText
            }
            scheduleAutosave()
        }
        .alert("Add Link", isPresented: $linking) {
            TextField("https://", text: $linkAddress)
            Button("Add") { if !editor.link(linkAddress) { error = "Links must start with https://, http:// or mailto:" } }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Links the selected text, or inserts the address if nothing is selected.")
        }
        .navigationTitle(subject.isEmpty ? "New Message" : subject)
        .fileImporter(isPresented: $importing, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            if case .success(let urls) = result { attachments += urls.map(\.path) }
        }
        .sheet(isPresented: $pickingTime) {
            VStack(alignment: .leading, spacing: 12) {
                Text("Send on").font(.headline)
                DatePicker("Send on", selection: $customTime, in: Date()..., displayedComponents: [.date, .hourAndMinute])
                    .datePickerStyle(.graphical)
                    .labelsHidden()
                HStack {
                    Spacer()
                    Button("Cancel") { pickingTime = false }
                    Button("Schedule") {
                        pickingTime = false
                        Task { await send(at: customTime) }
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
            .padding(20)
        }
        .task {
            guard !loaded else { return }
            loaded = true
            await prepare()
        }
        .onChange(of: [to, cc, bcc, subject, messageBody]) { scheduleAutosave() }
    }

    private var formatBar: some View {
        HStack(spacing: 6) {
            Toggle("Rich Text", isOn: $rich)
                .toggleStyle(.switch)
                .controlSize(.small)
                .help("Send with formatting (a plain-text copy is always included)")
            if rich {
                Divider().frame(height: 16)
                Button { editor.toggle(.boldFontMask) } label: { Image(systemName: "bold") }.help("Bold (⌘B)")
                Button { editor.toggle(.italicFontMask) } label: { Image(systemName: "italic") }.help("Italic (⌘I)")
                Button { editor.toggleUnderline() } label: { Image(systemName: "underline") }.help("Underline (⌘U)")
                Button { linking = true } label: { Image(systemName: "link") }.help("Add a link")
                Button { editor.toggleBullets() } label: { Image(systemName: "list.bullet") }.help("Bulleted lines")
            }
            Spacer()
            Button("Signature") { Task { await insertSignature() } }
                .help("Insert this account’s signature")
        }
        .buttonStyle(.borderless)
        .padding(.horizontal, ComposeView.sideMargin)
        .padding(.vertical, 6)
    }

    private func insertSignature() async {
        guard let account = model.accounts.first(where: { $0.id == accountId }) else { return }
        let prefs = await model.preferencesObject()
        let saved = (prefs["signatures"] as? [String: String])?[account.email]?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let html = (prefs["html_signatures"] as? [String: String])?[account.email] ?? ""
        let signature = saved.isEmpty ? "-- \n\(account.label)" : saved
        let current = rich ? editor.plainText : messageBody
        guard !current.contains(signature) else { error = "That signature is already in the message."; return }
        let gap = current.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "" : "\n\n"
        if rich, !html.isEmpty {
            editor.append(gap)
            editor.appendHTML(html)
        } else if rich {
            editor.append(gap + signature)
        } else {
            messageBody += gap + signature
        }
    }

    private var currentBody: String { rich ? editor.plainText : messageBody }

    private var isDraftOrRestore: Bool {
        switch request {
        case .draft, .prefill: true
        default: false
        }
    }
    private var currentHTML: String? { rich ? editor.html : nil }

    // MARK: - Setup

    /// Switches format from code with the given content.
    private func startRich(_ content: RichTextController.Pending) {
        editor.pending = content
        if !rich {
            settingFormat = true
            rich = true
        }
    }

    private func prepare() async {
        accountId = model.accounts.first?.id
        contacts = (try? await Core.call([Contact].self, "contacts.list")) ?? []
        let prefersRich = await model.preferencesObject()["compose_rich_text"] as? Bool ?? false
        defer {
            // New messages, replies and forwards follow the General setting.
            if prefersRich, !rich, !isDraftOrRestore { startRich(.plain(messageBody)) }
        }
        switch request {
        case .new:
            focus = .to
        case .prefill(let prefill):
            accountId = prefill.accountId ?? accountId
            (to, cc, bcc, subject, messageBody, attachments) =
                (prefill.to, prefill.cc, prefill.bcc, prefill.subject, prefill.body, prefill.attachments)
            replyToMessageId = prefill.replyToMessageId
            inReplyTo = prefill.inReplyTo
            references = prefill.references
            if let html = prefill.bodyHtml { startRich(.html(html)) }
            showCc = !cc.isEmpty || !bcc.isEmpty
        case .reply(let id, let all):
            guard let message = try? await Core.call(MessageDetail.self, "message.get", ["id": id]) else { return }
            replyToMessageId = id
            accountId = message.accountId ?? accountId
            to = message.senderEmail
            if all {
                let own = model.accounts.first { $0.id == message.accountId }?.email.lowercased() ?? ""
                cc = message.recipients.split(whereSeparator: { $0 == "," || $0 == ";" })
                    .map { $0.trimmingCharacters(in: .whitespaces) }
                    .filter { !$0.lowercased().contains(own) || own.isEmpty }
                    .joined(separator: ", ")
                showCc = !cc.isEmpty
            }
            subject = message.subject.lowercased().hasPrefix("re:") ? message.subject : "Re: \(message.subject)"
            let quoted = message.body.split(separator: "\n", omittingEmptySubsequences: false).map { "> \($0)" }.joined(separator: "\n")
            messageBody = "\n\nOn \(Formatting.fullDate(message.receivedAt)), \(message.senderName.isEmpty ? message.senderEmail : message.senderName) wrote:\n\(quoted)"
            focus = .body
        case .forward(let id):
            guard let message = try? await Core.call(MessageDetail.self, "message.get", ["id": id]) else { return }
            accountId = message.accountId ?? accountId
            subject = message.subject.lowercased().hasPrefix("fwd:") ? message.subject : "Fwd: \(message.subject)"
            messageBody = "\n\n---------- Forwarded message ----------\nFrom: \(message.senderName) <\(message.senderEmail)>\nDate: \(Formatting.fullDate(message.receivedAt))\nSubject: \(message.subject)\n\n\(message.body)"
            attachments = message.attachments.filter { $0.contentId == nil && FileManager.default.fileExists(atPath: $0.cachePath) }.map(\.cachePath)
            focus = .to
        case .draft(let id):
            guard let message = try? await Core.call(MessageDetail.self, "message.get", ["id": id]) else { return }
            draftId = id
            openedDraft = true
            accountId = message.accountId ?? accountId
            for line in message.recipients.split(separator: "\n") {
                let text = String(line)
                if text.hasPrefix("Cc:") { cc = String(text.dropFirst(3)).trimmingCharacters(in: .whitespaces) }
                else if text.hasPrefix("Bcc:") { bcc = String(text.dropFirst(4)).trimmingCharacters(in: .whitespaces) }
                else { to = text }
            }
            showCc = !cc.isEmpty || !bcc.isEmpty
            subject = message.subject
            messageBody = message.body
            if let html = message.bodyHtml { startRich(.html(html)) }
            attachments = message.attachments.filter { FileManager.default.fileExists(atPath: $0.cachePath) }.map(\.cachePath)
        }
    }

    // MARK: - Actions

    private func scheduleAutosave() {
        guard loaded else { return }
        autosave?.cancel()
        autosave = Task {
            try? await Task.sleep(for: .seconds(3))
            guard !Task.isCancelled else { return }
            await saveDraft(quietly: true)
        }
    }

    private func saveDraft(quietly: Bool = false) async {
        guard !(to + cc + bcc + subject + currentBody).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        var arguments: [String: Any] = ["to": to, "cc": cc, "bcc": bcc, "subject": subject, "body": currentBody]
        if let html = currentHTML { arguments["body_html"] = html }
        if let accountId { arguments["account_id"] = accountId }
        if let draftId { arguments["id"] = draftId }
        do {
            draftId = try await Core.call(Int64.self, "drafts.save", arguments)
            if !quietly { model.status = "Draft saved" }
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func cancel() async {
        autosave?.cancel()
        // A brand-new message's autosaved draft is discarded, as on Linux.
        if let draftId, !openedDraft { try? await Core.run("drafts.delete", ["id": draftId]) }
        dismiss()
    }

    private func send(at date: Date?) async {
        guard let accountId else { error = "Add an account before sending."; return }
        guard !to.trimmingCharacters(in: .whitespaces).isEmpty else { error = "Add at least one recipient."; return }
        autosave?.cancel()
        var message = OutgoingMessage(accountId: accountId, to: to, cc: cc, bcc: bcc, subject: subject,
                                      body: currentBody, attachments: attachments)
        message.bodyHtml = currentHTML
        message.replyToMessageId = replyToMessageId
        message.inReplyTo = inReplyTo
        message.references = references
        let draft = draftId
        dismiss()
        do {
            try await model.send(message, at: date)
            if let draft { try? await Core.run("drafts.delete", ["id": draft]) }
        } catch {
            model.status = "Couldn’t send: \(error.localizedDescription)"
        }
    }
}

struct Contact: Decodable, Sendable, Hashable {
    let name: String
    let email: String

    var formatted: String {
        if name.isEmpty { return email }
        return name.contains(where: { ",;\"<>".contains($0) }) ? "\"\(name)\" <\(email)>" : "\(name) <\(email)>"
    }
}

/// One composer header line: a left-aligned label, the field, a separator.
struct HeaderRow<Content: View>: View {
    let label: String
    @ViewBuilder let content: Content

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Text("\(label):")
                    .foregroundStyle(.secondary)
                    .frame(width: ComposeView.labelWidth, alignment: .leading)
                content
            }
            .padding(.horizontal, ComposeView.sideMargin)
            .padding(.vertical, 7)
            Divider().padding(.leading, ComposeView.sideMargin)
        }
    }
}

/// A recipients field with suggestions from people you have emailed.
struct AddressField: View {
    let label: String
    @Binding var text: String
    let contacts: [Contact]
    var focus: FocusState<ComposeView.Field?>.Binding
    let field: ComposeView.Field

    private var token: (done: String, typed: String) {
        if let index = text.lastIndex(where: { $0 == "," || $0 == ";" }) {
            return (String(text[...index]), String(text[text.index(after: index)...]).trimmingCharacters(in: .whitespaces))
        }
        return ("", text.trimmingCharacters(in: .whitespaces))
    }

    private var suggestions: [Contact] {
        let typed = token.typed.lowercased()
        guard typed.count >= 2, focus.wrappedValue == field else { return [] }
        let prefix = contacts.filter { $0.email.lowercased().hasPrefix(typed) || $0.name.lowercased().split(separator: " ").contains { $0.hasPrefix(typed) } }
        let inner = contacts.filter { ($0.email.lowercased().contains(typed) || $0.name.lowercased().contains(typed)) && !prefix.contains($0) }
        return Array((prefix + inner).prefix(5))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HeaderRow(label: label) {
                TextField("", text: $text)
                    .textFieldStyle(.plain)
                    .focused(focus, equals: field)
                    .onSubmit { if let first = suggestions.first { accept(first) } }
            }
            ForEach(suggestions, id: \.email) { contact in
                Button { accept(contact) } label: {
                    Text(contact.formatted).frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.borderless)
                .padding(.leading, ComposeView.sideMargin + ComposeView.labelWidth + 8)
                .padding(.vertical, 3)
            }
        }
    }

    private func accept(_ contact: Contact) {
        let done = token.done
        text = (done.isEmpty ? "" : done + " ") + contact.formatted + ", "
    }
}
