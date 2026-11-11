//! Turns iCalendar resources into planner events, expanding recurrences
//! (RRULE/RDATE/EXDATE with moved or cancelled instances) inside a window.
//!
//! Keys are `href#UID#start` with the start in Python `isoformat()` form so
//! they match those stored by earlier versions.
use super::CalendarError;
use super::ics::{self, Component, When};
use chrono::{DateTime, Duration, Local, NaiveDate, NaiveTime, TimeZone, Utc};
use serde_json::{Value, json};
use std::str::FromStr;

const RESOURCE_LIMIT: usize = 10_000;

fn carrier(when: &When) -> rrule::Tz {
    match when {
        When::Zoned(at) => rrule::Tz::Tz(at.timezone()),
        _ => rrule::Tz::UTC,
    }
}

fn to_rrule(when: &When) -> DateTime<rrule::Tz> {
    match when {
        When::Date(date) => rrule::Tz::UTC.from_utc_datetime(&date.and_time(NaiveTime::MIN)),
        When::Floating(naive) => rrule::Tz::UTC.from_utc_datetime(naive),
        When::Zoned(at) => at.with_timezone(&rrule::Tz::Tz(at.timezone())),
        When::Fixed(at) => at.with_timezone(&rrule::Tz::UTC),
    }
}

fn from_rrule(at: DateTime<rrule::Tz>, template: &When) -> When {
    match template {
        When::Date(_) => When::Date(at.naive_utc().date()),
        When::Floating(_) => When::Floating(at.naive_utc()),
        When::Zoned(original) => When::Zoned(at.with_timezone(&original.timezone())),
        When::Fixed(original) => When::Fixed(at.with_timezone(original.offset())),
    }
}

/// Values of a multi-valued date property (EXDATE/RDATE), skipping PERIODs.
fn date_list(component: &Component, name: &str, calendar: &Component) -> Vec<When> {
    let mut values = Vec::new();
    for property in component.props(name) {
        if property
            .param("VALUE")
            .is_some_and(|v| v.eq_ignore_ascii_case("PERIOD"))
        {
            continue;
        }
        let is_date = property
            .param("VALUE")
            .is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
        for value in property.value.split(',') {
            if let Some(when) =
                ics::parse_when(value, property.param("TZID"), is_date, Some(calendar))
            {
                values.push(when);
            }
        }
    }
    values
}

/// Converts a When to the same kind as `like` (EXDATEs sometimes disagree).
fn conform(value: When, like: &When) -> When {
    match (like, value) {
        (When::Date(_), When::Date(date)) => When::Date(date),
        (When::Date(_), other) => When::Date(other.instant().with_timezone(&Local).date_naive()),
        (_, When::Date(date)) => match like {
            When::Floating(start) => When::Floating(date.and_time(start.time())),
            When::Zoned(start) => start
                .timezone()
                .from_local_datetime(&date.and_time(start.naive_local().time()))
                .earliest()
                .map(When::Zoned)
                .unwrap_or(value),
            _ => value,
        },
        (_, other) => other,
    }
}

fn rrule_set(master: &Component, start: &When, calendar: &Component) -> Option<rrule::RRuleSet> {
    let dtstart = to_rrule(start);
    let set = match master.prop("RRULE") {
        Some(property) => {
            let mut until = None;
            let rule_text = property
                .value
                .split(';')
                .filter(|part| {
                    if let Some(value) = part.strip_prefix("UNTIL=") {
                        until = Some(value.to_string());
                        false
                    } else {
                        !part.trim().is_empty()
                    }
                })
                .collect::<Vec<_>>()
                .join(";");
            let mut rule = rrule::RRule::<rrule::Unvalidated>::from_str(&rule_text).ok()?;
            if let Some(until) = until {
                let until = until.trim();
                let instant = if until.len() == 8 {
                    // A DATE UNTIL includes that whole day.
                    let day = NaiveDate::parse_from_str(until, "%Y%m%d").ok()?;
                    let end = When::Floating(day.and_hms_opt(23, 59, 59)?);
                    match start {
                        When::Zoned(at) => at
                            .timezone()
                            .from_local_datetime(&day.and_hms_opt(23, 59, 59)?)
                            .earliest()
                            .map(|at| at.with_timezone(&Utc))?,
                        _ => to_rrule(&end).with_timezone(&Utc),
                    }
                } else {
                    let tzid = match start {
                        When::Zoned(at) if !until.ends_with('Z') => {
                            Some(at.timezone().name().to_string())
                        }
                        _ => None,
                    };
                    let parsed = ics::parse_when(until, tzid.as_deref(), false, Some(calendar))?;
                    match parsed {
                        When::Floating(naive) => Utc.from_utc_datetime(&naive),
                        other => other.instant(),
                    }
                };
                rule = rule.until(instant.with_timezone(&rrule::Tz::UTC));
            }
            rule.build(dtstart).ok()?
        }
        None => rrule::RRuleSet::new(dtstart),
    };
    let mut set = set;
    for rdate in date_list(master, "RDATE", calendar) {
        set = set.rdate(to_rrule(&conform(rdate, start)));
    }
    for exdate in date_list(master, "EXDATE", calendar) {
        set = set.exdate(to_rrule(&conform(exdate, start)));
    }
    Some(set)
}

fn end_of(component: &Component, start: &When, calendar: &Component) -> When {
    if let Some(end) = component
        .prop("DTEND")
        .and_then(|p| ics::property_when(p, Some(calendar)))
    {
        return end;
    }
    if let Some(duration) = component
        .text("DURATION")
        .and_then(|d| ics::parse_duration(&d))
    {
        return start.add(duration);
    }
    if start.is_date() {
        start.add(Duration::days(1))
    } else {
        *start
    }
}

fn cancelled(component: &Component) -> bool {
    component
        .text("STATUS")
        .is_some_and(|status| status.trim().eq_ignore_ascii_case("CANCELLED"))
}

fn instance(
    component: &Component,
    href: &str,
    uid: &str,
    start: &When,
    end: &When,
    identity: &When,
    recurring: bool,
) -> Value {
    json!({
        "key": format!("{href}#{uid}#{}", identity.iso()),
        "href": href,
        "event": {
            "id": 0,
            "title": component.text("SUMMARY").unwrap_or_else(|| "(Untitled)".into()),
            "notes": component.text("DESCRIPTION").unwrap_or_default(),
            "location": component.text("LOCATION").unwrap_or_default(),
            "starts_at": start.local_text(),
            "ends_at": end.local_text(),
            "message_id": null,
        },
        "recurring": recurring,
    })
}

fn same_instant(a: &When, b: &When) -> bool {
    match (a, b) {
        (When::Date(x), When::Date(y)) => x == y,
        (When::Date(x), other) | (other, When::Date(x)) => {
            other.instant().with_timezone(&Local).date_naive() == *x
        }
        _ => a.instant() == b.instant(),
    }
}

/// Expands one calendar resource. Standalone (non-recurring) resources are
/// returned whatever their date; recurring ones are limited to the window.
pub fn expand(
    raw: &str,
    href: &str,
    window_start: NaiveDate,
    window_end: NaiveDate,
) -> Result<Vec<Value>, CalendarError> {
    let calendar = ics::Component::parse(raw)
        .map_err(|_| CalendarError::safe("Invalid calendar data; cached events were retained."))?;
    let events = calendar.walk("VEVENT");
    let recurring = events
        .iter()
        .any(|event| event.has("RRULE") || event.has("RDATE") || event.has("RECURRENCE-ID"));
    let mut result = Vec::new();
    if !recurring {
        for event in events {
            if cancelled(event) {
                continue;
            }
            let Some(start) = event
                .prop("DTSTART")
                .and_then(|p| ics::property_when(p, Some(&calendar)))
            else {
                continue;
            };
            let end = end_of(event, &start, &calendar);
            let uid = event.text("UID").unwrap_or_default();
            result.push(instance(event, href, &uid, &start, &end, &start, false));
            if result.len() > RESOURCE_LIMIT {
                return Err(CalendarError::safe(
                    "Too many recurring instances to display safely.",
                ));
            }
        }
        return Ok(result);
    }

    let lower = Local
        .from_local_datetime(&window_start.and_time(NaiveTime::MIN))
        .earliest()
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&window_start.and_time(NaiveTime::MIN)));
    let upper = Local
        .from_local_datetime(&window_end.and_time(NaiveTime::MIN))
        .earliest()
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&window_end.and_time(NaiveTime::MIN)));
    let in_window = |when: &When| {
        let at = when.instant();
        at >= lower && at < upper
    };

    // Overrides (RECURRENCE-ID) keyed by UID.
    let overrides = events
        .iter()
        .filter_map(|event| {
            let rid = ics::property_when(event.prop("RECURRENCE-ID")?, Some(&calendar))?;
            Some((event.text("UID").unwrap_or_default(), rid, *event))
        })
        .collect::<Vec<_>>();

    for master in events.iter().filter(|event| !event.has("RECURRENCE-ID")) {
        let Some(start) = master
            .prop("DTSTART")
            .and_then(|p| ics::property_when(p, Some(&calendar)))
        else {
            continue;
        };
        let uid = master.text("UID").unwrap_or_default();
        let span = end_of(master, &start, &calendar).since(&start);
        let occurrences = if master.has("RRULE") || master.has("RDATE") {
            match rrule_set(master, &start, &calendar) {
                Some(set) => {
                    let zone = carrier(&start);
                    let found = set
                        .after(lower.with_timezone(&zone) - Duration::seconds(1))
                        .before(upper.with_timezone(&zone))
                        .all((RESOURCE_LIMIT + 1) as u16);
                    if found.dates.len() > RESOURCE_LIMIT {
                        return Err(CalendarError::safe(
                            "Too many recurring instances to display safely.",
                        ));
                    }
                    let mut dates = found
                        .dates
                        .into_iter()
                        .map(|at| from_rrule(at, &start))
                        .collect::<Vec<_>>();
                    // DTSTART is always an occurrence (as in Apple/Google Calendar and
                    // python-dateutil), even when it does not match the rule's pattern.
                    let excluded = date_list(master, "EXDATE", &calendar)
                        .into_iter()
                        .any(|exdate| same_instant(&conform(exdate, &start), &start));
                    if !excluded && !dates.iter().any(|date| same_instant(date, &start)) {
                        dates.insert(0, start);
                    }
                    dates
                }
                // An unreadable rule still shows the first occurrence.
                None => vec![start],
            }
        } else {
            vec![start]
        };
        for occurrence in occurrences {
            if !in_window(&occurrence) {
                continue;
            }
            if overrides
                .iter()
                .any(|(id, rid, _)| *id == uid && same_instant(rid, &occurrence))
            {
                continue;
            }
            if cancelled(master) {
                continue;
            }
            let end = occurrence.add(span);
            result.push(instance(
                master,
                href,
                &uid,
                &occurrence,
                &end,
                &occurrence,
                true,
            ));
        }
    }
    for (uid, rid, event) in &overrides {
        if cancelled(event) {
            continue;
        }
        let start = event
            .prop("DTSTART")
            .and_then(|p| ics::property_when(p, Some(&calendar)))
            .unwrap_or(*rid);
        if !in_window(&start) && !in_window(rid) {
            continue;
        }
        let end = end_of(event, &start, &calendar);
        result.push(instance(event, href, uid, &start, &end, rid, true));
    }
    if result.len() > RESOURCE_LIMIT {
        return Err(CalendarError::safe(
            "Too many recurring instances to display safely.",
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://p01-caldav.icloud.com/123/calendars/home/";

    fn window() -> (NaiveDate, NaiveDate) {
        (
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
        )
    }

    fn starts(events: &[Value]) -> Vec<String> {
        events
            .iter()
            .map(|e| e["event"]["starts_at"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn all_day_recurrence_respects_exdate_and_unique_keys() {
        let raw = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:repeat\r\nDTSTART;VALUE=DATE:20260910\r\nDTEND;VALUE=DATE:20260911\r\nRRULE:FREQ=DAILY;COUNT=3\r\nEXDATE;VALUE=DATE:20260911\r\nSUMMARY:Daily\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (from, to) = window();
        let events = expand(raw, &format!("{URL}repeat.ics"), from, to).unwrap();
        assert_eq!(starts(&events), ["2026-09-10 00:00", "2026-09-12 00:00"]);
        assert_eq!(events[0]["event"]["ends_at"], "2026-09-11 00:00");
        assert_ne!(events[0]["key"], events[1]["key"]);
        assert_eq!(
            events[0]["key"],
            format!("{URL}repeat.ics#repeat#2026-09-10")
        );
        assert!(events.iter().all(|e| e["recurring"] == true));
    }

    #[test]
    fn single_events_are_kept_outside_the_window_and_not_recurring() {
        let raw = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:s\r\nDTSTART:20200101T100000Z\r\nDTEND:20200101T110000Z\r\nSUMMARY:Old\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (from, to) = window();
        let events = expand(raw, "h", from, to).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["recurring"], false);
        assert_eq!(events[0]["key"], "h#s#2020-01-01T10:00:00+00:00");
    }

    #[test]
    fn moved_and_cancelled_instances_replace_their_slots() {
        let raw = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:w\r\nDTSTART;TZID=Europe/London:20260105T090000\r\nDURATION:PT30M\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\nSUMMARY:Standup\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:w\r\nRECURRENCE-ID;TZID=Europe/London:20260112T090000\r\nDTSTART;TZID=Europe/London:20260113T150000\r\nDTEND;TZID=Europe/London:20260113T153000\r\nSUMMARY:Standup (moved)\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:w\r\nRECURRENCE-ID;TZID=Europe/London:20260119T090000\r\nDTSTART;TZID=Europe/London:20260119T090000\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (from, to) = window();
        let events = expand(raw, "h", from, to).unwrap();
        let titles = events
            .iter()
            .map(|e| e["event"]["title"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 3, "{titles:?}");
        assert!(titles.contains(&"Standup (moved)"));
        let moved = events
            .iter()
            .find(|e| e["event"]["title"] == "Standup (moved)")
            .unwrap();
        assert_eq!(moved["key"], "h#w#2026-01-12T09:00:00+00:00");
        assert_eq!(moved["event"]["ends_at"].as_str().unwrap().len(), 16);
    }

    #[test]
    fn until_in_a_zone_and_date_until_are_accepted() {
        let zoned = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:z\r\nDTSTART;TZID=America/New_York:20260301T100000\r\nRRULE:FREQ=DAILY;UNTIL=20260303T100000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (from, to) = window();
        assert_eq!(expand(zoned, "h", from, to).unwrap().len(), 3);
        let dated = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:d\r\nDTSTART;VALUE=DATE:20260301\r\nRRULE:FREQ=WEEKLY;UNTIL=20260315\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(expand(dated, "h", from, to).unwrap().len(), 3);
    }

    #[test]
    fn instances_outside_the_window_are_left_out() {
        let raw = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:y\r\nDTSTART;VALUE=DATE:20200615\r\nRRULE:FREQ=YEARLY\r\nSUMMARY:Birthday\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (from, to) = window();
        assert_eq!(
            starts(&expand(raw, "h", from, to).unwrap()),
            ["2026-06-15 00:00"]
        );
    }

    #[test]
    fn start_date_counts_even_when_off_pattern_and_is_not_duplicated() {
        let raw = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:g\r\nDTSTART;VALUE=DATE:20260601\r\nRRULE:FREQ=WEEKLY;BYDAY=TU,TH;UNTIL=20260607\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (from, to) = window();
        assert_eq!(
            starts(&expand(raw, "h", from, to).unwrap()),
            ["2026-06-01 00:00", "2026-06-02 00:00", "2026-06-04 00:00"]
        );
        let on_pattern = raw.replace("BYDAY=TU,TH", "BYDAY=MO");
        assert_eq!(expand(&on_pattern, "h", from, to).unwrap().len(), 1);
    }

    #[test]
    fn cancelled_single_events_are_dropped() {
        let raw = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:c\r\nDTSTART:20260101T100000Z\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (from, to) = window();
        assert!(expand(raw, "h", from, to).unwrap().is_empty());
    }
}
