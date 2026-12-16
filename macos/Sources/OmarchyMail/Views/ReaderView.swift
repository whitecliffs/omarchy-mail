import SwiftUI

struct ReaderView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismiss) private var dismiss
    let summary: MessageSummary
    var standalone = false

    @State private var detail: MessageDetail?
    @State private var html: String?
    @State private var htmlHeight: CGFloat = 200
    @State private var remoteImages = false
    @State private var hasRemoteImages = false
    @Environment(\.colorScheme) private var colorScheme
    @State private var error: String?
    @State private var invite: Invite?
    @State private var inviteFile: String?
    @State private var inviteStatus = ""
    @State private var confirmUnsubscribe = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                header
                actions
                if let invite { invitationBanner(invite) }
                Divider()
                content
                if let detail, !visibleAttachments(detail).isEmpty { attachments(detail) }
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .task(id: summary.id) { await load() }
        .confirmationDialog("Unsubscribe from \(summary.sender)?", isPresented: $confirmUnsubscribe) {
            Button("Unsubscribe", role: .destructive) { Task { await unsubscribe() } }
        } message: {
            Text("Omarchy Mail will ask the sender to stop this mailing list.")
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(summary.subject.isEmpty ? "(no subject)" : summary.subject)
                .font(.title2.weight(.semibold))
                .textSelection(.enabled)
            HStack {
                Text(summary.senderName.isEmpty ? summary.senderEmail : "\(summary.senderName) <\(summary.senderEmail)>")
                    .textSelection(.enabled)
                Spacer()
                Text(Formatting.fullDate(summary.receivedAt)).foregroundStyle(.secondary)
            }
            Text("To: \(summary.recipients)")
                .foregroundStyle(.secondary)
                .lineLimit(2)
                .textSelection(.enabled)
        }
    }

    private var actions: some View {
        ViewThatFits(in: .horizontal) {
            actionButtons.labelStyle(.titleAndIcon)
            actionButtons.labelStyle(.iconOnly)
        }
    }

    private var actionButtons: some View {
        HStack(spacing: 8) {
            if summary.folder == "Drafts" {
                Button("Edit Draft") {
                    if let detail { openWindow(id: "compose", value: ComposeRequest.draft(detail.id)) }
                }
                Button { Task { await model.printMessage(id: summary.id) } } label: {
                    Label("Print", systemImage: "printer")
                }
                .help("Print (⌘P)")
            } else if summary.folder != "Outbox" {
                Button { openWindow(id: "compose", value: ComposeRequest.reply(summary.id, all: false)) } label: {
                    Label("Reply", systemImage: "arrowshape.turn.up.left")
                }
                Button { openWindow(id: "compose", value: ComposeRequest.reply(summary.id, all: true)) } label: {
                    Label("Reply All", systemImage: "arrowshape.turn.up.left.2")
                }
                Button { openWindow(id: "compose", value: ComposeRequest.forward(summary.id)) } label: {
                    Label("Forward", systemImage: "arrowshape.turn.up.right")
                }
                Button {
                    model.move([summary.id], to: "Archive")
                    if standalone { dismiss() }
                } label: { Label("Archive", systemImage: "archivebox") }
                    .help("Archive")
                Button {
                    model.move([summary.id], to: "Trash")
                    if standalone { dismiss() }
                } label: { Label("Delete", systemImage: "trash") }
                    .help("Move to Trash")
                Button { Task { await model.printMessage(id: summary.id) } } label: {
                    Label("Print", systemImage: "printer")
                }
                .help("Print (⌘P)")
                if summary.folder == "Snoozed" {
                    Button("Unsnooze") { model.unsnooze(summary.id) }
                } else {
                    Menu { SnoozeMenu(ids: [summary.id]) } label: { Label("Snooze", systemImage: "clock") }
                        .menuStyle(.button)
                        .fixedSize()
                }
                if summary.listUnsubscribe != nil {
                    Button("Unsubscribe") { confirmUnsubscribe = true }
                }
            }
        }
        .fixedSize()
    }

    @ViewBuilder private var content: some View {
        if let error {
            Text(error).foregroundStyle(.red)
        } else if let html {
            if hasRemoteImages, !remoteImages {
                HStack(spacing: 10) {
                    Image(systemName: "photo.badge.exclamationmark").foregroundStyle(.secondary)
                    Text("Remote images are blocked to protect your privacy.").foregroundStyle(.secondary)
                    Button("Load Images") {
                        remoteImages = true
                        model.allowedRemoteImageIds.insert(summary.id)
                        Task { await loadHTML() }
                    }
                    Button("Always Load from \(summary.senderEmail)") { Task { await trustSender() } }
                }
                .font(.callout)
            }
            HTMLView(html: html, height: $htmlHeight)
                .frame(height: htmlHeight)
        } else if let detail {
            Text(detail.body)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            ProgressView()
        }
    }

    private func visibleAttachments(_ detail: MessageDetail) -> [AttachmentInfo] {
        detail.attachments.filter { $0.contentId == nil }
    }

    private func attachments(_ detail: MessageDetail) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Attachments").font(.headline)
            ForEach(visibleAttachments(detail), id: \.cachePath) { attachment in
                HStack {
                    Image(systemName: "paperclip")
                    Text(attachment.filename)
                    Text(Formatting.size(attachment.size)).foregroundStyle(.secondary)
                    Spacer()
                    Button("Open") { Task { await open(attachment) } }
                    Button("Save…") { Task { await save(attachment) } }
                }
            }
        }
    }

    private func invitationBanner(_ invite: Invite) -> some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 6) {
                Text("\(invite.cancelled ? "Cancelled" : "Invitation"): \(invite.title)").font(.headline)
                Text("\(invite.startsAt) – \(invite.endsAt)")
                if !invite.location.isEmpty { Text(invite.location) }
                if !invite.organizerEmail.isEmpty {
                    Text("Organiser: \(invite.organizerName.isEmpty ? invite.organizerEmail : "\(invite.organizerName) <\(invite.organizerEmail)>")")
                        .foregroundStyle(.secondary)
                }
                HStack {
                    if invite.method == "REQUEST" && !invite.cancelled && !invite.organizerEmail.isEmpty {
                        Button("Accept") { Task { await respond("ACCEPTED", invite) } }.buttonStyle(.borderedProminent)
                        Button("Maybe") { Task { await respond("TENTATIVE", invite) } }
                        Button("Decline") { Task { await respond("DECLINED", invite) } }
                    } else if !invite.cancelled {
                        Button("Add to Calendar") { Task { await addToCalendar(invite) } }
                    }
                    Text(inviteStatus).foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    // MARK: - Loading

    private func load() async {
        do {
            detail = try await Core.call(MessageDetail?.self, "message.get", ["id": summary.id])
        } catch {
            self.error = error.localizedDescription
        }
        if detail?.bodyHtml != nil {
            // Remote images load only if blocking is off, loaded once, or this sender is trusted.
            remoteImages = await model.remoteImagesAllowed(for: summary.id, senderEmail: summary.senderEmail)
            await loadHTML()
        }
        await loadInvitation()
        // Mark read after a short look, like the Linux reader.
        if summary.unread {
            try? await Task.sleep(for: .seconds(1.5))
            if !Task.isCancelled, standalone || model.selectedMessage?.id == summary.id {
                model.setUnread([summary.id], false)
            }
        }
    }

    private func loadHTML() async {
        let foreground = colorScheme == .dark ? "#e8e8ea" : "#1d1d1f"
        let prepared = try? await Core.call(PreparedHTML.self, "message.html",
                                            ["id": summary.id, "allow_remote": remoteImages, "foreground": foreground])
        html = prepared?.html
        hasRemoteImages = prepared?.hasRemoteImages ?? false
    }

    /// Remembers the sender in the shared trusted list (also used on Linux).
    private func trustSender() async {
        let sender = summary.senderEmail.trimmingCharacters(in: .whitespaces).lowercased()
        guard !sender.isEmpty else { return }
        var prefs = await model.preferencesObject()
        var trusted = prefs["allowed_remote_image_senders"] as? [String] ?? []
        if !trusted.map({ $0.lowercased() }).contains(sender) { trusted.append(sender) }
        prefs["allowed_remote_image_senders"] = trusted.sorted()
        try? await Core.run("preferences.set", ["preferences": prefs])
        remoteImages = true
        await loadHTML()
        model.status = "Images from \(sender) will always load"
    }

    private func loadInvitation() async {
        guard let detail,
              let file = detail.attachments.first(where: {
                  $0.contentType.lowercased() == "text/calendar" || $0.filename.lowercased().hasSuffix(".ics")
              }),
              let text = try? String(contentsOfFile: file.cachePath, encoding: .utf8) else { return }
        inviteFile = text
        invite = try? await Core.call(Invite.self, "calendar.engine", ["request": ["action": "invite", "ics": text]])
    }

    // MARK: - Actions

    private func localFile(_ attachment: AttachmentInfo) async -> URL? {
        if FileManager.default.fileExists(atPath: attachment.cachePath) { return URL(fileURLWithPath: attachment.cachePath) }
        model.status = "Downloading \(attachment.filename)…"
        guard let refreshed = try? await Core.call(MessageDetail.self, "message.fetch", ["id": summary.id]) else {
            model.status = "Couldn’t download \(attachment.filename)"
            return nil
        }
        detail = refreshed
        model.status = ""
        return refreshed.attachments.first { $0.filename == attachment.filename }.map { URL(fileURLWithPath: $0.cachePath) }
    }

    private func open(_ attachment: AttachmentInfo) async {
        if let url = await localFile(attachment) { NSWorkspace.shared.open(url) }
    }

    private func save(_ attachment: AttachmentInfo) async {
        guard let source = await localFile(attachment) else { return }
        let panel = NSSavePanel()
        panel.nameFieldStringValue = attachment.filename
        guard panel.runModal() == .OK, let destination = panel.url else { return }
        try? FileManager.default.removeItem(at: destination)
        do { try FileManager.default.copyItem(at: source, to: destination) }
        catch { model.status = error.localizedDescription }
    }

    private func calendarEvent(for invite: Invite) -> CalendarEvent {
        CalendarEvent(id: 0, title: invite.title, notes: invite.notes, startsAt: invite.startsAt,
                      endsAt: invite.endsAt, location: invite.location, messageId: summary.id)
    }

    private func addToCalendar(_ invite: Invite) async {
        let existing = (try? await Core.call([PlannerEvent].self, "calendar.events")) ?? []
        if !existing.contains(where: { $0.title == invite.title && $0.startsAt == invite.startsAt }) {
            _ = try? await Core.call(Int64.self, "calendar.save", ["event": Core.object(calendarEvent(for: invite))])
            _ = try? await Core.call(String.self, "calendar.sync")
        }
        inviteStatus = "In your calendar"
    }

    private func respond(_ partstat: String, _ invite: Invite) async {
        guard let accountId = summary.accountId,
              let account = model.accounts.first(where: { $0.id == accountId }),
              let inviteFile else { return }
        if partstat == "DECLINED" {
            let existing = (try? await Core.call([PlannerEvent].self, "calendar.events")) ?? []
            if let event = existing.first(where: { $0.title == invite.title && $0.startsAt == invite.startsAt && !$0.subscription }) {
                try? await Core.run("calendar.delete", ["id": event.id])
            }
        } else {
            await addToCalendar(invite)
        }
        let verb = ["ACCEPTED": "Accepted", "TENTATIVE": "Tentatively accepted", "DECLINED": "Declined"][partstat] ?? partstat
        inviteStatus = "\(verb) · sending reply…"
        do {
            let reply = try await Core.call(InviteReply.self, "calendar.engine", ["request": [
                "action": "invite_reply", "ics": inviteFile, "email": account.email,
                "name": account.displayName, "partstat": partstat,
            ]])
            let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            let file = folder.appendingPathComponent("invite-reply.ics")
            try reply.ics.write(to: file, atomically: true, encoding: .utf8)
            let message = OutgoingMessage(
                accountId: accountId, to: invite.organizerEmail, cc: "", bcc: "",
                subject: "\(verb): \(invite.title)",
                body: "\(account.label) has \(verb.lowercased()) the invitation: \(invite.title)",
                attachments: [file.path])
            _ = try await Core.call(Int64.self, "send.queue", message.arguments)
            let report = try? await Core.call(OutboxReport.self, "outbox.send_due", ["account_id": accountId])
            try? FileManager.default.removeItem(at: folder)
            inviteStatus = report?.error == nil ? "\(verb) · reply sent" : "\(verb) · reply waiting in Outbox"
        } catch {
            inviteStatus = "\(verb) · couldn’t send the reply: \(error.localizedDescription)"
        }
    }

    private func unsubscribe() async {
        guard let header = summary.listUnsubscribe else { return }
        let targets = header.split(separator: ",").map {
            $0.trimmingCharacters(in: .whitespaces).trimmingCharacters(in: CharacterSet(charactersIn: "<>"))
        }
        let https = targets.first { $0.lowercased().hasPrefix("https://") }.flatMap(URL.init(string:))
        let mailto = targets.first { $0.lowercased().hasPrefix("mailto:") }.flatMap(URLComponents.init(string:))
        if summary.listUnsubscribeOneClick == true, let https {
            var request = URLRequest(url: https)
            request.httpMethod = "POST"
            request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
            request.httpBody = Data("List-Unsubscribe=One-Click".utf8)
            let ok = ((try? await URLSession.shared.data(for: request))?.1 as? HTTPURLResponse)
                .map { (200..<300).contains($0.statusCode) } ?? false
            model.status = ok ? "Unsubscribed" : "Unsubscribe request failed"
        } else if let mailto, let accountId = summary.accountId {
            let items = mailto.queryItems ?? []
            let message = OutgoingMessage(
                accountId: accountId, to: mailto.path, cc: "", bcc: "",
                subject: items.first { $0.name.lowercased() == "subject" }?.value ?? "unsubscribe",
                body: items.first { $0.name.lowercased() == "body" }?.value ?? "unsubscribe", attachments: [])
            _ = try? await Core.call(Int64.self, "send.queue", message.arguments)
            _ = try? await Core.call(OutboxReport.self, "outbox.send_due", ["account_id": accountId])
            model.status = "Unsubscribe email sent"
        } else if let https {
            NSWorkspace.shared.open(https)
        }
    }
}

struct Invite: Decodable, Sendable {
    let method: String
    let title: String
    let notes: String
    let location: String
    let startsAt: String
    let endsAt: String
    let organizerEmail: String
    let organizerName: String
    let cancelled: Bool
}

struct PreparedHTML: Decodable, Sendable {
    let html: String
    let hasRemoteImages: Bool
}

struct InviteReply: Decodable, Sendable {
    let ics: String
}
