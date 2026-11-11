import COmarchyMail
import Foundation

/// A failure reported by the Rust core.
struct CoreError: LocalizedError, Sendable {
    let message: String
    var errorDescription: String? { message }
}

/// Thin Swift wrapper over the Rust core's JSON bridge (`omail_call`).
enum Core {
    static let decoder: JSONDecoder = {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }()

    static let encoder: JSONEncoder = {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        return encoder
    }()

    /// Builds the request text for a command and its arguments.
    static func request(_ command: String, _ arguments: [String: Any] = [:]) -> String {
        var body = arguments
        body["command"] = command
        let data = (try? JSONSerialization.data(withJSONObject: body)) ?? Data("{}".utf8)
        return String(decoding: data, as: UTF8.self)
    }

    /// Runs a request synchronously and returns the raw JSON of its result.
    static func callRaw(_ request: String) throws -> Data {
        guard let raw = request.withCString({ omail_call($0) }) else {
            throw CoreError(message: "The mail engine did not respond.")
        }
        defer { omail_free(raw) }
        let data = Data(bytes: raw, count: strlen(raw))
        guard let object = try JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed]) as? [String: Any] else {
            throw CoreError(message: "The mail engine returned an invalid response.")
        }
        if let error = object["error"] as? String {
            throw CoreError(message: error)
        }
        return try JSONSerialization.data(withJSONObject: object["ok"] ?? NSNull(), options: [.fragmentsAllowed])
    }

    /// Runs a command off the main thread and decodes its result.
    static func call<T: Decodable & Sendable>(
        _ type: T.Type, _ command: String, _ arguments: [String: Any] = [:]
    ) async throws -> T {
        let text = request(command, arguments)
        return try await Task.detached(priority: .userInitiated) {
            try decoder.decode(T.self, from: try callRaw(text))
        }.value
    }

    /// Runs a command whose result is not needed.
    static func run(_ command: String, _ arguments: [String: Any] = [:]) async throws {
        let text = request(command, arguments)
        _ = try await Task.detached(priority: .userInitiated) { try callRaw(text) }.value
    }

    /// Encodes a Codable value as a JSON object for use as an argument.
    static func object<T: Encodable>(_ value: T) -> Any {
        guard let data = try? encoder.encode(value),
              let object = try? JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed])
        else { return NSNull() }
        return object
    }
}

/// Receives events from Rust worker threads. A global function is not tied
/// to any actor, so calling it from a background thread is safe; the event is
/// then handed to the main actor.
private func coreEventCallback(_ text: UnsafePointer<CChar>?, _ context: UnsafeMutableRawPointer?) {
    guard let text else { return }
    let data = Data(bytes: text, count: strlen(text))
    guard let event = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return }
    nonisolated(unsafe) let delivered = event
    Task { @MainActor in CoreEvents.shared.deliver(delivered) }
}

/// Background events from the core (sync reports, Outbox results).
@MainActor
final class CoreEvents {
    static let shared = CoreEvents()
    private var handlers: [([String: Any]) -> Void] = []

    func listen(_ handler: @escaping ([String: Any]) -> Void) {
        if handlers.isEmpty {
            omail_set_listener(coreEventCallback, nil)
        }
        handlers.append(handler)
    }

    fileprivate func deliver(_ event: [String: Any]) {
        for handler in handlers { handler(event) }
    }
}
