import Foundation

/// `OmarchyMail --self-test` exercises the Rust bridge without opening a
/// window (used over SSH, where the app's window cannot be shown). Set
/// OMARCHY_MAIL_HOME to a scratch folder to keep it away from real data.
enum SelfTest {
    static func runIfRequested() {
        guard CommandLine.arguments.contains("--self-test") else { return }
        nonisolated(unsafe) var finished = false
        nonisolated(unsafe) var failures = 0
        Task.detached {
            func check(_ name: String, _ body: () async throws -> String) async {
                do { print("ok   \(name): \(try await body())") }
                catch { failures += 1; print("FAIL \(name): \(error.localizedDescription)") }
            }
            await check("info") {
                let info = try await Core.call(CoreInfo.self, "info")
                return "core \(info.version), \(info.accounts) account(s), data in \(info.dataDir)"
            }
            await check("accounts") { "\(try await Core.call([Account].self, "accounts.list").count) account(s)" }
            await check("folders") { "\(try await Core.call([MailFolder].self, "folders.list").count) folder(s)" }
            await check("inbox page") {
                let page = try await Core.call([MessageSummary].self, "messages.page", ["folder": "Inbox", "limit": 5])
                return "\(page.count) message(s)" + (page.first.map { ", newest “\($0.subject)”" } ?? "")
            }
            await check("planner") { "\(try await Core.call([PlannerEvent].self, "calendar.events").count) event(s)" }
            await check("todos") { "\(try await Core.call([TodoItem].self, "todos.list").count) todo(s)" }
            await check("preferences") {
                let prefs = try await Core.call(Preferences.self, "preferences.get")
                return "undo send \(prefs.undoSendSeconds)s"
            }
            await check("background events") {
                // Rust delivers events on its own threads; this must not crash.
                let received = await withCheckedContinuation { (continuation: CheckedContinuation<Bool, Never>) in
                    Task { @MainActor in
                        nonisolated(unsafe) var resumed = false
                        CoreEvents.shared.listen { event in
                            if event["event"] as? String == "test", !resumed {
                                resumed = true
                                continuation.resume(returning: true)
                            }
                        }
                        try? await Core.run("events.test")
                    }
                }
                return received ? "delivered to the main thread" : "not delivered"
            }
            await check("error path") {
                do { try await Core.run("nope"); return "unexpected success" }
                catch { return "reported “\(error.localizedDescription)”" }
            }
            finished = true
        }
        // Keep the main run loop turning so main-actor work (events) can run.
        let deadline = Date().addingTimeInterval(60)
        while !finished && Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        }
        if !finished { failures += 1; print("FAIL self-test timed out") }
        print(failures == 0 ? "self-test passed" : "self-test failed (\(failures))")
        exit(failures == 0 ? 0 : 1)
    }
}
