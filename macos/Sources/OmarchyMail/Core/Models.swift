import Foundation

// Codable mirrors of the Rust core's JSON (snake_case is converted).

struct CoreInfo: Decodable, Sendable {
    let version: String
    let dataDir: String
    let accounts: Int
}

struct ServerConfig: Codable, Sendable, Hashable {
    var hostname: String
    var port: Int
    var security: String
    var username: String
    var auth: String?
}

struct Account: Codable, Sendable, Identifiable, Hashable {
    var id: Int64?
    var email: String
    var displayName: String
    var incoming: ServerConfig
    var outgoing: ServerConfig
    var enabled: Bool
    var notify: Bool

    var label: String { displayName.isEmpty ? email : displayName }
}

struct MailFolder: Codable, Sendable, Hashable {
    let accountId: Int64
    let name: String
    let remoteName: String
    let kind: String
    let unreadCount: Int
}

struct AttachmentInfo: Codable, Sendable, Hashable {
    let filename: String
    let contentType: String
    let size: Int64
    let cachePath: String
    let contentId: String?
}

/// A message as listed (no body).
struct MessageSummary: Codable, Sendable, Identifiable, Hashable {
    let id: Int64
    let accountId: Int64?
    let folder: String
    let threadKey: String?
    let senderName: String
    let senderEmail: String
    let recipients: String
    let subject: String
    let preview: String
    let receivedAt: String
    var unread: Bool
    var starred: Bool
    var answered: Bool = false
    let hasAttachments: Bool
    let attachments: [AttachmentInfo]
    let listUnsubscribe: String?
    let listUnsubscribeOneClick: Bool?

    var sender: String { senderName.isEmpty ? senderEmail : senderName }
}

/// A complete message, including its bodies.
struct MessageDetail: Codable, Sendable, Identifiable {
    let id: Int64
    let accountId: Int64?
    let folder: String
    let senderName: String
    let senderEmail: String
    let recipients: String
    let subject: String
    let body: String
    let bodyHtml: String?
    let receivedAt: String
    let attachments: [AttachmentInfo]
    let listUnsubscribe: String?
    let listUnsubscribeOneClick: Bool?
}

struct CalendarEvent: Codable, Sendable, Hashable {
    var id: Int64
    var title: String
    var notes: String
    var startsAt: String
    var endsAt: String
    var location: String
    var messageId: Int64?
}

struct PlannerEvent: Codable, Sendable, Identifiable, Hashable {
    let id: Int64
    let title: String
    let notes: String
    let startsAt: String
    let endsAt: String
    let location: String
    let messageId: Int64?
    let source: String
    let subscription: Bool
}

struct TodoItem: Codable, Sendable, Identifiable, Hashable {
    var id: Int64
    var title: String
    var notes: String
    var dueAt: String?
    var completed: Bool
    var messageId: Int64?
}

/// Only the fields the Mac app reads; the full object round-trips as JSON.
struct Preferences: Decodable, Sendable {
    let undoSendSeconds: Int
    let notificationsEnabled: Bool
    let blockRemoteImages: Bool
    let dateTimeFormat: String
}
