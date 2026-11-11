import SwiftUI

struct MainView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openWindow) private var openWindow
    @Environment(\.openSettings) private var openSettings

    var body: some View {
        @Bindable var model = model
        NavigationSplitView {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 200, ideal: 240, max: 320)
        } content: {
            MessageListView()
                .navigationSplitViewColumnWidth(min: 300, ideal: 380, max: 560)
        } detail: {
            if let message = model.selectedMessage, message.folder == "Outbox" {
                OutboxReader(summary: message)
                    .id(message.id)
            } else if let message = model.selectedMessage {
                ReaderView(summary: message)
                    .id(message.id)
            } else if model.accounts.isEmpty {
                WelcomeView()
            } else {
                ContentUnavailableView(
                    model.selection.count > 1 ? "\(model.selection.count) messages selected" : "No message selected",
                    systemImage: "envelope")
            }
        }
        .searchable(text: $model.searchText, placement: .toolbar, prompt: "Search mail")
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                Button { openWindow(id: "compose", value: ComposeRequest.new) } label: {
                    Label("New Message", systemImage: "square.and.pencil")
                }
                .help("New message (⌘N)")
                Button { Task { await model.syncNow() } } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
                .help("Check for new mail (⌘R)")
            }
        }
        .safeAreaInset(edge: .bottom) { StatusBar() }
        .onOpenURL { url in
            // mailto: links (when Omarchy Mail is the default mail app) open a composer.
            guard url.scheme?.lowercased() == "mailto",
                  let parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return }
            let query = { (name: String) in parts.queryItems?.first { $0.name.lowercased() == name }?.value ?? "" }
            openWindow(id: "compose", value: ComposeRequest.prefill(ComposePrefill(
                to: [parts.path, query("to")].filter { !$0.isEmpty }.joined(separator: ", "),
                cc: query("cc"), bcc: query("bcc"), subject: query("subject"), body: query("body"))))
        }
        .task {
            await model.start()
            await Shots.run(model: model, openWindow: openWindow, openSettings: openSettings)
        }
    }
}

/// Always-visible status line: progress, the latest result or when mail was
/// last checked, plus Undo for a message that is about to send.
struct StatusBar: View {
    @Environment(AppModel.self) private var model
    @Environment(\.openWindow) private var openWindow

    private var text: String {
        if !model.status.isEmpty { return model.status }
        if model.accounts.isEmpty { return "No accounts" }
        if let checked = model.lastChecked {
            return "Up to date · checked \(checked.formatted(date: .omitted, time: .shortened))"
        }
        return "\(model.accounts.count) account(s) · waiting for first check"
    }

    var body: some View {
        HStack(spacing: 8) {
            if model.syncing {
                ProgressView().controlSize(.small)
            } else {
                Image(systemName: model.status.lowercased().contains("couldn") || model.status.contains(":") && !model.status.hasPrefix("Checked")
                      ? "exclamationmark.triangle" : "checkmark.circle")
                    .foregroundStyle(.secondary)
            }
            Text(text)
                .lineLimit(1)
                .truncationMode(.middle)
                .foregroundStyle(.secondary)
                .help(text)
            Spacer()
            if model.undoSend != nil {
                Button("Undo Send") {
                    Task {
                        if let send = await model.undoLastSend() {
                            openWindow(id: "compose", value: ComposeRequest.restore(send))
                        }
                    }
                }
                .keyboardShortcut("z", modifiers: .command)
            }
        }
        .font(.callout)
        .padding(.horizontal, 12)
        .padding(.vertical, 5)
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }
}

struct WelcomeView: View {
    @Environment(\.openSettings) private var openSettings

    var body: some View {
        ContentUnavailableView {
            Label("Welcome to Omarchy Mail", systemImage: "envelope.open")
        } description: {
            Text("Add an email account, or restore a backup from another Omarchy Mail installation to bring your accounts, mail and settings across.")
        } actions: {
            Button("Open Settings") { openSettings() }
                .buttonStyle(.borderedProminent)
        }
    }
}
