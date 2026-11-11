//! The planner's view of calendars: combining personal and subscribed events
//! for display, and running a full calendar sync. Shared by both apps.
use crate::database::Database;
use crate::models::CalendarEvent;
use crate::preferences::Preferences;
use crate::subscriptions::{self, Subscription};
use serde::Serialize;
use std::collections::HashMap;

/// An event plus where it came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlannerEvent {
    #[serde(flatten)]
    pub event: CalendarEvent,
    pub source: String,
    pub subscription: bool,
}

impl std::ops::Deref for PlannerEvent {
    type Target = CalendarEvent;
    fn deref(&self) -> &CalendarEvent {
        &self.event
    }
}

/// Names the calendar an event came from. Unsynced local events are labelled
/// with the calendar they will upload to.
pub fn personal_source_name(prefs: &Preferences, source: Option<&String>) -> String {
    let google = prefs.google_calendar.as_ref();
    let icloud = prefs.icloud_calendar.as_ref();
    let from_google = |account: &crate::google_calendar::GoogleCalendarAccount| {
        format!("Google · {}", account.calendar_name)
    };
    let from_icloud =
        |account: &crate::icloud::CalendarAccount| format!("iCloud · {}", account.calendar_name);
    match source {
        Some(source) if source.starts_with("google:") => google
            .filter(|account| &account.source() == source)
            .map(from_google)
            .unwrap_or_else(|| "Google calendar".into()),
        Some(source) => icloud
            .filter(|account| &account.calendar_url == source)
            .map(from_icloud)
            .unwrap_or_else(|| "iCloud calendar".into()),
        None => match prefs.upload_calendar() {
            Some("google") => google.map(from_google),
            Some(_) => icloud.map(from_icloud),
            None => None,
        }
        .unwrap_or_else(|| "Personal calendar".into()),
    }
}

pub fn combine(
    prefs: &Preferences,
    personal: Vec<CalendarEvent>,
    sources: &HashMap<i64, String>,
    load_feed: impl Fn(&Subscription) -> Vec<CalendarEvent>,
) -> Vec<PlannerEvent> {
    let mut events = Vec::new();
    if prefs.show_personal_calendar {
        events.extend(personal.into_iter().map(|event| PlannerEvent {
            source: personal_source_name(prefs, sources.get(&event.id)),
            event,
            subscription: false,
        }));
    }
    for feed in prefs
        .calendar_subscriptions
        .iter()
        .filter(|feed| feed.visible)
    {
        events.extend(load_feed(feed).into_iter().map(|event| PlannerEvent {
            event,
            source: feed.name.clone(),
            subscription: true,
        }));
    }
    events.sort_by(|a, b| a.starts_at.cmp(&b.starts_at).then(a.title.cmp(&b.title)));
    events
}

/// Everything the planner should show right now.
pub fn visible_events(prefs: &Preferences, database: &Database) -> Vec<PlannerEvent> {
    combine(
        prefs,
        database.list_calendar_events().unwrap_or_default(),
        &database.calendar_event_sources().unwrap_or_default(),
        subscriptions::cached,
    )
}

/// True when there is anything to sync (or a disconnected calendar to clear).
pub fn has_calendars(prefs: &Preferences) -> bool {
    prefs.icloud_calendar.is_some()
        || prefs.google_calendar.is_some()
        || prefs.google_tasks.is_some()
        || !prefs.calendar_subscriptions.is_empty()
}

/// Syncs every connected calendar, task list and subscription. Returns a
/// one-line status. Calendars that were disconnected leave nothing behind
/// locally; their remote events are never touched.
pub fn sync_all(prefs: &Preferences, database: &Database) -> String {
    let mut messages = Vec::new();
    let connected = prefs
        .icloud_calendar
        .iter()
        .map(|account| account.calendar_url.clone())
        .chain(prefs.google_calendar.iter().map(|account| account.source()))
        .collect::<Vec<_>>();
    if let Ok(removed) = database.purge_calendar_sources_except(&connected)
        && removed > 0
    {
        messages.push(format!(
            "Removed {removed} cached event(s) from disconnected calendars"
        ));
    }
    let upload = prefs.upload_calendar();
    if let Some(account) = prefs.icloud_calendar.as_ref() {
        messages.push(
            crate::icloud::sync(database, account, upload == Some("icloud"))
                .unwrap_or_else(|error| error),
        );
    }
    if let Some(account) = prefs.google_calendar.as_ref() {
        messages.push(
            crate::google_calendar::sync(database, account, upload == Some("google"))
                .unwrap_or_else(|error| format!("Google: {error}")),
        );
    }
    if let Some(account) = prefs.google_tasks.as_ref() {
        messages.push(
            crate::google_tasks::sync(database, account)
                .unwrap_or_else(|error| format!("Google Tasks: {error}")),
        );
    }
    for feed in prefs
        .calendar_subscriptions
        .iter()
        .filter(|feed| feed.visible)
    {
        messages.push(match subscriptions::refresh(feed) {
            Ok(count) => format!("{}: {count} events", feed.name),
            Err(error) => format!("{}: {error}", feed.name),
        });
    }
    messages.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_calendar_respects_independent_visibility_and_source() {
        let event = CalendarEvent {
            id: 1,
            title: "Personal event".into(),
            notes: String::new(),
            starts_at: "2026-09-10 12:00".into(),
            ends_at: "2026-09-10 13:00".into(),
            location: String::new(),
            message_id: None,
        };
        for personal_visible in [false, true] {
            for feed_visible in [false, true] {
                let mut prefs = Preferences::default();
                prefs.show_personal_calendar = personal_visible;
                prefs.calendar_subscriptions.push(Subscription {
                    name: "Spurs".into(),
                    url: "https://example.com/feed.ics".into(),
                    visible: feed_visible,
                });
                let events = combine(&prefs, vec![event.clone()], &HashMap::new(), |_| {
                    vec![CalendarEvent {
                        title: "Fixture".into(),
                        ..event.clone()
                    }]
                });
                assert_eq!(
                    events.len(),
                    usize::from(personal_visible) + usize::from(feed_visible)
                );
                assert_eq!(
                    events.iter().filter(|e| e.subscription).count(),
                    usize::from(feed_visible)
                );
                if feed_visible {
                    assert!(events.iter().any(|e| e.source == "Spurs"));
                }
            }
        }
    }

    #[test]
    fn serialises_flat_for_the_mac_app() {
        let value = serde_json::to_value(PlannerEvent {
            event: CalendarEvent {
                id: 3,
                title: "T".into(),
                notes: String::new(),
                starts_at: "2026-01-01 09:00".into(),
                ends_at: "2026-01-01 10:00".into(),
                location: String::new(),
                message_id: None,
            },
            source: "Home".into(),
            subscription: false,
        })
        .unwrap();
        assert_eq!(value["title"], "T");
        assert_eq!(value["source"], "Home");
    }
}
