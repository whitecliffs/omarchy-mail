//! Desktop notifications for new mail (Linux). The Open action relaunches
//! this binary, which presents the running window.
use crate::database::Database;
use crate::mail::sync::NotificationMessage;

pub fn notify_new_mail(
    account: &str,
    fetched: usize,
    newest_message: Option<&NotificationMessage>,
) {
    if fetched == 0 {
        return;
    }
    let summary = newest_message
        .map(|message| {
            if message.sender.trim().is_empty() {
                account.to_string()
            } else {
                message.sender.clone()
            }
        })
        .unwrap_or_else(|| account.to_string());
    let body = newest_message
        .map(|message| message.subject.trim())
        .filter(|subject| !subject.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{fetched} message(s) available in your inbox"));
    let mut notification = notify_rust::Notification::new();
    notification
        .summary(&summary)
        .body(&body)
        .icon("org.omarchy.Mail")
        .action("default", "Open")
        .action("mark-read", "Mark Read");
    let Ok(handle) = notification.show() else {
        return;
    };
    let newest_message = newest_message.cloned();
    std::thread::spawn(move || {
        handle.wait_for_action(|action| match action {
            "default" | "open" => {
                let _ = std::process::Command::new("omarchy-mail").spawn();
            }
            "mark-read" => {
                if let Some(message) = newest_message.as_ref() {
                    mark_notification_message_read(message);
                }
            }
            _ => {}
        });
    });
}

fn mark_notification_message_read(message: &NotificationMessage) {
    let Ok(database) = Database::open_default() else {
        return;
    };
    if database.set_unread(message.message_id, false).is_err() {
        return;
    }
    let payload = serde_json::json!({
        "value": false,
        "folder": message.folder,
    });
    let _ = database.queue_action(
        message.account_id,
        Some(message.message_id),
        "read",
        &payload.to_string(),
    );
}
