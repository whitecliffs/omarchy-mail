use crate::database::Database;
use crate::mail::{credentials, imap, outbox, smtp};
use crate::models::{Account, MailFolder, Message, ReplyMetadata};
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Serialises Outbox delivery so the background monitor, an immediate
/// "send now", and Undo can never act on the same queued message at once.
static OUTBOX_LOCK: Mutex<()> = Mutex::new(());

fn outbox_lock() -> std::sync::MutexGuard<'static, ()> {
    OUTBOX_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Permanently empties one account's Trash on the server, then its cache.
///
/// Queued changes are replayed first. Only a pending change that would take
/// a message *out of* Trash blocks emptying (emptying first would destroy
/// it); stale or no-op changes inside Trash do not.
pub fn empty_trash(
    account: &Account,
    database: &Database,
    folders: &[MailFolder],
) -> Result<(), String> {
    clear_account_folder(account, database, folders, "Trash", "trash", Some("Trash"))
}

/// Permanently deletes every message in one account's Spam mailbox on the
/// server, then clears its local cache. Accounts without a spam mailbox are
/// already done.
pub fn delete_all_spam(
    account: &Account,
    database: &Database,
    folders: &[MailFolder],
) -> Result<(), String> {
    clear_account_folder(account, database, folders, "Spam", "spam", None)
}

fn clear_account_folder(
    account: &Account,
    database: &Database,
    folders: &[MailFolder],
    local_name: &str,
    kind: &str,
    fallback_remote: Option<&str>,
) -> Result<(), String> {
    let account_id = account
        .id
        .ok_or("This account has no local identity yet.")?;
    let remote = folders
        .iter()
        .find(|folder| {
            folder.account_id == account_id
                && (folder.kind.eq_ignore_ascii_case(kind)
                    || folder.name.eq_ignore_ascii_case(local_name))
        })
        .map(|folder| folder.remote_name.clone())
        .or_else(|| fallback_remote.map(str::to_string));
    let Some(remote) = remote else {
        return Ok(());
    };
    let auth = credentials::load_auth_material(&account.email, "imap", &account.incoming.auth)
        .map_err(|error| {
            credentials::friendly_load_error("IMAP", &account.incoming.auth, &error)
        })?;
    let mut actions = database
        .pending_actions(account_id)
        .map_err(|error| format!("Couldn’t load queued changes: {error}"))?;
    // Drop moves that go nowhere (a message moved to the folder it is in).
    actions.retain(|action| {
        let payload: serde_json::Value =
            serde_json::from_str(&action.payload_json).unwrap_or_default();
        let noop = action.action == "move"
            && payload["source_folder"]
                .as_str()
                .is_some_and(|source| Some(source) == payload["folder"].as_str());
        if noop {
            let _ = database.delete_pending_action(action.id);
        }
        !noop
    });
    if !actions.is_empty() {
        let applied = imap::reconcile_actions(account, &auth, &actions, folders)
            .map_err(|error| format!("Couldn’t finish queued changes: {error}"))?;
        for id in &applied {
            let _ = database.delete_pending_action(*id);
        }
        let leaving_folder = actions
            .iter()
            .filter(|action| !applied.contains(&action.id))
            .any(|action| {
                let payload: serde_json::Value =
                    serde_json::from_str(&action.payload_json).unwrap_or_default();
                matches!(action.action.as_str(), "move" | "copy")
                    && payload["source_folder"]
                        .as_str()
                        .is_some_and(|f| f.eq_ignore_ascii_case(local_name))
                    && !payload["folder"]
                        .as_str()
                        .is_some_and(|f| f.eq_ignore_ascii_case(local_name))
            });
        if leaving_folder {
            return Err(format!(
                "A message is still being moved out of {local_name}; try again when it has synced."
            ));
        }
    }
    imap::empty_mailbox(account, &auth, &remote)
        .map_err(|error| format!("Couldn’t empty {local_name}: {error}"))?;
    database
        .delete_messages_in_folder(account_id, local_name)
        .map_err(|error| format!("Couldn’t clear the local {local_name} cache: {error}"))?;
    Ok(())
}

/// Sends any due Outbox messages for one account right away.
pub fn send_due_now(account: &Account, database: &Database) -> OutboxReport {
    retry_pending_sends(account, database)
}

/// Removes a queued message if it has not been sent yet. Returns it so the
/// caller can turn it back into a draft; None means it already went out.
pub fn cancel_pending_send(
    database: &Database,
    send_id: i64,
) -> Result<Option<crate::models::PendingSend>, String> {
    let _lock = outbox_lock();
    let send = database
        .pending_sends(None)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|send| send.id == send_id);
    if let Some(send) = &send {
        database
            .delete_pending_send(send.id)
            .map_err(|e| e.to_string())?;
    }
    Ok(send)
}
use std::thread;
use std::time::Duration;

#[derive(Debug)]
pub struct SyncReport {
    pub account_id: Option<i64>,
    pub email: String,
    pub fetched: usize,
    pub new_messages: usize,
    pub newest_message: Option<NotificationMessage>,
    pub skipped_messages: usize,
    pub initial: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NotificationMessage {
    pub message_id: i64,
    pub account_id: Option<i64>,
    pub folder: String,
    pub sender: String,
    pub subject: String,
}

#[derive(Debug)]
pub struct FolderSyncReport {
    pub account_id: Option<i64>,
    pub email: String,
    pub folder: String,
    pub fetched: usize,
    pub new_messages: usize,
    pub skipped_messages: usize,
    pub error: Option<String>,
}

#[derive(Debug)]
pub struct MessageFetchReport {
    pub message: Option<Message>,
    pub error: Option<String>,
}

#[derive(Debug)]
pub struct OutboxReport {
    pub email: String,
    pub sent: usize,
    pub remaining: usize,
    pub error: Option<String>,
}

fn load_imap_auth(account: &Account) -> Result<credentials::AuthMaterial, String> {
    credentials::load_auth_material(&account.email, "imap", &account.incoming.auth)
        .map_err(|error| credentials::friendly_load_error("IMAP", &account.incoming.auth, &error))
}

fn load_smtp_auth(account: &Account) -> Result<credentials::AuthMaterial, String> {
    credentials::load_auth_material(&account.email, "smtp", &account.outgoing.auth)
        .map_err(|error| credentials::friendly_load_error("SMTP", &account.outgoing.auth, &error))
}

/// Starts one isolated worker per account. A failing account returns a report
/// rather than taking down the unified mailbox or another account's worker.
pub fn spawn_account_sync(
    account: Account,
    database: Database,
    sender: async_channel::Sender<SyncReport>,
) {
    thread::spawn(move || {
        let report = sync_account_once(&account, &database);
        let _ = sender.send_blocking(report);
    });
}

/// Keeps one account connected for the lifetime of the application. The
/// initial sync and every reconnect use the same bounded worker path as manual
/// refresh; between syncs the worker waits for server-side mailbox changes via
/// IMAP IDLE. Servers without IDLE support fall back to a gentle five-minute
/// poll, and failures use capped exponential backoff.
pub fn spawn_account_monitor(
    account: Account,
    database: Database,
    sender: async_channel::Sender<SyncReport>,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let mut reconnect_backoff = Duration::from_secs(2);
        let mut initial_sync = true;
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }

            let mut report = sync_account_once(&account, &database);
            report.initial = initial_sync;
            if initial_sync && report.error.is_none() {
                match load_imap_auth(&account) {
                    Ok(auth) => match sync_standard_folders(&account, &auth, &database) {
                        Ok((fetched, new_messages, skipped_messages)) => {
                            report.fetched += fetched;
                            report.new_messages += new_messages;
                            report.skipped_messages += skipped_messages;
                        }
                        Err(error) => report.error = Some(error),
                    },
                    Err(error) => report.error = Some(error.to_string()),
                }
            }
            let sync_failed = report.error.is_some();
            if !sync_failed {
                initial_sync = false;
            }
            let _ = sender.send_blocking(report);
            if stop.load(Ordering::Relaxed) {
                break;
            }

            if sync_failed {
                sleep_with_stop(&stop, reconnect_backoff);
                reconnect_backoff = (reconnect_backoff * 2).min(Duration::from_secs(300));
                continue;
            }
            reconnect_backoff = Duration::from_secs(2);

            let auth = match load_imap_auth(&account) {
                Ok(auth) => auth,
                Err(error) => {
                    let _ = sender.send_blocking(SyncReport {
                        account_id: account.id,
                        email: account.email.clone(),
                        fetched: 0,
                        new_messages: 0,
                        newest_message: None,
                        skipped_messages: 0,
                        initial: false,
                        error: Some(error.to_string()),
                    });
                    sleep_with_stop(&stop, Duration::from_secs(60));
                    continue;
                }
            };

            match imap::wait_for_inbox_change(&account, &auth, Duration::from_secs(25 * 60)) {
                Ok(imap::IdleOutcome::Changed | imap::IdleOutcome::TimedOut) => {}
                Ok(imap::IdleOutcome::Unsupported) => {
                    sleep_with_stop(&stop, Duration::from_secs(300));
                }
                Err(error) => {
                    let _ = sender.send_blocking(SyncReport {
                        account_id: account.id,
                        email: account.email.clone(),
                        fetched: 0,
                        new_messages: 0,
                        newest_message: None,
                        skipped_messages: 0,
                        initial: false,
                        error: Some(format!("IMAP monitor reconnecting: {error}")),
                    });
                    sleep_with_stop(&stop, reconnect_backoff);
                    reconnect_backoff = (reconnect_backoff * 2).min(Duration::from_secs(300));
                }
            }
        }
    });
}

/// Keeps queued sends moving independently of the IMAP monitor. SMTP may
/// recover before IMAP does, and a small SQLite check every 30 seconds is
/// cheaper and more reliable than forcing an inbox refresh just to retry mail.
pub fn spawn_outbox_monitor(
    account: Account,
    database: Database,
    sender: async_channel::Sender<OutboxReport>,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let report = retry_pending_sends(&account, &database);
            if report.sent > 0 || report.error.is_some() {
                let _ = sender.send_blocking(report);
            }
            sleep_with_stop(&stop, Duration::from_secs(30));
        }
    });
}

fn retry_pending_sends(account: &Account, database: &Database) -> OutboxReport {
    let _lock = outbox_lock();
    let account_id = account.id;
    let mut report = OutboxReport {
        email: account.email.clone(),
        sent: 0,
        remaining: 0,
        error: None,
    };
    let Some(account_id) = account_id else {
        report.error = Some("The account has no local id for queued mail".into());
        return report;
    };
    let sends = match database.due_pending_sends(account_id) {
        Ok(sends) => sends,
        Err(error) => {
            report.error = Some(format!("Could not load queued mail: {error}"));
            return report;
        }
    };
    if sends.is_empty() {
        report.remaining = database
            .pending_sends(Some(account_id))
            .map(|sends| sends.len())
            .unwrap_or_default();
        return report;
    }
    let auth = match load_smtp_auth(account) {
        Ok(auth) => auth,
        Err(error) => {
            report.error = Some(error);
            report.remaining = database
                .pending_sends(Some(account_id))
                .map(|sends| sends.len())
                .unwrap_or(sends.len());
            return report;
        }
    };

    for send in sends {
        match smtp::send_pending_with_auth(account, &auth, &send) {
            Ok(sent) => {
                let reply = send.reply_metadata();
                let result = database
                    .mark_pending_send_sent(send.id)
                    .and_then(|_| database.delete_pending_send(send.id));
                match result {
                    Ok(()) => {
                        outbox::remove_staged_files(&send);
                        report.sent += 1;
                        complete_sent_message(account, database, &sent, &reply);
                    }
                    Err(error) => {
                        report.error = Some(format!(
                            "A queued message was sent but could not be cleared from the outbox: {error}"
                        ))
                    }
                }
            }
            Err(error) => {
                let retryable = error.is_retryable();
                let next_attempt = retryable.then(|| {
                    (Utc::now() + retry_delay(send.attempts.saturating_add(1))).to_rfc3339()
                });
                if let Err(database_error) = database.record_send_failure(
                    send.id,
                    &error.to_string(),
                    retryable,
                    next_attempt.as_deref(),
                ) {
                    report.error = Some(format!(
                        "Could not update queued message state: {database_error}"
                    ));
                } else if !retryable {
                    report.error = Some(format!("Outbox needs attention: {error}"));
                }
            }
        }
    }
    report.remaining = database
        .pending_sends(Some(account_id))
        .map(|sends| sends.len())
        .unwrap_or_default();
    report
}

fn retry_delay(attempts: u32) -> ChronoDuration {
    let seconds = (1_u64 << attempts.min(8)).min(300);
    ChronoDuration::seconds(seconds as i64)
}

fn sleep_with_stop(stop: &AtomicBool, duration: Duration) {
    let interval = Duration::from_secs(1);
    let mut remaining = duration;
    while remaining > Duration::ZERO && !stop.load(Ordering::Relaxed) {
        let current = remaining.min(interval);
        thread::sleep(current);
        remaining = remaining.saturating_sub(current);
    }
}

fn sync_account_once(account: &Account, database: &Database) -> SyncReport {
    match load_imap_auth(account) {
        Ok(auth) => {
            let reconciliation_error = reconcile_pending_actions(account, &auth, database);
            let mut last_error = None;
            let mut report = None;
            for attempt in 0..3 {
                let known = database
                    .known_remote_uids(account.id, "Inbox")
                    .unwrap_or_default();
                match imap::sync_inbox(account, &auth, 250, &known) {
                    Ok(snapshot) => {
                        let fetched = snapshot.messages.len();
                        let skipped_messages = snapshot.skipped_messages;
                        let uidvalidity = snapshot.uidvalidity;
                        let all_uids = snapshot.all_uids;
                        let messages = snapshot.messages;
                        let flags = snapshot.flags;
                        let folders = account.id.map(|account_id| {
                            snapshot
                                .folders
                                .into_iter()
                                .map(|folder| MailFolder {
                                    account_id,
                                    name: folder.name,
                                    remote_name: folder.remote_name,
                                    kind: folder.kind,
                                    unread_count: folder.unread_count,
                                })
                                .collect::<Vec<_>>()
                        });
                        report = Some(
                            match database.save_sync(
                                &messages,
                                account.id,
                                "Inbox",
                                uidvalidity,
                                &flags,
                            ) {
                                Ok(new_messages) => {
                                    let newest_message = if new_messages > 0 {
                                        messages.first().map(|message| NotificationMessage {
                                            message_id: message.id,
                                            account_id: message.account_id,
                                            folder: message.folder.clone(),
                                            sender: if message.sender_name.trim().is_empty() {
                                                message.sender_email.clone()
                                            } else {
                                                message.sender_name.clone()
                                            },
                                            subject: message.subject.clone(),
                                        })
                                    } else {
                                        None
                                    };
                                    let mut cache_error = reconciliation_error.clone();
                                    if let Some(account_id) = account.id
                                        && let Err(error) =
                                            database.reapply_pending_actions(account_id)
                                    {
                                        append_error(&mut cache_error, error);
                                    }
                                    if let (Some(account_id), Some(uidvalidity)) =
                                        (account.id, uidvalidity)
                                        && let Err(error) = database.reconcile_folder(
                                            account_id,
                                            "Inbox",
                                            uidvalidity,
                                            &all_uids,
                                        )
                                    {
                                        append_error(&mut cache_error, error);
                                    }
                                    if let Some(folders) = folders {
                                        if let Err(error) = database.upsert_folders(&folders) {
                                            append_error(&mut cache_error, error);
                                        } else if let Some(account_id) = account.id {
                                            let remote_names = folders
                                                .iter()
                                                .map(|folder| folder.remote_name.clone())
                                                .collect::<Vec<_>>();
                                            if let Err(error) = database
                                                .reconcile_folders(account_id, &remote_names)
                                            {
                                                append_error(&mut cache_error, error);
                                            }
                                        }
                                    }
                                    SyncReport {
                                        account_id: account.id,
                                        email: account.email.clone(),
                                        fetched,
                                        new_messages,
                                        newest_message,
                                        skipped_messages,
                                        initial: false,
                                        error: cache_error,
                                    }
                                }
                                Err(error) => SyncReport {
                                    account_id: account.id,
                                    email: account.email.clone(),
                                    fetched,
                                    new_messages: 0,
                                    newest_message: None,
                                    skipped_messages,
                                    initial: false,
                                    error: Some(error.to_string()),
                                },
                            },
                        );
                        break;
                    }
                    Err(error) => {
                        last_error = Some(error.to_string());
                        if attempt < 2 {
                            thread::sleep(Duration::from_secs(1 << attempt));
                        }
                    }
                }
            }
            report.unwrap_or(SyncReport {
                account_id: account.id,
                email: account.email.clone(),
                fetched: 0,
                new_messages: 0,
                newest_message: None,
                skipped_messages: 0,
                initial: false,
                error: last_error,
            })
        }
        Err(error) => SyncReport {
            account_id: account.id,
            email: account.email.clone(),
            fetched: 0,
            new_messages: 0,
            newest_message: None,
            skipped_messages: 0,
            initial: false,
            error: Some(error.to_string()),
        },
    }
}

fn append_error(errors: &mut Option<String>, error: impl ToString) {
    let error = error.to_string();
    match errors {
        Some(existing) => {
            existing.push_str("; ");
            existing.push_str(&error);
        }
        None => *errors = Some(error),
    }
}

/// Runs after a message is handed off to SMTP: records a copy in the IMAP Sent
/// folder when needed, marks the original message `\Answered` on replies, and
/// refreshes the local Sent cache so the sent message is visible right away.
pub fn complete_sent_message(
    account: &Account,
    database: &Database,
    sent: &smtp::SentMessage,
    reply: &ReplyMetadata,
) {
    let orig = reply.reply_to_message_id.and_then(|orig_id| {
        let _ = database.set_answered(orig_id, true);
        database.message(orig_id).ok().flatten()
    });
    let folders = database.load_folders().unwrap_or_default();
    let sent_remote = account
        .id
        .and_then(|account_id| {
            folders
                .iter()
                .find(|folder| {
                    folder.account_id == account_id && folder.kind.eq_ignore_ascii_case("sent")
                })
                .or_else(|| {
                    folders.iter().find(|folder| {
                        folder.account_id == account_id && folder.name.eq_ignore_ascii_case("Sent")
                    })
                })
                .map(|folder| folder.remote_name.clone())
        })
        .unwrap_or_else(|| "Sent".into());
    let reply_target = orig.as_ref().and_then(|message| {
        let remote_uid = message.remote_uid?;
        let remote_folder = imap::remote_name_for(&folders, account.id, &message.folder)?;
        Some(imap::ReplyTarget {
            remote_folder,
            remote_uid,
            uidvalidity: message.uidvalidity,
        })
    });

    match load_imap_auth(account) {
        Ok(imap_auth) => {
            let append_sent = (!imap::smtp_server_auto_saves(&account.outgoing.hostname))
                .then_some((
                    sent_remote.as_str(),
                    sent.raw.as_slice(),
                    sent.message_id.as_str(),
                ));
            match imap::record_sent_message(account, &imap_auth, append_sent, reply_target.as_ref())
            {
                Ok(true) => {}
                Ok(false) => {
                    if let Some(orig) = orig.as_ref() {
                        queue_answered_action(database, account.id, orig);
                    }
                }
                Err(error) => {
                    eprintln!(
                        "omarchy-mail: sent via SMTP but post-send IMAP update failed for {}: {error}",
                        account.email
                    );
                    if reply_target.is_some()
                        && let Some(orig) = orig.as_ref()
                    {
                        queue_answered_action(database, account.id, orig);
                    }
                }
            }
            if let Err(error) =
                sync_folder_once(account, &imap_auth, database, &sent_remote, "Sent", 100)
            {
                eprintln!(
                    "omarchy-mail: sent via SMTP but Sent sync failed for {}: {error}",
                    account.email
                );
            }
        }
        Err(error) => {
            eprintln!(
                "omarchy-mail: sent via SMTP but could not load IMAP credentials for {}: {error}",
                account.email
            );
            if reply_target.is_some()
                && let Some(orig) = orig.as_ref()
            {
                queue_answered_action(database, account.id, orig);
            }
        }
    }
}

fn queue_answered_action(database: &Database, account_id: Option<i64>, orig: &Message) {
    let payload = json!({
        "value": true,
        "folder": orig.folder,
    })
    .to_string();
    let _ = database.queue_action(account_id, Some(orig.id), "answered", &payload);
}

fn sync_folder_once(
    account: &Account,
    auth: &credentials::AuthMaterial,
    database: &Database,
    remote_name: &str,
    local_name: &str,
    limit: usize,
) -> Result<(usize, usize, usize), String> {
    let known = database
        .known_remote_uids(account.id, local_name)
        .unwrap_or_default();
    let mut snapshot = None;
    let mut last_error = None;
    for attempt in 0..3 {
        match imap::sync_folder(account, auth, remote_name, local_name, limit, &known) {
            Ok(result) => {
                snapshot = Some(result);
                break;
            }
            Err(error) => {
                last_error = Some(error.to_string());
                if attempt < 2 {
                    thread::sleep(Duration::from_secs(1 << attempt));
                }
            }
        }
    }
    let snapshot =
        snapshot.ok_or_else(|| last_error.unwrap_or_else(|| "unknown folder error".into()))?;
    let fetched = snapshot.messages.len();
    let skipped_messages = snapshot.skipped_messages;
    let new_messages = database
        .save_sync(
            &snapshot.messages,
            account.id,
            local_name,
            snapshot.uidvalidity,
            &snapshot.flags,
        )
        .map_err(|error| error.to_string())?;
    if let Some(account_id) = account.id {
        if let Some(uidvalidity) = snapshot.uidvalidity {
            database
                .reconcile_folder(account_id, local_name, uidvalidity, &snapshot.all_uids)
                .map_err(|error| error.to_string())?;
        }
        database
            .reapply_pending_actions(account_id)
            .map_err(|error| error.to_string())?;
    }
    Ok((fetched, new_messages, skipped_messages))
}

fn sync_standard_folders(
    account: &Account,
    auth: &credentials::AuthMaterial,
    database: &Database,
) -> Result<(usize, usize, usize), String> {
    let Some(account_id) = account.id else {
        return Ok((0, 0, 0));
    };
    let folders = database
        .load_folders()
        .map_err(|error| format!("Could not load mailboxes: {error}"))?;
    let standard = folders
        .into_iter()
        .filter(|folder| {
            folder.account_id == account_id
                && folder.kind != "custom"
                && !folder.name.eq_ignore_ascii_case("Inbox")
        })
        .collect::<Vec<_>>();

    let mut fetched_total = 0;
    let mut new_total = 0;
    let mut skipped_total = 0;
    let mut errors = Vec::new();
    for folder in standard {
        match sync_folder_once(
            account,
            auth,
            database,
            &folder.remote_name,
            &folder.name,
            100,
        ) {
            Ok((fetched, new_messages, skipped_messages)) => {
                fetched_total += fetched;
                new_total += new_messages;
                skipped_total += skipped_messages;
            }
            Err(error) => errors.push(format!("{}: {error}", folder.name)),
        }
    }
    if errors.is_empty() {
        Ok((fetched_total, new_total, skipped_total))
    } else {
        Err(format!(
            "Some mailboxes could not sync: {}",
            errors.join(" · ")
        ))
    }
}

fn reconcile_pending_actions(
    account: &Account,
    auth: &credentials::AuthMaterial,
    database: &Database,
) -> Option<String> {
    let Some(account_id) = account.id else {
        return None;
    };
    let actions = match database.pending_actions(account_id) {
        Ok(actions) => actions,
        Err(error) => return Some(format!("Could not load queued mail changes: {error}")),
    };
    if actions.is_empty() {
        return None;
    }
    let folders = match database.load_folders() {
        Ok(folders) => folders,
        Err(error) => return Some(format!("Could not load mailboxes: {error}")),
    };
    match imap::reconcile_actions(account, auth, &actions, &folders) {
        Ok(applied) => {
            for action_id in applied {
                if let Err(error) = database.delete_pending_action(action_id) {
                    return Some(format!("Could not clear queued mail change: {error}"));
                }
            }
            None
        }
        Err(error) => Some(format!("Queued mail changes will retry: {error}")),
    }
}

pub fn spawn_folder_sync(
    account: Account,
    database: Database,
    remote_name: String,
    local_name: String,
    sender: async_channel::Sender<FolderSyncReport>,
) {
    thread::spawn(move || {
        let report = match load_imap_auth(&account) {
            Ok(auth) => {
                match sync_folder_once(&account, &auth, &database, &remote_name, &local_name, 250) {
                    Ok((fetched, new_messages, skipped_messages)) => FolderSyncReport {
                        account_id: account.id,
                        email: account.email,
                        folder: local_name,
                        fetched,
                        new_messages,
                        skipped_messages,
                        error: None,
                    },
                    Err(error) => FolderSyncReport {
                        account_id: account.id,
                        email: account.email,
                        folder: local_name,
                        fetched: 0,
                        new_messages: 0,
                        skipped_messages: 0,
                        error: Some(error),
                    },
                }
            }
            Err(error) => FolderSyncReport {
                account_id: account.id,
                email: account.email,
                folder: local_name,
                fetched: 0,
                new_messages: 0,
                skipped_messages: 0,
                error: Some(error.to_string()),
            },
        };
        let _ = sender.send_blocking(report);
    });
}

/// Re-fetches a cached message on a worker thread. This is intentionally a
/// complete-message fetch: MIME parsing and attachment caching stay in the
/// same trusted path as normal synchronisation, and the UI only receives the
/// resulting safe local model.
pub fn spawn_message_fetch(
    account: Account,
    database: Database,
    message: Message,
    remote_name: String,
    sender: async_channel::Sender<MessageFetchReport>,
) {
    thread::spawn(move || {
        let report = match (
            message.remote_uid,
            message.uidvalidity,
            load_imap_auth(&account),
        ) {
            (Some(remote_uid), uidvalidity, Ok(auth)) => {
                match imap::fetch_message(
                    &account,
                    &auth,
                    &remote_name,
                    &message.folder,
                    remote_uid,
                    uidvalidity,
                ) {
                    Ok(Some(fetched)) => match database.upsert_messages(&[fetched.clone()]) {
                        Ok(_) => MessageFetchReport {
                            message: Some(fetched),
                            error: None,
                        },
                        Err(error) => MessageFetchReport {
                            message: None,
                            error: Some(error.to_string()),
                        },
                    },
                    Ok(None) => MessageFetchReport {
                        message: None,
                        error: Some("The message is no longer available on the server.".into()),
                    },
                    Err(error) => MessageFetchReport {
                        message: None,
                        error: Some(error.to_string()),
                    },
                }
            }
            (None, _, _) => MessageFetchReport {
                message: None,
                error: Some("This message has no remote copy to download from.".into()),
            },
            (_, _, Err(error)) => MessageFetchReport {
                message: None,
                error: Some(error),
            },
        };
        let _ = sender.send_blocking(report);
    });
}
