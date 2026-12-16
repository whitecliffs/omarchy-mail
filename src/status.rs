//! Headless unread status for desktop bar widgets, handled before GTK starts:
//!
//!   omarchy-mail --unread [--check [--force]] [--limit N]
//!   omarchy-mail --mark-read MESSAGE_ID
//!
//! `--unread` prints one line of JSON: the unified Inbox unread count and the
//! newest unread messages. With `--check` it first checks every enabled
//! account's Inbox, as the app would, and posts new-mail notifications. The
//! check is skipped while the app is running, since the app is then already
//! watching the Inbox and notifying; `--force` checks anyway.
//!
//! `--mark-read` backs the notification's "Mark Read" action: it marks the
//! message read locally and queues the change for the server.
use crate::database::{Database, MessageFilter};
use crate::models::Message;
use adw::prelude::*;
use serde_json::{Value, json};
use std::process::Command;

const USAGE: &str = "Usage:\n  omarchy-mail --unread [--check [--force]] [--limit N]\n  omarchy-mail --mark-read MESSAGE_ID";

pub fn handle(args: &[String]) -> Option<i32> {
    let result = match args.first()?.as_str() {
        "--unread" => unread_command(args),
        "--mark-read" => match args.get(1).and_then(|id| id.parse::<i64>().ok()) {
            Some(id) => crate::notify::mark_message_read(id).map(|()| String::new()),
            None => Err(USAGE.to_string()),
        },
        _ => return None,
    };
    Some(match result {
        Ok(output) => {
            if !output.is_empty() {
                println!("{output}");
            }
            0
        }
        Err(error) => {
            eprintln!("omarchy-mail: {error}");
            1
        }
    })
}

fn unread_command(args: &[String]) -> Result<String, String> {
    let check = args.iter().any(|arg| arg == "--check");
    let limit = args
        .iter()
        .position(|arg| arg == "--limit")
        .and_then(|at| args.get(at + 1))
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(8)
        .min(50);
    let database = Database::open_default().map_err(|e| e.to_string())?;
    let running = app_running();
    let mut errors = Vec::new();
    let mut checked = false;
    let force = args.iter().any(|arg| arg == "--force");
    if check && (force || !running) {
        checked = true;
        errors = check_inboxes(&database);
    }
    Ok(status_json(&database, limit, running, checked, &errors)?.to_string())
}

fn status_json(
    database: &Database,
    limit: usize,
    running: bool,
    checked: bool,
    errors: &[String],
) -> Result<Value, String> {
    let accounts = database.load_accounts().map_err(|e| e.to_string())?;
    let count = database
        .unread_count(None, "Inbox")
        .map_err(|e| e.to_string())?;
    let messages = database
        .list_messages_matching(
            None,
            Some("Inbox"),
            MessageFilter {
                unread: true,
                ..Default::default()
            },
            limit,
            0,
        )
        .map_err(|e| e.to_string())?;
    let messages: Vec<Value> = messages
        .iter()
        .map(|message| {
            let account = accounts
                .iter()
                .find(|account| account.id == message.account_id)
                .map(|account| account.email.clone())
                .unwrap_or_default();
            json!({
                "id": message.id.to_string(),
                "account": account,
                "sender": sender_of(message),
                "subject": message.subject.trim(),
                "received_at": message.received_at,
            })
        })
        .collect();
    Ok(json!({
        "count": count,
        "accounts": accounts.len(),
        "running": running,
        "checked": checked,
        "errors": errors,
        "messages": messages,
    }))
}

fn sender_of(message: &Message) -> String {
    let name = message.sender_name.trim();
    if name.is_empty() {
        message.sender_email.trim().to_string()
    } else {
        name.to_string()
    }
}

/// Checks the Inbox of every enabled account in parallel, notifying about new
/// mail the way the app does. Returns one line per failed account.
fn check_inboxes(database: &Database) -> Vec<String> {
    let (accounts, folders) = match (database.load_accounts(), database.load_folders()) {
        (Ok(accounts), Ok(folders)) => (accounts, folders),
        (Err(error), _) | (_, Err(error)) => return vec![error.to_string()],
    };
    let (sender, receiver) = async_channel::unbounded();
    for account in accounts.iter().filter(|account| account.enabled) {
        let Some(remote) = crate::mail::imap::remote_name_for(&folders, account.id, "Inbox") else {
            continue;
        };
        crate::mail::sync::spawn_folder_sync(
            account.clone(),
            database.clone(),
            remote,
            "Inbox".into(),
            sender.clone(),
        );
    }
    drop(sender);
    let notifications = crate::preferences::load().notifications_enabled;
    let mut errors = Vec::new();
    while let Ok(report) = receiver.recv_blocking() {
        if let Some(error) = report.error {
            errors.push(format!("{}: {error}", report.email));
            continue;
        }
        let account_notifies = accounts
            .iter()
            .find(|account| account.id == report.account_id)
            .is_none_or(|account| account.notify);
        if notifications && account_notifies && report.new_messages > 0 {
            notify_new(
                database,
                report.account_id,
                &report.email,
                report.new_messages,
            );
        }
    }
    errors
}

/// Posts a notification for the newest unread Inbox message of an account.
/// It is shown by a detached `notify-send` so its Open and Mark Read actions
/// still work after this short-lived process has exited.
fn notify_new(database: &Database, account_id: Option<i64>, email: &str, new_messages: usize) {
    let newest = database
        .list_messages_matching(
            account_id,
            Some("Inbox"),
            MessageFilter {
                unread: true,
                ..Default::default()
            },
            1,
            0,
        )
        .ok()
        .and_then(|messages| messages.into_iter().next());
    let (summary, body, id) = match &newest {
        Some(message) if new_messages == 1 => (
            sender_of(message),
            message.subject.trim().to_string(),
            Some(message.id),
        ),
        Some(message) => (
            format!("{new_messages} new messages · {email}"),
            format!("{}: {}", sender_of(message), message.subject.trim()),
            Some(message.id),
        ),
        None => (
            email.to_string(),
            format!("{new_messages} new message(s) in your inbox"),
            None,
        ),
    };
    let exe = std::env::current_exe()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "omarchy-mail".into());
    let script = r#"
        if [ -n "$4" ]; then
            action=$(notify-send -a "Omarchy Mail" -i org.omarchy.Mail -A default=Open -A read="Mark Read" -- "$2" "$3")
        else
            action=$(notify-send -a "Omarchy Mail" -i org.omarchy.Mail -A default=Open -- "$2" "$3")
        fi
        case "$action" in
            default) exec "$1" ;;
            read) exec "$1" --mark-read "$4" ;;
        esac"#;
    let _ = Command::new("setsid")
        .args(["-f", "sh", "-c", script, "sh", &exe, &summary, &body])
        .arg(id.map(|id| id.to_string()).unwrap_or_default())
        .spawn()
        .and_then(|mut child| child.wait());
}

/// True while the GTK app holds its D-Bus name, i.e. a window is open.
fn app_running() -> bool {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return false;
    };
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&("org.omarchy.Mail",).to_variant()),
        Some(glib::VariantTy::new("(b)").expect("variant type")),
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|reply| reply.get::<(bool,)>())
    .is_some_and(|(owned,)| owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_arguments_fall_through_to_the_app() {
        assert_eq!(handle(&["--backup".into()]), None);
        assert_eq!(handle(&[]), None);
    }

    #[test]
    fn mark_read_needs_a_numeric_id() {
        assert_eq!(handle(&["--mark-read".into(), "nope".into()]), Some(1));
    }
}
