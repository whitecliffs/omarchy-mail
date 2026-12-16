package org.omarchy.mail.core

import kotlinx.serialization.Serializable

// Mirrors of the core's JSON (snake_case keys map to these camelCase names).

@Serializable
data class ServerConfig(
    val hostname: String = "",
    val port: Int = 993,
    val security: String = "Tls",
    val username: String = "",
    val auth: String = "Password",
)

@Serializable
data class Account(
    val id: Long? = null,
    val email: String = "",
    val displayName: String = "",
    val incoming: ServerConfig = ServerConfig(),
    val outgoing: ServerConfig = ServerConfig(port = 465),
    val enabled: Boolean = true,
    val notify: Boolean = true,
) {
    val label: String get() = displayName.ifBlank { email }
}

@Serializable
data class MailFolder(
    val accountId: Long,
    val name: String,
    val remoteName: String,
    val kind: String,
    val unreadCount: Int = 0,
)

@Serializable
data class AttachmentInfo(
    val filename: String,
    val contentType: String = "",
    val size: Long = 0,
    val cachePath: String = "",
    val contentId: String? = null,
)

@Serializable
data class MessageSummary(
    val id: Long,
    val accountId: Long? = null,
    val folder: String = "",
    val senderName: String = "",
    val senderEmail: String = "",
    val recipients: String = "",
    val subject: String = "",
    val preview: String = "",
    val receivedAt: String = "",
    val unread: Boolean = false,
    val starred: Boolean = false,
    val answered: Boolean = false,
    val hasAttachments: Boolean = false,
    val listUnsubscribe: String? = null,
    val listUnsubscribeOneClick: Boolean = false,
) {
    val sender: String get() = senderName.ifBlank { senderEmail }
}

@Serializable
data class MessageDetail(
    val id: Long,
    val accountId: Long? = null,
    val folder: String = "",
    val senderName: String = "",
    val senderEmail: String = "",
    val recipients: String = "",
    val subject: String = "",
    val body: String = "",
    val bodyHtml: String? = null,
    val receivedAt: String = "",
    val attachments: List<AttachmentInfo> = emptyList(),
    val listUnsubscribe: String? = null,
    val listUnsubscribeOneClick: Boolean = false,
)

@Serializable
data class PreparedHtml(val html: String, val hasRemoteImages: Boolean = false)

@Serializable
data class OutgoingFile(val filename: String, val path: String)

@Serializable
data class PendingSend(
    val id: Long,
    val accountId: Long,
    val to: String = "",
    val cc: List<String> = emptyList(),
    val bcc: List<String> = emptyList(),
    val subject: String = "",
    val body: String = "",
    val bodyHtml: String? = null,
    val attachments: List<OutgoingFile> = emptyList(),
    val createdAt: String = "",
    val nextAttemptAt: String? = null,
    val lastError: String? = null,
    val scheduled: Boolean = false,
    val inReplyTo: String? = null,
    val references: String? = null,
    val replyToMessageId: Long? = null,
)

@Serializable
data class CalendarEvent(
    val id: Long = 0,
    val title: String = "",
    val notes: String = "",
    val startsAt: String = "",
    val endsAt: String = "",
    val location: String = "",
    val messageId: Long? = null,
)

@Serializable
data class PlannerEvent(
    val id: Long,
    val title: String,
    val notes: String = "",
    val startsAt: String,
    val endsAt: String,
    val location: String = "",
    val messageId: Long? = null,
    val source: String = "",
    val subscription: Boolean = false,
)

@Serializable
data class TodoItem(
    val id: Long = 0,
    val title: String = "",
    val notes: String = "",
    val dueAt: String? = null,
    val completed: Boolean = false,
    val messageId: Long? = null,
)

@Serializable
data class Contact(val name: String = "", val email: String) {
    val formatted: String get() =
        if (name.isBlank()) email
        else if (name.any { it in ",;\"<>" }) "\"${name.replace("\"", "")}\" <$email>" else "$name <$email>"
}

@Serializable
data class CheckReport(val email: String, val newMessages: Int = 0, val error: String? = null)

@Serializable
data class CheckResult(val accounts: Int = 0, val results: List<CheckReport> = emptyList())

@Serializable
data class FetchResult(val fetched: Int = 0, val errors: List<String> = emptyList())

@Serializable
data class OutboxReport(val sent: Int = 0, val remaining: Int = 0, val error: String? = null)

@Serializable
data class Discovery(
    val imapHost: String,
    val imapPort: Int,
    val smtpHost: String,
    val smtpPort: Int,
    val oauthProvider: String? = null,
)

@Serializable
data class OAuthStart(val url: String, val handle: Long)

@Serializable
data class WokenMessage(val id: Long, val subject: String = "", val sender: String = "")

@Serializable
data class BackupManifest(val createdAt: String = "", val accounts: List<String> = emptyList(), val includesSecrets: Boolean = false)

@Serializable
data class StagedRestore(val manifest: BackupManifest, val secrets: Int = 0, val keyringError: String? = null)

@Serializable
data class Invite(
    val method: String = "",
    val title: String = "",
    val notes: String = "",
    val location: String = "",
    val startsAt: String = "",
    val endsAt: String = "",
    val organizerEmail: String = "",
    val organizerName: String = "",
    val cancelled: Boolean = false,
)
