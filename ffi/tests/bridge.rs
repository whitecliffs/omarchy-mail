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

    // Folder changes are validated before any network access.
    let missing = call_json(r#"{"command":"folders.create","account_id":99,"name":"x"}"#);
    assert_eq!(missing["error"], "That account no longer exists.");
    assert_eq!(
        ok(json!({"command": "trash.empty"})),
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
}
