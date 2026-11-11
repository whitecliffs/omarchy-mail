//! Platform-independent core of Omarchy Mail: accounts, IMAP/SMTP, the local
//! cache, calendars, todos, preferences and encrypted backups. The Linux GTK
//! app and the macOS SwiftUI app are both built on this crate.
pub mod backup;
pub mod calendar;
pub mod database;
pub mod google_calendar;
pub mod google_tasks;
pub mod icloud;
pub mod mail;
pub mod models;
pub mod paths;
pub mod planner;
pub mod preferences;
pub mod security;
pub mod subscriptions;
