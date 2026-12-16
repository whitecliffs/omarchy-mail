import SwiftUI

@main
struct OmarchyMailApp: App {
    @State private var model = AppModel()

    init() {
        SelfTest.runIfRequested()
    }

    var body: some Scene {
        WindowGroup("Omarchy Mail", id: "main") {
            MainView()
                .environment(model)
                .frame(minWidth: 960, minHeight: 600)
        }
        .commands {
            MailCommands(model: model)
            TextFormattingCommands()
        }

        WindowGroup("New Message", id: "compose", for: ComposeRequest.self) { $request in
            ComposeView(request: request ?? .new)
                .environment(model)
        }
        .defaultSize(width: 760, height: 620)

        WindowGroup("Planner", id: "planner", for: PlannerTab.self) { $tab in
            PlannerView(tab: tab ?? .calendar)
                .environment(model)
        }
        .defaultSize(width: 980, height: 720)

        WindowGroup("Message", id: "message", for: MessageSummary.self) { $summary in
            if let summary {
                MessageWindowView(summary: summary)
                    .environment(model)
            }
        }
        .defaultSize(width: 760, height: 640)

        Settings {
            SettingsView()
                .environment(model)
        }
    }
}

struct MailCommands: Commands {
    let model: AppModel
    @Environment(\.openWindow) private var openWindow

    var body: some Commands {
        CommandGroup(replacing: .newItem) {
            Button("New Message") { openWindow(id: "compose", value: ComposeRequest.new) }
                .keyboardShortcut("n")
        }
        CommandGroup(replacing: .printItem) {
            Button("Print…") { Task { await model.printSelectedMessage() } }
                .keyboardShortcut("p", modifiers: .command)
                .disabled(model.selectedMessage == nil)
        }
        CommandMenu("Mailbox") {
            Button("Check for New Mail") { Task { await model.syncNow() } }
                .keyboardShortcut("r")
            Divider()
            Button("Calendar") { openWindow(id: "planner", value: PlannerTab.calendar) }
                .keyboardShortcut("1", modifiers: [.command, .option])
            Button("Todo List") { openWindow(id: "planner", value: PlannerTab.todos) }
                .keyboardShortcut("2", modifiers: [.command, .option])
        }
    }
}

struct MessageWindowView: View {
    let summary: MessageSummary

    var body: some View {
        ReaderView(summary: summary, standalone: true)
            .frame(minWidth: 560, minHeight: 480)
    }
}
