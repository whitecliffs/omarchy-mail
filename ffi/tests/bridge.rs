//! Exercises the C bridge the way the macOS app does: JSON in, JSON out.
use omarchy_mail_ffi::call_json;
use serde_json::{Value, json};

fn ok(request: Value) -> Value {
    let response = call_json(&request.to_string());
    assert!(response.get("error").is_none(), "{request} -> {response}");
    response["ok"].clone()
}

#[test]
fn bridge_round_trips_mail_planner_and_settings() {
    let home = tempfile::tempdir().unwrap();
    // SAFETY: this is the only test in this binary, so no other thread reads the environment.
    unsafe { std::env::set_var("OMARCHY_MAIL_HOME", home.path()) };

    let info = ok(json!({"command": "info"}));
    assert_eq!(info["accounts"], 0);
    assert!(
        info["data_dir"]
            .as_str()
            .unwrap()
            .starts_with(home.path().to_str().unwrap())
    );
    assert_eq!(ok(json!({"command": "accounts.list"})), json!([]));
    assert_eq!(
        ok(json!({"command": "messages.page", "folder": "Inbox"})),
        json!([])
    );

    let event = json!({"id": 0, "title": "Dentist", "notes": "", "location": "High St",
                       "starts_at": "2026-11-20 09:00", "ends_at": "2026-11-20 10:00", "message_id": null});
    let id = ok(json!({"command": "calendar.save", "event": event}))
        .as_i64()
        .unwrap();
    let events = ok(json!({"command": "calendar.events"}));
    assert_eq!(events[0]["title"], "Dentist");
    assert_eq!(events[0]["source"], "Personal calendar");
    ok(json!({"command": "calendar.delete", "id": id}));
    assert_eq!(ok(json!({"command": "calendar.events"})), json!([]));

    let todo = json!({"id": 0, "title": "Call Ann", "notes": "", "due_at": null, "completed": false, "message_id": null});
    let todo_id = ok(json!({"command": "todos.save", "todo": todo}))
        .as_i64()
        .unwrap();
    ok(json!({"command": "todos.complete", "id": todo_id, "completed": true}));
    assert_eq!(ok(json!({"command": "todos.list"}))[0]["completed"], true);

    let mut prefs = ok(json!({"command": "preferences.get"}));
    prefs["undo_send_seconds"] = json!(20);
    ok(json!({"command": "preferences.set", "preferences": prefs}));
    assert_eq!(
        ok(json!({"command": "preferences.get"}))["undo_send_seconds"],
        20
    );

    // Drafts round-trip (including formatted text) and can be deleted.
    let draft = ok(
        json!({"command": "drafts.save", "to": "ann@example.com", "cc": "bob@example.com",
                          "subject": "Plan", "body": "Hi", "body_html": "<p><b>Hi</b></p>"}),
    )
    .as_i64()
    .unwrap();
    let draft_print = ok(json!({"command": "message.print_html", "id": draft}));
    assert_eq!(draft_print["job_title"], "Plan");
    let draft_html = draft_print["html"].as_str().unwrap();
    assert!(draft_html.contains("Plan"));
    assert!(draft_html.contains("bob@example.com"));
    assert!(draft_html.contains("<p><b>Hi</b></p>"));

    ok(
        json!({"command": "drafts.save", "id": draft, "to": "ann@example.com", "subject": "Plan v2", "body": "Hi"}),
    );
    let saved = ok(json!({"command": "message.get", "id": draft}));
    assert_eq!(saved["subject"], "Plan v2");
    assert_eq!(saved["recipients"], "ann@example.com");
    assert_eq!(
        ok(json!({"command": "messages.page", "folder": "Drafts"}))
            .as_array()
            .unwrap()
            .len(),
        1
    );
    ok(json!({"command": "drafts.delete", "id": draft}));
    assert_eq!(
        ok(json!({"command": "messages.page", "folder": "Drafts"})),
        json!([])
    );

    // Outbox messages (negative IDs) can also be prepared for printing.
    let account_id = ok(json!({
        "command": "accounts.save",
        "account": omarchy_mail_core::models::Account::new("jim@example.com", "Jim Clarke"),
    }))
    .as_i64()
    .unwrap();
    let send_id = ok(json!({
        "command": "send.queue",
        "account_id": account_id,
        "to": "ann@example.com",
        "cc": "bob@example.com",
        "subject": "Queued Note",
        "body": "See you soon.",
        "send_at": "2099-01-01T10:00:00Z",
    }))
    .as_i64()
    .unwrap();
    let outbox_print = ok(json!({
        "command": "message.print_html",
        "id": -send_id,
        "outbox": true,
        "date_text": "Fri, 1 Jan 2099 at 10:00",
    }));
    assert_eq!(outbox_print["job_title"], "Queued Note");
    let outbox_html = outbox_print["html"].as_str().unwrap();
    assert!(outbox_html.contains("Queued Note"));
    assert!(outbox_html.contains("Jim Clarke &lt;jim@example.com&gt;"));
    assert!(outbox_html.contains("ann@example.com"));
    assert!(outbox_html.contains("bob@example.com"));
    assert!(outbox_html.contains("See you soon."));
    assert_eq!(
        ok(json!({"command": "message.print_html", "id": -send_id}))["job_title"],
        "Queued Note"
    );
    ok(json!({"command": "outbox.discard", "id": send_id}));

    // Reply metadata is derived from the original message when replying via send.queue.
    let mut orig = omarchy_mail_core::models::Message::demo_messages().remove(0);
    orig.id = 9001;
    orig.account_id = Some(account_id);
    orig.message_id = Some("<orig-msg@example.com>".into());
    orig.thread_key = Some("<root-msg@example.com>".into());
    let db = omarchy_mail_core::database::Database::open_default().unwrap();
    db.upsert_messages(&[orig]).unwrap();
    let reply_send_id = ok(json!({
        "command": "send.queue",
        "account_id": account_id,
        "to": "jane@example.com",
        "subject": "Re: Garden",
        "body": "Sounds lovely.",
        "reply_to_message_id": 9001,
        "send_at": "2099-01-01T10:00:00Z",
    }))
    .as_i64()
    .unwrap();
    let outbox = ok(json!({"command": "outbox.list"}));
    let queued = outbox
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == reply_send_id)
        .expect("queued reply in outbox");
    assert_eq!(queued["reply_to_message_id"], 9001);
    assert_eq!(queued["in_reply_to"], "<orig-msg@example.com>");
    assert_eq!(
        queued["references"],
        "<root-msg@example.com> <orig-msg@example.com>"
    );
    ok(json!({"command": "outbox.discard", "id": reply_send_id}));
    ok(json!({"command": "accounts.delete", "id": account_id}));

    // Folder changes are validated before any network access.
    let missing = call_json(r#"{"command":"folders.create","account_id":99,"name":"x"}"#);
    assert_eq!(missing["error"], "That account no longer exists.");
    assert_eq!(
        ok(json!({"command": "trash.empty"})),
        json!({"emptied": 0, "errors": []})
    );
    assert_eq!(
        ok(json!({"command": "spam.delete_all"})),
        json!({"emptied": 0, "errors": []})
    );
    ok(json!({"command": "outbox.discard", "id": 12345}));

    let error = call_json(r#"{"command":"nope"}"#);
    assert_eq!(error["error"], "unknown command nope");
    assert!(
        call_json("not json")["error"]
            .as_str()
            .unwrap()
            .starts_with("invalid request")
    );
    assert_eq!(
        call_json(r#"{"command":"message.get"}"#)["error"],
        "missing id"
    );
    assert_eq!(
        call_json(r#"{"command":"message.print_html"}"#)["error"],
        "missing id"
    );
}
