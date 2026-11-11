mod app;
mod cli;
mod notify;
mod status;
mod theme;
mod ui;

// The shared core keeps its module paths, so `crate::database` etc. still work.
#[allow(unused_imports)]
use omarchy_mail_core::{
    backup, database, google_calendar, google_tasks, icloud, mail, models, paths, preferences,
    security, subscriptions,
};

fn main() {
    app::run();
}
