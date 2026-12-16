//! Commands available to the macOS app. Each takes the request object and
//! returns JSON. Background sync reports are pushed with `crate::emit`.
use crate::emit;
use chrono::{DateTime, Utc};
use omarchy_mail_core::{
    backup,
    database::Database,
    mail,
    models::{Account, AttachmentInfo, CalendarEvent, Message, ReplyMetadata, TodoItem},
    planner, preferences,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

type Result<T> = std::result::Result<T, String>;

struct Monitors {
    stops: HashMap<i64, Arc<AtomicBool>>,
    sync_sender: async_channel::Sender<mail::sync::SyncReport>,
    outbox_sender: async_channel::Sender<mail::sync::OutboxReport>,
}

static MONITORS: OnceLock<Mutex<Monitors>> = OnceLock::new();

type PendingSignIns = (u64, HashMap<u64, mail::oauth::AuthorizationRequest>);
static OAUTH: OnceLock<Mutex<PendingSignIns>> = OnceLock::new();

fn oauth_requests() -> &'static Mutex<PendingSignIns> {
    OAUTH.get_or_init(|| Mutex::new((0, HashMap::new())))
}

fn monitors() -> &'static Mutex<Monitors> {
    MONITORS.get_or_init(|| {
        let (sync_sender, sync_receiver) = async_channel::unbounded::<mail::sync::SyncReport>();
        let (outbox_sender, outbox_receiver) =
            async_channel::unbounded::<mail::sync::OutboxReport>();
        std::thread::spawn(move || {
            while let Ok(report) = sync_receiver.recv_blocking() {
                emit(json!({
                    "event": "sync",
                    "account_id": report.account_id,
                    "email": report.email,
                    "fetched": report.fetched,
                    "new_messages": report.new_messages,
                    "initial": report.initial,
                    "error": report.error,
                    "newest": report.newest_message.map(|m| json!({
                        "message_id": m.message_id, "sender": m.sender, "subject": m.subject,
                    })),
                }));
            }
        });
        std::thread::spawn(move || {
            while let Ok(report) = outbox_receiver.recv_blocking() {
                emit(json!({
                    "event": "outbox", "email": report.email, "sent": report.sent,
                    "remaining": report.remaining, "error": report.error,
                }));
            }
        });
        Mutex::new(Monitors {
            stops: HashMap::new(),
            sync_sender,
            outbox_sender,
        })
    })
}

fn database() -> Result<Database> {
    Database::open_default().map_err(|error| format!("Couldn’t open the mail database: {error}"))
}

fn arg<'a>(request: &'a Value, name: &str) -> Result<&'a Value> {
    request
        .get(name)
        .filter(|value| !value.is_null())
        .ok_or_else(|| format!("missing {name}"))
}

fn arg_i64(request: &Value, name: &str) -> Result<i64> {
    arg(request, name)?
        .as_i64()
        .ok_or_else(|| format!("{name} must be a number"))
}

fn arg_str<'a>(request: &'a Value, name: &str) -> Result<&'a str> {
    arg(request, name)?
        .as_str()
        .ok_or_else(|| format!("{name} must be text"))
}

fn parse<T: serde::de::DeserializeOwned>(value: &Value, name: &str) -> Result<T> {
    serde_json::from_value(value.clone()).map_err(|error| format!("invalid {name}: {error}"))
}

fn to_json(value: impl serde::Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

/// A message without its (possibly large) bodies, for lists.
fn summary(message: &Message) -> Value {
    let mut value = serde_json::to_value(message).unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.remove("body");
        object.remove("body_html");
    }
    value
}

fn account(database: &Database, id: i64) -> Result<Account> {
    database
        .load_accounts()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|account| account.id == Some(id))
        .ok_or_else(|| "That account no longer exists.".to_string())
}

fn load_outbox_message(database: &Database, send_id: i64, ui_id: i64) -> Result<Option<Message>> {
    let Some(send) = database
        .pending_sends(None)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|send| send.id == send_id)
    else {
        return Ok(None);
    };
    let sender = account(database, send.account_id).ok();
    let mut recipients = send.to.clone();
    if !send.cc.is_empty() {
        recipients.push_str(&format!("\nCc: {}", send.cc.join(", ")));
    }
    if !send.bcc.is_empty() {
        recipients.push_str(&format!("\nBcc: {}", send.bcc.join(", ")));
    }
    let attachments = send
        .attachments
        .iter()
        .map(|attachment| AttachmentInfo {
            filename: attachment.filename.clone(),
            content_type: "application/octet-stream".into(),
            size: std::fs::metadata(&attachment.path)
                .map(|metadata| metadata.len())
                .unwrap_or_default(),
            cache_path: attachment.path.clone(),
            content_id: None,
        })
        .collect::<Vec<_>>();
    Ok(Some(Message {
        id: ui_id,
        account_id: Some(send.account_id),
        folder: "Outbox".into(),
        remote_uid: None,
        uidvalidity: None,
        message_id: None,
        thread_key: Some(format!("outbox:{send_id}")),
        sender_name: sender
            .as_ref()
            .map(|a| a.display_name.clone())
            .unwrap_or_default(),
        sender_email: sender.map(|a| a.email).unwrap_or_default(),
        recipients,
        subject: if send.subject.trim().is_empty() {
            "(no subject)".into()
        } else {
            send.subject
        },
        preview: String::new(),
        body: send.body,
        body_html: send.body_html,
        received_at: send.created_at,
        unread: false,
        starred: false,
        answered: false,
        has_attachments: !attachments.is_empty(),
        attachments,
        thread_size: 1,
        list_unsubscribe: None,
        list_unsubscribe_one_click: false,
    }))
}

pub fn call(request: Value) -> Result<Value> {
    let command = arg_str(&request, "command")?.to_string();
    match command.as_str() {
        "info" => {
            let database = database()?;
            Ok(json!({
                "version": env!("CARGO_PKG_VERSION"),
                "data_dir": omarchy_mail_core::paths::data_dir(),
                "accounts": database.load_accounts().map(|a| a.len()).unwrap_or_default(),
            }))
        }
        "demo.seed" => {
            // Sample data for screenshots and UI tests; refused for real data.
            if std::env::var_os("OMARCHY_MAIL_HOME").is_none() {
                return Err("Sample data is only available with OMARCHY_MAIL_HOME set.".into());
            }
            let database = database()?;
            let mut account = Account::new("jim@example.com", "Jim Clarke");
            account.enabled = false;
            let account_id = database.save_account(&account).map_err(|e| e.to_string())?;
            let mut messages = Message::demo_messages();
            let base = Utc::now();
            for (index, message) in messages.iter_mut().enumerate() {
                message.account_id = Some(account_id);
                message.folder = "Inbox".into();
                message.body_html = None;
                message.received_at =
                    (base - chrono::Duration::hours(index as i64 * 7)).to_rfc3339();
            }
            database
                .upsert_messages(&messages)
                .map_err(|e| e.to_string())?;
            let today = chrono::Local::now().date_naive();
            for (offset, title, time) in [
                (0, "Dentist", "09:30"),
                (2, "Quarterly review", "14:00"),
                (5, "Dinner with Ann", "19:00"),
            ] {
                let day = today + chrono::Duration::days(offset);
                let starts = format!("{} {time}", day.format("%Y-%m-%d"));
                let ends = format!(
                    "{} {}",
                    day.format("%Y-%m-%d"),
                    if time == "19:00" { "21:00" } else { "10:30" }
                );
                database
                    .create_calendar_event(&CalendarEvent {
                        id: 0,
                        title: title.into(),
                        notes: String::new(),
                        starts_at: starts,
                        ends_at: ends,
                        location: String::new(),
                        message_id: None,
                    })
                    .map_err(|e| e.to_string())?;
            }
            for title in ["Renew car insurance", "Book holiday flights"] {
                database
                    .create_todo_item(&TodoItem {
                        id: 0,
                        title: title.into(),
                        notes: String::new(),
                        due_at: None,
                        completed: false,
                        message_id: None,
                    })
                    .map_err(|e| e.to_string())?;
            }
            Ok(json!(messages.len()))
        }
        "events.test" => {
            // Sends a test event from a background thread, as sync reports are.
            std::thread::spawn(|| emit(json!({"event": "test"})))
                .join()
                .map_err(|_| "event thread failed")?;
            Ok(json!(true))
        }
        "restore.apply_pending" => backup::apply_pending_restore(&backup::Locations::current())
            .map(|notice| json!(notice))
            .map_err(|e| e.to_string()),

        // ------------------------------------------------------------ mail
        "accounts.list" => to_json(database()?.load_accounts().map_err(|e| e.to_string())?),
        "accounts.discover" => {
            let email = arg_str(&request, "email")?;
            let (imap_host, imap_port, smtp_host, smtp_port) = mail::discover_servers(email);
            let oauth = mail::oauth::provider_for_email(email).map(|provider| provider.label());
            Ok(
                json!({"imap_host": imap_host, "imap_port": imap_port, "smtp_host": smtp_host,
                      "smtp_port": smtp_port, "oauth_provider": oauth}),
            )
        }
        "accounts.save" => {
            let database = database()?;
            let account: Account = parse(arg(&request, "account")?, "account")?;
            if !mail::valid_email(&account.email) {
                return Err("Enter a valid email address.".into());
            }
            // Blank secrets keep whatever is already in the keychain.
            for (protocol, method, field) in [
                ("imap", &account.incoming.auth, "imap_secret"),
                ("smtp", &account.outgoing.auth, "smtp_secret"),
            ] {
                if let Some(secret) = request
                    .get(field)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    mail::credentials::store_auth_material(
                        &account.email,
                        protocol,
                        method,
                        secret,
                    )
                    .map_err(|error| {
                        format!("Couldn’t save the {protocol} password in the keychain: {error}")
                    })?;
                }
            }
            Ok(json!(
                database.save_account(&account).map_err(|e| e.to_string())?
            ))
        }
        "accounts.delete" => {
            let database = database()?;
            let id = arg_i64(&request, "id")?;
            let account = account(&database, id)?;
            if let Ok(mut monitors) = monitors().lock()
                && let Some(stop) = monitors.stops.remove(&id)
            {
                stop.store(true, Ordering::Relaxed);
            }
            database.delete_account(id).map_err(|e| e.to_string())?;
            for protocol in ["imap", "smtp"] {
                let _ = mail::credentials::delete_auth_materials(&account.email, protocol);
            }
            Ok(json!(true))
        }
        "accounts.test" => {
            let account: Account = parse(arg(&request, "account")?, "account")?;
            let auth = match request
                .get("imap_secret")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(secret) => match account.incoming.auth {
                    omarchy_mail_core::models::AuthMethod::Password => {
                        mail::credentials::AuthMaterial::Password(secret.into())
                    }
                    omarchy_mail_core::models::AuthMethod::OAuth2 => {
                        mail::credentials::AuthMaterial::OAuth2AccessToken(secret.into())
                    }
                },
                None => mail::credentials::load_auth_material(
                    &account.email,
                    "imap",
                    &account.incoming.auth,
                )
                .map_err(|error| {
                    mail::credentials::friendly_load_error("IMAP", &account.incoming.auth, &error)
                })?,
            };
            mail::imap::test_connection(&account, &auth).map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "oauth.begin" => {
            let email = arg_str(&request, "email")?;
            let authorization = match request.get("scope").and_then(Value::as_str) {
                Some("google-calendar") => mail::oauth::begin_with_scope(
                    mail::oauth::Provider::Google,
                    mail::oauth::GOOGLE_CALENDAR_SCOPE,
                    email,
                    true,
                ),
                _ => mail::oauth::begin(email),
            }
            .map_err(|e| e.to_string())?;
            let url = authorization.authorization_url.clone();
            let handle = oauth_requests()
                .lock()
                .map(|mut pending| {
                    let handle = pending.0 + 1;
                    pending.0 = handle;
                    pending.1.insert(handle, authorization);
                    handle
                })
                .map_err(|_| "sign-in state unavailable")?;
            Ok(json!({"url": url, "handle": handle}))
        }
        "oauth.complete" => {
            // Waits (up to five minutes) for the browser to return.
            let handle = arg_i64(&request, "handle")? as u64;
            let authorization = oauth_requests()
                .lock()
                .map_err(|_| "sign-in state unavailable")?
                .1
                .remove(&handle)
                .ok_or("That sign-in has expired; start again.")?;
            let tokens = mail::oauth::complete(authorization)
                .map_err(|e| format!("Browser sign-in failed: {e}"))?;
            let email = arg_str(&request, "email")?;
            let protocols = request
                .get("protocols")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_else(|| vec!["imap".into(), "smtp".into()]);
            for protocol in protocols {
                mail::credentials::store_oauth2_tokens(email, &protocol, &tokens)
                    .map_err(|e| e.to_string())?;
            }
            Ok(json!(true))
        }
        "folders.list" => to_json(database()?.load_folders().map_err(|e| e.to_string())?),
        "messages.page" => {
            let database = database()?;
            let account_id = request.get("account_id").and_then(Value::as_i64);
            let folder = request.get("folder").and_then(Value::as_str);
            let starred = request
                .get("starred")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let offset = request.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let limit = request
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100)
                .min(500) as usize;
            let flag = |name: &str| request.get(name).and_then(Value::as_bool).unwrap_or(false);
            let filter = omarchy_mail_core::database::MessageFilter {
                starred,
                unread: flag("unread"),
                attachments: flag("attachments"),
            };
            let messages = database
                .list_messages_matching(account_id, folder, filter, limit, offset)
                .map_err(|e| e.to_string())?;
            Ok(Value::Array(messages.iter().map(summary).collect()))
        }
        "messages.search" => {
            let limit = request
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100)
                .min(500) as usize;
            let messages = database()?
                .search_messages_page(arg_str(&request, "query")?, limit, 0)
                .map_err(|e| e.to_string())?;
            Ok(Value::Array(messages.iter().map(summary).collect()))
        }
        "message.get" => to_json(
            database()?
                .message(arg_i64(&request, "id")?)
                .map_err(|e| e.to_string())?,
        ),
        "message.html" => {
            let message = database()?
                .message(arg_i64(&request, "id")?)
                .map_err(|e| e.to_string())?
                .ok_or("That message is no longer cached.")?;
            let allow = request
                .get("allow_remote")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let foreground = request
                .get("foreground")
                .and_then(Value::as_str)
                .unwrap_or("#1c1c1e");
            let html = message
                .body_html
                .as_deref()
                .ok_or("This message has no HTML part.")?;
            let background = request.get("background").and_then(Value::as_str);
            Ok(json!({
                "html": mail::mime::prepare_html_for_webview(html, &message.attachments, allow, foreground, background),
                "has_remote_images": !mail::mime::remote_image_urls(html).is_empty(),
            }))
        }
        "message.print_html" => {
            let database = database()?;
            let id = arg_i64(&request, "id")?;
            let outbox = request
                .get("outbox")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let allow = request
                .get("allow_remote")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let date_text = request
                .get("date_text")
                .and_then(Value::as_str)
                .unwrap_or("");
            let message = if outbox {
                let send_id = if id < 0 {
                    id.checked_neg().ok_or("Message not found.")?
                } else {
                    id
                };
                load_outbox_message(&database, send_id, -send_id)?
                    .ok_or("That message has already been sent.")?
            } else if let Some(message) = database.message(id).map_err(|e| e.to_string())? {
                message
            } else if id < 0 {
                let send_id = id.checked_neg().ok_or("Message not found.")?;
                load_outbox_message(&database, send_id, id)?
                    .ok_or("That message is no longer cached.")?
            } else {
                return Err("That message is no longer cached.".into());
            };
            Ok(json!({
                "html": mail::mime::prepare_message_for_print(&message, allow, date_text),
                "job_title": mail::mime::print_job_title(&message.subject),
            }))
        }
        "message.flag" => {
            let database = database()?;
            let id = arg_i64(&request, "id")?;
            let message = database
                .message(id)
                .map_err(|e| e.to_string())?
                .ok_or("Message not found.")?;
            let (kind, value) = if let Some(unread) = request.get("unread").and_then(Value::as_bool)
            {
                database.set_unread(id, unread).map_err(|e| e.to_string())?;
                ("read", unread)
            } else {
                let starred = arg(&request, "starred")?
                    .as_bool()
                    .ok_or("starred must be true or false")?;
                database
                    .set_starred(id, starred)
                    .map_err(|e| e.to_string())?;
                ("star", starred)
            };
            if message.account_id.is_some() {
                database
                    .queue_action(
                        message.account_id,
                        Some(id),
                        kind,
                        &json!({"value": value, "folder": message.folder}).to_string(),
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(json!(true))
        }
        "message.move" => {
            let database = database()?;
            let id = arg_i64(&request, "id")?;
            let message = database
                .message(id)
                .map_err(|e| e.to_string())?
                .ok_or("Message not found.")?;
            let account_id = message
                .account_id
                .ok_or("This message is not linked to an account.")?;
            database
                .move_message_and_queue_action(
                    account_id,
                    id,
                    &message.folder,
                    arg_str(&request, "target")?,
                )
                .map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "message.undo_move" => {
            // Puts a moved message back while its move is still queued; false
            // once the move has reached the server.
            let database = database()?;
            let id = arg_i64(&request, "id")?;
            let message = database
                .message(id)
                .map_err(|e| e.to_string())?
                .ok_or("Message not found.")?;
            let account_id = message
                .account_id
                .ok_or("This message is not linked to an account.")?;
            let undone = database
                .undo_pending_move(
                    account_id,
                    id,
                    arg_str(&request, "source")?,
                    &message.folder,
                )
                .map_err(|e| e.to_string())?;
            Ok(json!(undone))
        }
        "message.fetch" => {
            // Re-downloads a message whose cached attachment files were removed.
            let database = database()?;
            let message = database
                .message(arg_i64(&request, "id")?)
                .map_err(|e| e.to_string())?
                .ok_or("Message not found.")?;
            let account = account(
                &database,
                message
                    .account_id
                    .ok_or("This message is not linked to an account.")?,
            )?;
            let folders = database.load_folders().map_err(|e| e.to_string())?;
            let remote = mail::imap::remote_name_for(&folders, account.id, &message.folder)
                .ok_or("Unknown folder.")?;
            let (sender, receiver) = async_channel::bounded(1);
            mail::sync::spawn_message_fetch(account, database, message, remote, sender);
            let report = receiver.recv_blocking().map_err(|_| "Download stopped.")?;
            match (report.error, report.message) {
                (Some(error), _) => Err(error),
                (None, Some(message)) => to_json(&message),
                (None, None) => Err("The message is no longer on the server.".into()),
            }
        }
        "secrets.store" => {
            mail::credentials::store_password(
                arg_str(&request, "account")?,
                arg_str(&request, "slot")?,
                arg_str(&request, "value")?,
            )
            .map_err(|e| format!("Couldn’t save to the keychain: {e}"))?;
            Ok(json!(true))
        }
        "google.discover" => {
            let token =
                omarchy_mail_core::google_calendar::access_token(arg_str(&request, "email")?)?;
            let tasks = request
                .get("tasks")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let found = if tasks {
                omarchy_mail_core::google_tasks::discover(&token)?
            } else {
                omarchy_mail_core::google_calendar::discover(&token)?
            };
            Ok(Value::Array(
                found
                    .into_iter()
                    .map(|c| json!({"id": c.url, "name": c.name}))
                    .collect(),
            ))
        }
        "reminders.claim" => Ok(json!(
            database()?
                .claim_reminder(arg_str(&request, "key")?)
                .map_err(|e| e.to_string())?
        )),
        "calendar.engine" => omarchy_mail_core::calendar::handle(arg(&request, "request")?.clone()),
        "unread.count" => {
            let count = database()?
                .unread_count(
                    request.get("account_id").and_then(Value::as_i64),
                    arg_str(&request, "folder")?,
                )
                .map_err(|e| e.to_string())?;
            Ok(json!(count))
        }
        "contacts.list" => {
            let limit = request.get("limit").and_then(Value::as_u64).unwrap_or(2000) as usize;
            let contacts = database()?.contacts().map_err(|e| e.to_string())?;
            Ok(Value::Array(
                contacts
                    .into_iter()
                    .take(limit)
                    .map(|c| json!({"name": c.name, "email": c.email}))
                    .collect(),
            ))
        }

        // ------------------------------------------------------------ sync
        "sync.start" => {
            let database = database()?;
            let mut monitors = monitors().lock().map_err(|_| "sync state unavailable")?;
            let mut started = 0;
            for account in database.load_accounts().map_err(|e| e.to_string())? {
                let Some(id) = account.id.filter(|_| account.enabled) else {
                    continue;
                };
                if monitors.stops.contains_key(&id) {
                    continue;
                }
                let stop = Arc::new(AtomicBool::new(false));
                monitors.stops.insert(id, stop.clone());
                mail::sync::spawn_account_monitor(
                    account.clone(),
                    database.clone(),
                    monitors.sync_sender.clone(),
                    stop.clone(),
                );
                mail::sync::spawn_outbox_monitor(
                    account,
                    database.clone(),
                    monitors.outbox_sender.clone(),
                    stop,
                );
                started += 1;
            }
            Ok(json!(started))
        }
        "sync.stop" => {
            let mut monitors = monitors().lock().map_err(|_| "sync state unavailable")?;
            for (_, stop) in monitors.stops.drain() {
                stop.store(true, Ordering::Relaxed);
            }
            Ok(json!(true))
        }
        "sync.folder" => {
            let database = database()?;
            let account = account(&database, arg_i64(&request, "account_id")?)?;
            let folder = arg_str(&request, "folder")?.to_string();
            let folders = database.load_folders().map_err(|e| e.to_string())?;
            let remote = mail::imap::remote_name_for(&folders, account.id, &folder)
                .ok_or("Unknown folder.")?;
            let (sender, receiver) = async_channel::bounded(1);
            mail::sync::spawn_folder_sync(account, database, remote, folder, sender);
            let report = receiver
                .recv_blocking()
                .map_err(|_| "Folder sync stopped.")?;
            match report.error {
                Some(error) => Err(error),
                None => Ok(json!({"fetched": report.fetched, "new_messages": report.new_messages})),
            }
        }
        "sync.check" => {
            // Checks one folder on every enabled account (or one account) now,
            // in parallel, and reports each result.
            let database = database()?;
            let folder = request
                .get("folder")
                .and_then(Value::as_str)
                .unwrap_or("Inbox")
                .to_string();
            let only = request.get("account_id").and_then(Value::as_i64);
            let folders = database.load_folders().map_err(|e| e.to_string())?;
            let (sender, receiver) = async_channel::unbounded();
            let mut started = Vec::new();
            for account in database.load_accounts().map_err(|e| e.to_string())? {
                if !account.enabled || only.is_some_and(|id| account.id != Some(id)) {
                    continue;
                }
                let Some(remote) = mail::imap::remote_name_for(&folders, account.id, &folder)
                else {
                    continue;
                };
                started.push(account.email.clone());
                mail::sync::spawn_folder_sync(
                    account,
                    database.clone(),
                    remote,
                    folder.clone(),
                    sender.clone(),
                );
            }
            drop(sender);
            let mut results = Vec::new();
            while let Ok(report) = receiver.recv_blocking() {
                results.push(json!({"email": report.email, "fetched": report.fetched,
                                    "new_messages": report.new_messages, "error": report.error}));
            }
            Ok(json!({"accounts": started.len(), "results": results}))
        }
        "fetch.unread" => {
            let database = database()?;
            let folder = request
                .get("folder")
                .and_then(Value::as_str)
                .unwrap_or("Inbox");
            let only = request.get("account_id").and_then(Value::as_i64);
            let folders = database.load_folders().map_err(|e| e.to_string())?;
            let (mut fetched, mut errors) = (0, Vec::new());
            for account in database.load_accounts().map_err(|e| e.to_string())? {
                if !account.enabled || only.is_some_and(|id| account.id != Some(id)) {
                    continue;
                }
                let Some(remote) = mail::imap::remote_name_for(&folders, account.id, folder) else {
                    continue;
                };
                let result = mail::credentials::load_auth_material(
                    &account.email,
                    "imap",
                    &account.incoming.auth,
                )
                .map_err(|error| {
                    mail::credentials::friendly_load_error("IMAP", &account.incoming.auth, &error)
                })
                .and_then(|auth| {
                    mail::imap::fetch_unread(&account, &auth, &remote, folder, 200)
                        .map_err(|e| e.to_string())
                })
                .and_then(|messages| {
                    fetched += messages.len();
                    database
                        .upsert_messages(&messages)
                        .map_err(|e| e.to_string())
                });
                if let Err(error) = result {
                    errors.push(format!("{}: {error}", account.email));
                }
            }
            Ok(json!({"fetched": fetched, "errors": errors}))
        }
        "folders.create" | "folders.rename" | "folders.delete" => {
            // The server changes first; the local cache follows only on success.
            let database = database()?;
            let account = account(&database, arg_i64(&request, "account_id")?)?;
            let account_id = account.id.unwrap_or_default();
            let folders = database.load_folders().map_err(|e| e.to_string())?;
            let clean_name = |name: &str| -> Result<String> {
                let name = name.trim();
                if name.is_empty()
                    || name.contains(['/', '\\', '"', '\r', '\n', '*', '%'])
                    || name.chars().count() > 100
                {
                    return Err("Use a folder name without / \\ \" * or %.".into());
                }
                Ok(name.to_string())
            };
            let existing = |remote: &str| -> Result<omarchy_mail_core::models::MailFolder> {
                let folder = folders
                    .iter()
                    .find(|f| f.account_id == account_id && f.remote_name == remote)
                    .cloned()
                    .ok_or("That folder no longer exists.")?;
                if folder.kind != "custom" {
                    return Err("Standard folders such as Inbox, Sent and Trash can’t be renamed or deleted.".into());
                }
                Ok(folder)
            };
            // Validate before touching the network.
            let plan = match command.as_str() {
                "folders.create" => {
                    let name = clean_name(arg_str(&request, "name")?)?;
                    if folders
                        .iter()
                        .any(|f| f.account_id == account_id && f.name.eq_ignore_ascii_case(&name))
                    {
                        return Err("A folder with that name already exists.".into());
                    }
                    (None, Some(name))
                }
                "folders.rename" => (
                    Some(existing(arg_str(&request, "remote_name")?)?),
                    Some(clean_name(arg_str(&request, "name")?)?),
                ),
                _ => (Some(existing(arg_str(&request, "remote_name")?)?), None),
            };
            let auth = mail::credentials::load_auth_material(
                &account.email,
                "imap",
                &account.incoming.auth,
            )
            .map_err(|error| {
                mail::credentials::friendly_load_error("IMAP", &account.incoming.auth, &error)
            })?;
            match plan {
                (None, Some(name)) => {
                    mail::imap::create_folder(&account, &auth, &name).map_err(|e| e.to_string())?;
                    database
                        .create_folder(&omarchy_mail_core::models::MailFolder {
                            account_id,
                            name: name.clone(),
                            remote_name: name,
                            kind: "custom".into(),
                            unread_count: 0,
                        })
                        .map_err(|e| e.to_string())?;
                }
                (Some(folder), Some(name)) => {
                    let remote = folder
                        .remote_name
                        .rsplit_once('/')
                        .map(|(parent, _)| format!("{parent}/{name}"))
                        .unwrap_or_else(|| name.clone());
                    mail::imap::rename_folder(&account, &auth, &folder.remote_name, &remote)
                        .map_err(|e| e.to_string())?;
                    database
                        .rename_folder(account_id, &folder.remote_name, &name, &remote)
                        .map_err(|e| e.to_string())?;
                }
                (Some(folder), None) => {
                    mail::imap::delete_folder(&account, &auth, &folder.remote_name)
                        .map_err(|e| e.to_string())?;
                    database
                        .delete_folder(account_id, &folder.remote_name, &folder.name)
                        .map_err(|e| e.to_string())?;
                }
                (None, None) => {}
            }
            Ok(json!(true))
        }
        "trash.empty" => {
            // Permanently deletes Trash on the server, after finishing queued moves.
            let database = database()?;
            let only = request.get("account_id").and_then(Value::as_i64);
            let folders = database.load_folders().map_err(|e| e.to_string())?;
            let (mut emptied, mut errors) = (0, Vec::new());
            for account in database.load_accounts().map_err(|e| e.to_string())? {
                let Some(account_id) = account.id.filter(|_| account.enabled) else {
                    continue;
                };
                if only.is_some_and(|id| id != account_id) {
                    continue;
                }
                let result = mail::sync::empty_trash(&account, &database, &folders);
                match result {
                    Ok(()) => emptied += 1,
                    Err(error) => errors.push(format!("{}: {error}", account.email)),
                }
            }
            Ok(json!({"emptied": emptied, "errors": errors}))
        }
        "spam.delete_all" => {
            // Permanently deletes every message in Spam across enabled accounts.
            let database = database()?;
            let folders = database.load_folders().map_err(|e| e.to_string())?;
            let (mut emptied, mut errors) = (0, Vec::new());
            for account in database.load_accounts().map_err(|e| e.to_string())? {
                if !account.enabled {
                    continue;
                }
                match mail::sync::delete_all_spam(&account, &database, &folders) {
                    Ok(()) => emptied += 1,
                    Err(error) => errors.push(format!("{}: {error}", account.email)),
                }
            }
            Ok(json!({"emptied": emptied, "errors": errors}))
        }
        "outbox.discard" => {
            let database = database()?;
            if let Some(send) =
                mail::sync::cancel_pending_send(&database, arg_i64(&request, "id")?)?
            {
                mail::outbox::remove_staged_files(&send);
            }
            Ok(json!(true))
        }
        "search.server" => {
            let database = database()?;
            let query = arg_str(&request, "query")?;
            let folder = request
                .get("folder")
                .and_then(Value::as_str)
                .unwrap_or("Inbox");
            let only = request.get("account_id").and_then(Value::as_i64);
            let folders = database.load_folders().map_err(|e| e.to_string())?;
            let (mut found, mut errors) = (0, Vec::new());
            for account in database.load_accounts().map_err(|e| e.to_string())? {
                if !account.enabled || only.is_some_and(|id| account.id != Some(id)) {
                    continue;
                }
                let Some(remote) = mail::imap::remote_name_for(&folders, account.id, folder) else {
                    continue;
                };
                let result = mail::credentials::load_auth_material(
                    &account.email,
                    "imap",
                    &account.incoming.auth,
                )
                .map_err(|error| {
                    mail::credentials::friendly_load_error("IMAP", &account.incoming.auth, &error)
                })
                .and_then(|auth| {
                    mail::imap::search_folder(&account, &auth, &remote, folder, query, 50)
                        .map_err(|e| e.to_string())
                })
                .and_then(|messages| {
                    found += messages.len();
                    database
                        .upsert_messages(&messages)
                        .map_err(|e| e.to_string())
                });
                if let Err(error) = result {
                    errors.push(format!("{}: {error}", account.email));
                }
            }
            Ok(json!({"found": found, "errors": errors}))
        }

        // ------------------------------------------------------------ sending
        "send.queue" => {
            let database = database()?;
            let account_id = arg_i64(&request, "account_id")?;
            let to = arg_str(&request, "to")?;
            mail::validate_recipients(to)?;
            let list = |name: &str| -> Result<Vec<String>> {
                let text = request.get(name).and_then(Value::as_str).unwrap_or("");
                mail::validate_recipients(text)
            };
            let attachments = request
                .get("attachments")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(PathBuf::from)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let send_at = match request.get("send_at").and_then(Value::as_str) {
                Some(at) => DateTime::parse_from_rfc3339(at)
                    .map_err(|_| "invalid send time")?
                    .with_timezone(&Utc),
                None => Utc::now(),
            };
            let reply_to_message_id = request.get("reply_to_message_id").and_then(Value::as_i64);
            let mut reply = if let Some(orig_id) = reply_to_message_id {
                database
                    .message(orig_id)
                    .ok()
                    .flatten()
                    .map(|message| ReplyMetadata::for_reply(&message))
                    .unwrap_or(ReplyMetadata {
                        reply_to_message_id: Some(orig_id),
                        ..Default::default()
                    })
            } else {
                ReplyMetadata::default()
            };
            if let Some(in_reply_to) = request.get("in_reply_to").and_then(Value::as_str) {
                reply.in_reply_to = Some(in_reply_to.to_string());
            }
            if let Some(references) = request.get("references").and_then(Value::as_str) {
                reply.references = Some(references.to_string());
            }
            let id = mail::outbox::queue_send_at(
                &database,
                account_id,
                to,
                &list("cc")?,
                &list("bcc")?,
                request.get("subject").and_then(Value::as_str).unwrap_or(""),
                request.get("body").and_then(Value::as_str).unwrap_or(""),
                request.get("body_html").and_then(Value::as_str),
                &attachments,
                &reply,
                send_at,
            )
            .map_err(|e| e.to_string())?;
            Ok(json!(id))
        }
        "outbox.send_due" => {
            let database = database()?;
            let account = account(&database, arg_i64(&request, "account_id")?)?;
            let report = mail::sync::send_due_now(&account, &database);
            Ok(json!({"sent": report.sent, "remaining": report.remaining, "error": report.error}))
        }
        "outbox.cancel" => {
            // Returns the message for editing; attachments are copied to a
            // temporary folder first because the Outbox copies are removed.
            let database = database()?;
            match mail::sync::cancel_pending_send(&database, arg_i64(&request, "id")?)? {
                Some(send) => {
                    let folder =
                        std::env::temp_dir().join(format!("omarchy-mail-undo-{}", send.id));
                    let _ = std::fs::create_dir_all(&folder);
                    let mut value = to_json(&send)?;
                    let copies = send
                        .attachments
                        .iter()
                        .filter_map(|attachment| {
                            let target = folder.join(&attachment.filename);
                            std::fs::copy(&attachment.path, &target).ok()?;
                            Some(json!({"filename": attachment.filename, "path": target}))
                        })
                        .collect::<Vec<_>>();
                    value["attachments"] = json!(copies);
                    mail::outbox::remove_staged_files(&send);
                    Ok(value)
                }
                None => Ok(Value::Null),
            }
        }
        "drafts.save" => {
            // Recipients use the same "To\nCc: …\nBcc: …" summary as the Linux app.
            let database = database()?;
            let mut recipients = request
                .get("to")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            for (label, field) in [("Cc", "cc"), ("Bcc", "bcc")] {
                if let Some(value) = request
                    .get(field)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                {
                    recipients.push_str(&format!("\n{label}: {value}"));
                }
            }
            let account_id = request.get("account_id").and_then(Value::as_i64);
            let subject = request.get("subject").and_then(Value::as_str).unwrap_or("");
            let body = request.get("body").and_then(Value::as_str).unwrap_or("");
            let html = request.get("body_html").and_then(Value::as_str);
            let id = match request.get("id").and_then(Value::as_i64) {
                Some(id) => database.update_draft_with_html(
                    id,
                    account_id,
                    &recipients,
                    subject,
                    body,
                    html,
                ),
                None => database.save_draft_with_html(account_id, &recipients, subject, body, html),
            }
            .map_err(|e| e.to_string())?;
            Ok(json!(id))
        }
        "drafts.delete" => {
            let id = arg_i64(&request, "id")?;
            database()?.delete_message(id).map_err(|e| e.to_string())?;
            mail::outbox::remove_draft_files(id);
            Ok(json!(true))
        }
        "outbox.list" => {
            let sends = database()?.pending_sends(None).map_err(|e| e.to_string())?;
            Ok(Value::Array(
                sends
                    .iter()
                    .map(|send| {
                        let mut value = serde_json::to_value(send).unwrap_or_default();
                        value["scheduled"] = json!(mail::outbox::is_scheduled(send));
                        value
                    })
                    .collect(),
            ))
        }
        "outbox.retry" => {
            database()?
                .retry_pending_send(arg_i64(&request, "id")?)
                .map_err(|e| e.to_string())?;
            Ok(json!(true))
        }

        // ------------------------------------------------------------ planner
        "calendar.events" => to_json(planner::visible_events(&preferences::load(), &database()?)),
        "calendar.sync" => Ok(json!(planner::sync_all(&preferences::load(), &database()?))),
        "calendar.save" => {
            let database = database()?;
            let event: CalendarEvent = parse(arg(&request, "event")?, "event")?;
            if event.id > 0 {
                database
                    .update_calendar_event(&event)
                    .map_err(|e| e.to_string())?;
                Ok(json!(event.id))
            } else {
                Ok(json!(
                    database
                        .create_calendar_event(&event)
                        .map_err(|e| e.to_string())?
                ))
            }
        }
        "calendar.delete" => {
            database()?
                .delete_calendar_event(arg_i64(&request, "id")?)
                .map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "todos.list" => to_json(database()?.list_todo_items().map_err(|e| e.to_string())?),
        "todos.save" => {
            let database = database()?;
            let todo: TodoItem = parse(arg(&request, "todo")?, "todo")?;
            if todo.id > 0 {
                database
                    .update_todo_item(&todo)
                    .map_err(|e| e.to_string())?;
                Ok(json!(todo.id))
            } else {
                Ok(json!(
                    database
                        .create_todo_item(&todo)
                        .map_err(|e| e.to_string())?
                ))
            }
        }
        "todos.complete" => {
            let completed = arg(&request, "completed")?
                .as_bool()
                .ok_or("completed must be true or false")?;
            database()?
                .set_todo_completed(arg_i64(&request, "id")?, completed)
                .map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "todos.delete" => {
            database()?
                .delete_todo_item(arg_i64(&request, "id")?)
                .map_err(|e| e.to_string())?;
            Ok(json!(true))
        }

        // ------------------------------------------------------------ snooze
        "snooze" => {
            database()?
                .snooze_message(arg_i64(&request, "id")?, arg_str(&request, "until")?)
                .map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "snooze.cancel" => {
            database()?
                .unsnooze_message(arg_i64(&request, "id")?)
                .map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "snooze.wake" => {
            let database = database()?;
            let woke = database
                .wake_snoozed(&Utc::now().to_rfc3339())
                .map_err(|e| e.to_string())?;
            for (id, account_id, folder, _, _) in &woke {
                let _ = database.set_unread(*id, true);
                if account_id.is_some() {
                    let _ = database.queue_action(
                        *account_id,
                        Some(*id),
                        "read",
                        &json!({"value": true, "folder": folder}).to_string(),
                    );
                }
            }
            Ok(Value::Array(
                woke.into_iter().map(|(id, _, _, subject, sender)| json!({"id": id, "subject": subject, "sender": sender})).collect(),
            ))
        }

        // ------------------------------------------------------------ settings & backup
        "preferences.get" => to_json(preferences::load()),
        "preferences.set" => {
            let value: preferences::Preferences =
                parse(arg(&request, "preferences")?, "preferences")?;
            preferences::save(&value).map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "backup.create" => {
            let database = database()?;
            let include = request
                .get("include_secrets")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let secrets = if include {
                backup::collect_secrets(&database, &preferences::load())
            } else {
                Vec::new()
            };
            let manifest = backup::create_backup(
                &backup::Locations::current(),
                &PathBuf::from(arg_str(&request, "path")?),
                arg_str(&request, "passphrase")?,
                &secrets,
                include,
            )
            .map_err(|e| e.to_string())?;
            to_json(&manifest)
        }
        "backup.stage" => {
            let staged = backup::stage_restore(
                &backup::Locations::current(),
                &PathBuf::from(arg_str(&request, "path")?),
                arg_str(&request, "passphrase")?,
            )
            .map_err(|e| e.to_string())?;
            let keyring = backup::store_secrets(&staged.secrets).err();
            Ok(
                json!({"manifest": to_json(&staged.manifest)?, "secrets": staged.secrets.len(), "keyring_error": keyring}),
            )
        }
        other => Err(format!("unknown command {other}")),
    }
}
