use crate::mail::credentials::AuthMaterial;
use crate::mail::mime;
use crate::models::{Account, MailFolder, Message, PendingAction, RemoteFlags, SecurityMode};
use chrono::Utc;
use imap::types::{Fetch, Name, NameAttribute};
use native_tls::TlsConnector;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ImapError {
    #[error("could not establish a secure IMAP connection: {0}")]
    Tls(#[from] native_tls::Error),
    #[error("IMAP server error: {0}")]
    Protocol(String),
    #[error("message parsing failed: {0}")]
    Mime(#[from] mime::MimeError),
    #[error("queued mail action is invalid: {0}")]
    InvalidAction(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFolder {
    pub name: String,
    pub remote_name: String,
    pub kind: String,
    pub unread_count: u32,
}

/// (uidvalidity, uid) pairs already stored for a folder.
pub type KnownUids = std::collections::HashSet<(u32, u32)>;

#[derive(Debug, Clone)]
pub struct SyncSnapshot {
    pub messages: Vec<Message>,
    pub folders: Vec<RemoteFolder>,
    pub uidvalidity: Option<u32>,
    pub all_uids: Vec<u32>,
    pub skipped_messages: usize,
    /// Read/starred/answered state of recent messages that are already stored
    /// locally; only new messages are downloaded.
    pub flags: Vec<RemoteFlags>,
}

#[derive(Debug, Clone)]
pub struct ReplyTarget {
    pub remote_folder: String,
    pub remote_uid: u32,
    pub uidvalidity: Option<u32>,
}

/// Providers whose SMTP relay automatically saves a copy of every sent message
/// into the account's Sent mailbox. Appending via IMAP would create duplicates
/// (though `record_sent_message` also checks `Message-ID` before appending).
pub fn smtp_server_auto_saves(hostname: &str) -> bool {
    let host = hostname.trim().to_ascii_lowercase();
    matches!(
        host.as_str(),
        "smtp.gmail.com"
            | "googlemail.com"
            | "smtp.googlemail.com"
            | "smtp.office365.com"
            | "smtp-mail.outlook.com"
            | "smtp.live.com"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleOutcome {
    Changed,
    TimedOut,
    Unsupported,
}

/// How long to wait for a server before giving up. Without this a connection
/// that silently stalls (common on mobile networks) blocks a sync forever.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const IO_TIMEOUT: Duration = Duration::from_secs(90);

fn tcp_stream(account: &Account) -> std::io::Result<TcpStream> {
    use std::net::ToSocketAddrs;
    let mut last = None;
    for address in (account.incoming.hostname.as_str(), account.incoming.port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                stream.set_read_timeout(Some(IO_TIMEOUT))?;
                stream.set_write_timeout(Some(IO_TIMEOUT))?;
                return Ok(stream);
            }
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "server address not found")
    }))
}

fn connect_tls(
    account: &Account,
    tls: &TlsConnector,
) -> imap::error::Result<imap::Client<native_tls::TlsStream<TcpStream>>> {
    let stream = tls
        .connect(&account.incoming.hostname, tcp_stream(account)?)
        .map_err(imap::error::Error::TlsHandshake)?;
    let mut client = imap::Client::new(stream);
    client.read_greeting()?;
    Ok(client)
}

fn connect_starttls(
    account: &Account,
    tls: &TlsConnector,
) -> imap::error::Result<imap::Client<native_tls::TlsStream<TcpStream>>> {
    let mut client = imap::Client::new(tcp_stream(account)?);
    client.read_greeting()?;
    client.secure(&account.incoming.hostname, tls)
}

/// Discovers selectable mailboxes and fetches a bounded window from INBOX.
/// This function is intended to run on a worker thread; it never touches GTK
/// state and can therefore be retried with backoff after suspend or a lost
/// network connection.
pub fn sync_inbox(
    account: &Account,
    auth: &AuthMaterial,
    limit: usize,
    known: &KnownUids,
) -> Result<SyncSnapshot, ImapError> {
    let tls = TlsConnector::builder().build()?;
    match account.incoming.security {
        SecurityMode::Tls => {
            let client = connect_tls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            sync_client(client, account, auth, "INBOX", "Inbox", limit, true, known)
        }
        SecurityMode::StartTls => {
            let client = connect_starttls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            sync_client(client, account, auth, "INBOX", "Inbox", limit, true, known)
        }
        SecurityMode::None => {
            let stream =
                tcp_stream(account).map_err(|error| ImapError::Protocol(error.to_string()))?;
            let mut client = imap::Client::new(stream);
            client
                .read_greeting()
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            sync_client(client, account, auth, "INBOX", "Inbox", limit, true, known)
        }
    }
}

/// Verifies the configured IMAP endpoint and credentials without fetching a
/// mailbox. This is used by account settings so a user can recover from a
/// missing keyring entry or correct server details without waiting for the
/// background monitor to report an error.
pub fn test_connection(account: &Account, auth: &AuthMaterial) -> Result<(), ImapError> {
    let tls = TlsConnector::builder().build()?;
    match account.incoming.security {
        SecurityMode::Tls => {
            let client = connect_tls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            test_authenticated_client(client, account, auth)
        }
        SecurityMode::StartTls => {
            let client = connect_starttls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            test_authenticated_client(client, account, auth)
        }
        SecurityMode::None => {
            let stream =
                tcp_stream(account).map_err(|error| ImapError::Protocol(error.to_string()))?;
            let mut client = imap::Client::new(stream);
            client
                .read_greeting()
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            test_authenticated_client(client, account, auth)
        }
    }
}

/// Creates a mailbox on the configured IMAP server. Folder mutations are
/// intentionally kept separate from sync: the local folder map is updated by
/// the UI only after this operation has been acknowledged by the server.
pub fn create_folder(
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
) -> Result<(), ImapError> {
    mailbox_operation(
        account,
        auth,
        MailboxOperation::Create(remote_name.to_string()),
    )
}

/// Renames a mailbox on the configured IMAP server.
pub fn rename_folder(
    account: &Account,
    auth: &AuthMaterial,
    old_remote_name: &str,
    new_remote_name: &str,
) -> Result<(), ImapError> {
    mailbox_operation(
        account,
        auth,
        MailboxOperation::Rename(old_remote_name.to_string(), new_remote_name.to_string()),
    )
}

/// Deletes a mailbox on the configured IMAP server. The caller must prevent
/// deletion of provider-managed standard folders before reaching this layer.
pub fn delete_folder(
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
) -> Result<(), ImapError> {
    mailbox_operation(
        account,
        auth,
        MailboxOperation::Delete(remote_name.to_string()),
    )
}

/// Permanently removes every message from the selected Trash mailbox. The
/// mailbox is selected explicitly so this can never expunge messages from a
/// different folder, and the operation is intentionally kept online-only by
/// its caller because it cannot be undone.
pub fn empty_trash(
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
) -> Result<(), ImapError> {
    empty_mailbox(account, auth, remote_name)
}

/// Permanently removes every message from a mailbox the caller has resolved
/// from the account's folder map (for example Spam or Trash).
pub fn empty_mailbox(
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
) -> Result<(), ImapError> {
    mailbox_operation(
        account,
        auth,
        MailboxOperation::EmptyMailbox(remote_name.to_string()),
    )
}

#[derive(Clone)]
enum MailboxOperation {
    Create(String),
    Rename(String, String),
    Delete(String),
    EmptyMailbox(String),
}

fn mailbox_operation(
    account: &Account,
    auth: &AuthMaterial,
    operation: MailboxOperation,
) -> Result<(), ImapError> {
    let tls = TlsConnector::builder().build()?;
    match account.incoming.security {
        SecurityMode::Tls => {
            let client = connect_tls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            mailbox_operation_client(client, account, auth, operation)
        }
        SecurityMode::StartTls => {
            let client = connect_starttls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            mailbox_operation_client(client, account, auth, operation)
        }
        SecurityMode::None => {
            let stream =
                tcp_stream(account).map_err(|error| ImapError::Protocol(error.to_string()))?;
            let mut client = imap::Client::new(stream);
            client
                .read_greeting()
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            mailbox_operation_client(client, account, auth, operation)
        }
    }
}

fn mailbox_operation_client<T: Read + Write>(
    client: imap::Client<T>,
    account: &Account,
    auth: &AuthMaterial,
    operation: MailboxOperation,
) -> Result<(), ImapError> {
    let mut session = authenticate(client, account, auth)?;
    let result = match operation {
        MailboxOperation::Create(remote_name) => session
            .create(remote_name)
            .map_err(|error| ImapError::Protocol(error.to_string())),
        MailboxOperation::Rename(old_remote_name, new_remote_name) => session
            .rename(old_remote_name, new_remote_name)
            .map_err(|error| ImapError::Protocol(error.to_string())),
        MailboxOperation::Delete(remote_name) => session
            .delete(remote_name)
            .map_err(|error| ImapError::Protocol(error.to_string())),
        MailboxOperation::EmptyMailbox(remote_name) => {
            session
                .select(remote_name)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            session
                .uid_store("1:*", "+FLAGS (\\Deleted)")
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            session
                .expunge()
                .map(|_| ())
                .map_err(|error| ImapError::Protocol(error.to_string()))
        }
    };
    let _ = session.logout();
    result
}

fn test_authenticated_client<T: Read + Write>(
    client: imap::Client<T>,
    account: &Account,
    auth: &AuthMaterial,
) -> Result<(), ImapError> {
    let mut session = authenticate(client, account, auth)?;
    session
        .capabilities()
        .map_err(|error| ImapError::Protocol(error.to_string()))?;
    let _ = session.logout();
    Ok(())
}

/// Records a sent message in IMAP after SMTP delivery:
/// 1. If `append_sent` is `Some((sent_remote, raw_bytes, message_id))`, appends
///    the message to the Sent mailbox with `\Seen` unless a message with that
///    `Message-ID` is already present.
/// 2. If `reply_target` is `Some(target)`, marks the original message with
///    `\Answered` when its UIDVALIDITY still matches.
/// Returns `true` if `reply_target` was `None` or was marked `\Answered` on the
/// server, and `false` if appending succeeded (or wasn't needed) while marking
/// `\Answered` failed so the caller can queue a retry.
pub fn record_sent_message(
    account: &Account,
    auth: &AuthMaterial,
    append_sent: Option<(&str, &[u8], &str)>,
    reply_target: Option<&ReplyTarget>,
) -> Result<bool, ImapError> {
    if append_sent.is_none() && reply_target.is_none() {
        return Ok(true);
    }
    let tls = TlsConnector::builder().build()?;
    match account.incoming.security {
        SecurityMode::Tls => {
            let client = connect_tls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            record_sent_client(client, account, auth, append_sent, reply_target)
        }
        SecurityMode::StartTls => {
            let client = connect_starttls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            record_sent_client(client, account, auth, append_sent, reply_target)
        }
        SecurityMode::None => {
            let stream =
                tcp_stream(account).map_err(|error| ImapError::Protocol(error.to_string()))?;
            let mut client = imap::Client::new(stream);
            client
                .read_greeting()
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            record_sent_client(client, account, auth, append_sent, reply_target)
        }
    }
}

fn record_sent_client<T: Read + Write>(
    client: imap::Client<T>,
    account: &Account,
    auth: &AuthMaterial,
    append_sent: Option<(&str, &[u8], &str)>,
    reply_target: Option<&ReplyTarget>,
) -> Result<bool, ImapError> {
    let mut session = authenticate(client, account, auth)?;
    if let Some((sent_remote, raw_bytes, message_id)) = append_sent {
        if sent_remote.chars().any(char::is_control) {
            let _ = session.logout();
            return Err(ImapError::InvalidAction(
                "Sent mailbox name contains control characters".into(),
            ));
        }
        let already_present = !message_id.chars().any(char::is_control)
            && !message_id.trim().is_empty()
            && session.select(sent_remote).is_ok()
            && session
                .uid_search(format!(
                    "HEADER Message-ID \"{}\"",
                    message_id.replace('\\', "\\\\").replace('"', "\\\"")
                ))
                .is_ok_and(|uids| !uids.is_empty());
        if !already_present {
            let escaped_mailbox = sent_remote.replace('\\', "\\\\").replace('"', "\\\"");
            session
                .append_with_flags(&escaped_mailbox, raw_bytes, &[imap::types::Flag::Seen])
                .map_err(|error| ImapError::Protocol(format!("append to Sent: {error}")))?;
        }
    }

    let mut marked_answered = true;
    if let Some(target) = reply_target {
        marked_answered = false;
        if let Ok(mailbox) = session.select(&target.remote_folder) {
            let uidvalidity_ok =
                target.uidvalidity.is_none() || mailbox.uid_validity == target.uidvalidity;
            if uidvalidity_ok
                && session
                    .uid_store(target.remote_uid.to_string(), "+FLAGS (\\Answered)")
                    .is_ok()
            {
                marked_answered = true;
            }
        }
    }

    let _ = session.logout();
    Ok(marked_answered)
}

pub fn sync_folder(
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
    local_name: &str,
    limit: usize,
    known: &KnownUids,
) -> Result<SyncSnapshot, ImapError> {
    let tls = TlsConnector::builder().build()?;
    let snapshot = match account.incoming.security {
        SecurityMode::Tls => {
            let client = connect_tls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            sync_client(
                client,
                account,
                auth,
                remote_name,
                local_name,
                limit,
                false,
                known,
            )?
        }
        SecurityMode::StartTls => {
            let client = connect_starttls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            sync_client(
                client,
                account,
                auth,
                remote_name,
                local_name,
                limit,
                false,
                known,
            )?
        }
        SecurityMode::None => {
            let stream =
                tcp_stream(account).map_err(|error| ImapError::Protocol(error.to_string()))?;
            let mut client = imap::Client::new(stream);
            client
                .read_greeting()
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            sync_client(
                client,
                account,
                auth,
                remote_name,
                local_name,
                limit,
                false,
                known,
            )?
        }
    };
    Ok(snapshot)
}

/// Builds an IMAP SEARCH criterion for free text. Quoted strings cannot carry
/// CR/LF, and quotes/backslashes are escaped so the text stays one argument.
pub fn text_search_criteria(query: &str) -> Result<String, ImapError> {
    let query = query.trim();
    if query.is_empty() || query.len() > 200 || query.contains(['\r', '\n', '\0']) {
        return Err(ImapError::InvalidAction("unsupported search text".into()));
    }
    let quoted = format!("\"{}\"", query.replace('\\', "\\\\").replace('"', "\\\""));
    Ok(if query.is_ascii() {
        format!("TEXT {quoted}")
    } else {
        format!("CHARSET UTF-8 TEXT {quoted}")
    })
}

/// Public mapping from a cached folder name to its server mailbox.
pub fn remote_name_for(
    folders: &[MailFolder],
    account_id: Option<i64>,
    local_name: &str,
) -> Option<String> {
    remote_name_for_local(folders, account_id, local_name)
}

/// Searches one mailbox on the server and fetches the newest `limit` matches,
/// so messages outside the cached window can be found.
pub fn search_folder(
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
    local_name: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<Message>, ImapError> {
    let criteria = text_search_criteria(query)?;
    fetch_matching(account, auth, remote_name, local_name, &criteria, limit)
}

/// Fetches the newest `limit` unread messages in a mailbox, including ones
/// older than the cached window.
pub fn fetch_unread(
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
    local_name: &str,
    limit: usize,
) -> Result<Vec<Message>, ImapError> {
    fetch_matching(account, auth, remote_name, local_name, "UNSEEN", limit)
}

fn fetch_matching(
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
    local_name: &str,
    criteria: &str,
    limit: usize,
) -> Result<Vec<Message>, ImapError> {
    let criteria = criteria.to_string();
    let tls = TlsConnector::builder().build()?;
    match account.incoming.security {
        SecurityMode::Tls => {
            let client = connect_tls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            search_client(
                client,
                account,
                auth,
                remote_name,
                local_name,
                &criteria,
                limit,
            )
        }
        SecurityMode::StartTls => {
            let client = connect_starttls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            search_client(
                client,
                account,
                auth,
                remote_name,
                local_name,
                &criteria,
                limit,
            )
        }
        SecurityMode::None => {
            let stream =
                tcp_stream(account).map_err(|error| ImapError::Protocol(error.to_string()))?;
            let mut client = imap::Client::new(stream);
            client
                .read_greeting()
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            search_client(
                client,
                account,
                auth,
                remote_name,
                local_name,
                &criteria,
                limit,
            )
        }
    }
}

fn search_client<T: Read + Write>(
    client: imap::Client<T>,
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
    local_name: &str,
    criteria: &str,
    limit: usize,
) -> Result<Vec<Message>, ImapError> {
    let mut session = authenticate(client, account, auth)?;
    let mailbox = session
        .select(remote_name)
        .map_err(|error| ImapError::Protocol(error.to_string()))?;
    let mut uids = session
        .uid_search(criteria)
        .map_err(|error| ImapError::Protocol(error.to_string()))?
        .into_iter()
        .collect::<Vec<_>>();
    uids.sort_unstable_by(|a, b| b.cmp(a));
    uids.truncate(limit);
    let mut messages = Vec::new();
    if !uids.is_empty() {
        let sequence = uids
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let fetches = session
            .uid_fetch(sequence, "(BODY.PEEK[] FLAGS INTERNALDATE)")
            .map_err(|error| ImapError::Protocol(error.to_string()))?;
        for fetch in fetches.iter() {
            if let Ok(Some(message)) =
                message_from_fetch(fetch, account.id, mailbox.uid_validity, local_name)
            {
                messages.push(message);
            }
        }
    }
    let _ = session.logout();
    Ok(messages)
}

/// Re-fetches one complete RFC822 message when its disposable attachment
/// cache has been evicted. The selected mailbox UIDVALIDITY is checked before
/// parsing so a recycled UID can never populate the wrong local message.
pub fn fetch_message(
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
    local_name: &str,
    remote_uid: u32,
    expected_uidvalidity: Option<u32>,
) -> Result<Option<Message>, ImapError> {
    let tls = TlsConnector::builder().build()?;
    match account.incoming.security {
        SecurityMode::Tls => {
            let client = connect_tls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            fetch_message_client(
                client,
                account,
                auth,
                remote_name,
                local_name,
                remote_uid,
                expected_uidvalidity,
            )
        }
        SecurityMode::StartTls => {
            let client = connect_starttls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            fetch_message_client(
                client,
                account,
                auth,
                remote_name,
                local_name,
                remote_uid,
                expected_uidvalidity,
            )
        }
        SecurityMode::None => {
            let stream =
                tcp_stream(account).map_err(|error| ImapError::Protocol(error.to_string()))?;
            let mut client = imap::Client::new(stream);
            client
                .read_greeting()
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            fetch_message_client(
                client,
                account,
                auth,
                remote_name,
                local_name,
                remote_uid,
                expected_uidvalidity,
            )
        }
    }
}

/// Waits for the selected inbox to change using IMAP IDLE. The timeout is
/// intentionally bounded so the caller can periodically refresh the IDLE
/// connection and recover cleanly from laptop suspend or server idle limits.
pub fn wait_for_inbox_change(
    account: &Account,
    auth: &AuthMaterial,
    timeout: Duration,
) -> Result<IdleOutcome, ImapError> {
    let tls = TlsConnector::builder().build()?;
    match account.incoming.security {
        SecurityMode::Tls => {
            let client = connect_tls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            idle_client(client, account, auth, timeout)
        }
        SecurityMode::StartTls => {
            let client = connect_starttls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            idle_client(client, account, auth, timeout)
        }
        SecurityMode::None => {
            let stream =
                tcp_stream(account).map_err(|error| ImapError::Protocol(error.to_string()))?;
            let mut client = imap::Client::new(stream);
            client
                .read_greeting()
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            idle_client(client, account, auth, timeout)
        }
    }
}

struct XOAuth2Authenticator {
    username: String,
    access_token: String,
}

impl imap::Authenticator for XOAuth2Authenticator {
    type Response = String;

    fn process(&self, _challenge: &[u8]) -> Self::Response {
        format!(
            "user={}\x01auth=Bearer {}\x01\x01",
            self.username, self.access_token
        )
    }
}

fn authenticate<T: Read + Write>(
    client: imap::Client<T>,
    account: &Account,
    auth: &AuthMaterial,
) -> Result<imap::Session<T>, ImapError> {
    match auth {
        AuthMaterial::Password(password) => client
            .login(&account.incoming.username, password)
            .map_err(|error| ImapError::Protocol(error.0.to_string())),
        AuthMaterial::OAuth2AccessToken(access_token) => {
            let authenticator = XOAuth2Authenticator {
                username: account.incoming.username.clone(),
                access_token: access_token.clone(),
            };
            client
                .authenticate("XOAUTH2", &authenticator)
                .map_err(|error| ImapError::Protocol(error.0.to_string()))
        }
    }
}

fn idle_client<T: Read + Write + imap::extensions::idle::SetReadTimeout>(
    client: imap::Client<T>,
    account: &Account,
    auth: &AuthMaterial,
    timeout: Duration,
) -> Result<IdleOutcome, ImapError> {
    let mut session = authenticate(client, account, auth)?;
    let supports_idle = session
        .capabilities()
        .map_err(|error| ImapError::Protocol(error.to_string()))?
        .has_str("IDLE");
    if !supports_idle {
        let _ = session.logout();
        return Ok(IdleOutcome::Unsupported);
    }

    session
        .select("INBOX")
        .map_err(|error| ImapError::Protocol(error.to_string()))?;
    let outcome = {
        let handle = session
            .idle()
            .map_err(|error| ImapError::Protocol(error.to_string()))?;
        handle
            .wait_with_timeout(timeout)
            .map_err(|error| ImapError::Protocol(error.to_string()))?
    };
    let _ = session.logout();
    Ok(match outcome {
        imap::extensions::idle::WaitOutcome::MailboxChanged => IdleOutcome::Changed,
        imap::extensions::idle::WaitOutcome::TimedOut => IdleOutcome::TimedOut,
    })
}

/// Applies local actions that were recorded while the account was offline.
/// Actions are deliberately removed from the queue only after the server has
/// acknowledged them. A UIDVALIDITY change therefore leaves the action queued
/// instead of risking a change to an unrelated, recycled UID.
pub fn reconcile_actions(
    account: &Account,
    auth: &AuthMaterial,
    actions: &[PendingAction],
    folders: &[MailFolder],
) -> Result<Vec<i64>, ImapError> {
    if actions.is_empty() {
        return Ok(Vec::new());
    }
    let tls = TlsConnector::builder().build()?;
    match account.incoming.security {
        SecurityMode::Tls => {
            let client = connect_tls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            reconcile_client(client, account, auth, actions, folders)
        }
        SecurityMode::StartTls => {
            let client = connect_starttls(account, &tls)
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            reconcile_client(client, account, auth, actions, folders)
        }
        SecurityMode::None => {
            let stream =
                tcp_stream(account).map_err(|error| ImapError::Protocol(error.to_string()))?;
            let mut client = imap::Client::new(stream);
            client
                .read_greeting()
                .map_err(|error| ImapError::Protocol(error.to_string()))?;
            reconcile_client(client, account, auth, actions, folders)
        }
    }
}

fn reconcile_client<T: Read + Write>(
    client: imap::Client<T>,
    account: &Account,
    auth: &AuthMaterial,
    actions: &[PendingAction],
    folders: &[MailFolder],
) -> Result<Vec<i64>, ImapError> {
    let mut session = authenticate(client, account, auth)?;
    // Only ask for capabilities when there is something to move.
    let supports_move = actions.iter().any(|action| action.action == "move")
        && session
            .capabilities()
            .map(|capabilities| capabilities.has_str("MOVE"))
            .unwrap_or(false);
    let mut applied = Vec::new();
    let mut ordered_actions = actions.to_vec();
    // Flags are applied before moves. This preserves the user's intent even
    // when several actions were recorded for the same message offline and a
    // copy operation would otherwise assign it a new UID in the destination.
    ordered_actions.sort_by_key(|action| {
        (
            action.action == "move" || action.action == "copy",
            action.id,
        )
    });
    let mut move_sources = HashMap::new();
    for action in actions.iter().filter(|action| action.action == "move") {
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&action.payload_json) else {
            continue;
        };
        if let (Some(message_id), Some(source_folder)) = (
            action.message_id,
            payload
                .get("source_folder")
                .and_then(serde_json::Value::as_str),
        ) {
            move_sources
                .entry(message_id)
                .or_insert_with(|| source_folder.to_string());
        }
    }

    for action in &ordered_actions {
        let Some(remote_uid) = action.remote_uid else {
            continue;
        };
        match apply_queued_action(
            &mut session,
            account,
            action,
            remote_uid,
            folders,
            &move_sources,
            supports_move,
        ) {
            Ok(QueuedOutcome::Applied) => applied.push(action.id),
            Ok(QueuedOutcome::Keep) => {}
            // The server (or the queue entry itself) rules this change out:
            // retrying can never succeed, and keeping it would block every
            // later change, so it is dropped and the rest carry on.
            Err(QueuedFailure::Rejected(reason)) => {
                eprintln!(
                    "omarchy-mail: dropping queued {} for message {:?}: {reason}",
                    action.action, action.message_id
                );
                applied.push(action.id);
            }
            // Connection trouble: stop; everything not yet applied retries.
            Err(QueuedFailure::Failed(error)) => return Err(error),
        }
    }
    let _ = session.logout();
    Ok(applied)
}

enum QueuedOutcome {
    /// Done on the server; the queue entry can be removed.
    Applied,
    /// Not attempted (an old entry without enough detail); stays queued.
    Keep,
}

enum QueuedFailure {
    /// Can never succeed: the server refused it or the entry is invalid.
    Rejected(String),
    /// Transient (connection) failure; worth retrying later.
    Failed(ImapError),
}

fn server_failure(context: &str) -> impl Fn(imap::error::Error) -> QueuedFailure + '_ {
    move |error| match error {
        imap::error::Error::No(_) | imap::error::Error::Bad(_) => {
            QueuedFailure::Rejected(format!("{context}{error}"))
        }
        other => QueuedFailure::Failed(ImapError::Protocol(format!("{context}{other}"))),
    }
}

fn apply_queued_action<T: Read + Write>(
    session: &mut imap::Session<T>,
    account: &Account,
    action: &PendingAction,
    remote_uid: u32,
    folders: &[MailFolder],
    move_sources: &HashMap<i64, String>,
    supports_move: bool,
) -> Result<QueuedOutcome, QueuedFailure> {
    let payload = serde_json::from_str::<serde_json::Value>(&action.payload_json)
        .map_err(|error| QueuedFailure::Rejected(format!("invalid payload: {error}")))?;
    let uid_set = remote_uid.to_string();
    let remote_for = |local: &str| {
        remote_name_for_local(folders, account.id, local)
            .ok_or_else(|| QueuedFailure::Rejected(format!("unknown mailbox: {local}")))
    };

    match action.action.as_str() {
        "read" | "star" | "answered" => {
            let local_folder = payload
                .get("folder")
                .and_then(serde_json::Value::as_str)
                .and_then(|folder| {
                    let moved = action
                        .message_id
                        .map(|message_id| move_sources.contains_key(&message_id))
                        .unwrap_or(false);
                    if moved { None } else { Some(folder) }
                })
                .or_else(|| {
                    action
                        .message_id
                        .and_then(|message_id| move_sources.get(&message_id))
                        .map(String::as_str)
                })
                .or(action.folder.as_deref())
                .unwrap_or("Inbox");
            let remote_folder = remote_for(local_folder)?;
            let mailbox = session
                .select(&remote_folder)
                .map_err(server_failure("select mailbox: "))?;
            if mailbox.uid_validity != action.uidvalidity {
                // The mailbox was rebuilt; this UID no longer names the message.
                return Err(QueuedFailure::Rejected(
                    "mailbox UIDVALIDITY changed".into(),
                ));
            }
            let value = payload
                .get("value")
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(|| {
                    QueuedFailure::Rejected(format!("missing value for {}", action.action))
                })?;
            let flag = match (action.action.as_str(), value) {
                // The queue stores the local `unread` value (including
                // auto-read, bulk actions and notification actions), not
                // the inverse IMAP Seen flag. Preserve that queue format
                // so previously queued actions are also sent correctly.
                ("read", false) => "+FLAGS (\\Seen)",
                ("read", true) => "-FLAGS (\\Seen)",
                ("star", true) => "+FLAGS (\\Flagged)",
                ("star", false) => "-FLAGS (\\Flagged)",
                ("answered", true) => "+FLAGS (\\Answered)",
                ("answered", false) => "-FLAGS (\\Answered)",
                _ => unreachable!(),
            };
            session
                .uid_store(&uid_set, flag)
                .map_err(server_failure(""))?;
            Ok(QueuedOutcome::Applied)
        }
        "move" | "copy" => {
            let Some(source_folder) = payload
                .get("source_folder")
                .and_then(serde_json::Value::as_str)
            else {
                // Older queue entries did not record the source mailbox;
                // keep them queued rather than guessing dangerously.
                return Ok(QueuedOutcome::Keep);
            };
            let target_folder = payload
                .get("folder")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| QueuedFailure::Rejected("move has no target".into()))?;
            let source_remote = remote_for(source_folder)?;
            let target_remote = remote_for(target_folder)?;
            if action.action == "move" && source_remote == target_remote {
                // Moving a message to the mailbox it is already in does nothing.
                return Ok(QueuedOutcome::Applied);
            }
            // imap 2.4's uid_copy interpolates this argument verbatim, unlike
            // select/create. Quote it ourselves so spaces remain in one
            // mailbox argument and quotes/backslashes cannot alter syntax.
            let target_argument = quote_mailbox_argument(&target_remote)
                .map_err(|error| QueuedFailure::Rejected(error.to_string()))?;
            let mailbox = session
                .select(&source_remote)
                .map_err(server_failure("select mailbox: "))?;
            if mailbox.uid_validity != action.uidvalidity {
                return Err(QueuedFailure::Rejected(
                    "mailbox UIDVALIDITY changed".into(),
                ));
            }
            // Prefer a real MOVE (RFC 6851). COPY + delete + expunge makes
            // Gmail apply its "expunged from the last visible folder"
            // setting (archive by default), which pulls a deleted message
            // straight back out of Bin into All Mail.
            if action.action == "move" && supports_move {
                session
                    .uid_mv(&uid_set, &target_remote)
                    .map_err(server_failure("move to destination mailbox: "))?;
                return Ok(QueuedOutcome::Applied);
            }
            session
                .uid_copy(&uid_set, &target_argument)
                .map_err(server_failure("copy to destination mailbox: "))?;
            if action.action == "move" {
                session
                    .uid_store(&uid_set, "+FLAGS (\\Deleted)")
                    .map_err(server_failure(""))?;
                session.uid_expunge(&uid_set).map_err(server_failure(""))?;
            }
            Ok(QueuedOutcome::Applied)
        }
        other => Err(QueuedFailure::Rejected(format!("unknown action {other}"))),
    }
}

fn quote_mailbox_argument(name: &str) -> Result<String, ImapError> {
    if name.chars().any(char::is_control) {
        return Err(ImapError::InvalidAction(
            "mailbox name contains control characters".into(),
        ));
    }
    Ok(format!(
        "\"{}\"",
        name.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

fn remote_name_for_local(
    folders: &[MailFolder],
    account_id: Option<i64>,
    local_name: &str,
) -> Option<String> {
    if let Some(folder) = folders.iter().find(|folder| {
        Some(folder.account_id) == account_id && folder.name.eq_ignore_ascii_case(local_name)
    }) {
        return Some(folder.remote_name.clone());
    }
    match local_name.to_ascii_lowercase().as_str() {
        "inbox" => Some("INBOX".into()),
        "sent" => Some("Sent".into()),
        "drafts" => Some("Drafts".into()),
        "archive" => Some("Archive".into()),
        "trash" => Some("Trash".into()),
        "spam" => Some("Spam".into()),
        _ => None,
    }
}

fn sync_client<T: Read + Write>(
    client: imap::Client<T>,
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
    local_name: &str,
    limit: usize,
    discover_folders: bool,
    known: &KnownUids,
) -> Result<SyncSnapshot, ImapError> {
    let mut session = authenticate(client, account, auth)?;
    let mut folders = if discover_folders {
        assign_folder_kinds(
            session
                .list(None, Some("*"))
                .map_err(|error| ImapError::Protocol(error.to_string()))?
                .iter()
                .filter_map(remote_folder)
                .collect::<Vec<_>>(),
        )
    } else {
        Vec::new()
    };
    let mailbox = session
        .select(remote_name)
        .map_err(|error| ImapError::Protocol(error.to_string()))?;
    let uidvalidity = mailbox.uid_validity;
    let uids = session
        .uid_search("ALL")
        .map_err(|error| ImapError::Protocol(error.to_string()))?;
    let unread_count = session
        .uid_search("UNSEEN")
        .map_err(|error| ImapError::Protocol(error.to_string()))?
        .len() as u32;
    if let Some(folder) = folders
        .iter_mut()
        .find(|folder| folder.remote_name.eq_ignore_ascii_case(remote_name))
    {
        folder.unread_count = unread_count;
    }
    let mut all_uids = uids.into_iter().collect::<Vec<_>>();
    all_uids.sort_unstable_by(|left, right| right.cmp(left));
    let mut selected = all_uids.clone();
    selected.truncate(limit);
    let mut messages = Vec::new();
    let mut skipped_messages = 0;
    let mut flags = Vec::new();
    // Messages already stored locally only need their flags refreshed.
    let (cached, fresh): (Vec<u32>, Vec<u32>) = selected
        .iter()
        .partition(|uid| uidvalidity.is_some_and(|validity| known.contains(&(validity, **uid))));
    let join = |uids: &[u32]| {
        uids.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    if !cached.is_empty() {
        let fetches = session
            .uid_fetch(join(&cached), "FLAGS")
            .map_err(|error| ImapError::Protocol(error.to_string()))?;
        for fetch in fetches.iter() {
            if let Some(uid) = fetch.uid {
                let unread = !fetch
                    .flags()
                    .iter()
                    .any(|flag| matches!(flag, imap::types::Flag::Seen));
                let starred = fetch
                    .flags()
                    .iter()
                    .any(|flag| matches!(flag, imap::types::Flag::Flagged));
                let answered = fetch
                    .flags()
                    .iter()
                    .any(|flag| matches!(flag, imap::types::Flag::Answered));
                flags.push(RemoteFlags {
                    uid,
                    unread,
                    starred,
                    answered,
                });
            }
        }
    }
    let sequence = join(&fresh);
    if !sequence.is_empty() {
        let fetches = session
            .uid_fetch(sequence, "(BODY.PEEK[] FLAGS INTERNALDATE)")
            .map_err(|error| ImapError::Protocol(error.to_string()))?;
        for fetch in fetches.iter() {
            match message_from_fetch(fetch, account.id, uidvalidity, local_name) {
                Ok(Some(message)) => messages.push(message),
                Ok(None) => {}
                Err(ImapError::Mime(_)) => skipped_messages += 1,
                Err(error) => return Err(error),
            }
        }
    }
    messages.sort_by(|left, right| right.received_at.cmp(&left.received_at));
    let _ = session.logout();
    Ok(SyncSnapshot {
        messages,
        folders,
        uidvalidity,
        all_uids,
        skipped_messages,
        flags,
    })
}

fn fetch_message_client<T: Read + Write>(
    client: imap::Client<T>,
    account: &Account,
    auth: &AuthMaterial,
    remote_name: &str,
    local_name: &str,
    remote_uid: u32,
    expected_uidvalidity: Option<u32>,
) -> Result<Option<Message>, ImapError> {
    let mut session = authenticate(client, account, auth)?;
    let mailbox = session
        .select(remote_name)
        .map_err(|error| ImapError::Protocol(error.to_string()))?;
    if expected_uidvalidity.is_some() && mailbox.uid_validity != expected_uidvalidity {
        let _ = session.logout();
        return Err(ImapError::Protocol(
            "the mailbox changed while this attachment was being downloaded".into(),
        ));
    }
    let fetches = session
        .uid_fetch(remote_uid.to_string(), "(BODY.PEEK[] FLAGS INTERNALDATE)")
        .map_err(|error| ImapError::Protocol(error.to_string()))?;
    let message = fetches
        .iter()
        .find(|fetch| fetch.uid == Some(remote_uid))
        .map(|fetch| message_from_fetch(fetch, account.id, mailbox.uid_validity, local_name))
        .transpose()?;
    let _ = session.logout();
    Ok(message.flatten())
}

/// A listed mailbox plus its RFC 6154 special-use kind, if the server says.
fn remote_folder(folder: &Name) -> Option<(RemoteFolder, Option<&'static str>)> {
    if folder
        .attributes()
        .iter()
        .any(|attribute| matches!(attribute, NameAttribute::NoSelect))
    {
        return None;
    }
    let special = folder
        .attributes()
        .iter()
        .find_map(|attribute| match attribute {
            NameAttribute::Custom(value) => special_use_kind(value),
            _ => None,
        });
    let remote_name = folder.name().to_string();
    let (name, kind) = classify_folder(&remote_name);
    Some((
        RemoteFolder {
            name,
            remote_name,
            kind,
            unread_count: 0,
        },
        special,
    ))
}

fn special_use_kind(attribute: &str) -> Option<&'static str> {
    match attribute.to_ascii_lowercase().as_str() {
        "\\trash" => Some("trash"),
        "\\sent" => Some("sent"),
        "\\drafts" => Some("drafts"),
        "\\junk" => Some("spam"),
        "\\archive" | "\\all" => Some("archive"),
        _ => None,
    }
}

fn standard_name(kind: &str) -> &'static str {
    match kind {
        "sent" => "Sent",
        "drafts" => "Drafts",
        "archive" => "Archive",
        "trash" => "Trash",
        "spam" => "Spam",
        _ => "Inbox",
    }
}

/// Gives each standard role (Sent, Trash, …) to exactly one mailbox. A
/// server-marked special-use folder wins; otherwise the most conventional
/// name does. Other look-alikes (e.g. an old "Trash" next to iCloud's real
/// "Deleted Messages") become ordinary folders with distinct names, so they
/// are never mixed into the standard folder.
pub fn assign_folder_kinds(listed: Vec<(RemoteFolder, Option<&'static str>)>) -> Vec<RemoteFolder> {
    const PREFERENCE: &[(&str, &[&str])] = &[
        (
            "trash",
            &[
                "trash",
                "deleted messages",
                "bin",
                "deleted items",
                "deleted",
            ],
        ),
        (
            "sent",
            &["sent", "sent messages", "sent mail", "sent items"],
        ),
        ("spam", &["junk", "spam", "junk e-mail", "bulk mail"]),
        ("drafts", &["drafts", "draft"]),
        ("archive", &["archive", "all mail"]),
    ];
    let mut folders = listed
        .iter()
        .map(|(folder, special)| {
            let mut folder = folder.clone();
            if let Some(kind) = special {
                folder.kind = (*kind).into();
                folder.name = standard_name(kind).into();
            }
            folder
        })
        .collect::<Vec<_>>();
    for (kind, preferred) in PREFERENCE {
        let members = (0..folders.len())
            .filter(|&i| folders[i].kind == *kind)
            .collect::<Vec<_>>();
        if members.len() < 2 {
            continue;
        }
        let leaf = |i: usize| {
            folders[i]
                .remote_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
        };
        let winner = members
            .iter()
            .copied()
            .find(|&i| listed[i].1 == Some(*kind))
            .or_else(|| {
                preferred
                    .iter()
                    .find_map(|name| members.iter().copied().find(|&i| leaf(i) == *name))
            })
            .unwrap_or(members[0]);
        for i in members.into_iter().filter(|&i| i != winner) {
            folders[i].kind = "custom".into();
            folders[i].name = folders[i]
                .remote_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&folders[i].remote_name)
                .to_string();
        }
    }
    // Keep local names unique: a demoted "Trash" becomes "Trash folder".
    for i in 0..folders.len() {
        if folders[i].kind != "custom" {
            continue;
        }
        let base = folders[i].name.clone();
        let mut candidate = base.clone();
        let mut attempt = 1;
        while folders
            .iter()
            .enumerate()
            .any(|(j, other)| j != i && other.name.eq_ignore_ascii_case(&candidate))
        {
            candidate = if attempt == 1 {
                format!("{base} folder")
            } else {
                format!("{base} folder {attempt}")
            };
            attempt += 1;
        }
        folders[i].name = candidate;
    }
    folders
}

pub fn classify_folder(remote_name: &str) -> (String, String) {
    let lower = remote_name.to_ascii_lowercase();
    let leaf = remote_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(remote_name);
    let leaf_lower = leaf.to_ascii_lowercase();
    if lower == "inbox" {
        return ("Inbox".into(), "inbox".into());
    }
    if leaf_lower.contains("sent") || leaf_lower == "outbox" {
        return ("Sent".into(), "sent".into());
    }
    if leaf_lower.contains("draft") {
        return ("Drafts".into(), "drafts".into());
    }
    if leaf_lower.contains("archive") || leaf_lower.contains("all mail") {
        return ("Archive".into(), "archive".into());
    }
    if leaf_lower.contains("trash") || leaf_lower == "bin" || leaf_lower.contains("deleted") {
        return ("Trash".into(), "trash".into());
    }
    if leaf_lower.contains("spam") || leaf_lower.contains("junk") {
        return ("Spam".into(), "spam".into());
    }
    (leaf.to_string(), "custom".into())
}

fn message_from_fetch(
    fetch: &Fetch,
    account_id: Option<i64>,
    uidvalidity: Option<u32>,
    folder: &str,
) -> Result<Option<Message>, ImapError> {
    let Some(raw) = fetch.body() else {
        return Ok(None);
    };
    let parsed = mime::parse(raw)?;
    let Some(remote_uid) = fetch.uid else {
        return Ok(None);
    };
    let id = stable_id(account_id, folder, remote_uid, uidvalidity);
    let thread_key = derive_thread_key(
        &parsed.references,
        parsed.in_reply_to.as_deref(),
        parsed.message_id.as_deref(),
    );
    let received_at = fetch
        .internal_date()
        .map(|date| date.with_timezone(&Utc).to_rfc3339())
        .unwrap_or_else(|| Utc::now().to_rfc3339());
    let unread = !fetch
        .flags()
        .iter()
        .any(|flag| matches!(flag, imap::types::Flag::Seen));
    let starred = fetch
        .flags()
        .iter()
        .any(|flag| matches!(flag, imap::types::Flag::Flagged));
    let answered = fetch
        .flags()
        .iter()
        .any(|flag| matches!(flag, imap::types::Flag::Answered));
    let (sender_name, sender_email) = split_sender(&parsed.sender);
    let subject = parsed.subject.clone();
    let body_html = parsed.is_html.then(|| parsed.body.clone());
    let body = if parsed.is_html {
        mime::html_to_text(&parsed.body)
    } else {
        parsed.body.clone()
    };
    let preview = preview(&body);
    let attachments = mime::cache_attachments(id, &parsed.attachments);
    Ok(Some(Message {
        id,
        account_id,
        folder: folder.into(),
        remote_uid: Some(remote_uid),
        uidvalidity,
        message_id: parsed.message_id,
        thread_key,
        sender_name,
        sender_email,
        recipients: parsed.recipients,
        subject,
        preview,
        body,
        body_html,
        received_at,
        unread,
        starred,
        answered,
        has_attachments: !attachments.is_empty(),
        attachments,
        thread_size: 1,
        list_unsubscribe: parsed.list_unsubscribe,
        list_unsubscribe_one_click: parsed.list_unsubscribe_one_click,
    }))
}

pub fn stable_id(account_id: Option<i64>, folder: &str, uid: u32, uidvalidity: Option<u32>) -> i64 {
    let mut value = account_id.unwrap_or_default() as u64;
    for byte in folder.as_bytes() {
        value = value.wrapping_mul(1_000_003).wrapping_add(*byte as u64);
    }
    value = value.wrapping_mul(1_000_003).wrapping_add(uid as u64);
    value = value
        .wrapping_mul(1_000_003)
        .wrapping_add(uidvalidity.unwrap_or_default() as u64);
    (value & i64::MAX as u64) as i64
}

fn split_sender(sender: &str) -> (String, String) {
    if let Some((name, address)) = sender.split_once('<') {
        return (
            name.trim().trim_matches('"').to_string(),
            address.trim_end_matches('>').trim().to_string(),
        );
    }
    (sender.to_string(), sender.to_string())
}

/// The short list preview for a message body.
pub fn preview(body: &str) -> String {
    body.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

fn derive_thread_key(
    references: &[String],
    in_reply_to: Option<&str>,
    message_id: Option<&str>,
) -> Option<String> {
    references
        .first()
        .cloned()
        .or_else(|| in_reply_to.map(str::to_string))
        .or_else(|| message_id.map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Read-only IMAP search of the first configured account's INBOX; uses its keyring credential"]
    fn live_server_search_is_read_only() {
        let database = crate::database::Database::open_default().unwrap();
        let account = database
            .load_accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.enabled)
            .unwrap();
        let auth = crate::mail::credentials::load_auth_material(
            &account.email,
            "imap",
            &account.incoming.auth,
        )
        .unwrap();
        let found = search_folder(&account, &auth, "INBOX", "Inbox", "the", 5).unwrap();
        eprintln!(
            "server search returned {} message(s); nothing was saved",
            found.len()
        );
        assert!(
            found
                .iter()
                .all(|m| m.folder == "Inbox" && m.remote_uid.is_some())
        );
    }

    #[test]
    #[ignore = "Read-only LIST of an account's folders (OMARCHY_MAIL_LIST_ACCOUNT=email); uses its keyring credential"]
    fn live_list_folder_attributes() {
        let Ok(email) = std::env::var("OMARCHY_MAIL_LIST_ACCOUNT") else {
            return;
        };
        let database = crate::database::Database::open_default().unwrap();
        let account = database
            .load_accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.email == email)
            .unwrap();
        let auth = crate::mail::credentials::load_auth_material(
            &account.email,
            "imap",
            &account.incoming.auth,
        )
        .unwrap();
        let tls = TlsConnector::builder().build().unwrap();
        let client = imap::connect(
            (account.incoming.hostname.as_str(), account.incoming.port),
            &account.incoming.hostname,
            &tls,
        )
        .unwrap();
        let mut session = authenticate(client, &account, &auth).unwrap();
        eprintln!(
            "MOVE supported: {}",
            session.capabilities().unwrap().has_str("MOVE")
        );
        for name in session.list(None, Some("*")).unwrap().iter() {
            eprintln!("{:<40} {:?}", name.name(), name.attributes());
        }
        let _ = session.logout();
    }

    fn listed(remote: &str, special: Option<&'static str>) -> (RemoteFolder, Option<&'static str>) {
        let (name, kind) = classify_folder(remote);
        (
            RemoteFolder {
                name,
                remote_name: remote.into(),
                kind,
                unread_count: 0,
            },
            special,
        )
    }

    #[test]
    fn special_use_folders_win_and_look_alikes_become_ordinary_folders() {
        // iCloud as listed for a real account: only some folders are marked.
        let folders = assign_folder_kinds(vec![
            listed("INBOX", None),
            listed("Sent Items", None),
            listed("Trash", None),
            listed("Deleted Items", None),
            listed("Junk", None),
            listed("Junk E-mail", None),
            listed("Sent", None),
            listed("Deleted Messages", Some("trash")),
            listed("Sent Messages", Some("sent")),
            listed("spam", None),
        ]);
        let find = |remote: &str| folders.iter().find(|f| f.remote_name == remote).unwrap();
        assert_eq!(
            (
                find("Deleted Messages").name.as_str(),
                find("Deleted Messages").kind.as_str()
            ),
            ("Trash", "trash")
        );
        assert_eq!(
            (
                find("Sent Messages").name.as_str(),
                find("Sent Messages").kind.as_str()
            ),
            ("Sent", "sent")
        );
        assert_eq!(
            (find("Trash").name.as_str(), find("Trash").kind.as_str()),
            ("Trash folder", "custom")
        );
        assert_eq!(find("Deleted Items").kind, "custom");
        assert_eq!(find("Sent").name, "Sent folder");
        assert_eq!(
            (find("Junk").name.as_str(), find("Junk").kind.as_str()),
            ("Spam", "spam")
        );
        assert_eq!(find("spam").kind, "custom");
        for kind in ["trash", "sent", "spam"] {
            assert_eq!(
                folders.iter().filter(|f| f.kind == kind).count(),
                1,
                "{kind}"
            );
        }
        let mut names = folders
            .iter()
            .map(|f| f.name.to_lowercase())
            .collect::<Vec<_>>();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), folders.len(), "local names stay unique");
    }

    #[test]
    fn gmail_special_use_names_are_kept() {
        let folders = assign_folder_kinds(vec![
            listed("[Gmail]/Bin", Some("trash")),
            listed("[Gmail]/All Mail", Some("archive")),
            listed("[Gmail]/Sent Mail", Some("sent")),
            listed("Holidays", None),
        ]);
        assert_eq!(
            folders
                .iter()
                .map(|f| (f.name.as_str(), f.kind.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Trash", "trash"),
                ("Archive", "archive"),
                ("Sent", "sent"),
                ("Holidays", "custom")
            ]
        );
    }

    #[test]
    fn search_text_is_quoted_as_one_argument() {
        assert_eq!(
            text_search_criteria(" invoice ").unwrap(),
            "TEXT \"invoice\""
        );
        assert_eq!(
            text_search_criteria("say \"hi\" \\ bye").unwrap(),
            "TEXT \"say \\\"hi\\\" \\\\ bye\""
        );
        assert!(
            text_search_criteria("café")
                .unwrap()
                .starts_with("CHARSET UTF-8 TEXT")
        );
        assert!(text_search_criteria("a\r\nb").is_err());
        assert!(text_search_criteria("   ").is_err());
    }
    use crate::models::ServerConfig;
    use imap::Authenticator;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    #[test]
    fn stable_ids_are_repeatable() {
        assert_eq!(
            stable_id(Some(4), "Inbox", 12, Some(9)),
            stable_id(Some(4), "Inbox", 12, Some(9))
        );
        assert_ne!(
            stable_id(Some(4), "Inbox", 12, Some(9)),
            stable_id(Some(4), "Inbox", 13, Some(9))
        );
        assert_ne!(
            stable_id(Some(4), "Inbox", 12, Some(9)),
            stable_id(Some(4), "Archive", 12, Some(9))
        );
    }

    #[test]
    fn preview_collapses_whitespace() {
        assert_eq!(preview("hello\n\nthere"), "hello there");
    }

    #[test]
    fn threading_prefers_the_root_reference() {
        let references = vec!["<root@example.com>".into(), "<parent@example.com>".into()];
        assert_eq!(
            derive_thread_key(
                &references,
                Some("<parent@example.com>"),
                Some("<reply@example.com>")
            ),
            Some("<root@example.com>".into())
        );
        assert_eq!(
            derive_thread_key(
                &[],
                Some("<parent@example.com>"),
                Some("<reply@example.com>")
            ),
            Some("<parent@example.com>".into())
        );
    }

    #[test]
    fn classifies_common_and_custom_mailboxes() {
        assert_eq!(classify_folder("INBOX"), ("Inbox".into(), "inbox".into()));
        assert_eq!(
            classify_folder("[Gmail]/Sent Mail"),
            ("Sent".into(), "sent".into())
        );
        assert_eq!(
            classify_folder("Archive/Receipts"),
            ("Receipts".into(), "custom".into())
        );
        assert_eq!(classify_folder("Junk"), ("Spam".into(), "spam".into()));
    }

    #[test]
    fn builds_the_standard_xoauth2_authenticator_payload() {
        let authenticator = XOAuth2Authenticator {
            username: "jim@example.com".into(),
            access_token: "token-value".into(),
        };
        assert_eq!(
            authenticator.process(b"ignored challenge"),
            "user=jim@example.com\x01auth=Bearer token-value\x01\x01"
        );
    }

    #[test]
    fn syncs_a_real_plaintext_imap_session_with_folders_and_mime_messages() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
        let port = listener.local_addr().expect("server address").port();
        let server = thread::spawn(move || run_fake_imap_server(listener));

        let mut account = Account::new("jim@example.com", "Jim");
        account.id = Some(42);
        account.incoming = ServerConfig {
            hostname: "127.0.0.1".into(),
            port,
            security: SecurityMode::None,
            username: "jim@example.com".into(),
            auth: crate::models::AuthMethod::Password,
        };
        let snapshot = sync_inbox(
            &account,
            &AuthMaterial::Password("test-password".into()),
            250,
            &KnownUids::new(),
        )
        .expect("IMAP sync");

        server
            .join()
            .expect("fake IMAP server thread")
            .expect("IMAP server");
        assert_eq!(snapshot.uidvalidity, Some(42));
        assert_eq!(snapshot.all_uids, vec![2, 1]);
        assert_eq!(snapshot.skipped_messages, 0);
        assert_eq!(snapshot.messages.len(), 2);
        assert_eq!(snapshot.messages[0].remote_uid, Some(2));
        assert_eq!(snapshot.messages[0].subject, "A newsletter with images");
        assert_eq!(snapshot.messages[1].remote_uid, Some(1));
        assert_eq!(snapshot.messages[1].subject, "Welcome 😀");
        assert!(snapshot.messages[1].unread);
        assert!(!snapshot.messages[0].unread);
        assert!(snapshot.messages[1].starred);
        assert_eq!(
            snapshot
                .folders
                .iter()
                .find(|folder| folder.name == "Inbox")
                .map(|folder| folder.unread_count),
            Some(1)
        );
        assert!(snapshot.folders.iter().any(|folder| folder.kind == "sent"));
    }

    #[test]
    fn downloads_only_new_messages_and_refreshes_flags_for_the_rest() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
        let port = listener.local_addr().expect("server address").port();
        let server = thread::spawn(move || run_fake_imap_server(listener));
        let mut account = Account::new("jim@example.com", "Jim");
        account.id = Some(42);
        account.incoming = ServerConfig {
            hostname: "127.0.0.1".into(),
            port,
            security: SecurityMode::None,
            username: "jim@example.com".into(),
            auth: crate::models::AuthMethod::Password,
        };
        // UID 1 is already stored; a different UIDVALIDITY doesn't count.
        let known = KnownUids::from([(42, 1), (7, 2)]);
        let snapshot = sync_inbox(
            &account,
            &AuthMaterial::Password("test-password".into()),
            250,
            &known,
        )
        .expect("IMAP sync");
        server.join().expect("server thread").expect("IMAP server");
        assert_eq!(snapshot.all_uids, vec![2, 1]);
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(snapshot.messages[0].remote_uid, Some(2));
        assert_eq!(
            snapshot.flags,
            vec![RemoteFlags {
                uid: 1,
                unread: true,
                starred: true,
                answered: false,
            }]
        );
    }

    #[test]
    fn reconciles_answered_flag_and_reads_answered_from_sync() {
        check_queued_flag("answered", true, "+FLAGS (\\Answered)");
        check_queued_flag("answered", false, "-FLAGS (\\Answered)");

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
        let port = listener.local_addr().expect("server address").port();
        let server = thread::spawn(move || -> std::io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            stream.write_all(b"* OK ready\r\n")?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let raw = include_bytes!("../../tests/fixtures/multipart-utf8.eml");
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 {
                    break;
                }
                let (tag, command) = line.trim_end().split_once(' ').unwrap();
                if command.starts_with("LOGIN ") {
                    write_tagged(&mut stream, tag, "OK LOGIN completed")?;
                } else if command.starts_with("SELECT ") {
                    stream.write_all(b"* 1 EXISTS\r\n* OK [UIDVALIDITY 42] UIDs valid\r\n")?;
                    write_tagged(&mut stream, tag, "OK SELECT completed")?;
                } else if command == "UID SEARCH ALL" {
                    stream.write_all(b"* SEARCH 1\r\n")?;
                    write_tagged(&mut stream, tag, "OK UID SEARCH completed")?;
                } else if command == "UID SEARCH UNSEEN" {
                    write_tagged(&mut stream, tag, "OK UID SEARCH completed")?;
                } else if command.contains("UID FETCH 1 FLAGS") {
                    stream.write_all(b"* 1 FETCH (UID 1 FLAGS (\\Seen \\Answered))\r\n")?;
                    write_tagged(&mut stream, tag, "OK UID FETCH completed")?;
                } else if command.contains("UID FETCH 1 ") {
                    write_fetch(
                        &mut stream,
                        1,
                        1,
                        "\\Seen \\Answered",
                        raw,
                        "31-Aug-2026 12:00:00 +0000",
                    )?;
                    write_tagged(&mut stream, tag, "OK UID FETCH completed")?;
                } else if command == "LOGOUT" {
                    stream.write_all(b"* BYE\r\n")?;
                    write_tagged(&mut stream, tag, "OK LOGOUT completed")?;
                    break;
                } else {
                    write_tagged(&mut stream, tag, "OK")?;
                }
            }
            Ok(())
        });

        let account = account_for_test_server(port);
        let fresh = sync_folder(
            &account,
            &AuthMaterial::Password("pw".into()),
            "INBOX",
            "Inbox",
            50,
            &KnownUids::new(),
        )
        .expect("fresh sync");
        assert!(fresh.messages[0].answered);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn records_sent_message_via_imap_append_and_marks_original_answered() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
        let port = listener.local_addr().expect("server address").port();
        let raw_message =
            b"From: jim@example.com\r\nMessage-ID: <sent-1@example.com>\r\n\r\nHello\r\n";
        let expected_len = raw_message.len();
        let server = thread::spawn(move || -> std::io::Result<Vec<String>> {
            let (mut stream, _) = listener.accept()?;
            stream.write_all(b"* OK ready\r\n")?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let mut commands = Vec::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 {
                    break;
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                let Some((tag, rest)) = trimmed.split_once(' ') else {
                    continue;
                };
                commands.push(rest.to_string());
                if rest.starts_with("LOGIN ") {
                    write_tagged(&mut stream, tag, "OK LOGIN completed")?;
                } else if rest.starts_with("SELECT ") {
                    stream.write_all(b"* 1 EXISTS\r\n* OK [UIDVALIDITY 42] UIDs valid\r\n")?;
                    write_tagged(&mut stream, tag, "OK SELECT completed")?;
                } else if rest.starts_with("UID SEARCH ") {
                    // Not yet in Sent on standard SMTP servers.
                    write_tagged(&mut stream, tag, "OK SEARCH completed")?;
                } else if rest.starts_with("APPEND ") {
                    assert_eq!(rest, format!("APPEND \"Sent\" (\\Seen) {{{expected_len}}}"));
                    stream.write_all(b"+ Ready for literal data\r\n")?;
                    let mut buf = vec![0_u8; expected_len];
                    std::io::Read::read_exact(&mut reader, &mut buf)?;
                    assert_eq!(buf, raw_message);
                    let mut crlf = [0_u8; 2];
                    std::io::Read::read_exact(&mut reader, &mut crlf)?;
                    assert_eq!(&crlf, b"\r\n");
                    write_tagged(&mut stream, tag, "OK APPEND completed")?;
                } else if rest.starts_with("UID STORE ") {
                    write_tagged(&mut stream, tag, "OK STORE completed")?;
                } else if rest == "LOGOUT" {
                    stream.write_all(b"* BYE\r\n")?;
                    write_tagged(&mut stream, tag, "OK LOGOUT completed")?;
                    break;
                } else {
                    write_tagged(&mut stream, tag, "OK")?;
                }
            }
            Ok(commands)
        });

        let account = account_for_test_server(port);
        let target = ReplyTarget {
            remote_folder: "INBOX".into(),
            remote_uid: 77,
            uidvalidity: Some(42),
        };
        let marked = record_sent_message(
            &account,
            &AuthMaterial::Password("pw".into()),
            Some(("Sent", raw_message, "<sent-1@example.com>")),
            Some(&target),
        )
        .expect("record sent message");
        assert!(marked);

        let commands = server.join().unwrap().unwrap();
        assert!(
            commands
                .iter()
                .any(|c| c.starts_with("APPEND \"Sent\" (\\Seen)"))
        );
        assert!(
            commands
                .iter()
                .any(|c| c == "UID STORE 77 +FLAGS (\\Answered)")
        );
    }

    #[test]
    fn skips_imap_append_if_sent_message_id_already_exists() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
        let port = listener.local_addr().expect("server address").port();
        let raw_message =
            b"From: jim@example.com\r\nMessage-ID: <sent-2@example.com>\r\n\r\nHello\r\n";
        let server = thread::spawn(move || -> std::io::Result<Vec<String>> {
            let (mut stream, _) = listener.accept()?;
            stream.write_all(b"* OK ready\r\n")?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let mut commands = Vec::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 {
                    break;
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                let Some((tag, rest)) = trimmed.split_once(' ') else {
                    continue;
                };
                commands.push(rest.to_string());
                if rest.starts_with("LOGIN ") {
                    write_tagged(&mut stream, tag, "OK LOGIN completed")?;
                } else if rest.starts_with("SELECT ") {
                    stream.write_all(b"* 1 EXISTS\r\n* OK [UIDVALIDITY 42] UIDs valid\r\n")?;
                    write_tagged(&mut stream, tag, "OK SELECT completed")?;
                } else if rest.starts_with("UID SEARCH ") {
                    stream.write_all(b"* SEARCH 501\r\n")?;
                    write_tagged(&mut stream, tag, "OK SEARCH completed")?;
                } else if rest == "LOGOUT" {
                    stream.write_all(b"* BYE\r\n")?;
                    write_tagged(&mut stream, tag, "OK LOGOUT completed")?;
                    break;
                } else {
                    write_tagged(&mut stream, tag, "OK")?;
                }
            }
            Ok(commands)
        });

        let account = account_for_test_server(port);
        record_sent_message(
            &account,
            &AuthMaterial::Password("pw".into()),
            Some(("Sent", raw_message, "<sent-2@example.com>")),
            None,
        )
        .expect("dedup check");
        let commands = server.join().unwrap().unwrap();
        assert!(!commands.iter().any(|c| c.starts_with("APPEND ")));
    }

    #[test]
    fn reconciles_a_copy_action_without_deleting_the_source_message() {
        check_queued_destination("copy", "Archive", "\"Archive\"");
    }

    #[test]
    fn reconciles_read_and_unread_using_the_local_unread_value() {
        check_queued_flag("read", false, "+FLAGS (\\Seen)");
        check_queued_flag("read", true, "-FLAGS (\\Seen)");
    }

    #[test]
    fn starred_flags_keep_their_existing_polarity() {
        check_queued_flag("star", true, "+FLAGS (\\Flagged)");
        check_queued_flag("star", false, "-FLAGS (\\Flagged)");
    }

    fn check_queued_flag(kind: &str, value: bool, expected_flag: &str) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected = format!("UID STORE 12 {expected_flag}");
        let server = thread::spawn(move || -> std::io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            stream.write_all(b"* OK Test server ready\r\n")?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let mut line = String::new();
            let mut selected = false;
            let mut stored = false;
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 {
                    break;
                }
                let (tag, command) = line.trim_end().split_once(' ').unwrap();
                if command.starts_with("LOGIN ") {
                    write_tagged(&mut stream, tag, "OK LOGIN completed")?;
                } else if command == "SELECT \"INBOX\"" {
                    selected = true;
                    stream.write_all(b"* 1 EXISTS\r\n* OK [UIDVALIDITY 42] UIDs valid\r\n")?;
                    write_tagged(&mut stream, tag, "OK [READ-WRITE] SELECT completed")?;
                } else if command == expected && selected {
                    stored = true;
                    write_tagged(&mut stream, tag, "OK STORE completed")?;
                } else if command == "LOGOUT" {
                    assert!(stored, "queued flag was never applied");
                    stream.write_all(b"* BYE Logging out\r\n")?;
                    write_tagged(&mut stream, tag, "OK LOGOUT completed")?;
                    return Ok(());
                } else {
                    write_tagged(&mut stream, tag, "BAD Unexpected flag or mailbox command")?;
                    return Err(std::io::Error::other("incorrect queued flag command"));
                }
            }
            Err(std::io::Error::other(
                "session ended without applying the queued flag",
            ))
        });
        let account = account_for_test_server(port);
        let action = PendingAction {
            id: 23,
            account_id: 42,
            message_id: Some(9001),
            action: kind.into(),
            payload_json: serde_json::json!({"folder":"Inbox", "value":value}).to_string(),
            folder: Some("Inbox".into()),
            remote_uid: Some(12),
            uidvalidity: Some(42),
        };
        let folders = vec![MailFolder {
            account_id: 42,
            name: "Inbox".into(),
            remote_name: "INBOX".into(),
            kind: "inbox".into(),
            unread_count: 0,
        }];
        let applied = reconcile_actions(
            &account,
            &AuthMaterial::Password("test-password".into()),
            &[action],
            &folders,
        );
        server.join().unwrap().expect("fake IMAP server");
        assert_eq!(applied.expect("queued flag reconciliation"), vec![23]);
    }

    #[test]
    fn reconciles_moves_to_mailbox_names_with_spaces_and_escapes() {
        check_queued_destination("move", "Deleted Items", "\"Deleted Items\"");
        check_queued_destination(
            "move",
            "Folder \\\"quoted\"",
            "\"Folder \\\\\\\"quoted\\\"\"",
        );
    }

    #[test]
    fn moves_with_uid_move_when_the_server_supports_it() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
        let port = listener.local_addr().expect("server address").port();
        let server = thread::spawn(move || -> std::io::Result<Vec<String>> {
            let (mut stream, _) = listener.accept()?;
            stream.write_all(b"* OK ready\r\n")?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let mut commands = Vec::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 {
                    break;
                }
                let mut words = line.split_whitespace();
                let Some(tag) = words.next().map(str::to_string) else {
                    continue;
                };
                let rest = line[tag.len()..].trim().to_string();
                commands.push(rest.clone());
                let upper = rest.to_ascii_uppercase();
                if upper.starts_with("CAPABILITY") {
                    stream.write_all(b"* CAPABILITY IMAP4rev1 MOVE UIDPLUS\r\n")?;
                } else if upper.starts_with("SELECT") {
                    stream.write_all(b"* 1 EXISTS\r\n* OK [UIDVALIDITY 42] ok\r\n")?;
                } else if upper.starts_with("LOGOUT") {
                    stream.write_all(b"* BYE\r\n")?;
                    write_tagged(&mut stream, &tag, "OK done")?;
                    break;
                }
                write_tagged(&mut stream, &tag, "OK done")?;
            }
            Ok(commands)
        });
        let action = PendingAction {
            id: 5,
            account_id: 42,
            message_id: Some(1),
            action: "move".into(),
            payload_json: r#"{"folder":"Trash","source_folder":"Inbox"}"#.into(),
            folder: Some("Inbox".into()),
            remote_uid: Some(12),
            uidvalidity: Some(42),
        };
        let folder = |name: &str, remote: &str, kind: &str| MailFolder {
            account_id: 42,
            name: name.into(),
            remote_name: remote.into(),
            kind: kind.into(),
            unread_count: 0,
        };
        let folders = vec![
            folder("Inbox", "INBOX", "inbox"),
            folder("Trash", "[Gmail]/Bin", "trash"),
        ];
        let applied = reconcile_actions(
            &account_for_test_server(port),
            &AuthMaterial::Password("pw".into()),
            &[action],
            &folders,
        )
        .expect("move");
        let commands = server.join().unwrap().unwrap();
        assert_eq!(applied, vec![5]);
        assert!(
            commands.iter().any(|c| c == "UID MOVE 12 \"[Gmail]/Bin\""),
            "{commands:?}"
        );
        assert!(
            !commands
                .iter()
                .any(|c| c.contains("COPY") || c.contains("EXPUNGE") || c.contains("STORE")),
            "{commands:?}"
        );
    }

    #[test]
    fn a_change_the_server_refuses_does_not_block_the_rest() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
        let port = listener.local_addr().expect("server address").port();
        let server = thread::spawn(move || -> std::io::Result<Vec<String>> {
            let (mut stream, _) = listener.accept()?;
            stream.write_all(b"* OK ready\r\n")?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let mut commands = Vec::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 {
                    break;
                }
                let Some(tag) = line.split_whitespace().next().map(str::to_string) else {
                    continue;
                };
                let rest = line[tag.len()..].trim().to_string();
                commands.push(rest.clone());
                let upper = rest.to_ascii_uppercase();
                if upper.starts_with("CAPABILITY") {
                    stream.write_all(b"* CAPABILITY IMAP4rev1 MOVE\r\n")?;
                } else if upper.starts_with("SELECT") {
                    stream.write_all(b"* 1 EXISTS\r\n* OK [UIDVALIDITY 42] ok\r\n")?;
                } else if upper.starts_with("UID MOVE 12") {
                    write_tagged(&mut stream, &tag, "NO [NONEXISTENT] No such message")?;
                    continue;
                } else if upper.starts_with("LOGOUT") {
                    stream.write_all(b"* BYE\r\n")?;
                    write_tagged(&mut stream, &tag, "OK done")?;
                    break;
                }
                write_tagged(&mut stream, &tag, "OK done")?;
            }
            Ok(commands)
        });
        let action = |id: i64, kind: &str, uid: u32, payload: &str| PendingAction {
            id,
            account_id: 42,
            message_id: Some(id),
            action: kind.into(),
            payload_json: payload.into(),
            folder: Some("Inbox".into()),
            remote_uid: Some(uid),
            uidvalidity: Some(42),
        };
        let actions = [
            action(
                5,
                "move",
                12,
                r#"{"folder":"Trash","source_folder":"Inbox"}"#,
            ),
            action(
                6,
                "move",
                13,
                r#"{"folder":"Trash","source_folder":"Trash"}"#,
            ),
            action(
                7,
                "move",
                14,
                r#"{"folder":"Trash","source_folder":"Inbox"}"#,
            ),
        ];
        let folder = |name: &str, remote: &str, kind: &str| MailFolder {
            account_id: 42,
            name: name.into(),
            remote_name: remote.into(),
            kind: kind.into(),
            unread_count: 0,
        };
        let folders = vec![
            folder("Inbox", "INBOX", "inbox"),
            folder("Trash", "Trash", "trash"),
        ];
        let applied = reconcile_actions(
            &account_for_test_server(port),
            &AuthMaterial::Password("pw".into()),
            &actions,
            &folders,
        )
        .expect("a refused change is dropped, not fatal");
        let commands = server.join().unwrap().unwrap();
        // 5 was refused (dropped), 6 goes nowhere (dropped), 7 still moves.
        assert_eq!(applied, vec![5, 6, 7]);
        assert!(
            commands
                .iter()
                .any(|c| c == "UID MOVE 14 Trash" || c == "UID MOVE 14 \"Trash\""),
            "{commands:?}"
        );
        assert!(
            !commands.iter().any(|c| c.starts_with("UID MOVE 13")),
            "{commands:?}"
        );
    }

    #[test]
    fn rejects_control_characters_in_mailbox_arguments() {
        for name in ["Trash\r\nEXPUNGE", "Trash\0", "Trash\n", "Trash\t"] {
            assert!(quote_mailbox_argument(name).is_err());
        }
    }

    fn check_queued_destination(kind: &str, destination: &str, expected_argument: &str) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
        let port = listener.local_addr().expect("server address").port();
        let expected = format!("UID COPY 12 {expected_argument}");
        let moving = kind == "move";
        let server = thread::spawn(move || run_fake_copy_server(listener, &expected, moving));
        let account = account_for_test_server(port);
        let action = PendingAction {
            id: 17,
            account_id: 42,
            message_id: Some(9001),
            action: kind.into(),
            payload_json: r#"{"folder":"Archive","source_folder":"Inbox"}"#.into(),
            folder: Some("Inbox".into()),
            remote_uid: Some(12),
            uidvalidity: Some(42),
        };
        let folders = vec![
            MailFolder {
                account_id: 42,
                name: "Inbox".into(),
                remote_name: "INBOX".into(),
                kind: "inbox".into(),
                unread_count: 0,
            },
            MailFolder {
                account_id: 42,
                name: "Archive".into(),
                remote_name: destination.into(),
                kind: "archive".into(),
                unread_count: 0,
            },
        ];

        let applied = reconcile_actions(
            &account,
            &AuthMaterial::Password("test-password".into()),
            &[action],
            &folders,
        )
        .expect("copy action");
        server
            .join()
            .expect("fake IMAP server thread")
            .expect("IMAP server");
        assert_eq!(applied, vec![17]);
    }

    #[test]
    fn sends_create_rename_and_delete_folder_commands_to_imap() {
        for (operation, expected_command) in ["create", "rename", "delete"]
            .into_iter()
            .zip(["CREATE", "RENAME", "DELETE"])
        {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
            let port = listener.local_addr().expect("server address").port();
            let server = thread::spawn(move || {
                run_fake_mailbox_operation_server(listener, expected_command)
            });
            let account = account_for_test_server(port);
            let result = match operation {
                "create" => create_folder(
                    &account,
                    &AuthMaterial::Password("test-password".into()),
                    "Receipts",
                ),
                "rename" => rename_folder(
                    &account,
                    &AuthMaterial::Password("test-password".into()),
                    "Receipts",
                    "Invoices",
                ),
                "delete" => delete_folder(
                    &account,
                    &AuthMaterial::Password("test-password".into()),
                    "Invoices",
                ),
                _ => unreachable!(),
            };
            result.expect("folder operation");
            server
                .join()
                .expect("fake IMAP server thread")
                .expect("IMAP server");
        }
    }

    #[test]
    fn empties_trash_by_marking_every_message_deleted_then_expunging() {
        for mailbox in ["Trash", "Spam"] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake IMAP server");
            let port = listener.local_addr().expect("server address").port();
            let server = thread::spawn(move || run_fake_empty_trash_server(listener));
            let account = account_for_test_server(port);

            empty_mailbox(
                &account,
                &AuthMaterial::Password("test-password".into()),
                mailbox,
            )
            .expect("empty mailbox");

            server
                .join()
                .expect("fake IMAP server thread")
                .expect("IMAP server");
        }
    }

    fn account_for_test_server(port: u16) -> Account {
        let mut account = Account::new("jim@example.com", "Jim");
        account.id = Some(42);
        account.incoming = ServerConfig {
            hostname: "127.0.0.1".into(),
            port,
            security: SecurityMode::None,
            username: "jim@example.com".into(),
            auth: crate::models::AuthMethod::Password,
        };
        account
    }

    fn run_fake_copy_server(
        listener: TcpListener,
        expected: &str,
        moving: bool,
    ) -> std::io::Result<()> {
        let (mut stream, _) = listener.accept()?;
        stream.write_all(b"* OK Omarchy Mail test server ready\r\n")?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut saw_copy = false;
        let mut saw_delete = false;
        let mut saw_expunge = false;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let mut words = line.split_whitespace();
            let Some(tag) = words.next() else {
                continue;
            };
            let command = words.next().unwrap_or_default().to_ascii_uppercase();
            match command.as_str() {
                "LOGIN" => write_tagged(&mut stream, tag, "OK LOGIN completed")?,
                "SELECT" => {
                    stream.write_all(
                        b"* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\r\n\
                          * 0 EXISTS\r\n\
                          * 0 RECENT\r\n\
                          * OK [UIDVALIDITY 42] UIDs valid\r\n\
                          * OK [UIDNEXT 13] Predicted next UID\r\n",
                    )?;
                    write_tagged(&mut stream, tag, "OK [READ-WRITE] SELECT completed")?;
                }
                "UID" if line.to_ascii_uppercase().contains("COPY") => {
                    if line.trim_end().split_once(' ').map(|(_, command)| command) != Some(expected)
                    {
                        write_tagged(&mut stream, tag, "BAD parse error")?;
                        return Err(std::io::Error::other(
                            "destination mailbox was not correctly quoted",
                        ));
                    }
                    saw_copy = true;
                    write_tagged(&mut stream, tag, "OK UID COPY completed")?;
                }
                "UID" if line.contains("STORE") => {
                    assert!(moving && saw_copy);
                    assert!(line.contains("UID STORE 12 +FLAGS (\\Deleted)"));
                    saw_delete = true;
                    write_tagged(&mut stream, tag, "OK UID STORE completed")?;
                }
                "UID" if line.contains("EXPUNGE") => {
                    assert!(moving && saw_delete);
                    assert!(line.contains("UID EXPUNGE 12"));
                    saw_expunge = true;
                    write_tagged(&mut stream, tag, "OK UID EXPUNGE completed")?;
                }
                "LOGOUT" => {
                    assert_eq!(saw_delete, moving);
                    assert_eq!(saw_expunge, moving);
                    if !saw_copy {
                        return Err(std::io::Error::other("UID COPY was not sent"));
                    }
                    stream.write_all(b"* BYE Logging out\r\n")?;
                    write_tagged(&mut stream, tag, "OK LOGOUT completed")?;
                    break;
                }
                _ => write_tagged(&mut stream, tag, "OK command completed")?,
            }
        }
        Ok(())
    }

    fn run_fake_mailbox_operation_server(
        listener: TcpListener,
        expected_command: &str,
    ) -> std::io::Result<()> {
        let (mut stream, _) = listener.accept()?;
        stream.write_all(b"* OK Omarchy Mail test server ready\r\n")?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut saw_expected = false;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let mut words = line.split_whitespace();
            let Some(tag) = words.next() else {
                continue;
            };
            let command = words.next().unwrap_or_default().to_ascii_uppercase();
            if command == expected_command {
                saw_expected = true;
            }
            match command.as_str() {
                "LOGIN" => write_tagged(&mut stream, tag, "OK LOGIN completed")?,
                "LOGOUT" => {
                    if !saw_expected {
                        return Err(std::io::Error::other(
                            "expected folder command was not sent",
                        ));
                    }
                    stream.write_all(b"* BYE Logging out\r\n")?;
                    write_tagged(&mut stream, tag, "OK LOGOUT completed")?;
                    break;
                }
                _ => write_tagged(&mut stream, tag, "OK command completed")?,
            }
        }
        Ok(())
    }

    fn run_fake_empty_trash_server(listener: TcpListener) -> std::io::Result<()> {
        let (mut stream, _) = listener.accept()?;
        stream.write_all(b"* OK Omarchy Mail test server ready\r\n")?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut saw_store = false;
        let mut saw_expunge = false;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let mut words = line.split_whitespace();
            let Some(tag) = words.next() else {
                continue;
            };
            let command = words.next().unwrap_or_default().to_ascii_uppercase();
            if command == "UID"
                && line.to_ascii_uppercase().contains("STORE")
                && line.contains("1:*")
            {
                saw_store = true;
            }
            if command == "EXPUNGE" {
                saw_expunge = true;
            }
            match command.as_str() {
                "LOGIN" => write_tagged(&mut stream, tag, "OK LOGIN completed")?,
                "SELECT" => {
                    stream.write_all(
                        b"* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\r\n\
                          * 2 EXISTS\r\n\
                          * 0 RECENT\r\n\
                          * OK [UIDVALIDITY 42] UIDs valid\r\n\
                          * OK [UIDNEXT 3] Predicted next UID\r\n",
                    )?;
                    write_tagged(&mut stream, tag, "OK [READ-WRITE] SELECT completed")?;
                }
                "UID" if line.to_ascii_uppercase().contains("STORE") => {
                    write_tagged(&mut stream, tag, "OK UID STORE completed")?;
                }
                "EXPUNGE" => {
                    stream.write_all(b"* 2 EXPUNGE\r\n* 1 EXPUNGE\r\n")?;
                    write_tagged(&mut stream, tag, "OK EXPUNGE completed")?;
                }
                "LOGOUT" => {
                    if !saw_store || !saw_expunge {
                        return Err(std::io::Error::other(
                            "empty trash did not store deleted flags and expunge",
                        ));
                    }
                    stream.write_all(b"* BYE Logging out\r\n")?;
                    write_tagged(&mut stream, tag, "OK LOGOUT completed")?;
                    break;
                }
                _ => write_tagged(&mut stream, tag, "OK command completed")?,
            }
        }
        Ok(())
    }

    fn run_fake_imap_server(listener: TcpListener) -> std::io::Result<()> {
        let (mut stream, _) = listener.accept()?;
        stream.write_all(b"* OK Omarchy Mail test server ready\r\n")?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let message_one = include_bytes!("../../tests/fixtures/multipart-utf8.eml");
        let message_two = include_bytes!("../../tests/fixtures/related-remote-image.eml");

        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let mut words = line.split_whitespace();
            let Some(tag) = words.next() else {
                continue;
            };
            let command = words.next().unwrap_or_default().to_ascii_uppercase();
            match command.as_str() {
                "LOGIN" => write_tagged(&mut stream, tag, "OK LOGIN completed")?,
                "LIST" => {
                    stream.write_all(
                        b"* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n\
                          * LIST (\\HasNoChildren) \"/\" \"Sent\"\r\n\
                          * LIST (\\HasNoChildren) \"/\" \"Archive/Receipts\"\r\n",
                    )?;
                    write_tagged(&mut stream, tag, "OK LIST completed")?;
                }
                "SELECT" => {
                    stream.write_all(
                        b"* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\r\n\
                          * OK [PERMANENTFLAGS (\\* \\Answered \\Flagged \\Deleted \\Seen \\Draft)] Flags\r\n\
                          * 2 EXISTS\r\n\
                          * 0 RECENT\r\n\
                          * OK [UIDVALIDITY 42] UIDs valid\r\n\
                          * OK [UIDNEXT 3] Predicted next UID\r\n",
                    )?;
                    write_tagged(&mut stream, tag, "OK [READ-WRITE] SELECT completed")?;
                }
                "UID" if line.to_ascii_uppercase().contains("SEARCH") => {
                    if line.to_ascii_uppercase().contains("UNSEEN") {
                        stream.write_all(b"* SEARCH 1\r\n")?;
                    } else {
                        stream.write_all(b"* SEARCH 1 2\r\n")?;
                    }
                    write_tagged(&mut stream, tag, "OK UID SEARCH completed")?;
                }
                "UID" if line.to_ascii_uppercase().contains("FETCH") => {
                    let wanted = line
                        .split_whitespace()
                        .nth(3)
                        .unwrap_or_default()
                        .split(',')
                        .map(str::to_string)
                        .collect::<Vec<_>>();
                    if !line.to_ascii_uppercase().contains("BODY.PEEK[]") {
                        // Flags-only refresh of messages the client already has.
                        for (uid, flags) in [("2", "\\Seen"), ("1", "\\Flagged")] {
                            if wanted.iter().any(|w| w == uid) {
                                stream.write_all(
                                    format!("* {uid} FETCH (UID {uid} FLAGS ({flags}))\r\n")
                                        .as_bytes(),
                                )?;
                            }
                        }
                    } else {
                        if wanted.iter().any(|w| w == "2") {
                            write_fetch(
                                &mut stream,
                                2,
                                2,
                                "\\Seen",
                                message_two,
                                "01-Sep-2026 12:00:00 +0000",
                            )?;
                        }
                        if wanted.iter().any(|w| w == "1") {
                            write_fetch(
                                &mut stream,
                                1,
                                1,
                                "\\Flagged",
                                message_one,
                                "31-Aug-2026 12:00:00 +0000",
                            )?;
                        }
                    }
                    write_tagged(&mut stream, tag, "OK UID FETCH completed")?;
                }
                "LOGOUT" => {
                    stream.write_all(b"* BYE Logging out\r\n")?;
                    write_tagged(&mut stream, tag, "OK LOGOUT completed")?;
                    break;
                }
                _ => write_tagged(&mut stream, tag, "OK command completed")?,
            }
        }
        Ok(())
    }

    fn write_tagged(stream: &mut TcpStream, tag: &str, response: &str) -> std::io::Result<()> {
        writeln!(stream, "{tag} {response}\r")
    }

    fn write_fetch(
        stream: &mut TcpStream,
        sequence: u32,
        uid: u32,
        flags: &str,
        raw: &[u8],
        internal_date: &str,
    ) -> std::io::Result<()> {
        write!(
            stream,
            "* {sequence} FETCH (UID {uid} FLAGS ({flags}) INTERNALDATE \"{internal_date}\" RFC822 {{{}}}\r\n",
            raw.len()
        )?;
        stream.write_all(raw)?;
        stream.write_all(b")\r\n")
    }
}
