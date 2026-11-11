//! Calendar engine: iCloud CalDAV, Google Calendar and Tasks, public ICS
//! subscriptions, and meeting invitations.
//!
//! `handle` accepts the same JSON requests (and returns the same JSON) as the
//! former Python helper, so the sync code around it is unchanged. Error text
//! never includes credentials, URLs with secrets, or calendar contents.
pub mod expand;
pub mod http;
pub mod ics;

use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use http::{HttpError, Request};
use ics::{Component, Property, When};
use serde_json::{Value, json};
use url::Url;

const LARGE: usize = 20_000_000;
const TOTAL_LIMIT: usize = 20_000;

#[derive(Debug)]
pub enum CalendarError {
    /// A message that is safe and useful to show as-is.
    Safe(String),
    /// An unexpected failure; shown with a generic prefix.
    Other(String),
}

impl CalendarError {
    pub fn safe(message: impl Into<String>) -> Self {
        Self::Safe(message.into())
    }
}

type Result<T> = std::result::Result<T, CalendarError>;

/// How requests reach the network; tests substitute recorded responses.
pub type Transport = Box<dyn Fn(&Request<'_>) -> std::result::Result<http::Response, HttpError>>;

fn network() -> Transport {
    Box::new(|request| http::send(request))
}

/// Runs one calendar request. Mirrors the former helper's JSON protocol.
pub fn handle(request: Value) -> std::result::Result<Value, String> {
    let action = request["action"].as_str().unwrap_or_default().to_string();
    let result = match action.as_str() {
        "subscription" => subscription(str_field(&request, "url")?),
        "discover" => ICloud::new(&request).and_then(|client| client.discover()),
        "sync" => ICloud::new(&request).and_then(|client| client.sync(&request)),
        "google_discover" => Google::new(&request).and_then(|client| client.discover()),
        "google_sync" => Google::new(&request).and_then(|client| client.sync(&request)),
        "tasks_lists" => Google::new(&request).and_then(|client| client.task_lists()),
        "tasks_sync" => Google::new(&request).and_then(|client| client.tasks_sync(&request)),
        "invite" => parse_invite(str_field(&request, "ics")?),
        "invite_reply" => invite_reply(
            str_field(&request, "ics")?,
            str_field(&request, "email")?,
            request["name"].as_str().unwrap_or_default(),
            str_field(&request, "partstat")?,
        ),
        _ => Err(CalendarError::Other(format!("unknown action {action}"))),
    };
    result.map_err(|error| match error {
        CalendarError::Safe(message) => message,
        CalendarError::Other(detail) => {
            format!("Calendar sync failed ({detail}). Local events are retained.")
        }
    })
}

fn str_field<'a>(request: &'a Value, name: &str) -> std::result::Result<&'a str, String> {
    request[name]
        .as_str()
        .ok_or_else(|| format!("Calendar request is missing {name}."))
}

fn str_of<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value[name]
        .as_str()
        .ok_or_else(|| CalendarError::Other(format!("missing {name}")))
}

fn window() -> (NaiveDate, NaiveDate) {
    let today = Local::now().date_naive();
    (today - Duration::days(366), today + Duration::days(731))
}

/// Python-style `urljoin` that keeps the base's host text (including an
/// explicit `:443`), so stored event links stay byte-for-byte stable.
pub fn join(base: &str, reference: &str) -> String {
    if reference.starts_with("https://") || reference.starts_with("http://") {
        return reference.to_string();
    }
    let scheme_end = base.find("://").map(|i| i + 3).unwrap_or(0);
    let path_start = base[scheme_end..]
        .find('/')
        .map(|i| i + scheme_end)
        .unwrap_or(base.len());
    let origin = &base[..path_start];
    if reference.starts_with('/') {
        return format!("{origin}{reference}");
    }
    let path = &base[path_start..];
    let path = path.split(['?', '#']).next().unwrap_or("");
    let directory = &path[..path.rfind('/').map(|i| i + 1).unwrap_or(0)];
    format!("{origin}{directory}{reference}")
}

fn percent_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

// ===================================================================== event times

/// Midnight-to-midnight spans are all-day events in the planner model.
fn all_day(event: &Value) -> bool {
    let (starts, ends) = (
        event["starts_at"].as_str().unwrap_or_default(),
        event["ends_at"].as_str().unwrap_or_default(),
    );
    starts.ends_with(" 00:00") && ends.ends_with(" 00:00") && ends > starts
}

enum Span {
    Days(NaiveDate, NaiveDate),
    Times(DateTime<Local>, DateTime<Local>),
}

fn event_times(event: &Value) -> Result<Span> {
    let parse = |field: &str| {
        NaiveDateTime::parse_from_str(event[field].as_str().unwrap_or_default(), "%Y-%m-%d %H:%M")
            .map_err(|_| {
                CalendarError::safe("An event has an invalid date. Correct it before syncing.")
            })
    };
    let (starts, ends) = (parse("starts_at")?, parse("ends_at")?);
    if all_day(event) {
        return Ok(Span::Days(starts.date(), ends.date()));
    }
    let local = |naive: NaiveDateTime| {
        Local
            .from_local_datetime(&naive)
            .earliest()
            .ok_or_else(|| CalendarError::safe("An event time does not exist in this time zone."))
    };
    let (starts, ends) = (local(starts)?, local(ends)?);
    if ends <= starts {
        return Err(CalendarError::safe(
            "An event ends before it starts. Correct its dates before syncing.",
        ));
    }
    Ok(Span::Times(starts, ends))
}

/// A new single event as iCalendar text, times in UTC.
pub fn serialize(event: &Value, uid: &str) -> Result<String> {
    let parse = |field: &str| {
        NaiveDateTime::parse_from_str(event[field].as_str().unwrap_or_default(), "%Y-%m-%d %H:%M")
            .ok()
            .and_then(|naive| Local.from_local_datetime(&naive).earliest())
            .map(|at| at.with_timezone(&Utc))
            .ok_or_else(|| {
                CalendarError::safe("An event has an invalid date. Correct it before syncing.")
            })
    };
    let (starts, ends) = (parse("starts_at")?, parse("ends_at")?);
    if ends <= starts {
        return Err(CalendarError::safe(
            "An event ends before it starts. Correct its dates before syncing.",
        ));
    }
    let mut item = Component::new("VEVENT");
    item.push(Property::text("UID", uid));
    item.push(Property::new("DTSTAMP", ics::utc_stamp(Utc::now())));
    item.push(Property::new("DTSTART", ics::utc_stamp(starts)));
    item.push(Property::new("DTEND", ics::utc_stamp(ends)));
    for (name, field) in [
        ("SUMMARY", "title"),
        ("DESCRIPTION", "notes"),
        ("LOCATION", "location"),
    ] {
        item.push(Property::text(
            name,
            event[field].as_str().unwrap_or_default(),
        ));
    }
    let mut calendar = Component::new("VCALENDAR");
    calendar.push(Property::new("VERSION", "2.0"));
    calendar.push(Property::new("PRODID", "-//Omarchy Mail//Calendar//EN"));
    calendar.components.push(item);
    Ok(calendar.to_ics())
}

// ===================================================================== iCloud CalDAV

const DAV: &str = "DAV:";
const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";

fn icloud_trusted(url: &str) -> Result<Url> {
    let parsed = Url::parse(url)
        .map_err(|_| CalendarError::safe("iCloud returned an untrusted server address."))?;
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let port_ok = parsed.port().is_none_or(|port| port == 443);
    if parsed.scheme() != "https"
        || !(host == "icloud.com" || host.ends_with(".icloud.com"))
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !port_ok
    {
        return Err(CalendarError::safe(
            "iCloud returned an untrusted server address.",
        ));
    }
    Ok(parsed)
}

struct ICloud {
    auth: String,
    transport: Transport,
}

struct DavResponse {
    status: u16,
    body: Vec<u8>,
    url: String,
    etag: Option<String>,
}

impl ICloud {
    fn new(request: &Value) -> Result<Self> {
        use base64::Engine;
        let credentials = format!(
            "{}:{}",
            str_of(request, "username")?,
            str_of(request, "password")?
        );
        Ok(Self {
            auth: format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(credentials)
            ),
            transport: network(),
        })
    }

    fn request(
        &self,
        method: &str,
        url: &str,
        body: Option<&[u8]>,
        headers: &[(&str, String)],
        acceptable: &[u16],
    ) -> Result<DavResponse> {
        let mut url = url.to_string();
        for _ in 0..5 {
            let parsed = icloud_trusted(&url)?;
            let mut all = vec![("Authorization", self.auth.clone())];
            if !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("Content-Type"))
            {
                all.push(("Content-Type", "application/xml; charset=utf-8".into()));
            }
            all.extend(headers.iter().cloned());
            let response = (self.transport)(&Request {
                method,
                url: &parsed,
                headers: &all,
                body,
                limit: LARGE,
                allow_address: None,
            })
            .map_err(|error| match error {
                HttpError::TooLarge => CalendarError::safe(
                    "Calendar response is too large; local events were retained.",
                ),
                other => CalendarError::Other(format!("iCloud request: {other}")),
            })?;
            if matches!(response.status, 301 | 302 | 307 | 308) {
                let location = response.header("Location").unwrap_or_default().to_string();
                url = join(&url, &location);
                icloud_trusted(&url)?;
                continue;
            }
            if !acceptable.contains(&response.status) {
                if matches!(response.status, 401 | 403) {
                    return Err(CalendarError::safe(
                        "iCloud refused access. Check the Apple Account and app-specific password, and calendar permissions.",
                    ));
                }
                return Err(CalendarError::safe(format!(
                    "iCloud request failed (HTTP {}). Local events are retained.",
                    response.status
                )));
            }
            let etag = response.header("ETag").map(ToOwned::to_owned);
            return Ok(DavResponse {
                status: response.status,
                body: response.body,
                url,
                etag,
            });
        }
        Err(CalendarError::safe("Too many iCloud redirects."))
    }

    fn propfind(&self, url: &str, props: &str, depth: &str) -> Result<(String, String)> {
        let body = format!(
            "<d:propfind xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:prop>{props}</d:prop></d:propfind>"
        );
        let response = self.request(
            "PROPFIND",
            url,
            Some(body.as_bytes()),
            &[("Depth", depth.into())],
            &[200, 201, 204, 207],
        )?;
        Ok((
            String::from_utf8_lossy(&response.body).into_owned(),
            response.url,
        ))
    }

    fn discover(&self) -> Result<Value> {
        let (xml, url) = self.propfind(
            "https://caldav.icloud.com/",
            "<d:current-user-principal/>",
            "0",
        )?;
        let principal = join(&url, &property_href(&xml, (DAV, "current-user-principal"))?);
        icloud_trusted(&principal)?;
        let (xml, url) = self.propfind(&principal, "<c:calendar-home-set/>", "0")?;
        let home = join(&url, &property_href(&xml, (CALDAV, "calendar-home-set"))?);
        icloud_trusted(&home)?;
        let (xml, url) = self.propfind(
            &home,
            "<d:resourcetype/><d:displayname/><c:supported-calendar-component-set/>",
            "1",
        )?;
        let document = parse_xml(&xml)?;
        let mut calendars = Vec::new();
        for response in children(document.root_element(), (DAV, "response")) {
            for prop in good_props(response) {
                let Some(kind) = child(prop, (DAV, "resourcetype")) else {
                    continue;
                };
                if child(kind, (CALDAV, "calendar")).is_none() {
                    continue;
                }
                let components = child(prop, (CALDAV, "supported-calendar-component-set"))
                    .map(|set| {
                        children(set, (CALDAV, "comp"))
                            .map(|c| c.attribute("name").unwrap_or("").to_string())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if !components.is_empty() && !components.iter().any(|name| name == "VEVENT") {
                    continue;
                }
                if let Some(href) = child(response, (DAV, "href")).and_then(|h| h.text()) {
                    let address = join(&url, href.trim());
                    icloud_trusted(&address)?;
                    let name = child(prop, (DAV, "displayname"))
                        .and_then(|n| n.text())
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or("Calendar");
                    calendars.push(json!({"url": address, "name": name}));
                }
            }
        }
        if calendars.is_empty() {
            return Err(CalendarError::safe(
                "No event calendars found in this iCloud account.",
            ));
        }
        Ok(json!({"calendars": calendars}))
    }

    fn apply_changes(&self, changes: &[Value]) -> Result<(Vec<i64>, Vec<i64>)> {
        let (mut applied, mut dropped) = (Vec::new(), Vec::new());
        for change in changes {
            let id = change["id"].as_i64().unwrap_or_default();
            let href = str_of(change, "href")?;
            icloud_trusted(href)?;
            if change["action"] == "delete" {
                self.request("DELETE", href, None, &[], &[200, 204, 404, 410])?;
                applied.push(id);
                continue;
            }
            let response = self.request("GET", href, None, &[], &[200, 404, 410])?;
            if response.status != 200 {
                dropped.push(id);
                continue;
            }
            let Ok(mut calendar) = Component::parse(&String::from_utf8_lossy(&response.body))
            else {
                dropped.push(id);
                continue;
            };
            let event = &change["event"];
            let span = event_times(event)?;
            {
                let mut items = calendar.walk_mut("VEVENT");
                if items.len() != 1 || items[0].has("RRULE") || items[0].has("RECURRENCE-ID") {
                    dropped.push(id); // recurring series are edited in Apple Calendar
                    continue;
                }
                let item = &mut items[0];
                for name in [
                    "SUMMARY",
                    "DESCRIPTION",
                    "LOCATION",
                    "DTSTART",
                    "DTEND",
                    "DURATION",
                    "DTSTAMP",
                    "LAST-MODIFIED",
                ] {
                    item.remove(name);
                }
                item.push(Property::text(
                    "SUMMARY",
                    event["title"].as_str().unwrap_or_default(),
                ));
                for (name, field) in [("DESCRIPTION", "notes"), ("LOCATION", "location")] {
                    let value = event[field].as_str().unwrap_or_default();
                    if !value.is_empty() {
                        item.push(Property::text(name, value));
                    }
                }
                match span {
                    Span::Days(starts, ends) => {
                        item.push(
                            Property::new("DTSTART", ics::date_stamp(starts))
                                .with_param("VALUE", "DATE"),
                        );
                        item.push(
                            Property::new("DTEND", ics::date_stamp(ends))
                                .with_param("VALUE", "DATE"),
                        );
                    }
                    Span::Times(starts, ends) => {
                        item.push(Property::new(
                            "DTSTART",
                            ics::utc_stamp(starts.with_timezone(&Utc)),
                        ));
                        item.push(Property::new(
                            "DTEND",
                            ics::utc_stamp(ends.with_timezone(&Utc)),
                        ));
                    }
                }
                let now = ics::utc_stamp(Utc::now());
                item.push(Property::new("DTSTAMP", now.clone()));
                item.push(Property::new("LAST-MODIFIED", now));
                let sequence = item
                    .text("SEQUENCE")
                    .and_then(|s| s.trim().parse::<i64>().ok())
                    .unwrap_or(0)
                    + 1;
                item.set(Property::new("SEQUENCE", sequence.to_string()));
            }
            let mut headers = vec![("Content-Type", "text/calendar; charset=utf-8".to_string())];
            if let Some(etag) = response.etag {
                headers.push(("If-Match", etag));
            }
            let written = self.request(
                "PUT",
                href,
                Some(calendar.to_ics().as_bytes()),
                &headers,
                &[200, 201, 204, 412],
            )?;
            if written.status == 412 {
                dropped.push(id)
            } else {
                applied.push(id)
            }
        }
        Ok((applied, dropped))
    }

    fn sync(&self, request: &Value) -> Result<Value> {
        let (applied, dropped) = self.apply_changes(
            request["changes"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default(),
        )?;
        let mut url = str_of(request, "calendar_url")?.to_string();
        icloud_trusted(&url)?;
        if !url.ends_with('/') {
            url.push('/');
        }
        let (start, end) = window();
        let body = b"<c:calendar-query xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name=\"VCALENDAR\"><c:comp-filter name=\"VEVENT\"/></c:comp-filter></c:filter></c:calendar-query>";
        let response = self.request(
            "REPORT",
            &url,
            Some(body),
            &[("Depth", "1".into())],
            &[200, 201, 204, 207],
        )?;
        let resolved = response.url.clone();
        let xml = String::from_utf8_lossy(&response.body).into_owned();
        let document = parse_xml(&xml).map_err(|_| {
            CalendarError::safe("Invalid calendar response; cached events were retained.")
        })?;
        let root = document.root_element();
        if !is(root, (DAV, "multistatus")) {
            return Err(CalendarError::safe(
                "Invalid calendar response; cached events were retained.",
            ));
        }
        let mut events = Vec::new();
        for item in children(root, (DAV, "response")) {
            let resource = child(item, (DAV, "href"))
                .and_then(|h| h.text())
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .ok_or_else(|| {
                    CalendarError::safe(
                        "Incomplete calendar response; cached events were retained.",
                    )
                })?;
            let href = join(&resolved, resource);
            icloud_trusted(&href)?;
            // iCloud includes the calendar collection itself; it is not an event.
            if href.trim_end_matches('/') == resolved.trim_end_matches('/') {
                continue;
            }
            let mut raw = good_props(item).find_map(|prop| {
                child(prop, (CALDAV, "calendar-data"))
                    .and_then(|d| d.text())
                    .map(ToOwned::to_owned)
            });
            if raw.is_none() {
                // iCloud may 404 the inline calendar-data while the event exists.
                let fetched = self.request("GET", &href, None, &[], &[200, 201, 204, 207])?;
                raw = Some(String::from_utf8_lossy(&fetched.body).into_owned());
            }
            events.extend(expand::expand(&raw.unwrap_or_default(), &href, start, end)?);
            if events.len() > TOTAL_LIMIT {
                return Err(CalendarError::safe(
                    "Calendar has too many event instances to display.",
                ));
            }
        }
        let namespace = request["namespace"].as_str().unwrap_or_default();
        let mut uploaded = Vec::new();
        for event in request["pending"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let id = event["id"].as_i64().unwrap_or_default();
            let uid = format!("{namespace}-{id}");
            let href = join(&url, &format!("{uid}.ics"));
            let mut raw = serialize(event, &uid)?;
            let headers = [
                ("If-None-Match", "*".to_string()),
                ("Content-Type", "text/calendar; charset=utf-8".to_string()),
            ];
            let put = self.request(
                "PUT",
                &href,
                Some(raw.as_bytes()),
                &headers,
                &[201, 204, 412],
            )?;
            if put.status == 412 {
                let existing = self.request("GET", &href, None, &[], &[200, 201, 204, 207])?;
                raw = String::from_utf8_lossy(&existing.body).into_owned();
                let same = Component::parse(&raw)
                    .ok()
                    .and_then(|calendar| {
                        calendar.walk("VEVENT").first().and_then(|e| e.text("UID"))
                    })
                    .is_some_and(|existing_uid| existing_uid == uid);
                if !same {
                    return Err(CalendarError::safe(
                        "Calendar resource collision; no existing event was overwritten.",
                    ));
                }
            }
            uploaded.push(json!({"id": id, "href": href}));
            events.retain(|item| item["href"] != href.as_str());
            events.extend(expand::expand(&raw, &href, start, end)?);
        }
        Ok(json!({"events": events, "uploaded": uploaded, "applied": applied, "dropped": dropped}))
    }
}

fn parse_xml(xml: &str) -> Result<roxmltree::Document<'_>> {
    roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            ..Default::default()
        },
    )
    .map_err(|_| CalendarError::safe("Invalid calendar response; cached events were retained."))
}

fn is(node: roxmltree::Node<'_, '_>, (namespace, name): (&str, &str)) -> bool {
    node.is_element()
        && node.tag_name().name() == name
        && node.tag_name().namespace() == Some(namespace)
}

fn children<'a, 'b>(
    node: roxmltree::Node<'a, 'b>,
    tag: (&'static str, &'static str),
) -> impl Iterator<Item = roxmltree::Node<'a, 'b>> {
    node.children().filter(move |child| is(*child, tag))
}

fn child<'a, 'b>(
    node: roxmltree::Node<'a, 'b>,
    tag: (&'static str, &'static str),
) -> Option<roxmltree::Node<'a, 'b>> {
    children(node, tag).next()
}

fn good_props<'a, 'b>(
    response: roxmltree::Node<'a, 'b>,
) -> impl Iterator<Item = roxmltree::Node<'a, 'b>> {
    children(response, (DAV, "propstat")).filter_map(|stat| {
        let ok = child(stat, (DAV, "status"))
            .and_then(|s| s.text())
            .is_some_and(|s| s.contains(" 200 "));
        if ok { child(stat, (DAV, "prop")) } else { None }
    })
}

fn property_href(xml: &str, tag: (&'static str, &'static str)) -> Result<String> {
    let document = parse_xml(xml)?;
    for response in children(document.root_element(), (DAV, "response")) {
        for prop in good_props(response) {
            if let Some(href) = child(prop, tag)
                .and_then(|p| child(p, (DAV, "href")))
                .and_then(|h| h.text())
            {
                return Ok(href.trim().to_string());
            }
        }
    }
    Err(CalendarError::safe(
        "Could not discover the iCloud calendar account.",
    ))
}

// ===================================================================== Google

const GOOGLE_API: &str = "https://www.googleapis.com/calendar/v3";
const TASKS_API: &str = "https://tasks.googleapis.com/tasks/v1";

pub fn google_trusted(url: &str) -> Result<Url> {
    let parsed = Url::parse(url)
        .map_err(|_| CalendarError::safe("Google returned an untrusted server address."))?;
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let prefix = match host.as_str() {
        "www.googleapis.com" => "/calendar/v3/",
        "tasks.googleapis.com" => "/tasks/v1/",
        _ => {
            return Err(CalendarError::safe(
                "Google returned an untrusted server address.",
            ));
        }
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some_and(|port| port != 443)
        || !parsed.path().starts_with(prefix)
    {
        return Err(CalendarError::safe(
            "Google returned an untrusted server address.",
        ));
    }
    Ok(parsed)
}

fn calendar_url(calendar_id: &str, suffix: &str) -> String {
    format!(
        "{GOOGLE_API}/calendars/{}/events{suffix}",
        percent_encode(calendar_id)
    )
}

struct Google {
    auth: String,
    transport: Transport,
}

impl Google {
    fn new(request: &Value) -> Result<Self> {
        Ok(Self {
            auth: format!("Bearer {}", str_of(request, "token")?),
            transport: network(),
        })
    }

    fn request(
        &self,
        method: &str,
        url: &str,
        body: Option<&Value>,
        acceptable: &[u16],
    ) -> Result<(u16, Value)> {
        let parsed = google_trusted(url)?;
        let data = body.map(|body| body.to_string());
        let mut headers = vec![
            ("Authorization", self.auth.clone()),
            ("Accept", "application/json".into()),
        ];
        if data.is_some() {
            headers.push(("Content-Type", "application/json; charset=utf-8".into()));
        }
        let response = (self.transport)(&Request {
            method,
            url: &parsed,
            headers: &headers,
            body: data.as_deref().map(str::as_bytes),
            limit: LARGE,
            allow_address: None,
        })
        .map_err(|error| match error {
            HttpError::TooLarge => {
                CalendarError::safe("Calendar response is too large; local events were retained.")
            }
            other => CalendarError::Other(format!("Google request: {other}")),
        })?;
        if !acceptable.contains(&response.status) {
            return Err(match response.status {
                401 => CalendarError::safe(
                    "Google sign-in has expired. Sign in again in Settings → Calendar.",
                ),
                403 => CalendarError::safe(
                    "Google refused calendar access. Check that the Google Calendar API is enabled for your OAuth client and that calendar access was granted.",
                ),
                status => CalendarError::safe(format!(
                    "Google Calendar request failed (HTTP {status}). Local events are retained."
                )),
            });
        }
        let value = if response.body.iter().all(u8::is_ascii_whitespace) {
            json!({})
        } else {
            serde_json::from_slice(&response.body)
                .map_err(|_| CalendarError::Other("invalid Google response".into()))?
        };
        Ok((response.status, value))
    }

    fn pages(&self, url: &str, params: &[(&str, String)]) -> Result<Vec<Value>> {
        let mut pages = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..200 {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            for (name, value) in params {
                query.append_pair(name, value);
            }
            if let Some(token) = &token {
                query.append_pair("pageToken", token);
            }
            let (_, page) =
                self.request("GET", &format!("{url}?{}", query.finish()), None, &[200])?;
            token = page["nextPageToken"].as_str().map(ToOwned::to_owned);
            pages.push(page);
            if token.is_none() {
                return Ok(pages);
            }
        }
        Err(CalendarError::safe(
            "Google Calendar returned too many pages.",
        ))
    }

    fn discover(&self) -> Result<Value> {
        let mut calendars = Vec::new();
        for page in self.pages(
            &format!("{GOOGLE_API}/users/me/calendarList"),
            &[
                ("minAccessRole", "writer".into()),
                ("maxResults", "250".into()),
            ],
        )? {
            for item in page["items"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) else {
                    continue;
                };
                if item["deleted"].as_bool() == Some(true) {
                    continue;
                }
                let name = item["summaryOverride"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| item["summary"].as_str().filter(|s| !s.is_empty()))
                    .unwrap_or("Calendar");
                calendars.push((
                    item["primary"].as_bool() == Some(true),
                    json!({"url": id, "name": name}),
                ));
            }
        }
        if calendars.is_empty() {
            return Err(CalendarError::safe(
                "No writable calendars found in this Google account.",
            ));
        }
        calendars.sort_by(|(a_primary, a), (b_primary, b)| {
            b_primary.cmp(a_primary).then_with(|| {
                a["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_lowercase()
                    .cmp(&b["name"].as_str().unwrap_or_default().to_lowercase())
            })
        });
        Ok(json!({"calendars": calendars.into_iter().map(|(_, c)| c).collect::<Vec<_>>()}))
    }

    fn apply_changes(&self, calendar_id: &str, changes: &[Value]) -> Result<(Vec<i64>, Vec<i64>)> {
        let (mut applied, mut dropped) = (Vec::new(), Vec::new());
        for change in changes {
            let id = change["id"].as_i64().unwrap_or_default();
            let key = change["remote_key"].as_str().unwrap_or_default();
            let event_id = key.split_once('#').map(|(_, id)| id).unwrap_or(key);
            let url = calendar_url(calendar_id, &format!("/{}", percent_encode(event_id)));
            if change["action"] == "delete" {
                self.request("DELETE", &url, None, &[200, 204, 404, 410])?;
                applied.push(id);
                continue;
            }
            let event = &change["event"];
            let (start, end) = google_times(event)?;
            let body = json!({"summary": event["title"], "description": event["notes"], "location": event["location"], "start": start, "end": end});
            let (status, _) = self.request("PATCH", &url, Some(&body), &[200, 404, 410])?;
            if status == 200 {
                applied.push(id)
            } else {
                dropped.push(id)
            }
        }
        Ok((applied, dropped))
    }

    fn sync(&self, request: &Value) -> Result<Value> {
        let calendar_id = str_of(request, "calendar_url")?;
        let (applied, dropped) = self.apply_changes(
            calendar_id,
            request["changes"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default(),
        )?;
        let (start, end) = window();
        let bound = |date: NaiveDate| {
            Utc.from_utc_datetime(&date.and_time(NaiveTime::MIN))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        };
        let params = [
            ("singleEvents", "true".to_string()),
            ("showDeleted", "false".to_string()),
            ("maxResults", "2500".to_string()),
            ("timeMin", bound(start)),
            ("timeMax", bound(end)),
        ];
        let mut events = Vec::new();
        for page in self.pages(&calendar_url(calendar_id, ""), &params)? {
            for item in page["items"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                if let Some(mapped) = google_event(calendar_id, item)? {
                    events.push(mapped);
                }
            }
            if events.len() > TOTAL_LIMIT {
                return Err(CalendarError::safe(
                    "Calendar has too many event instances to display.",
                ));
            }
        }
        let namespace = request["namespace"].as_str().unwrap_or_default();
        let mut uploaded = Vec::new();
        for event in request["pending"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let id = event["id"].as_i64().unwrap_or_default();
            let remote_id = google_event_id(namespace, id)?;
            let (status, mut saved) = self.request(
                "POST",
                &calendar_url(calendar_id, ""),
                Some(&google_body(event, &remote_id)?),
                &[200, 409],
            )?;
            if status == 409 {
                // An earlier attempt already created this ID; fetch it instead of duplicating.
                saved = self
                    .request(
                        "GET",
                        &calendar_url(calendar_id, &format!("/{}", percent_encode(&remote_id))),
                        None,
                        &[200],
                    )?
                    .1;
            }
            let href = format!("google:{calendar_id}#{remote_id}");
            uploaded.push(json!({"id": id, "href": href}));
            events.retain(|item| item["href"] != href.as_str());
            if let Some(mapped) = google_event(calendar_id, &saved)? {
                events.push(mapped);
            }
        }
        Ok(json!({"events": events, "uploaded": uploaded, "applied": applied, "dropped": dropped}))
    }

    fn task_lists(&self) -> Result<Value> {
        let mut lists = Vec::new();
        for page in self.pages(
            &format!("{TASKS_API}/users/@me/lists"),
            &[("maxResults", "100".into())],
        )? {
            for item in page["items"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                let name = item["title"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .unwrap_or("Tasks");
                lists.push(json!({"url": item["id"], "name": name}));
            }
        }
        if lists.is_empty() {
            return Err(CalendarError::safe("No Google task lists were found."));
        }
        Ok(json!({"calendars": lists}))
    }

    fn tasks_sync(&self, request: &Value) -> Result<Value> {
        let base = format!(
            "{TASKS_API}/lists/{}/tasks",
            percent_encode(str_of(request, "list_id")?)
        );
        let (mut created, mut pushed, mut deleted) = (Vec::new(), Vec::new(), Vec::new());
        for row in request["deletes"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            self.request(
                "DELETE",
                &format!("{base}/{}", percent_encode(str_of(row, "remote_id")?)),
                None,
                &[200, 204, 404, 410],
            )?;
            deleted.push(row["id"].clone());
        }
        for update in request["updates"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let url = format!("{base}/{}", percent_encode(str_of(update, "remote_id")?));
            let (status, _) = self.request(
                "PATCH",
                &url,
                Some(&task_body(&update["todo"])?),
                &[200, 404, 410],
            )?;
            if status == 200 {
                pushed.push(json!({"id": update["todo"]["id"], "revision": update["revision"]}));
            }
        }
        for create in request["creates"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let (_, saved) =
                self.request("POST", &base, Some(&task_body(&create["todo"])?), &[200])?;
            created.push(json!({"id": create["todo"]["id"], "remote_id": saved["id"], "revision": create["revision"]}));
        }
        let mut tasks = Vec::new();
        let params = [
            ("showCompleted", "true".to_string()),
            ("showHidden", "true".to_string()),
            ("maxResults", "100".to_string()),
        ];
        for page in self.pages(&base, &params)? {
            for item in page["items"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                if item["deleted"].as_bool() != Some(true) {
                    tasks.push(remote_task(item));
                }
            }
            if tasks.len() > TOTAL_LIMIT {
                return Err(CalendarError::safe("Too many tasks to sync safely."));
            }
        }
        Ok(
            json!({"created": created, "pushed": pushed, "deletions_done": deleted, "remote": tasks}),
        )
    }
}

fn google_time(value: &Value) -> Result<String> {
    if let Some(at) = value["dateTime"].as_str() {
        let parsed = DateTime::parse_from_rfc3339(at)
            .map_err(|_| CalendarError::Other("invalid Google time".into()))?;
        return Ok(When::Fixed(parsed).local_text());
    }
    if let Some(date) = value["date"].as_str() {
        let parsed = NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .map_err(|_| CalendarError::Other("invalid Google date".into()))?;
        return Ok(When::Date(parsed).local_text());
    }
    Err(CalendarError::safe(
        "Google returned an event without a time; cached events were retained.",
    ))
}

fn google_event(calendar_id: &str, item: &Value) -> Result<Option<Value>> {
    if item["status"] == "cancelled" {
        return Ok(None);
    }
    let id = item["id"].as_str().unwrap_or_default();
    let series = item["recurringEventId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let title = item["summary"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("(Untitled)");
    Ok(Some(json!({
        "key": format!("google:{calendar_id}#{id}"),
        "href": format!("google:{calendar_id}#{series}"),
        "event": {
            "id": 0, "title": title, "notes": item["description"].as_str().unwrap_or_default(),
            "location": item["location"].as_str().unwrap_or_default(),
            "starts_at": google_time(&item["start"])?, "ends_at": google_time(&item["end"])?, "message_id": null,
        },
        "recurring": item["recurringEventId"].as_str().is_some_and(|s| !s.is_empty()) || item["recurrence"].is_array(),
    })))
}

/// Google accepts client IDs of base32hex characters (0-9, a-v); a UUID's hex
/// digits fit, so the same local event always maps to the same remote ID.
pub fn google_event_id(namespace: &str, local_id: i64) -> Result<String> {
    let value = format!(
        "{}e{local_id}",
        namespace
            .to_lowercase()
            .chars()
            .filter(char::is_ascii_hexdigit)
            .collect::<String>()
    );
    if value.len() < 5 {
        return Err(CalendarError::safe("Invalid calendar namespace."));
    }
    Ok(value)
}

fn google_times(event: &Value) -> Result<(Value, Value)> {
    Ok(match event_times(event)? {
        Span::Times(starts, ends) => (
            json!({"dateTime": starts.to_rfc3339()}),
            json!({"dateTime": ends.to_rfc3339()}),
        ),
        Span::Days(starts, ends) => (
            json!({"date": starts.format("%Y-%m-%d").to_string()}),
            json!({"date": ends.format("%Y-%m-%d").to_string()}),
        ),
    })
}

fn google_body(event: &Value, remote_id: &str) -> Result<Value> {
    let (start, end) = google_times(event)?;
    Ok(
        json!({"id": remote_id, "summary": event["title"], "description": event["notes"], "location": event["location"], "start": start, "end": end}),
    )
}

fn task_body(todo: &Value) -> Result<Value> {
    let due = todo["due_at"]
        .as_str()
        .map(str::trim)
        .filter(|due| !due.is_empty());
    let due = match due {
        Some(due) => {
            let date = NaiveDate::parse_from_str(due.get(..10).unwrap_or(due), "%Y-%m-%d")
                .map_err(|_| CalendarError::safe("A todo has an invalid due date."))?;
            json!(format!("{}T00:00:00.000Z", date.format("%Y-%m-%d")))
        }
        None => Value::Null,
    };
    Ok(json!({
        "title": todo["title"], "notes": todo["notes"],
        "status": if todo["completed"].as_bool() == Some(true) { "completed" } else { "needsAction" },
        "due": due,
    }))
}

fn remote_task(item: &Value) -> Value {
    json!({
        "remote_id": item["id"],
        "title": item["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("(Untitled)"),
        "notes": item["notes"].as_str().unwrap_or_default(),
        "due_at": item["due"].as_str().and_then(|due| due.get(..10)),
        "completed": item["status"] == "completed",
    })
}

// ===================================================================== subscriptions

fn public_feed_url(url: &str) -> Result<Url> {
    let parsed = Url::parse(url)
        .map_err(|_| CalendarError::safe("Subscriptions require a public HTTPS calendar URL."))?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some_and(|port| port != 443)
    {
        return Err(CalendarError::safe(
            "Subscriptions require a public HTTPS calendar URL.",
        ));
    }
    Ok(parsed)
}

pub fn parse_subscription(raw: &str) -> Result<Value> {
    if !raw.trim().to_uppercase().ends_with("END:VCALENDAR") {
        return Err(CalendarError::safe(
            "The feed is not a complete iCalendar file. Cached fixtures are retained.",
        ));
    }
    let calendar = Component::parse(raw)
        .map_err(|_| CalendarError::safe("The URL did not return an iCalendar feed."))?;
    if calendar.name != "VCALENDAR" {
        return Err(CalendarError::safe(
            "The URL did not return an iCalendar feed.",
        ));
    }
    let (start, end) = window();
    // A complete snapshot handles rescheduled and cancelled fixtures without duplicates.
    let mut order = Vec::new();
    let mut unique = std::collections::HashMap::new();
    for item in expand::expand(raw, "subscription", start, end)? {
        let key = item["key"].as_str().unwrap_or_default().to_string();
        if !unique.contains_key(&key) {
            order.push(key.clone());
        }
        unique.insert(key, item["event"].clone());
    }
    Ok(
        json!({"events": order.into_iter().filter_map(|key| unique.remove(&key)).collect::<Vec<_>>()}),
    )
}

fn subscription(url: &str) -> Result<Value> {
    let mut url = url.to_string();
    for _ in 0..5 {
        let parsed = public_feed_url(&url)?;
        // Deliberately no credentials, cookies or Authorization header.
        let response = http::send(&Request {
            method: "GET",
            url: &parsed,
            headers: &[("Accept", "text/calendar".into())],
            body: None,
            limit: 5_000_000,
            allow_address: Some(&http::is_public),
        })
        .map_err(|error| match error {
            HttpError::Blocked => CalendarError::safe(
                "Subscriptions cannot access private or local network addresses.",
            ),
            HttpError::TooLarge => {
                CalendarError::safe("Subscription is too large. Cached fixtures are retained.")
            }
            HttpError::Failed(detail) => {
                CalendarError::Other(format!("subscription download: {detail}"))
            }
        })?;
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            url = join(&url, response.header("Location").unwrap_or_default());
            continue;
        }
        if response.status != 200 {
            return Err(CalendarError::safe(format!(
                "Subscription returned HTTP {}. Cached fixtures are retained.",
                response.status
            )));
        }
        return parse_subscription(&String::from_utf8_lossy(&response.body));
    }
    Err(CalendarError::safe("Too many subscription redirects."))
}

// ===================================================================== invitations

fn address(property: Option<&Property>) -> String {
    let text = property
        .map(|p| p.value.trim().to_string())
        .unwrap_or_default();
    match text.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("mailto:") => text[7..].to_string(),
        _ => text,
    }
}

fn invite_event(calendar: &Component) -> Result<&Component> {
    let events = calendar.walk("VEVENT");
    events
        .iter()
        .find(|event| !event.has("RECURRENCE-ID"))
        .or_else(|| events.first())
        .copied()
        .ok_or_else(|| CalendarError::safe("The invitation has no event."))
}

pub fn parse_invite(raw: &str) -> Result<Value> {
    let calendar = Component::parse(raw)
        .map_err(|_| CalendarError::safe("The invitation could not be read."))?;
    let method = calendar
        .text("METHOD")
        .unwrap_or_else(|| "PUBLISH".into())
        .trim()
        .to_uppercase();
    let item = invite_event(&calendar)?;
    let begin = item
        .prop("DTSTART")
        .and_then(|p| ics::property_when(p, Some(&calendar)))
        .ok_or_else(|| CalendarError::safe("The invitation has no start time."))?;
    let finish = match item
        .prop("DTEND")
        .and_then(|p| ics::property_when(p, Some(&calendar)))
    {
        Some(end) => end,
        None => match item.text("DURATION").and_then(|d| ics::parse_duration(&d)) {
            Some(duration) => begin.add(duration),
            None if begin.is_date() => begin.add(Duration::days(1)),
            None => begin,
        },
    };
    let organizer = item.prop("ORGANIZER");
    let cancelled = method == "CANCEL"
        || item
            .text("STATUS")
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("CANCELLED"));
    Ok(json!({
        "method": method,
        "uid": item.text("UID").unwrap_or_default(),
        "title": item.text("SUMMARY").unwrap_or_else(|| "(Untitled)".into()),
        "notes": item.text("DESCRIPTION").unwrap_or_default(),
        "location": item.text("LOCATION").unwrap_or_default(),
        "starts_at": begin.local_text(),
        "ends_at": finish.local_text(),
        "recurring": item.has("RRULE"),
        "sequence": item.text("SEQUENCE").and_then(|s| s.trim().parse::<i64>().ok()).unwrap_or(0),
        "organizer_email": address(organizer),
        "organizer_name": organizer.and_then(|p| p.param("CN")).unwrap_or_default(),
        "attendees": item.props("ATTENDEE").map(|a| address(Some(a)).to_lowercase()).collect::<Vec<_>>(),
        "cancelled": cancelled,
    }))
}

pub fn invite_reply(raw: &str, email: &str, name: &str, partstat: &str) -> Result<Value> {
    if !matches!(partstat, "ACCEPTED" | "TENTATIVE" | "DECLINED") {
        return Err(CalendarError::safe("Unsupported invitation response."));
    }
    let source = Component::parse(raw)
        .map_err(|_| CalendarError::safe("The invitation could not be read."))?;
    let original = invite_event(&source)?;
    let mut item = Component::new("VEVENT");
    for property in [
        "UID",
        "SEQUENCE",
        "DTSTART",
        "DTEND",
        "SUMMARY",
        "ORGANIZER",
        "RECURRENCE-ID",
    ] {
        if let Some(found) = original.prop(property) {
            item.push(found.clone());
        }
    }
    item.push(Property::new("DTSTAMP", ics::utc_stamp(Utc::now())));
    let mut attendee =
        Property::new("ATTENDEE", format!("mailto:{email}")).with_param("PARTSTAT", partstat);
    if !name.trim().is_empty() {
        attendee = attendee.with_param("CN", name.trim());
    }
    item.push(attendee);
    let mut reply = Component::new("VCALENDAR");
    reply.push(Property::new("PRODID", "-//Omarchy Mail//Calendar//EN"));
    reply.push(Property::new("VERSION", "2.0"));
    reply.push(Property::new("METHOD", "REPLY"));
    reply.components.push(item);
    Ok(json!({"ics": reply.to_ics()}))
}

#[cfg(test)]
mod tests;
