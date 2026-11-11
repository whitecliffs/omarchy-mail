import AppKit
import SwiftUI

/// `--shots <dir>` loads sample data (OMARCHY_MAIL_HOME must point at a scratch
/// folder), opens each main screen, saves a PNG of every window and quits.
@MainActor
enum Shots {
    static var directory: URL? {
        let arguments = CommandLine.arguments
        guard let index = arguments.firstIndex(of: "--shots"), index + 1 < arguments.count else { return nil }
        return URL(fileURLWithPath: arguments[index + 1])
    }

    static func run(model: AppModel, openWindow: OpenWindowAction, openSettings: OpenSettingsAction) async {
        guard let directory else { return }
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        do {
            _ = try await Core.call(Int.self, "demo.seed")
        } catch {
            try? Data("seed failed: \(error.localizedDescription)".utf8).write(to: directory.appendingPathComponent("error.txt"))
            NSApp.terminate(nil)
            return
        }
        await model.reloadAccounts()
        await model.reload()
        await pause(1.5)
        capture("1-main", titled: "Inbox", into: directory)
        if let first = model.messages.first { model.selection = [first.id] }
        await pause(2)
        capture("2-reader", titled: "Inbox", into: directory)
        openWindow(id: "planner", value: PlannerTab.calendar)
        await pause(2)
        capture("3-planner", titled: "Planner", into: directory)
        openWindow(id: "compose", value: ComposeRequest.prefill(ComposePrefill(
            accountId: model.accounts.first?.id, to: "ann@example.com", subject: "Plans",
            body: "Hello Ann", bodyHtml: "<p><b>Hello</b> Ann, <i>see</i> <u>this</u> <a href=\"https://example.com\">link</a></p>")))
        await pause(1.5)
        capture("4-compose", titled: "Plans", into: directory)
        if let account = model.accounts.first?.id {
            let tomorrow = ISO8601DateFormatter().string(from: Date().addingTimeInterval(86_400))
            _ = try? await Core.call(Int64.self, "send.queue", ["account_id": account, "to": "bob@example.com",
                "subject": "Scheduled note", "body": "See you tomorrow.", "send_at": tomorrow])
            model.select(.unified("Outbox"))
            await pause(1)
            if let first = model.messages.first { model.selection = [first.id] }
            await pause(1.5)
            capture("6-outbox", titled: "Outbox", into: directory)
        }
        openSettings()
        await pause(1.5)
        capture("5-settings", titled: "General", into: directory)
        try? Data("done".utf8).write(to: directory.appendingPathComponent("done.txt"))
        NSApp.terminate(nil)
    }

    private static func pause(_ seconds: Double) async {
        try? await Task.sleep(for: .seconds(seconds))
    }

    private static func capture(_ name: String, titled title: String, into directory: URL) {
        let windows = NSApp.windows.filter { $0.isVisible && $0.contentView != nil }
        let names = windows.map(\.title).joined(separator: " | ")
        guard let window = windows.first(where: { $0.title.contains(title) }) ?? NSApp.keyWindow ?? windows.first,
              let view = window.contentView?.superview ?? window.contentView,
              let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else {
            try? Data("no window for \(name); open: \(names)".utf8).write(to: directory.appendingPathComponent("\(name).txt"))
            return
        }
        view.cacheDisplay(in: view.bounds, to: bitmap)
        try? bitmap.representation(using: .png, properties: [:])?.write(to: directory.appendingPathComponent("\(name).png"))
    }
}
