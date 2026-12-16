import SwiftUI

/// A queued message in the Outbox: why it hasn't gone, and what to do.
struct OutboxReader: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openWindow) private var openWindow
    let summary: MessageSummary

    @State private var send: PendingSend?
    @State private var confirmDiscard = false
    @State private var working = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if let send {
                    Text(send.subject.isEmpty ? "(no subject)" : send.subject).font(.title2.weight(.semibold))
                    VStack(alignment: .leading, spacing: 4) {
                        Text("To: \(send.to)")
                        if !send.cc.isEmpty { Text("Cc: \(send.cc.joined(separator: ", "))") }
                        if !send.bcc.isEmpty { Text("Bcc: \(send.bcc.joined(separator: ", "))") }
                    }
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                    GroupBox { statusText(send).frame(maxWidth: .infinity, alignment: .leading) }
                    HStack {
                        Button(send.scheduled == true ? "Send Now" : "Retry Now") { Task { await sendNow(send) } }
                            .buttonStyle(.borderedProminent)
                        Button("Edit") { Task { await edit(send) } }
                        Button { Task { await model.printMessage(id: summary.id) } } label: {
                            Label("Print", systemImage: "printer")
                        }
                        .help("Print (⌘P)")
                        Button("Discard…", role: .destructive) { confirmDiscard = true }
                    }
                    .disabled(working)
                    Divider()
                    Text(send.body).textSelection(.enabled)
                    if !send.attachments.isEmpty {
                        Text("Attachments").font(.headline)
                        ForEach(send.attachments, id: \.path) { Label($0.filename, systemImage: "paperclip") }
                    }
                } else {
                    ContentUnavailableView("This message has already been sent", systemImage: "paperplane")
                }
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .task(id: summary.id) { await load() }
        .confirmationDialog("Discard this message?", isPresented: $confirmDiscard) {
            Button("Discard", role: .destructive) { Task { await discard() } }
        } message: {
            Text("It will not be sent, and it can’t be recovered.")
        }
    }

    @ViewBuilder private func statusText(_ send: PendingSend) -> some View {
        if send.scheduled == true, let at = send.nextAttemptAt.flatMap(Formatting.date) {
            Label("Scheduled to send \(Formatting.dayTime(at)).", systemImage: "clock")
        } else if let error = send.lastError {
            VStack(alignment: .leading, spacing: 4) {
                Label("Not sent yet", systemImage: "exclamationmark.triangle").foregroundStyle(.orange)
                Text(error).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
            }
        } else {
            Label("Waiting to send.", systemImage: "hourglass")
        }
    }

    private func load() async {
        let sends = (try? await Core.call([PendingSend].self, "outbox.list")) ?? []
        send = sends.first { $0.id == -summary.id }
    }

    private func sendNow(_ send: PendingSend) async {
        working = true
        defer { working = false }
        model.status = "Sending…"
        try? await Core.run("outbox.retry", ["id": send.id])
        let report = try? await Core.call(OutboxReport.self, "outbox.send_due", ["account_id": send.accountId])
        model.status = report?.error.map { "Still not sent: \($0)" } ?? ((report?.sent ?? 0) > 0 ? "Message sent" : "Message queued")
        await model.reload()
        await load()
    }

    private func edit(_ send: PendingSend) async {
        guard let pulled = try? await Core.call(PendingSend?.self, "outbox.cancel", ["id": send.id]) else {
            model.status = "That message has already been sent"
            return
        }
        openWindow(id: "compose", value: ComposeRequest.restore(pulled))
        await model.reload()
    }

    private func discard() async {
        try? await Core.run("outbox.discard", ["id": summary.id < 0 ? -summary.id : summary.id])
        model.status = "Message discarded"
        await model.reload()
    }
}
