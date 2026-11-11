//! Ports of the former Python helper's tests, plus engine specifics.
use super::*;
use std::cell::RefCell;
use std::rc::Rc;

const URL: &str = "https://p01-caldav.icloud.com/123/calendars/home/";
const CAL: &str = "family123@group.calendar.google.com";

fn event() -> Value {
    json!({"id": 42, "title": "Review, planning; café", "notes": "First line\nSecond line",
           "location": "Home", "starts_at": "2026-09-10 12:00", "ends_at": "2026-09-10 13:00"})
}

const INVITE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:meet-1@example.com\r\nSEQUENCE:2\r\nDTSTART:20260910T120000Z\r\nDTEND:20260910T130000Z\r\nSUMMARY:Planning\r\nLOCATION:Room 4\r\nORGANIZER;CN=Ann Boss:mailto:ann@example.com\r\nATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:Jim@Example.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

#[derive(Debug, Clone)]
struct Call {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

/// A transport that records calls and answers from a closure.
fn fake(
    reply: impl Fn(&Call) -> (u16, Vec<(&'static str, &'static str)>, Vec<u8>) + 'static,
) -> (Transport, Rc<RefCell<Vec<Call>>>) {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = calls.clone();
    let transport: Transport = Box::new(move |request: &Request<'_>| {
        let call = Call {
            method: request.method.to_string(),
            url: request.url.to_string(),
            headers: request
                .headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
            body: request.body.map(<[u8]>::to_vec),
        };
        let (status, headers, body) = reply(&call);
        recorded.borrow_mut().push(call);
        Ok(http::Response {
            status,
            headers: headers
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body,
            url: request.url.clone(),
        })
    });
    (transport, calls)
}

fn icloud(transport: Transport) -> ICloud {
    ICloud {
        auth: "Basic x".into(),
        transport,
    }
}

fn google(transport: Transport) -> Google {
    Google {
        auth: "Bearer x".into(),
        transport,
    }
}

fn header<'a>(call: &'a Call, name: &str) -> Option<&'a str> {
    call.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn error_text(result: Result<Value>) -> String {
    match result {
        Err(CalendarError::Safe(message)) | Err(CalendarError::Other(message)) => message,
        Ok(value) => panic!("expected an error, got {value}"),
    }
}

// ------------------------------------------------------------- subscriptions & iCloud

#[test]
fn subscription_parses_deduplicates_and_ignores_cancellations() {
    let raw = serialize(&event(), "fixture").unwrap();
    let result = parse_subscription(&raw).unwrap();
    assert_eq!(result["events"].as_array().unwrap().len(), 1);
    assert_eq!(result["events"][0]["title"], "Review, planning; café");
    let doubled = raw.replacen(
        "END:VCALENDAR",
        &format!(
            "{}END:VCALENDAR",
            &raw[raw.find("BEGIN:VEVENT").unwrap()..raw.find("END:VCALENDAR").unwrap()]
        ),
        1,
    );
    assert_eq!(
        parse_subscription(&doubled).unwrap()["events"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let cancelled = raw.replace("BEGIN:VEVENT", "BEGIN:VEVENT\r\nSTATUS:CANCELLED");
    assert!(
        parse_subscription(&cancelled).unwrap()["events"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn subscription_rejects_incomplete_feeds_and_unsafe_urls() {
    for raw in ["<html>Login</html>", "BEGIN:VCALENDAR\r\n"] {
        assert!(parse_subscription(raw).is_err());
    }
    for url in [
        "file:///etc/passwd",
        "http://example.com",
        "https://user:pass@example.com",
        "https://example.com:8443/a.ics",
    ] {
        assert!(public_feed_url(url).is_err(), "{url}");
    }
    assert!(public_feed_url("https://example.com/a.ics").is_ok());
}

#[test]
fn icloud_rejects_untrusted_destinations() {
    for url in [
        "http://icloud.com/",
        "https://icloud.com.evil.test/",
        "https://evilicloud.com/",
        "https://user:pass@icloud.com/",
        "https://icloud.com:8443/",
    ] {
        assert!(icloud_trusted(url).is_err(), "{url}");
    }
    assert!(icloud_trusted(URL).is_ok());
    assert!(icloud_trusted("https://p135-caldav.icloud.com:443/1/calendars/x/").is_ok());
}

#[test]
fn joins_like_python_and_keeps_explicit_ports() {
    let base = "https://p135-caldav.icloud.com:443/188/calendars/home/";
    assert_eq!(
        join(base, "/188/calendars/home/x.ics"),
        "https://p135-caldav.icloud.com:443/188/calendars/home/x.ics"
    );
    assert_eq!(
        join(base, "x.ics"),
        "https://p135-caldav.icloud.com:443/188/calendars/home/x.ics"
    );
    assert_eq!(
        join("https://a.icloud.com/p/q", "r"),
        "https://a.icloud.com/p/r"
    );
    assert_eq!(
        join(base, "https://other.icloud.com/z"),
        "https://other.icloud.com/z"
    );
}

#[test]
fn unicode_and_multiline_round_trip() {
    let raw = serialize(&event(), "stable-42").unwrap();
    let calendar = Component::parse(&raw).unwrap();
    let item = calendar.walk("VEVENT")[0];
    assert_eq!(item.text("SUMMARY").unwrap(), "Review, planning; café");
    assert_eq!(item.text("DESCRIPTION").unwrap(), "First line\nSecond line");
    let expanded = expand::expand(
        &raw,
        &format!("{URL}stable-42.ics"),
        NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
    )
    .unwrap();
    assert_eq!(expanded[0]["event"]["starts_at"], "2026-09-10 12:00");
    assert!(
        serialize(
            &json!({"starts_at": "2026-09-10 12:00", "ends_at": "2026-09-10 11:00"}),
            "x"
        )
        .is_err()
    );
}

#[test]
fn upload_retry_checks_uid_without_overwrite() {
    let (transport, calls) = fake(|call| match call.method.as_str() {
        "REPORT" => (207, vec![], b"<d:multistatus xmlns:d=\"DAV:\"/>".to_vec()),
        "PUT" => (412, vec![], vec![]),
        _ => (
            200,
            vec![],
            serialize(&event(), "stable-42").unwrap().into_bytes(),
        ),
    });
    let result = icloud(transport)
        .sync(&json!({"calendar_url": URL, "namespace": "stable", "pending": [event()]}))
        .unwrap();
    let put = calls
        .borrow()
        .iter()
        .find(|c| c.method == "PUT")
        .cloned()
        .unwrap();
    assert_eq!(header(&put, "If-None-Match"), Some("*"));
    assert_eq!(put.url, format!("{URL}stable-42.ics"));
    assert_eq!(result["uploaded"][0]["id"], 42);
    assert_eq!(result["events"].as_array().unwrap().len(), 1);

    let (collision, _) = fake(|call| match call.method.as_str() {
        "REPORT" => (207, vec![], b"<d:multistatus xmlns:d=\"DAV:\"/>".to_vec()),
        "PUT" => (412, vec![], vec![]),
        _ => (
            200,
            vec![],
            serialize(&event(), "someone-else").unwrap().into_bytes(),
        ),
    });
    assert!(
        error_text(
            icloud(collision)
                .sync(&json!({"calendar_url": URL, "namespace": "stable", "pending": [event()]}))
        )
        .contains("collision")
    );
}

#[test]
fn bad_snapshot_never_returns_empty_success() {
    let (transport, _) = fake(|_| (207, vec![], b"<html/>".to_vec()));
    assert!(
        icloud(transport)
            .sync(&json!({"calendar_url": URL}))
            .is_err()
    );
}

#[test]
fn collection_metadata_is_skipped_and_missing_data_is_fetched() {
    let raw = serialize(&event(), "stable-42").unwrap();
    let escaped = raw.replace('&', "&amp;").replace('<', "&lt;");
    let report = format!(
        r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
        <d:response><d:href>/123/calendars/home/</d:href>
          <d:propstat><d:prop><d:getetag>c</d:getetag></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
          <d:propstat><d:prop><c:calendar-data/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>
        </d:response>
        <d:response><d:href>/123/calendars/home/stable-42.ics</d:href>
          <d:propstat><d:prop><c:calendar-data>{escaped}</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
        </d:response>
        <d:response><d:href>/123/calendars/home/other.ics</d:href>
          <d:propstat><d:prop><d:getetag>e</d:getetag></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
          <d:propstat><d:prop><c:calendar-data/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>
        </d:response></d:multistatus>"#
    );
    let other = serialize(&json!({"title": "Other", "notes": "", "location": "", "starts_at": "2026-09-11 09:00", "ends_at": "2026-09-11 10:00"}), "other").unwrap();
    let (transport, calls) = fake(move |call| match call.method.as_str() {
        "REPORT" => (207, vec![], report.clone().into_bytes()),
        _ => (200, vec![], other.clone().into_bytes()),
    });
    let result = icloud(transport)
        .sync(&json!({"calendar_url": URL, "pending": []}))
        .unwrap();
    assert_eq!(result["events"].as_array().unwrap().len(), 2);
    let gets = calls
        .borrow()
        .iter()
        .filter(|c| c.method == "GET")
        .map(|c| c.url.clone())
        .collect::<Vec<_>>();
    assert_eq!(gets, [format!("{URL}other.ics")]);
}

#[test]
fn icloud_edit_keeps_other_properties_and_uses_etag() {
    let original = INVITE.replace("METHOD:REQUEST\r\n", "");
    let (transport, calls) = fake(move |call| match call.method.as_str() {
        "GET" => (200, vec![("ETag", "\"v1\"")], original.clone().into_bytes()),
        _ => (204, vec![], vec![]),
    });
    let edited = json!({"title": "Planning (moved)", "notes": "", "location": "", "starts_at": "2026-09-11 09:00", "ends_at": "2026-09-11 10:00"});
    let (applied, dropped) = icloud(transport)
        .apply_changes(&[
            json!({"id": 1, "action": "update", "href": format!("{URL}meet.ics"), "event": edited}),
            json!({"id": 2, "action": "delete", "href": format!("{URL}gone.ics"), "event": event()}),
        ])
        .unwrap();
    assert_eq!((applied, dropped), (vec![1, 2], vec![]));
    let calls = calls.borrow();
    assert_eq!(header(&calls[1], "If-Match"), Some("\"v1\""));
    let saved =
        Component::parse(&String::from_utf8(calls[1].body.clone().unwrap()).unwrap()).unwrap();
    let item = saved.walk("VEVENT")[0];
    assert_eq!(item.text("SUMMARY").unwrap(), "Planning (moved)");
    assert!(item.has("ATTENDEE"));
    assert_eq!(
        item.prop("ORGANIZER").unwrap().param("CN"),
        Some("Ann Boss")
    );
    assert_eq!(item.text("SEQUENCE").unwrap(), "3");
    assert_eq!(item.props("DTSTART").count(), 1);
    assert_eq!(calls[2].method, "DELETE");
}

#[test]
fn icloud_edit_conflict_or_series_is_dropped_not_overwritten() {
    let change =
        [json!({"id": 7, "action": "update", "href": format!("{URL}x.ics"), "event": event()})];
    let single = serialize(&event(), "x").unwrap();
    let (conflict, _) = fake(move |call| {
        if call.method == "GET" {
            (200, vec![], single.clone().into_bytes())
        } else {
            (412, vec![], vec![])
        }
    });
    assert_eq!(
        icloud(conflict).apply_changes(&change).unwrap(),
        (vec![], vec![7])
    );
    let series = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:r\r\nDTSTART:20260910T120000Z\r\nRRULE:FREQ=DAILY\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let (transport, calls) = fake(move |_| (200, vec![], series.as_bytes().to_vec()));
    assert_eq!(
        icloud(transport).apply_changes(&change).unwrap(),
        (vec![], vec![7])
    );
    assert!(calls.borrow().iter().all(|c| c.method == "GET"));
}

// ------------------------------------------------------------- Google

#[test]
fn rejects_untrusted_google_destinations() {
    for url in [
        "http://www.googleapis.com/calendar/v3/x",
        "https://googleapis.com.evil.test/calendar/v3/",
        "https://www.googleapis.com/drive/v3/files",
        "https://www.googleapis.com:8443/calendar/v3/x",
        "https://tasks.googleapis.com/drive/v3/x",
    ] {
        assert!(google_trusted(url).is_err(), "{url}");
    }
    let url = calendar_url(CAL, "");
    assert!(google_trusted(&url).is_ok());
    assert!(url.contains("family123%40group.calendar.google.com"));
    assert!(google_trusted("https://tasks.googleapis.com/tasks/v1/lists/x/tasks").is_ok());
}

#[test]
fn event_ids_are_stable_base32hex() {
    let first = google_event_id("3f2a-9c11-ffee", 42).unwrap();
    assert_eq!(first, google_event_id("3f2a-9c11-ffee", 42).unwrap());
    assert_ne!(first, google_event_id("3f2a-9c11-ffee", 43).unwrap());
    assert!(
        first
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='v').contains(&c))
    );
    assert_eq!(google_event_id("stable", 42).unwrap(), "abee42");
}

#[test]
fn maps_timed_all_day_recurring_and_cancelled_events() {
    let timed = google_event(CAL, &json!({"id": "abc", "summary": "Dentist", "start": {"dateTime": "2026-09-10T12:00:00Z"}, "end": {"dateTime": "2026-09-10T13:00:00Z"}})).unwrap().unwrap();
    assert_eq!(timed["event"]["title"], "Dentist");
    assert_eq!(timed["href"], format!("google:{CAL}#abc"));
    assert_eq!(timed["recurring"], false);
    let all_day = google_event(CAL, &json!({"id": "r_20260910", "recurringEventId": "r", "start": {"date": "2026-09-10"}, "end": {"date": "2026-09-11"}})).unwrap().unwrap();
    assert_eq!(all_day["event"]["starts_at"], "2026-09-10 00:00");
    assert_eq!(all_day["event"]["title"], "(Untitled)");
    assert_eq!(all_day["href"], format!("google:{CAL}#r"));
    assert_eq!(all_day["recurring"], true);
    assert!(
        google_event(CAL, &json!({"id": "x", "status": "cancelled"}))
            .unwrap()
            .is_none()
    );
}

#[test]
fn google_sync_pages_and_retried_upload_does_not_duplicate() {
    let remote_id = google_event_id("stable", 42).unwrap();
    let saved = google_body(&event(), &remote_id).unwrap();
    let (transport, calls) = fake(move |call| {
        if call.method == "POST" {
            return (409, vec![], b"{}".to_vec());
        }
        if call.url.contains("/events/") {
            return (200, vec![], saved.to_string().into_bytes());
        }
        if call.url.contains("pageToken=next") {
            (
                200,
                vec![],
                br#"{"items":[{"id":"two","status":"cancelled"}]}"#.to_vec(),
            )
        } else {
            (200, vec![], br#"{"items":[{"id":"one","start":{"date":"2026-01-01"},"end":{"date":"2026-01-02"}}],"nextPageToken":"next"}"#.to_vec())
        }
    });
    let result = google(transport)
        .sync(&json!({"calendar_url": CAL, "namespace": "stable", "pending": [event()]}))
        .unwrap();
    let calls = calls.borrow();
    assert!(calls[0].url.contains("singleEvents=true"));
    assert_eq!(
        calls.iter().map(|c| c.method.as_str()).collect::<Vec<_>>(),
        ["GET", "GET", "POST", "GET"]
    );
    assert_eq!(
        result["uploaded"],
        json!([{"id": 42, "href": format!("google:{CAL}#{remote_id}")}])
    );
    let mut titles = result["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event"]["title"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    titles.sort();
    assert_eq!(titles, ["(Untitled)", "Review, planning; café"]);
}

#[test]
fn upload_body_keeps_local_times_and_rejects_bad_ranges() {
    let body = google_body(&event(), "abcde").unwrap();
    assert!(
        body["start"]["dateTime"]
            .as_str()
            .unwrap()
            .starts_with("2026-09-10T12:00:00")
    );
    assert!(
        google_body(
            &json!({"starts_at": "2026-09-10 12:00", "ends_at": "2026-09-10 11:00"}),
            "abcde"
        )
        .is_err()
    );
}

#[test]
fn google_edit_patches_all_day_dates() {
    let (transport, calls) = fake(|_| (200, vec![], b"{}".to_vec()));
    let all_day = json!({"title": "Holiday", "notes": "", "location": "", "starts_at": "2026-09-10 00:00", "ends_at": "2026-09-11 00:00"});
    let (applied, _) = google(transport)
        .apply_changes("cal", &[json!({"id": 3, "action": "update", "remote_key": "google:cal#abc", "event": all_day})])
        .unwrap();
    assert_eq!(applied, [3]);
    let call = calls.borrow()[0].clone();
    assert_eq!(call.method, "PATCH");
    assert!(call.url.ends_with("/events/abc"));
    let body: Value = serde_json::from_slice(&call.body.unwrap()).unwrap();
    assert_eq!(body["start"], json!({"date": "2026-09-10"}));
}

#[test]
fn discover_lists_primary_first_and_requires_writable() {
    let (transport, calls) = fake(|_| {
        (200, vec![], br#"{"items":[{"id":"b","summary":"Work"},{"id":"me@gmail.com","summary":"Me","primary":true}]}"#.to_vec())
    });
    let result = google(transport).discover().unwrap();
    assert!(calls.borrow()[0].url.contains("minAccessRole=writer"));
    assert_eq!(
        result["calendars"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["url"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["me@gmail.com", "b"]
    );
}

#[test]
fn tasks_sync_pushes_then_lists() {
    let (transport, calls) = fake(|call| {
        match call.method.as_str() {
        "GET" => (200, vec![], br#"{"items":[{"id":"r1","title":"Buy milk","status":"completed","due":"2026-12-01T00:00:00.000Z"},{"id":"gone","deleted":true}]}"#.to_vec()),
        _ => (200, vec![], br#"{"id":"new-remote"}"#.to_vec()),
    }
    });
    let todo = json!({"id": 5, "title": "Call Ann", "notes": "", "due_at": "2026-12-02", "completed": false});
    let mut updated = todo.clone();
    updated["id"] = json!(6);
    let result = google(transport)
        .tasks_sync(
            &json!({"list_id": "@default", "creates": [{"todo": todo, "revision": 1}],
                            "updates": [{"remote_id": "r1", "todo": updated, "revision": 4}],
                            "deletes": [{"id": 9, "remote_id": "old"}]}),
        )
        .unwrap();
    let calls = calls.borrow();
    assert_eq!(
        calls.iter().map(|c| c.method.as_str()).collect::<Vec<_>>(),
        ["DELETE", "PATCH", "POST", "GET"]
    );
    let created: Value = serde_json::from_slice(calls[2].body.as_ref().unwrap()).unwrap();
    assert_eq!(created["due"], "2026-12-02T00:00:00.000Z");
    assert_eq!(
        result["created"],
        json!([{"id": 5, "remote_id": "new-remote", "revision": 1}])
    );
    assert_eq!(result["pushed"], json!([{"id": 6, "revision": 4}]));
    assert_eq!(result["deletions_done"], json!([9]));
    assert_eq!(
        result["remote"],
        json!([{"remote_id": "r1", "title": "Buy milk", "notes": "", "due_at": "2026-12-01", "completed": true}])
    );
}

// ------------------------------------------------------------- invitations & protocol

#[test]
fn parses_invitation_and_builds_reply() {
    let invite = parse_invite(INVITE).unwrap();
    assert_eq!(
        (
            invite["method"].as_str(),
            invite["title"].as_str(),
            invite["organizer_email"].as_str()
        ),
        (Some("REQUEST"), Some("Planning"), Some("ann@example.com"))
    );
    assert_eq!(invite["organizer_name"], "Ann Boss");
    assert!(
        invite["attendees"]
            .as_array()
            .unwrap()
            .contains(&json!("jim@example.com"))
    );
    assert_eq!(invite["cancelled"], false);
    let reply = Component::parse(
        invite_reply(INVITE, "jim@example.com", "Jim", "ACCEPTED").unwrap()["ics"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(reply.text("METHOD").unwrap(), "REPLY");
    let item = reply.walk("VEVENT")[0];
    assert_eq!(item.text("UID").unwrap(), "meet-1@example.com");
    assert_eq!(
        item.prop("ATTENDEE").unwrap().param("PARTSTAT"),
        Some("ACCEPTED")
    );
    assert!(invite_reply(INVITE, "a@b", "", "MAYBE").is_err());
    assert_eq!(
        parse_invite(&INVITE.replace("METHOD:REQUEST", "METHOD:CANCEL")).unwrap()["cancelled"],
        true
    );
}

#[test]
fn handle_reports_safe_and_unexpected_errors() {
    assert_eq!(
        handle(
            json!({"action": "invite_reply", "ics": INVITE, "email": "a@b", "partstat": "MAYBE"})
        )
        .unwrap_err(),
        "Unsupported invitation response."
    );
    assert!(
        handle(json!({"action": "nope"}))
            .unwrap_err()
            .starts_with("Calendar sync failed")
    );
    assert!(
        handle(json!({"action": "invite"}))
            .unwrap_err()
            .contains("missing")
    );
    assert_eq!(
        handle(json!({"action": "invite", "ics": INVITE})).unwrap()["title"],
        "Planning"
    );
}

/// Writes `<name>.rust.json` for every `.ics` in OMARCHY_MAIL_PARITY_DIR so
/// the output can be compared with another implementation.
#[test]
#[ignore = "Parity harness; needs OMARCHY_MAIL_PARITY_DIR"]
fn parity_dump() {
    let Some(directory) = std::env::var_os("OMARCHY_MAIL_PARITY_DIR") else {
        return;
    };
    let (start, end) = window();
    for entry in std::fs::read_dir(&directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("ics") {
            continue;
        }
        let raw = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        let output = match expand::expand(&raw, "h", start, end) {
            Ok(events) => json!({"events": events}),
            Err(CalendarError::Safe(e) | CalendarError::Other(e)) => json!({"error": e}),
        };
        std::fs::write(path.with_extension("rust.json"), output.to_string()).unwrap();
    }
}

#[test]
#[ignore = "Read-only fetch of the configured Google calendar and subscriptions; saves nothing"]
fn live_read_only_fetch() {
    let preferences = crate::preferences::load();
    if let Some(account) = preferences.google_calendar.as_ref() {
        let token = crate::google_calendar::access_token(&account.email).expect("Google token");
        let result = handle(
            json!({"action": "google_sync", "token": token, "calendar_url": account.calendar_id,
                                   "namespace": account.namespace, "pending": [], "changes": []}),
        )
        .expect("Google sync");
        eprintln!(
            "Google calendar: {} events",
            result["events"].as_array().unwrap().len()
        );
        let list = handle(json!({"action": "google_discover", "token": token})).expect("discover");
        for calendar in list["calendars"].as_array().unwrap() {
            let selected = calendar["url"] == account.calendar_id.as_str();
            eprintln!(
                "  {} {}",
                if selected { "→" } else { " " },
                calendar["name"]
            );
        }
    }
    for feed in &preferences.calendar_subscriptions {
        let url = feed.url.replace("webcal://", "https://");
        let result = handle(json!({"action": "subscription", "url": url})).expect("subscription");
        eprintln!(
            "{}: {} events",
            feed.name,
            result["events"].as_array().unwrap().len()
        );
    }
}
