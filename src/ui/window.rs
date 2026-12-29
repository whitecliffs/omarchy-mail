use crate::database::Database;
use crate::mail;
use crate::models::{
    Account, AttachmentInfo, AuthMethod, CalendarEvent, MailFolder, Message, PendingSend,
    SecurityMode, ServerConfig, TodoItem,
};
use crate::preferences;
use crate::theme;
use adw::prelude::*;
use chrono::{Datelike, Local, NaiveDate};
use gtk::gdk;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use webkit6::prelude::*;

mod extras;

const MESSAGE_PAGE_SIZE: usize = 100;

struct AppState {
    window: adw::ApplicationWindow,
    database: Database,
    accounts: RefCell<Vec<Account>>,
    preferences: RefCell<preferences::Preferences>,
    folders: RefCell<Vec<MailFolder>>,
    messages: RefCell<Vec<Message>>,
    sidebar: gtk::Box,
    sidebar_structure: RefCell<Option<(Vec<Account>, Vec<MailFolder>)>>,
    sidebar_rows: RefCell<Vec<(MailScope, gtk::Button, gtk::Box, gtk::Label, String)>>,
    message_list: gtk::ListBox,
    displayed_messages: RefCell<Vec<Message>>,
    displayed_date_format: RefCell<String>,
    refreshing_selection: Cell<bool>,
    middle: gtk::Box,
    sidebar_scroll: gtk::ScrolledWindow,
    reader: gtk::Box,
    reader_snapshot: RefCell<Option<ReaderSnapshot>>,
    navigation: gtk::Button,
    search_entry: gtk::SearchEntry,
    empty_trash_button: gtk::Button,
    search_results: RefCell<Option<(String, Vec<Message>)>>,
    search_generation: Cell<u64>,
    search_pending: Cell<bool>,
    cache_load_generation: Cell<u64>,
    cache_load_pending: Cell<bool>,
    scope: RefCell<MailScope>,
    search_filters: RefCell<SearchFilters>,
    selected_message: RefCell<Option<i64>>,
    read_dwell_generation: Cell<u64>,
    calendar_sync_busy: Cell<bool>,
    calendar_sync_status: RefCell<String>,
    planner: RefCell<Option<PlannerWindow>>,
    account_expanded: RefCell<HashMap<i64, bool>>,
    narrow_mode: Cell<bool>,
    mobile_mode: Cell<bool>,
    sidebar_revealed: Cell<bool>,
    allowed_remote_images: RefCell<std::collections::HashSet<i64>>,
    monitor_sender: async_channel::Sender<mail::sync::SyncReport>,
    monitor_stops: RefCell<HashMap<i64, Arc<AtomicBool>>>,
    outbox_sender: async_channel::Sender<mail::sync::OutboxReport>,
    outbox_stops: RefCell<HashMap<i64, Arc<AtomicBool>>>,
    status: gtk::Label,
    selection_bar: gtk::Box,
    selection_count: gtk::Label,
    selected_messages: RefCell<HashSet<i64>>,
    selection_anchor: Cell<Option<i32>>,
    undo_button: gtk::Button,
    undo_action: RefCell<Option<UndoAction>>,
    undo_send: RefCell<Option<(i64, Account)>>,
    undo_send_generation: Cell<u64>,
    server_search: gtk::Button,
    auto_backup_running: Cell<bool>,
    undo_generation: Cell<u64>,
    load_more: gtk::Button,
    message_offset: Cell<usize>,
    has_more_messages: Cell<bool>,
    demo_mode: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MailScope {
    Unified(String),
    Account { id: i64, folder: String },
}

#[derive(Clone, Copy)]
enum PlannerTab {
    Calendar,
    Todos,
}

struct PlannerWindow {
    window: glib::WeakRef<adw::Window>,
    stack: glib::WeakRef<gtk::Stack>,
}

#[derive(Clone, Debug)]
enum FolderOperation {
    Create {
        account_id: i64,
        local_name: String,
        remote_name: String,
    },
    Rename {
        account_id: i64,
        old_local_name: String,
        old_remote_name: String,
        new_local_name: String,
        new_remote_name: String,
    },
    Delete {
        account_id: i64,
        local_name: String,
        remote_name: String,
    },
}

#[derive(Clone, Debug)]
struct UndoAction {
    account_id: i64,
    message_id: i64,
    source_folder: String,
    target_folder: String,
}

struct EmptyTrashReport {
    emptied_accounts: Vec<i64>,
    errors: Vec<String>,
}

struct SettingsSession {
    original_preferences: preferences::Preferences,
    original_account_notifications: HashMap<i64, bool>,
    dirty: Cell<bool>,
    warning_open: Cell<bool>,
}

type SettingsContinuation = Rc<dyn Fn()>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SearchFilters {
    unread: bool,
    starred: bool,
    attachments: bool,
    account_id: Option<i64>,
    folder: Option<String>,
    after: Option<String>,
    before: Option<String>,
}

pub fn build_window(application: &adw::Application) {
    let database =
        Database::open_default().expect("Omarchy Mail could not open its local database");
    let accounts = database.load_accounts().unwrap_or_default();
    let folders = database.load_folders().unwrap_or_default();
    let preferences = preferences::load();
    let demo_mode = std::env::var("OMARCHY_MAIL_DEMO").as_deref() == Ok("1");
    let (monitor_sender, monitor_receiver) = async_channel::unbounded();
    let (outbox_sender, outbox_receiver) = async_channel::unbounded();
    let messages = if demo_mode {
        Message::demo_messages()
    } else {
        Vec::new()
    };

    let (default_width, default_height) = main_window_default_size();
    let window = adw::ApplicationWindow::builder()
        .application(application)
        .title("Omarchy Mail")
        .default_width(default_width)
        .default_height(default_height)
        .build();
    window.add_css_class("omarchy-mail-window");

    let status = gtk::Label::new(Some("Ready"));
    status.add_css_class("mail-status");
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.set_max_width_chars(36);
    status.set_margin_start(12);
    status.set_margin_end(12);

    let (header, compose, refresh, settings, navigation, undo_button) = build_header(&status);

    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar.add_css_class("mail-sidebar");
    let sidebar_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&sidebar)
        .build();

    let message_list = gtk::ListBox::new();
    message_list.set_selection_mode(gtk::SelectionMode::Multiple);
    message_list.set_activate_on_single_click(true);
    message_list.add_css_class("mail-message-list");
    let message_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&message_list)
        .build();

    let middle = gtk::Box::new(gtk::Orientation::Vertical, 0);
    middle.add_css_class("mail-middle");
    let (filter_bar, search, filter_button, empty_trash_button) = build_filter_bar();
    middle.append(&filter_bar);
    let (
        selection_bar,
        selection_count,
        mark_read,
        mark_unread,
        star_selected,
        archive_selected,
        trash_selected,
        clear_selection,
    ) = build_selection_bar();
    middle.append(&selection_bar);
    middle.append(&message_scroll);
    let load_more = gtk::Button::with_label("Load more messages");
    load_more.set_halign(gtk::Align::Center);
    load_more.set_margin_top(8);
    load_more.set_margin_bottom(10);
    load_more.add_css_class("mail-load-more");
    load_more.set_visible(false);
    middle.append(&load_more);
    let server_search = gtk::Button::with_label("Search all mail on the server");
    server_search.set_halign(gtk::Align::Center);
    server_search.set_margin_bottom(10);
    server_search.add_css_class("mail-load-more");
    server_search.set_tooltip_text(Some(
        "Find older messages that are not cached on this computer",
    ));
    server_search.set_visible(false);
    middle.append(&server_search);

    let reader = gtk::Box::new(gtk::Orientation::Vertical, 0);
    reader.add_css_class("mail-reader");
    reader.set_vexpand(true);

    let content = gtk::Paned::new(gtk::Orientation::Horizontal);
    content.set_wide_handle(true);
    content.set_position(preferences.sidebar_width.clamp(220, 420));
    content.set_start_child(Some(&sidebar_scroll));
    content.set_resize_start_child(false);
    content.set_shrink_start_child(true);
    content.set_resize_end_child(true);
    content.set_shrink_end_child(true);

    let shell = gtk::Box::new(gtk::Orientation::Vertical, 0);
    shell.add_css_class("mail-shell");
    shell.append(&header);
    shell.append(&content);
    shell.set_vexpand(true);
    window.set_content(Some(&shell));

    let state = Rc::new(AppState {
        window: window.clone(),
        database,
        accounts: RefCell::new(accounts),
        preferences: RefCell::new(preferences),
        folders: RefCell::new(folders),
        messages: RefCell::new(messages),
        sidebar,
        sidebar_structure: RefCell::new(None),
        sidebar_rows: RefCell::new(Vec::new()),
        middle: middle.clone(),
        sidebar_scroll,
        message_list,
        displayed_messages: RefCell::new(Vec::new()),
        displayed_date_format: RefCell::new(String::new()),
        refreshing_selection: Cell::new(false),
        reader,
        reader_snapshot: RefCell::new(None),
        navigation: navigation.clone(),
        search_entry: search.clone(),
        empty_trash_button: empty_trash_button.clone(),
        search_results: RefCell::new(None),
        search_generation: Cell::new(0),
        search_pending: Cell::new(false),
        cache_load_generation: Cell::new(0),
        cache_load_pending: Cell::new(false),
        scope: RefCell::new(MailScope::Unified("Inbox".into())),
        search_filters: RefCell::new(SearchFilters::default()),
        selected_message: RefCell::new(None),
        read_dwell_generation: Cell::new(0),
        calendar_sync_busy: Cell::new(false),
        calendar_sync_status: RefCell::new(
            "Connect iCloud or Google in Settings → Calendar.".into(),
        ),
        planner: RefCell::new(None),
        account_expanded: RefCell::new(HashMap::new()),
        narrow_mode: Cell::new(false),
        mobile_mode: Cell::new(false),
        sidebar_revealed: Cell::new(false),
        allowed_remote_images: RefCell::new(std::collections::HashSet::new()),
        monitor_sender,
        monitor_stops: RefCell::new(HashMap::new()),
        outbox_sender,
        outbox_stops: RefCell::new(HashMap::new()),
        status,
        selection_bar,
        selection_count,
        selected_messages: RefCell::new(HashSet::new()),
        selection_anchor: Cell::new(None),
        undo_button,
        undo_action: RefCell::new(None),
        undo_send: RefCell::new(None),
        undo_send_generation: Cell::new(0),
        server_search: server_search.clone(),
        auto_backup_running: Cell::new(false),
        undo_generation: Cell::new(0),
        load_more,
        message_offset: Cell::new(if demo_mode {
            Message::demo_messages().len()
        } else {
            0
        }),
        has_more_messages: Cell::new(false),
        demo_mode,
    });

    if let Some(notice) = crate::backup::take_restore_notice() {
        set_status(&state, &notice);
    }
    let calendar_state = Rc::downgrade(&state);
    let initial_calendar_state = calendar_state.clone();
    glib::idle_add_local_once(move || {
        if let Some(state) = initial_calendar_state.upgrade() {
            start_calendar_sync(state);
        }
    });
    glib::timeout_add_local(Duration::from_secs(300), move || {
        let Some(state) = calendar_state.upgrade() else {
            return glib::ControlFlow::Break;
        };
        start_calendar_sync(state);
        glib::ControlFlow::Continue
    });
    // The middle pane is inserted after the state exists so its selection can
    // route into the reader without keeping a second source of truth.
    let reader_pane = build_middle_and_reader(state.clone(), &middle);
    content.set_end_child(Some(&reader_pane));
    let applying_layout = Rc::new(Cell::new(false));
    let last_layout_width = Rc::new(Cell::new(0));
    connect_pane_persistence(&state, &content, &reader_pane, applying_layout.clone());
    let state_for_undo = state.clone();
    state
        .undo_button
        .connect_clicked(move |_| undo_last_action(&state_for_undo));
    connect_header_actions(state.clone(), &compose, &refresh, &settings, &navigation);
    let state_for_search = state.clone();
    search.connect_search_changed(move |entry| {
        start_message_search(&state_for_search, entry.text().as_str())
    });
    let state_for_filter = state.clone();
    filter_button.connect_clicked(move |button| open_filter_menu(state_for_filter.clone(), button));
    let state_for_empty_trash = state.clone();
    empty_trash_button.connect_clicked(move |_| {
        open_empty_trash_dialog(state_for_empty_trash.clone());
    });
    connect_selection_actions(
        state.clone(),
        &mark_read,
        &mark_unread,
        &star_selected,
        &archive_selected,
        &trash_selected,
        &clear_selection,
    );
    let state_for_server_search = state.clone();
    state
        .server_search
        .connect_clicked(move |_| extras::search_on_server(&state_for_server_search));
    extras::start_background_timers(&state);
    let state_for_load_more = state.clone();
    state
        .load_more
        .connect_clicked(move |_| load_more_messages(&state_for_load_more));
    load_messages_for_scope(&state);
    render_sidebar(&state);
    render_messages(&state, "");
    render_reader(&state, None);

    theme::install();
    connect_keyboard_shortcuts(&state);
    let state_for_size = state.clone();
    let window_for_size = window.clone();
    let content_for_size = content.clone();
    let reader_pane_for_size = reader_pane.clone();
    let applying_for_size = applying_layout.clone();
    let last_width_for_size = last_layout_width.clone();
    glib::timeout_add_local(Duration::from_millis(250), move || {
        let width = window_for_size.width();
        apply_responsive_layout(&state_for_size, width);
        clamp_panes_for_width(
            &state_for_size,
            &content_for_size,
            &reader_pane_for_size,
            width,
            &applying_for_size,
            &last_width_for_size,
        );
        glib::ControlFlow::Continue
    });
    let initial_width = window.width();
    apply_responsive_layout(&state, initial_width);
    clamp_panes_for_width(
        &state,
        &content,
        &reader_pane,
        initial_width,
        &applying_layout,
        &last_layout_width,
    );
    window.present();
    listen_for_monitor_reports(state.clone(), monitor_receiver);
    listen_for_outbox_reports(state.clone(), outbox_receiver);
    start_account_monitors(state);
}

fn build_header(
    status: &gtk::Label,
) -> (
    adw::HeaderBar,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::Button,
) {
    let header = adw::HeaderBar::new();
    let title = adw::WindowTitle::new("Omarchy Mail", "Email without the clutter");
    header.set_title_widget(Some(&title));

    let compose = icon_button("mail-message-new-symbolic", "Compose a new message");
    compose.set_widget_name("compose-button");
    header.pack_start(&compose);
    let navigation = icon_button("sidebar-show-symbolic", "Show folders and accounts");
    navigation.set_widget_name("navigation-button");
    navigation.set_visible(false);
    header.pack_start(&navigation);

    let refresh = icon_button("view-refresh-symbolic", "Synchronise mail");
    refresh.set_widget_name("refresh-button");
    header.pack_end(&refresh);
    let settings = icon_button("emblem-system-symbolic", "Settings");
    settings.set_widget_name("settings-button");
    header.pack_end(&settings);
    let undo = gtk::Button::with_label("Undo");
    undo.add_css_class("mail-secondary-button");
    undo.set_tooltip_text(Some("Undo the most recent queued move"));
    undo.set_visible(false);
    header.pack_end(&undo);
    header.pack_end(status);
    (header, compose, refresh, settings, navigation, undo)
}

fn connect_header_actions(
    state: Rc<AppState>,
    compose: &gtk::Button,
    refresh: &gtk::Button,
    settings: &gtk::Button,
    navigation: &gtk::Button,
) {
    let state_for_compose = state.clone();
    compose.connect_clicked(move |_| open_compose(state_for_compose.clone()));
    let state_for_refresh = state.clone();
    refresh.connect_clicked(move |_| sync_all(state_for_refresh.clone(), true));
    let state_for_navigation = state.clone();
    navigation.connect_clicked(move |_| {
        if state_for_navigation.mobile_mode.get() {
            let visible = !state_for_navigation.sidebar_revealed.get();
            state_for_navigation.sidebar_revealed.set(visible);
            state_for_navigation.sidebar_scroll.set_visible(visible);
        }
    });
    let state_for_settings = state;
    settings.connect_clicked(move |_| open_settings(state_for_settings.clone()));
}

fn build_middle_and_reader(state: Rc<AppState>, middle: &gtk::Box) -> gtk::Paned {
    let reader = state.reader.clone();
    let pane = gtk::Paned::new(gtk::Orientation::Horizontal);
    pane.set_wide_handle(true);
    pane.set_position(
        state
            .preferences
            .borrow()
            .message_list_width
            .clamp(300, 900),
    );
    pane.set_start_child(Some(middle));
    pane.set_end_child(Some(&reader));
    pane.set_resize_start_child(false);
    pane.set_shrink_start_child(true);
    pane.set_resize_end_child(true);
    pane.set_shrink_end_child(true);

    let message_list = state.message_list.clone();
    let state_for_selected_rows = state.clone();
    message_list.connect_selected_rows_changed(move |list| {
        if state_for_selected_rows.refreshing_selection.get() {
            return;
        }
        let selected = list
            .selected_rows()
            .into_iter()
            .filter_map(|row| {
                row.widget_name()
                    .strip_prefix("message-row-")
                    .and_then(|id| id.parse::<i64>().ok())
            })
            .collect::<HashSet<_>>();
        state_for_selected_rows.selected_messages.replace(selected);
        update_selection_summary(&state_for_selected_rows);
    });
    let state_for_selection = state.clone();
    message_list.connect_row_selected(move |_, row| {
        if state_for_selection.refreshing_selection.get() {
            return;
        }
        let generation = state_for_selection
            .read_dwell_generation
            .get()
            .wrapping_add(1);
        state_for_selection.read_dwell_generation.set(generation);
        let Some(row) = row else { return };
        let id = row
            .widget_name()
            .strip_prefix("message-row-")
            .and_then(|id| id.parse::<i64>().ok());
        state_for_selection.selected_message.replace(id);
        let message = id.and_then(|id| {
            state_for_selection
                .messages
                .borrow()
                .iter()
                .find(|message| message.id == id)
                .cloned()
        });
        render_reader(&state_for_selection, message);
        if id.is_some_and(|id| {
            state_for_selection
                .messages
                .borrow()
                .iter()
                .any(|message| message.id == id && message.unread)
        }) {
            schedule_auto_mark_read(state_for_selection.clone(), id.unwrap(), generation);
        }
    });
    pane
}

fn connect_message_selection(state: &Rc<AppState>, row: &gtk::ListBoxRow) {
    let gesture = gtk::GestureClick::new();
    gesture.set_button(1);
    gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
    let state_for_click = state.clone();
    gesture.connect_pressed(move |gesture, _, _, _| {
        let Some(widget) = gesture.widget() else {
            return;
        };
        let Ok(row) = widget.downcast::<gtk::ListBoxRow>() else {
            return;
        };
        let index = row.index();
        if index < 0 {
            return;
        }
        let modifiers = gesture.current_event_state();
        let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        let list = &state_for_click.message_list;

        if shift {
            let anchor = state_for_click.selection_anchor.get().unwrap_or(index);
            let start = anchor.min(index);
            let end = anchor.max(index);
            list.unselect_all();
            for row_index in start..=end {
                if let Some(range_row) = list.row_at_index(row_index) {
                    list.select_row(Some(&range_row));
                }
            }
        } else if control {
            if list
                .selected_rows()
                .iter()
                .any(|selected| selected.index() == index)
            {
                list.unselect_row(&row);
            } else {
                list.select_row(Some(&row));
            }
            state_for_click.selection_anchor.set(Some(index));
        } else {
            list.unselect_all();
            list.select_row(Some(&row));
            state_for_click.selection_anchor.set(Some(index));
        }
        // Selecting a row with the mouse does not necessarily move keyboard
        // focus away from the sidebar. Keep subsequent Up/Down navigation in
        // the message list, matching keyboard-driven selection.
        row.grab_focus();
        gesture.set_state(gtk::EventSequenceState::Claimed);
    });
    row.add_controller(gesture);
}

fn connect_pane_persistence(
    state: &Rc<AppState>,
    sidebar_pane: &gtk::Paned,
    message_pane: &gtk::Paned,
    applying_layout: Rc<Cell<bool>>,
) {
    let pending_sidebar = Rc::new(RefCell::new(None));
    let state_for_sidebar = state.clone();
    let pending_for_sidebar = pending_sidebar.clone();
    let sidebar_pane_for_timer = sidebar_pane.clone();
    let applying_for_sidebar = applying_layout.clone();
    sidebar_pane.connect_position_notify(move |_| {
        if applying_for_sidebar.get() || pending_for_sidebar.borrow().is_some() {
            return;
        }
        let state = state_for_sidebar.clone();
        let pending = pending_for_sidebar.clone();
        let pane = sidebar_pane_for_timer.clone();
        let source = glib::timeout_add_local_once(Duration::from_millis(700), move || {
            pending.borrow_mut().take();
            let position = pane.position();
            if position <= 0 {
                return;
            }
            let result = {
                let mut preferences = state.preferences.borrow_mut();
                preferences.sidebar_width = position;
                preferences::save(&preferences)
            };
            if let Err(error) = result {
                set_status(&state, &format!("Couldn’t save pane width: {error}"));
            }
        });
        *pending_for_sidebar.borrow_mut() = Some(source);
    });

    let pending_message = Rc::new(RefCell::new(None));
    let state_for_message = state.clone();
    let pending_for_message = pending_message.clone();
    let message_pane_for_timer = message_pane.clone();
    let applying_for_message = applying_layout;
    message_pane.connect_position_notify(move |_| {
        if applying_for_message.get() || pending_for_message.borrow().is_some() {
            return;
        }
        let state = state_for_message.clone();
        let pending = pending_for_message.clone();
        let pane = message_pane_for_timer.clone();
        let source = glib::timeout_add_local_once(Duration::from_millis(700), move || {
            pending.borrow_mut().take();
            let position = pane.position();
            if position <= 0 {
                return;
            }
            let result = {
                let mut preferences = state.preferences.borrow_mut();
                preferences.message_list_width = position;
                preferences::save(&preferences)
            };
            if let Err(error) = result {
                set_status(&state, &format!("Couldn’t save pane width: {error}"));
            }
        });
        *pending_for_message.borrow_mut() = Some(source);
    });
}

fn apply_responsive_layout(state: &Rc<AppState>, width: i32) {
    let prev_narrow = state.narrow_mode.get();
    let narrow = width > 0 && width < 980;
    let mobile = width > 0 && width < 700;
    if mobile != state.mobile_mode.get() {
        state.sidebar_revealed.set(false);
    }
    state.narrow_mode.set(narrow);
    state.mobile_mode.set(mobile);
    state
        .sidebar_scroll
        .set_visible(!mobile || state.sidebar_revealed.get());
    state.navigation.set_visible(mobile);
    if narrow {
        let has_selection = state.selected_message.borrow().is_some();
        state.middle.set_visible(!has_selection);
        state.reader.set_visible(has_selection);
    } else {
        state.middle.set_visible(true);
        state.reader.set_visible(true);
    }
    if narrow != prev_narrow && state.selected_message.borrow().is_some() {
        rerender_selected_reader(state);
    }
}

fn clamp_panes_for_width(
    state: &Rc<AppState>,
    sidebar_pane: &gtk::Paned,
    message_pane: &gtk::Paned,
    width: i32,
    applying_layout: &Rc<Cell<bool>>,
    last_width: &Rc<Cell<i32>>,
) {
    if width <= 0 || width == last_width.get() {
        return;
    }
    let (sidebar_w, middle_w) = {
        let prefs = state.preferences.borrow();
        responsive_pane_widths(width, prefs.sidebar_width, prefs.message_list_width)
    };
    applying_layout.set(true);
    sidebar_pane.set_position(sidebar_w);
    message_pane.set_position(middle_w);
    applying_layout.set(false);
    last_width.set(width);
}

fn clamp_dialog_width(preferred_width: i32, monitor_width: i32) -> i32 {
    if monitor_width <= 0 {
        return preferred_width;
    }
    let max_w = (monitor_width - 48)
        .min((monitor_width * 92) / 100)
        .max(320)
        .min(monitor_width);
    preferred_width.min(max_w)
}

fn clamp_dialog_size(
    preferred_width: i32,
    preferred_height: i32,
    monitor_width: i32,
    monitor_height: i32,
) -> (i32, i32) {
    let w = clamp_dialog_width(preferred_width, monitor_width);
    let h = if monitor_height <= 0 {
        preferred_height
    } else {
        let max_h = (monitor_height - 96)
            .min((monitor_height * 86) / 100)
            .max(300)
            .min(monitor_height);
        preferred_height.min(max_h)
    };
    (w, h)
}

fn clamp_main_window_size(
    preferred_width: i32,
    preferred_height: i32,
    monitor_width: i32,
    monitor_height: i32,
) -> (i32, i32) {
    let w = if monitor_width <= 0 {
        preferred_width
    } else {
        let max_w = (monitor_width - 48)
            .min((monitor_width * 94) / 100)
            .max(360)
            .min(monitor_width);
        preferred_width.min(max_w)
    };
    let h = if monitor_height <= 0 {
        preferred_height
    } else {
        let max_h = (monitor_height - 80)
            .min((monitor_height * 90) / 100)
            .max(360)
            .min(monitor_height);
        preferred_height.min(max_h)
    };
    (w, h)
}

fn responsive_pane_widths(window_width: i32, pref_sidebar: i32, pref_middle: i32) -> (i32, i32) {
    if window_width <= 0 {
        return (pref_sidebar.clamp(220, 420), pref_middle.clamp(300, 900));
    }
    if window_width >= 980 {
        let max_sidebar = ((window_width * 21) / 100).clamp(180, 420);
        let sidebar = pref_sidebar.clamp(180, max_sidebar);
        let remaining = (window_width - sidebar).max(0);
        let min_reader = if window_width >= 1060 { 520 } else { 490 };
        let max_middle = (remaining - min_reader).clamp(260, 900);
        let middle = pref_middle.clamp(260, max_middle);
        (sidebar, middle)
    } else if window_width >= 700 {
        let max_sidebar = ((window_width * 30) / 100).clamp(180, 300);
        let sidebar = pref_sidebar.clamp(180, max_sidebar);
        (sidebar, pref_middle.clamp(260, 900))
    } else {
        let max_sidebar = ((window_width * 40) / 100).clamp(180, 260);
        let sidebar = pref_sidebar.clamp(180, max_sidebar);
        (sidebar, pref_middle.clamp(260, 900))
    }
}

fn monitor_bounds_for_window(window: &impl IsA<gtk::Window>) -> Option<(i32, i32)> {
    let window = window.as_ref();
    let display = gtk::prelude::WidgetExt::display(window);
    let monitor = gtk::prelude::NativeExt::surface(window)
        .and_then(|surface| display.monitor_at_surface(&surface))
        .or_else(|| display.monitors().item(0).and_downcast::<gdk::Monitor>());
    if let Some(monitor) = monitor {
        let rect = monitor.geometry();
        if rect.width() > 0 && rect.height() > 0 {
            return Some((rect.width(), rect.height()));
        }
    }
    if window.width() > 0 && window.height() > 0 {
        return Some((window.width(), window.height()));
    }
    None
}

fn primary_monitor_bounds() -> Option<(i32, i32)> {
    let display = gdk::Display::default()?;
    let monitor = display.monitors().item(0).and_downcast::<gdk::Monitor>()?;
    let rect = monitor.geometry();
    (rect.width() > 0 && rect.height() > 0).then_some((rect.width(), rect.height()))
}

fn dialog_default_size(
    parent: &impl IsA<gtk::Window>,
    preferred_w: i32,
    preferred_h: i32,
) -> (i32, i32) {
    match monitor_bounds_for_window(parent) {
        Some((mon_w, mon_h)) => clamp_dialog_size(preferred_w, preferred_h, mon_w, mon_h),
        None => (preferred_w, preferred_h),
    }
}

fn dialog_default_width(parent: &impl IsA<gtk::Window>, preferred_w: i32) -> i32 {
    match monitor_bounds_for_window(parent) {
        Some((mon_w, _)) => clamp_dialog_width(preferred_w, mon_w),
        None => preferred_w,
    }
}

fn main_window_default_size() -> (i32, i32) {
    match primary_monitor_bounds() {
        Some((mon_w, mon_h)) => clamp_main_window_size(1440, 900, mon_w, mon_h),
        None => (1440, 900),
    }
}

fn horizontal_action_strip(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(false)
        .hexpand(true)
        .child(child)
        .build()
}

fn connect_keyboard_shortcuts(state: &Rc<AppState>) {
    let controller = gtk::EventControllerKey::new();
    let state_for_key = state.clone();
    controller.connect_key_pressed(move |_, key, _, modifiers| {
        let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        if control && key == gdk::Key::n {
            open_compose(state_for_key.clone());
            return glib::Propagation::Stop;
        }
        if control && key == gdk::Key::f {
            state_for_key.search_entry.grab_focus();
            return glib::Propagation::Stop;
        }
        if control && key == gdk::Key::r {
            sync_all(state_for_key.clone(), true);
            return glib::Propagation::Stop;
        }
        if control && key == gdk::Key::comma {
            open_settings(state_for_key.clone());
            return glib::Propagation::Stop;
        }
        if control && key == gdk::Key::a && state_for_key.message_list.has_focus() {
            state_for_key.message_list.select_all();
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::Escape && !state_for_key.selected_messages.borrow().is_empty() {
            clear_selected_rows(&state_for_key);
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::Delete && state_for_key.selected_messages.borrow().len() > 1 {
            apply_bulk_move(&state_for_key, "Trash");
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::a && state_for_key.selected_messages.borrow().len() > 1 {
            apply_bulk_move(&state_for_key, "Archive");
            return glib::Propagation::Stop;
        }
        if state_for_key.message_list.has_focus() {
            if key == gdk::Key::Down || key == gdk::Key::Up {
                navigate_message_row(&state_for_key, if key == gdk::Key::Down { 1 } else { -1 });
                return glib::Propagation::Stop;
            }
            if let Some(message) = state_for_key.selected_message.borrow().and_then(|id| {
                state_for_key
                    .messages
                    .borrow()
                    .iter()
                    .find(|message| message.id == id)
                    .cloned()
            }) {
                match key {
                    gdk::Key::r => {
                        open_compose_with_context(
                            state_for_key.clone(),
                            Some(ComposeContext::Reply {
                                message,
                                reply_all: false,
                            }),
                        );
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::f => {
                        open_compose_with_context(
                            state_for_key.clone(),
                            Some(ComposeContext::Forward(message)),
                        );
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
        }
        let Some(message_id) = *state_for_key.selected_message.borrow() else {
            return glib::Propagation::Proceed;
        };
        match key {
            gdk::Key::a => apply_message_action(&state_for_key, message_id, "archive"),
            gdk::Key::Delete => apply_message_action(&state_for_key, message_id, "trash"),
            gdk::Key::u => apply_message_action(&state_for_key, message_id, "read"),
            gdk::Key::s => apply_message_action(&state_for_key, message_id, "star"),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    state.window.add_controller(controller);
}

fn build_filter_bar() -> (gtk::Box, gtk::SearchEntry, gtk::Button, gtk::Button) {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("mail-filter-bar");

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search messages"));
    search.set_hexpand(true);
    search.set_margin_start(12);
    search.set_margin_top(7);
    search.set_margin_bottom(7);
    search.set_tooltip_text(Some("Search sender, recipients, subject, and message text"));
    search.set_widget_name("message-search");
    bar.append(&search);

    let empty_trash = gtk::Button::with_label("Empty Trash");
    empty_trash.add_css_class("destructive-action");
    empty_trash.set_tooltip_text(Some(
        "Permanently delete every message in the selected Trash mailbox",
    ));
    empty_trash.set_margin_top(7);
    empty_trash.set_margin_bottom(7);
    empty_trash.set_visible(false);
    bar.append(&empty_trash);

    // `view-filter-symbolic` is not provided by the active Omarchy icon theme
    // and falls back to a confusing missing-icon glyph. This native filter
    // glyph is available in the same theme and reads as adjustable filters.
    let filter = icon_button("nautilus-search-filters-symbolic", "Filter messages");
    filter.set_margin_top(7);
    filter.set_margin_bottom(7);
    filter.set_margin_end(12);
    bar.append(&filter);
    (bar, search, filter, empty_trash)
}

fn build_selection_bar() -> (
    gtk::Box,
    gtk::Label,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::Button,
) {
    let bar = gtk::Box::new(gtk::Orientation::Vertical, 4);
    bar.add_css_class("mail-selection-bar");
    bar.set_margin_start(8);
    bar.set_margin_end(8);
    bar.set_margin_top(4);
    bar.set_margin_bottom(4);

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let count = gtk::Label::new(Some("0 selected"));
    count.set_xalign(0.0);
    count.set_hexpand(true);
    count.add_css_class("mail-reader-meta");
    header.append(&count);
    let clear = gtk::Button::with_label("Clear");
    clear.set_tooltip_text(Some("Clear message selection"));
    clear.set_has_frame(false);
    header.append(&clear);
    bar.append(&header);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    actions.set_halign(gtk::Align::Start);
    let mark_read = gtk::Button::with_label("Read");
    mark_read.set_tooltip_text(Some("Mark selected messages as read"));
    let mark_unread = gtk::Button::with_label("Unread");
    mark_unread.set_tooltip_text(Some("Mark selected messages as unread"));
    let star = gtk::Button::with_label("Star");
    star.set_tooltip_text(Some("Star selected messages"));
    let archive = gtk::Button::with_label("Archive");
    archive.set_tooltip_text(Some("Archive selected messages"));
    let trash = gtk::Button::with_label("Trash");
    trash.set_tooltip_text(Some("Move selected messages to Trash"));
    trash.add_css_class("destructive-action");
    for button in [&mark_read, &mark_unread, &star, &archive, &trash] {
        button.set_has_frame(false);
        actions.append(button);
    }
    bar.append(&horizontal_action_strip(&actions));
    bar.set_visible(false);
    (
        bar,
        count,
        mark_read,
        mark_unread,
        star,
        archive,
        trash,
        clear,
    )
}

fn connect_selection_actions(
    state: Rc<AppState>,
    mark_read: &gtk::Button,
    mark_unread: &gtk::Button,
    star: &gtk::Button,
    archive: &gtk::Button,
    trash: &gtk::Button,
    clear: &gtk::Button,
) {
    let state_for_read = state.clone();
    mark_read.connect_clicked(move |_| apply_bulk_flag(&state_for_read, "read", true));
    let state_for_unread = state.clone();
    mark_unread.connect_clicked(move |_| apply_bulk_flag(&state_for_unread, "read", false));
    let state_for_star = state.clone();
    star.connect_clicked(move |_| apply_bulk_flag(&state_for_star, "star", true));
    let state_for_archive = state.clone();
    archive.connect_clicked(move |_| apply_bulk_move(&state_for_archive, "Archive"));
    let state_for_trash = state.clone();
    trash.connect_clicked(move |_| apply_bulk_move(&state_for_trash, "Trash"));
    clear.connect_clicked(move |_| clear_selected_rows(&state));
}

fn update_selection_summary(state: &AppState) {
    let count = state.selected_messages.borrow().len();
    state.selection_count.set_text(&format!("{count} selected"));
    state.selection_bar.set_visible(count > 1);
}

fn clear_selected_rows(state: &Rc<AppState>) {
    state.message_list.unselect_all();
    state.selected_messages.borrow_mut().clear();
    state.selection_anchor.set(None);
    update_selection_summary(state);
}

/// Select and focus a message row after the list has been rebuilt. GTK drops
/// the old row, and therefore its focus, when a message is moved away.
fn select_message_row_at(state: &Rc<AppState>, preferred_index: i32) {
    let list = &state.message_list;
    let mut index = preferred_index;
    while index >= 0 {
        let Some(row) = list.row_at_index(index) else {
            index -= 1;
            continue;
        };
        if row.widget_name().starts_with("message-row-") {
            list.unselect_all();
            list.select_row(Some(&row));
            row.grab_focus();
            return;
        }
        index -= 1;
    }
    state.selected_message.replace(None);
    render_reader(state, None);
}

fn navigate_message_row(state: &Rc<AppState>, delta: i32) -> bool {
    let current_index = state
        .message_list
        .selected_row()
        .map(|row| row.index())
        .unwrap_or(if delta > 0 { -1 } else { 0 });
    let next_index = current_index + delta;
    let Some(row) = state.message_list.row_at_index(next_index) else {
        return false;
    };
    if !row.widget_name().starts_with("message-row-") {
        return false;
    }
    state.message_list.unselect_all();
    state.message_list.select_row(Some(&row));
    row.grab_focus();
    true
}

const READ_DWELL: Duration = Duration::from_secs(3);

fn schedule_auto_mark_read(state: Rc<AppState>, message_id: i64, generation: u64) {
    glib::timeout_add_local_once(READ_DWELL, move || {
        if state.read_dwell_generation.get() != generation
            || *state.selected_message.borrow() != Some(message_id)
        {
            return;
        }
        let unread = state
            .messages
            .borrow()
            .iter()
            .find(|message| message.id == message_id)
            .is_some_and(|message| message.unread);
        if unread {
            apply_message_action(&state, message_id, "read");
        }
    });
}

fn arm_undo(state: &Rc<AppState>, action: UndoAction) {
    let generation = state.undo_generation.get().wrapping_add(1);
    state.undo_generation.set(generation);
    state.undo_action.replace(Some(action));
    // The newest action owns the Undo button; a pending send still goes out.
    state.undo_send.replace(None);
    state.undo_button.set_visible(true);
    let state_for_expiry = state.clone();
    glib::timeout_add_local_once(Duration::from_secs(8), move || {
        if state_for_expiry.undo_generation.get() == generation {
            state_for_expiry.undo_action.replace(None);
            state_for_expiry.undo_button.set_visible(false);
        }
    });
}

fn queue_move_action(state: &Rc<AppState>, action: UndoAction, status_text: String) {
    let database = state.database.clone();
    let action_for_worker = action.clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = database.move_message_and_queue_action(
            action_for_worker.account_id,
            action_for_worker.message_id,
            &action_for_worker.source_folder,
            &action_for_worker.target_folder,
        );
        let _ = sender.send_blocking(result);
    });
    let state_for_result = state.clone();
    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(Ok(())) => {
                arm_undo(&state_for_result, action);
                set_status(&state_for_result, &status_text);
            }
            Ok(Err(error)) => {
                refresh_cached_view(&state_for_result);
                set_status(
                    &state_for_result,
                    &format!("Couldn’t queue that move: {error}"),
                );
            }
            Err(_) => {
                refresh_cached_view(&state_for_result);
                set_status(&state_for_result, "The move worker stopped unexpectedly.");
            }
        }
    });
}

fn undo_last_action(state: &Rc<AppState>) {
    if extras::undo_send(state) {
        return;
    }
    let Some(action) = state.undo_action.borrow_mut().take() else {
        state.undo_button.set_visible(false);
        return;
    };
    state
        .undo_generation
        .set(state.undo_generation.get().wrapping_add(1));
    state.undo_button.set_visible(false);
    let database = state.database.clone();
    let target_folder = action.target_folder.clone();
    let action_for_worker = action.clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = database.undo_pending_move(
            action_for_worker.account_id,
            action_for_worker.message_id,
            &action_for_worker.source_folder,
            &action_for_worker.target_folder,
        );
        let _ = sender.send_blocking(result);
    });
    let state_for_result = state.clone();
    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(Ok(true)) => {
                refresh_cached_view(&state_for_result);
                set_status(&state_for_result, &format!("Undid move to {target_folder}"));
            }
            Ok(Ok(false)) => set_status(
                &state_for_result,
                "That move has already synchronised and can no longer be undone safely.",
            ),
            Ok(Err(error)) => set_status(
                &state_for_result,
                &format!("Couldn’t undo that move: {error}"),
            ),
            Err(_) => set_status(&state_for_result, "The undo worker stopped unexpectedly."),
        }
    });
}

fn selected_message_ids(state: &Rc<AppState>) -> Vec<i64> {
    state.selected_messages.borrow().iter().copied().collect()
}

fn open_filter_menu(state: Rc<AppState>, button: &gtk::Button) {
    let popover = gtk::Popover::new();
    popover.set_parent(button);
    let menu = gtk::Box::new(gtk::Orientation::Vertical, 2);
    menu.set_margin_top(6);
    menu.set_margin_bottom(6);
    menu.set_margin_start(6);
    menu.set_margin_end(6);
    let heading = gtk::Label::new(Some("FILTER SEARCH"));
    heading.set_xalign(0.0);
    heading.add_css_class("mail-section-label");
    menu.append(&heading);

    let filter_rows: [(&str, bool, fn(&mut SearchFilters, bool)); 3] = [
        (
            "Unread",
            state.search_filters.borrow().unread,
            |filters: &mut SearchFilters, active| filters.unread = active,
        ),
        (
            "Starred",
            state.search_filters.borrow().starred,
            |filters: &mut SearchFilters, active| filters.starred = active,
        ),
        (
            "With attachments",
            state.search_filters.borrow().attachments,
            |filters: &mut SearchFilters, active| filters.attachments = active,
        ),
    ];
    for (label, selected, setter) in filter_rows {
        let item = gtk::CheckButton::with_label(label);
        item.set_active(selected);
        let state_for_item = state.clone();
        item.connect_toggled(move |item| {
            setter(
                &mut state_for_item.search_filters.borrow_mut(),
                item.is_active(),
            );
            render_messages(&state_for_item, state_for_item.search_entry.text().as_str());
        });
        menu.append(&item);
    }

    let divider = gtk::Separator::new(gtk::Orientation::Horizontal);
    divider.set_margin_top(5);
    divider.set_margin_bottom(5);
    menu.append(&divider);

    let accounts = state.accounts.borrow().clone();
    let mut account_labels = vec!["All accounts".to_string()];
    account_labels.extend(accounts.iter().map(|account| {
        if account.display_name.trim().is_empty() {
            account.email.clone()
        } else {
            format!("{} <{}>", account.display_name, account.email)
        }
    }));
    let account_refs = account_labels
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let account_selector = gtk::DropDown::from_strings(&account_refs);
    account_selector.set_hexpand(true);
    if let Some(account_id) = state.search_filters.borrow().account_id {
        if let Some(index) = accounts
            .iter()
            .position(|account| account.id == Some(account_id))
        {
            account_selector.set_selected((index + 1) as u32);
        }
    }
    let account_row = form_row("Account", &account_selector);
    menu.append(&account_row);
    let state_for_account = state.clone();
    account_selector.connect_selected_notify(move |selector| {
        let selected = selector.selected() as usize;
        state_for_account.search_filters.borrow_mut().account_id = accounts
            .get(selected.saturating_sub(1))
            .and_then(|account| account.id);
        render_messages(
            &state_for_account,
            state_for_account.search_entry.text().as_str(),
        );
    });

    let mut folder_names = vec!["All folders".to_string()];
    for folder in [
        "Inbox", "Sent", "Drafts", "Archive", "Spam", "Trash", "Outbox",
    ] {
        folder_names.push(folder.to_string());
    }
    for folder in state
        .folders
        .borrow()
        .iter()
        .map(|folder| folder.name.clone())
    {
        if !folder_names
            .iter()
            .any(|known| known.eq_ignore_ascii_case(&folder))
        {
            folder_names.push(folder);
        }
    }
    let folder_refs = folder_names.iter().map(String::as_str).collect::<Vec<_>>();
    let folder_selector = gtk::DropDown::from_strings(&folder_refs);
    folder_selector.set_hexpand(true);
    if let Some(folder) = state.search_filters.borrow().folder.as_deref() {
        if let Some(index) = folder_names.iter().position(|known| known == folder) {
            folder_selector.set_selected(index as u32);
        }
    }
    let folder_row = form_row("Folder", &folder_selector);
    menu.append(&folder_row);
    let state_for_folder = state.clone();
    folder_selector.connect_selected_notify(move |selector| {
        state_for_folder.search_filters.borrow_mut().folder = folder_names
            .get(selector.selected() as usize)
            .filter(|folder| folder.as_str() != "All folders")
            .cloned();
        render_messages(
            &state_for_folder,
            state_for_folder.search_entry.text().as_str(),
        );
    });

    let date_heading = gtk::Label::new(Some("DATE (YYYY-MM-DD)"));
    date_heading.set_xalign(0.0);
    date_heading.add_css_class("mail-section-label");
    date_heading.set_margin_top(6);
    menu.append(&date_heading);
    for (placeholder, field) in [("After date", true), ("Before date", false)] {
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some(placeholder));
        let current = if field {
            state
                .search_filters
                .borrow()
                .after
                .clone()
                .unwrap_or_default()
        } else {
            state
                .search_filters
                .borrow()
                .before
                .clone()
                .unwrap_or_default()
        };
        entry.set_text(&current);
        let state_for_date = state.clone();
        entry.connect_changed(move |entry| {
            let value = entry.text().trim().to_string();
            let value = (!value.is_empty()).then_some(value);
            if field {
                state_for_date.search_filters.borrow_mut().after = value;
            } else {
                state_for_date.search_filters.borrow_mut().before = value;
            }
            render_messages(&state_for_date, state_for_date.search_entry.text().as_str());
        });
        menu.append(&entry);
    }

    let clear = gtk::Button::with_label("Clear filters");
    clear.set_halign(gtk::Align::End);
    let state_for_clear = state.clone();
    let popover_for_clear = popover.clone();
    clear.connect_clicked(move |_| {
        state_for_clear
            .search_filters
            .replace(SearchFilters::default());
        render_messages(
            &state_for_clear,
            state_for_clear.search_entry.text().as_str(),
        );
        popover_for_clear.popdown();
    });
    menu.append(&clear);
    popover.set_child(Some(&menu));
    popover.popup();
}

fn render_sidebar(state: &Rc<AppState>) {
    let _selection = MessageSelectionRefresh::new(state);
    let folders = state
        .folders
        .borrow()
        .iter()
        .cloned()
        .map(|mut folder| {
            folder.unread_count = 0;
            folder
        })
        .collect();
    let structure = (state.accounts.borrow().clone(), folders);
    if state.sidebar_structure.borrow().as_ref() == Some(&structure) {
        for (scope, button, row, badge, label) in state.sidebar_rows.borrow().iter() {
            if *state.scope.borrow() == *scope {
                row.add_css_class("selected");
            } else {
                row.remove_css_class("selected");
            }
            let (account_id, folder) = match scope {
                MailScope::Unified(folder) => (None, folder.as_str()),
                MailScope::Account { id, folder } => (Some(*id), folder.as_str()),
            };
            let count = if folder == "Outbox" {
                state
                    .database
                    .pending_sends(account_id)
                    .ok()
                    .map(|sends| sends.len())
            } else if folder == "Snoozed" {
                (!state.demo_mode)
                    .then(|| state.database.snoozed_count().ok())
                    .flatten()
            } else if account_id.is_some() || folder == "Inbox" {
                if state.demo_mode {
                    Some(
                        state
                            .messages
                            .borrow()
                            .iter()
                            .filter(|message| {
                                message.unread
                                    && message.folder.eq_ignore_ascii_case(folder)
                                    && account_id.is_none_or(|id| message.account_id == Some(id))
                            })
                            .count(),
                    )
                } else {
                    state.database.unread_count(account_id, folder).ok()
                }
            } else {
                Some(0)
            };
            if let Some(count) = count {
                badge.set_text(&count.to_string());
                badge.set_visible(count > 0);
                let accessible = if count > 0 {
                    format!("Show {label}, {count} unread")
                } else {
                    format!("Show {label}")
                };
                button.update_property(&[gtk::accessible::Property::Label(&accessible)]);
            }
        }
        return;
    }
    state.sidebar_structure.replace(Some(structure));
    state.sidebar_rows.borrow_mut().clear();
    clear(&state.sidebar);
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 2);
    inner.set_margin_start(10);
    inner.set_margin_end(10);
    inner.set_margin_top(10);
    inner.set_margin_bottom(10);

    let unified = gtk::Label::new(Some("UNIFIED"));
    unified.set_xalign(0.0);
    unified.add_css_class("mail-section-label");
    unified.set_margin_bottom(2);
    inner.append(&unified);

    let inbox_messages = state
        .messages
        .borrow()
        .iter()
        .filter(|message| message.folder.eq_ignore_ascii_case("Inbox"))
        .cloned()
        .collect::<Vec<_>>();
    let unread = if state.demo_mode {
        inbox_messages
            .iter()
            .filter(|message| message.unread)
            .count()
    } else {
        state
            .database
            .unread_count(None, "Inbox")
            .unwrap_or_else(|_| {
                inbox_messages
                    .iter()
                    .filter(|message| message.unread)
                    .count()
            })
    };
    let outbox_count = if state.demo_mode {
        0
    } else {
        state
            .database
            .pending_sends(None)
            .map(|sends| sends.len())
            .unwrap_or_default()
    };
    let snoozed_count = if state.demo_mode {
        0
    } else {
        state.database.snoozed_count().unwrap_or_default()
    };
    for (label, icon, count) in [
        ("Inbox", "mail-unread-symbolic", Some(unread)),
        ("Starred", "starred-symbolic", None),
        ("Sent", "mail-send-symbolic", None),
        ("Drafts", "document-save-symbolic", None),
        ("Outbox", "mail-send-symbolic", Some(outbox_count)),
        ("Snoozed", "alarm-symbolic", Some(snoozed_count)),
        ("Archive", "archive-symbolic", None),
        ("Trash", "user-trash-symbolic", None),
    ] {
        inner.append(&sidebar_action_row(
            state,
            label,
            icon,
            count,
            MailScope::Unified(label.into()),
        ));
    }
    let planner_heading = gtk::Label::new(Some("PLANNER"));
    planner_heading.set_xalign(0.0);
    planner_heading.add_css_class("mail-section-label");
    planner_heading.set_margin_top(10);
    planner_heading.set_margin_bottom(2);
    inner.append(&planner_heading);
    inner.append(&planner_sidebar_button(
        state,
        "Calendar",
        "x-office-calendar-symbolic",
        PlannerTab::Calendar,
    ));
    inner.append(&planner_sidebar_button(
        state,
        "Todo list",
        "view-list-symbolic",
        PlannerTab::Todos,
    ));
    let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
    separator.set_margin_top(6);
    separator.set_margin_bottom(4);
    inner.append(&separator);

    let accounts_heading = gtk::Label::new(Some("ACCOUNTS"));
    accounts_heading.set_xalign(0.0);
    accounts_heading.add_css_class("mail-section-label");
    accounts_heading.set_margin_bottom(2);
    inner.append(&accounts_heading);

    let accounts = state.accounts.borrow();
    if accounts.is_empty() {
        let hint = gtk::Label::new(Some("Add an account to see its folders here."));
        hint.set_wrap(true);
        hint.set_xalign(0.0);
        hint.add_css_class("mail-empty-body");
        inner.append(&hint);
    } else {
        for account in accounts.iter() {
            inner.append(&account_expander(account, state.clone()));
        }
    }
    drop(accounts);

    let add_account = gtk::Button::with_label("Add account");
    add_account.add_css_class("mail-accent-button");
    add_account.set_margin_top(8);
    let state_for_account = state.clone();
    add_account.connect_clicked(move |_| open_account_dialog(state_for_account.clone()));
    inner.append(&add_account);

    state.sidebar.append(&inner);
}

fn planner_sidebar_button(
    state: &Rc<AppState>,
    label: &str,
    icon: &str,
    tab: PlannerTab,
) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_has_frame(false);
    button.add_css_class("mail-sidebar-button");
    button.set_halign(gtk::Align::Fill);
    button.set_child(Some(&sidebar_row(label, icon, None)));
    button.set_tooltip_text(Some(&format!("Open {label}")));
    let state_for_click = state.clone();
    button.connect_clicked(move |_| open_planner_window(state_for_click.clone(), tab, None));
    button
}

fn open_planner_window(state: Rc<AppState>, tab: PlannerTab, _linked_message: Option<Message>) {
    let page_name = match tab {
        PlannerTab::Calendar => "calendar",
        PlannerTab::Todos => "todos",
    };
    if let Some((window, stack)) = live_planner(&state) {
        stack.set_visible_child_name(page_name);
        window.present();
        return;
    }
    start_calendar_sync(state.clone());
    let (dialog_w, dialog_h) = dialog_default_size(&state.window, 860, 620);
    let window = adw::Window::builder()
        .transient_for(&state.window)
        .modal(false)
        .title("Planner")
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    window.add_css_class("mail-dialog");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_margin_start(26);
    root.set_margin_end(26);
    root.set_margin_top(22);
    root.set_margin_bottom(22);
    let title = gtk::Label::new(Some("Planner"));
    title.set_xalign(0.0);
    title.add_css_class("mail-reader-subject");
    root.append(&title);

    let stack = gtk::Stack::new();
    stack.set_vexpand(true);
    stack.set_margin_top(18);
    let switcher = gtk::StackSwitcher::new();
    switcher.set_stack(Some(&stack));
    root.append(&switcher);
    root.append(&stack);
    stack.add_titled(
        &build_calendar_page(state.clone(), window.clone()),
        Some("calendar"),
        "Calendar",
    );
    stack.add_titled(
        &build_todo_page(state.clone(), window.clone()),
        Some("todos"),
        "Todo list",
    );
    stack.set_visible_child_name(page_name);
    let cancel = gtk::Button::with_label("Cancel");
    cancel.set_halign(gtk::Align::End);
    cancel.set_margin_top(14);
    let window_for_cancel = window.clone();
    cancel.connect_clicked(move |_| window_for_cancel.close());
    root.append(&cancel);
    window.set_content(Some(&root));
    *state.planner.borrow_mut() = Some(PlannerWindow {
        window: window.downgrade(),
        stack: stack.downgrade(),
    });
    let weak_state = Rc::downgrade(&state);
    window.connect_close_request(move |_| {
        if let Some(state) = weak_state.upgrade() {
            state.planner.borrow_mut().take();
        }
        glib::Propagation::Proceed
    });
    window.present();
}

fn live_planner(state: &AppState) -> Option<(adw::Window, gtk::Stack)> {
    let planner = state.planner.borrow();
    let planner = planner.as_ref()?;
    Some((planner.window.upgrade()?, planner.stack.upgrade()?))
}

fn refresh_planner_todos(state: &Rc<AppState>) {
    let Some((window, stack)) = live_planner(state) else {
        return;
    };
    let visible = stack.visible_child_name();
    if let Some(page) = stack.child_by_name("todos") {
        stack.remove(&page);
    }
    stack.add_titled(
        &build_todo_page(state.clone(), window),
        Some("todos"),
        "Todo list",
    );
    if let Some(visible) = visible {
        stack.set_visible_child_name(&visible);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlannerEvent {
    event: CalendarEvent,
    source: String,
    subscription: bool,
}

impl std::ops::Deref for PlannerEvent {
    type Target = CalendarEvent;
    fn deref(&self) -> &CalendarEvent {
        &self.event
    }
}

fn visible_calendar_events(state: &AppState) -> Vec<PlannerEvent> {
    combine_calendar_events(
        &state.preferences.borrow(),
        state.database.list_calendar_events().unwrap_or_default(),
        &state.database.calendar_event_sources().unwrap_or_default(),
        crate::subscriptions::cached,
    )
}

/// Names the calendar an event came from. Unsynced local events are labelled
/// with the calendar they will upload to.
fn personal_source_name(prefs: &preferences::Preferences, source: Option<&String>) -> String {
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

fn combine_calendar_events(
    prefs: &preferences::Preferences,
    personal: Vec<CalendarEvent>,
    sources: &HashMap<i64, String>,
    load_feed: impl Fn(&crate::subscriptions::Subscription) -> Vec<CalendarEvent>,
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

fn build_calendar_page(state: Rc<AppState>, window: adw::Window) -> gtk::Box {
    extras::build_calendar_page(state, window)
}

fn start_calendar_sync(state: Rc<AppState>) {
    let prefs = preferences::load();
    if prefs.icloud_calendar.is_none()
        && prefs.google_calendar.is_none()
        && prefs.google_tasks.is_none()
        && prefs.calendar_subscriptions.is_empty()
    {
        // Nothing to sync, but a just-disconnected calendar is still cleared.
        let database = state.database.clone();
        std::thread::spawn(move || {
            let _ = database.purge_calendar_sources_except(&[]);
        });
        return;
    }
    if state.demo_mode || state.calendar_sync_busy.replace(true) {
        return;
    }
    set_status(&state, "Refreshing calendars…");
    *state.calendar_sync_status.borrow_mut() = "Refreshing calendars…".into();
    let database = state.database.clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut messages = Vec::new();
        // Calendars that were disconnected or swapped for another one leave
        // nothing behind locally; their remote events are not touched.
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
                crate::icloud::sync(&database, account, upload == Some("icloud"))
                    .unwrap_or_else(|error| error),
            );
        }
        if let Some(account) = prefs.google_calendar.as_ref() {
            messages.push(
                crate::google_calendar::sync(&database, account, upload == Some("google"))
                    .unwrap_or_else(|error| format!("Google: {error}")),
            );
        }
        if let Some(account) = prefs.google_tasks.as_ref() {
            messages.push(
                crate::google_tasks::sync(&database, account)
                    .unwrap_or_else(|error| format!("Google Tasks: {error}")),
            );
        }
        for feed in prefs
            .calendar_subscriptions
            .iter()
            .filter(|feed| feed.visible)
        {
            messages.push(match crate::subscriptions::refresh(feed) {
                Ok(count) => format!("{}: {count} events", feed.name),
                Err(error) => format!("{}: {error}", feed.name),
            });
        }
        let _ = sender.send_blocking(Ok::<_, String>(messages.join(" · ")));
    });
    glib::MainContext::default().spawn_local(async move {
        let result = receiver.recv().await;
        state.calendar_sync_busy.set(false);
        let message = match result {
            Ok(Ok(message)) => message,
            Ok(Err(error)) => error,
            Err(_) => "Calendar sync stopped; local events are retained".into(),
        };
        set_status(&state, &message);
        *state.calendar_sync_status.borrow_mut() = message;
        // Tasks may have changed both ways; redraw an open todo list.
        if state.preferences.borrow().google_tasks.is_some() {
            refresh_planner_todos(&state);
        }
    });
}

fn render_calendar_month(
    calendar: &gtk::Box,
    month_label: &gtk::Label,
    month_key: i32,
    events: &[PlannerEvent],
    date_time_format: &str,
    state: Rc<AppState>,
    planner: gtk::Window,
) {
    clear(calendar);
    let year = month_key.div_euclid(12);
    let month_number = month_key.rem_euclid(12) as u32 + 1;
    let Some(first) = NaiveDate::from_ymd_opt(year, month_number, 1) else {
        return;
    };
    month_label.set_text(&first.format("%B %Y").to_string());
    let days = match month_number {
        12 => (NaiveDate::from_ymd_opt(year + 1, 1, 1).unwrap() - first).num_days(),
        _ => (NaiveDate::from_ymd_opt(year, month_number + 1, 1).unwrap() - first).num_days(),
    };
    let grid = gtk::Grid::new();
    grid.set_column_homogeneous(true);
    grid.set_row_homogeneous(true);
    for (column, name) in ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
        .into_iter()
        .enumerate()
    {
        let label = gtk::Label::new(Some(name));
        label.add_css_class("mail-section-label");
        grid.attach(&label, column as i32, 0, 1, 1);
    }
    let offset = first.weekday().num_days_from_sunday() as i32;
    for day in 1..=days {
        let date = first + chrono::Duration::days(day - 1);
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 3);
        cell.set_margin_start(2);
        cell.set_margin_end(2);
        cell.set_margin_top(2);
        cell.set_margin_bottom(2);
        cell.add_css_class("planner-day-cell");
        let number = gtk::Label::new(Some(&day.to_string()));
        number.set_xalign(0.0);
        if date == Local::now().date_naive() {
            number.add_css_class("mail-accent-button");
        }
        cell.append(&number);
        for event in events
            .iter()
            .filter(|event| event_date(event) == Some(date))
        {
            let event_label = gtk::Label::new(Some(&format!(
                "{} {}",
                if event.subscription { "◆" } else { "●" },
                event.title
            )));
            event_label.set_xalign(0.0);
            event_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let event_button = gtk::Button::new();
            event_button.set_has_frame(false);
            event_button.add_css_class("planner-event");
            event_button.set_child(Some(&event_label));
            event_button.set_tooltip_text(Some(&format!(
                "{}\n{} – {}\n{}\nClick to view details",
                event.title,
                format_planner_datetime(&event.starts_at, date_time_format),
                format_planner_datetime(&event.ends_at, date_time_format),
                event.source,
            )));
            event_label.add_css_class(if event.subscription {
                "planner-subscription"
            } else {
                "planner-personal"
            });
            let event = event.clone();
            let parent = planner.clone();
            let format = date_time_format.to_owned();
            let state_for_details = state.clone();
            event_button.connect_clicked(move |_| {
                extras::open_event_details(&state_for_details, &parent, &event, &format);
            });
            cell.append(&event_button);
        }
        let position = offset + day as i32 - 1;
        grid.attach(&cell, position % 7, position / 7 + 1, 1, 1);
        let state_for_date = state.clone();
        let planner_for_date = planner.clone();
        let click = gtk::GestureClick::new();
        click.connect_pressed(move |gesture, presses, x, y| {
            // Event buttons have their own action; only empty day space creates events.
            let mut target = gesture
                .widget()
                .and_then(|widget| widget.pick(x, y, gtk::PickFlags::DEFAULT));
            while let Some(widget) = target {
                if widget.has_css_class("planner-event") {
                    return;
                }
                target = widget.parent();
            }
            if presses == 2 {
                open_calendar_event_dialog(
                    state_for_date.clone(),
                    planner_for_date.clone(),
                    None,
                    true,
                    Some(date),
                    None,
                    None,
                );
            }
        });
        cell.add_controller(click);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&grid)
        .build();
    calendar.append(&scroll);
}

fn event_date(event: &CalendarEvent) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(event.starts_at.get(..10)?, "%Y-%m-%d").ok()
}

fn format_planner_datetime(value: &str, format: &str) -> String {
    let Ok(parsed) = chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M") else {
        return value.to_string();
    };
    if is_us_date_format(format) {
        parsed.format("%b %-d, %Y %-I:%M %p").to_string()
    } else if is_12_hour_format(format) {
        parsed.format("%-d %b %Y %-I:%M %p").to_string()
    } else {
        parsed.format("%-d %b %Y %H:%M").to_string()
    }
}

fn format_planner_date(value: &str, format: &str) -> String {
    let Ok(parsed) = NaiveDate::parse_from_str(value, "%Y-%m-%d") else {
        return value.to_string();
    };
    if is_us_date_format(format) {
        parsed.format("%m/%d/%Y").to_string()
    } else {
        parsed.format("%d/%m/%Y").to_string()
    }
}

fn is_us_date_format(format: &str) -> bool {
    matches!(format, "month-day-12-hour" | "us-12-hour")
}

fn is_12_hour_format(format: &str) -> bool {
    matches!(format, "month-day-12-hour" | "uk-12-hour" | "us-12-hour")
}

fn build_todo_page(state: Rc<AppState>, window: adw::Window) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let add = gtk::Button::with_label("New todo");
    add.set_halign(gtk::Align::Start);
    add.add_css_class("mail-accent-button");
    let state_for_add = state.clone();
    let window_for_add = window.clone();
    add.connect_clicked(move |_| {
        open_todo_dialog(
            state_for_add.clone(),
            window_for_add.clone().upcast(),
            None,
            true,
            None,
        )
    });
    page.append(&add);

    let scroll = gtk::ScrolledWindow::builder().vexpand(true).build();
    let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let todos = state.database.list_todo_items().unwrap_or_default();
    let date_time_format = state.preferences.borrow().date_time_format.clone();
    if todos.is_empty() {
        let empty = gtk::Label::new(Some(
            "No todos yet. Add one here or create one from an email.",
        ));
        empty.set_xalign(0.0);
        empty.add_css_class("mail-empty-body");
        list.append(&empty);
    } else {
        for todo in todos {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let check = gtk::CheckButton::new();
            check.set_active(todo.completed);
            check.set_halign(gtk::Align::Start);
            check.set_tooltip_text(Some("Mark todo complete"));
            let database = state.database.clone();
            let todo_id = todo.id;
            check.connect_toggled(move |check| {
                let _ = database.set_todo_completed(todo_id, check.is_active());
            });
            row.append(&check);
            let edit = gtk::Button::new();
            edit.set_has_frame(false);
            edit.set_hexpand(true);
            edit.set_tooltip_text(Some("View and edit todo"));
            let details = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let title = gtk::Label::new(Some(&todo.title));
            title.set_xalign(0.0);
            title.set_hexpand(true);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            details.append(&title);
            if let Some(due) = todo.due_at.as_deref().filter(|due| !due.trim().is_empty()) {
                let due_label = gtk::Label::new(Some(&format_planner_date(due, &date_time_format)));
                due_label.add_css_class("mail-reader-meta");
                details.append(&due_label);
            }
            edit.set_child(Some(&details));
            let state_for_edit = state.clone();
            let window_for_edit = window.clone();
            edit.connect_clicked(move |_| {
                open_todo_dialog(
                    state_for_edit.clone(),
                    window_for_edit.clone().upcast(),
                    None,
                    true,
                    Some(todo.clone()),
                );
            });
            row.append(&edit);
            list.append(&row);
        }
    }
    scroll.set_child(Some(&list));
    page.append(&scroll);
    page
}

fn planner_entry(label: &str, value: &str) -> (gtk::Box, gtk::Entry) {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let caption = gtk::Label::new(Some(label));
    caption.set_xalign(0.0);
    caption.add_css_class("mail-section-label");
    row.append(&caption);
    let entry = gtk::Entry::new();
    entry.set_text(value);
    row.append(&entry);
    (row, entry)
}

fn planner_notes_editor(label: &str, value: &str) -> (gtk::Box, gtk::TextView) {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let caption = gtk::Label::new(Some(label));
    caption.set_xalign(0.0);
    caption.add_css_class("mail-section-label");
    row.append(&caption);
    let editor = gtk::TextView::new();
    editor.set_wrap_mode(gtk::WrapMode::WordChar);
    editor.set_vexpand(true);
    editor.buffer().set_text(value);
    let scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .min_content_height(100)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&editor)
        .build();
    row.append(&scroll);
    (row, editor)
}

fn planner_time_picker(label: &str, value: &str) -> (gtk::Box, gtk::Entry, gtk::Entry) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let caption = gtk::Label::new(Some(label));
    caption.set_width_chars(8);
    caption.set_xalign(0.0);
    let time = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    time.set_halign(gtk::Align::Start);
    time.set_valign(gtk::Align::Center);
    let (hour, minute) = value
        .split_once(':')
        .map(|(hour, minute)| (hour, minute))
        .unwrap_or(("", ""));
    let hours = planner_time_segment(hour, "HH");
    let minutes = planner_time_segment(minute, "MM");
    let separator = gtk::Label::new(Some(":"));
    separator.set_selectable(false);
    separator.set_can_focus(false);
    separator.add_css_class("planner-time-separator");
    time.append(&hours);
    time.append(&separator);
    time.append(&minutes);
    row.append(&caption);
    row.append(&time);
    (row, hours, minutes)
}

fn planner_time_segment(value: &str, placeholder: &str) -> gtk::Entry {
    let entry = gtk::Entry::new();
    entry.set_text(value);
    entry.set_placeholder_text(Some(placeholder));
    entry.set_width_chars(2);
    entry.set_max_width_chars(2);
    entry.set_hexpand(false);
    entry.set_valign(gtk::Align::Center);
    entry.add_css_class("planner-time-segment");
    entry.set_max_length(2);
    entry.set_has_frame(false);
    entry.set_input_purpose(gtk::InputPurpose::Digits);
    gtk::prelude::EntryExt::set_alignment(&entry, 0.5);
    let entry_for_click = entry.clone();
    let select_segment = gtk::GestureClick::new();
    select_segment.set_button(1);
    select_segment.set_propagation_phase(gtk::PropagationPhase::Capture);
    select_segment.connect_pressed(move |gesture, _, _, _| {
        entry_for_click.grab_focus();
        entry_for_click.select_region(0, -1);
        gesture.set_state(gtk::EventSequenceState::Claimed);
    });
    entry.add_controller(select_segment);
    entry
}

fn planner_end_time_picker(
    label: &str,
    value: &str,
    starts_hour: &gtk::Entry,
    starts_minute: &gtk::Entry,
) -> (gtk::Box, gtk::Entry, gtk::Entry) {
    let (row, ends_hour, ends_minute) = planner_time_picker(label, value);
    let quick = gtk::DropDown::from_strings(&[
        "Quick end time",
        "30 minutes",
        "1 hour",
        "1.5 hours",
        "2 hours",
        "2.5 hours",
        "3 hours",
    ]);
    quick.set_tooltip_text(Some("Choose an end time relative to the start time"));
    quick.set_width_request(132);
    let starts_hour_for_quick = starts_hour.clone();
    let starts_minute_for_quick = starts_minute.clone();
    let ends_hour_for_quick = ends_hour.clone();
    let ends_minute_for_quick = ends_minute.clone();
    quick.connect_selected_notify(move |quick| {
        let selected = quick.selected();
        if selected == gtk::INVALID_LIST_POSITION || selected == 0 {
            return;
        }
        let Some((hour, minute)) =
            parse_planner_time(&starts_hour_for_quick, &starts_minute_for_quick)
        else {
            return;
        };
        let extra_minutes = (selected as i32) * 30;
        let total = (hour * 60 + minute + extra_minutes).rem_euclid(24 * 60);
        ends_hour_for_quick.set_text(&format!("{:02}", total / 60));
        ends_minute_for_quick.set_text(&format!("{:02}", total % 60));
    });
    row.append(&quick);
    (row, ends_hour, ends_minute)
}

fn parse_planner_time(hours: &gtk::Entry, minutes: &gtk::Entry) -> Option<(i32, i32)> {
    let hour = hours.text().parse::<i32>().ok()?;
    let minute = minutes.text().parse::<i32>().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) {
        return None;
    }
    Some((hour, minute))
}

fn planner_date_picker(
    label: &str,
    optional: bool,
    date_time_format: &str,
    preset_date: Option<NaiveDate>,
) -> (gtk::Box, gtk::Calendar, Rc<Cell<bool>>) {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let caption = gtk::Label::new(Some(label));
    caption.set_xalign(0.0);
    caption.set_hexpand(true);
    caption.add_css_class("mail-section-label");
    let calendar = gtk::Calendar::new();
    calendar.set_size_request(-1, 180);
    if let Some(date) = preset_date {
        calendar.set_year(date.year());
        calendar.set_month(date.month0() as i32);
        calendar.set_day(date.day() as i32);
    }
    let selected = Rc::new(Cell::new(!optional || preset_date.is_some()));
    let initial_label = if !selected.get() {
        "No date".to_string()
    } else {
        calendar_date_text(&calendar, date_time_format)
    };
    let date_label = gtk::Label::new(Some(&initial_label));
    date_label.add_css_class("mail-reader-meta");
    let toggle = icon_button("x-office-calendar-symbolic", "Choose date");
    let revealer = gtk::Revealer::new();
    revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    revealer.set_reveal_child(false);
    revealer.set_child(Some(&calendar));
    let revealer_for_toggle = revealer.clone();
    toggle.connect_clicked(move |_| {
        revealer_for_toggle.set_reveal_child(!revealer_for_toggle.reveals_child());
    });
    let label_for_date = date_label.clone();
    let selected_for_date = selected.clone();
    let format_for_date = date_time_format.to_string();
    calendar.connect_day_selected(move |calendar| {
        label_for_date.set_text(&calendar_date_text(calendar, &format_for_date));
        selected_for_date.set(true);
    });
    header.append(&caption);
    header.append(&date_label);
    header.append(&toggle);
    if optional {
        let clear = gtk::Button::with_label("Clear");
        clear.set_tooltip_text(Some("Remove due date"));
        let selected_for_clear = selected.clone();
        let label_for_clear = date_label.clone();
        let revealer_for_clear = revealer.clone();
        clear.connect_clicked(move |_| {
            selected_for_clear.set(false);
            label_for_clear.set_text("No date");
            revealer_for_clear.set_reveal_child(false);
        });
        header.append(&clear);
    }
    root.append(&header);
    root.append(&revealer);
    (root, calendar, selected)
}

fn calendar_date_text(calendar: &gtk::Calendar, date_time_format: &str) -> String {
    format_planner_date(&calendar_date_iso(calendar), date_time_format)
}

fn calendar_date_iso(calendar: &gtk::Calendar) -> String {
    calendar
        .date()
        .format("%Y-%m-%d")
        .map(|value| value.to_string())
        .unwrap_or_default()
}

fn open_calendar_event_dialog(
    state: Rc<AppState>,
    planner: gtk::Window,
    linked_message: Option<Message>,
    return_to_planner: bool,
    preset_date: Option<NaiveDate>,
    todo: Option<TodoItem>,
    existing: Option<CalendarEvent>,
) {
    let preset_date = preset_date.or_else(|| existing.as_ref().and_then(event_date));
    let end_date = existing
        .as_ref()
        .and_then(|event| NaiveDate::parse_from_str(event.ends_at.get(..10)?, "%Y-%m-%d").ok())
        .or(preset_date);
    let (dialog_w, dialog_h) = dialog_default_size(&planner, 500, 660);
    let dialog = adw::Window::builder()
        .transient_for(&planner)
        .modal(true)
        .title(if existing.is_some() {
            "Edit calendar event"
        } else {
            "New calendar event"
        })
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.set_margin_start(24);
    root.set_margin_end(24);
    root.set_margin_top(22);
    root.set_margin_bottom(22);
    let title_value = existing
        .as_ref()
        .map(|event| event.title.clone())
        .or_else(|| todo.as_ref().map(|todo| todo.title.clone()))
        .or_else(|| {
            linked_message
                .as_ref()
                .map(|message| message.subject.clone())
        })
        .unwrap_or_default();
    let date_time_format = state.preferences.borrow().date_time_format.clone();
    let (title_row, title) = planner_entry("Title", &title_value);
    let (starts_date_row, starts_date, _) =
        planner_date_picker("Start", false, &date_time_format, preset_date);
    let time_of = |value: Option<&String>, fallback: &'static str| {
        value
            .and_then(|value| value.get(11..16))
            .unwrap_or(fallback)
            .to_string()
    };
    let (starts_time_row, starts_hour, starts_minute) = planner_time_picker(
        "Start time",
        &time_of(existing.as_ref().map(|e| &e.starts_at), "09:00"),
    );
    let (ends_date_row, ends_date, _) =
        planner_date_picker("End", false, &date_time_format, end_date);
    let (ends_time_row, ends_hour, ends_minute) = planner_end_time_picker(
        "End time",
        &time_of(existing.as_ref().map(|e| &e.ends_at), "10:00"),
        &starts_hour,
        &starts_minute,
    );
    // Keep the calendar revealer beneath a shared date/time header.
    for (date_row, time_row) in [
        (&starts_date_row, &starts_time_row),
        (&ends_date_row, &ends_time_row),
    ] {
        if let Some(caption) = time_row.first_child() {
            time_row.remove(&caption);
        }
        if let Some(header) = date_row.first_child().and_downcast::<gtk::Box>() {
            header.append(time_row);
        }
    }
    let (location_row, location) = planner_entry(
        "Location",
        existing.as_ref().map(|e| e.location.as_str()).unwrap_or(""),
    );
    let notes_value = existing
        .as_ref()
        .map(|event| event.notes.as_str())
        .or_else(|| todo.as_ref().map(|todo| todo.notes.as_str()))
        .unwrap_or_default();
    let (notes_row, notes) = planner_notes_editor("Notes", notes_value);
    let form = gtk::Box::new(gtk::Orientation::Vertical, 12);
    form.append(&title_row);
    form.append(&starts_date_row);
    form.append(&ends_date_row);
    form.append(&location_row);
    form.append(&notes_row);
    let form_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&form)
        .build();
    root.append(&form_scroll);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::with_label("Save event");
    save.add_css_class("mail-accent-button");
    actions.append(&cancel);
    actions.append(&save);
    root.append(&actions);
    dialog.set_content(Some(&root));
    let dialog_for_cancel = dialog.clone();
    cancel.connect_clicked(move |_| dialog_for_cancel.close());
    let state_for_save = state.clone();
    let dialog_for_save = dialog.clone();
    save.connect_clicked(move |_| {
        if title.text().trim().is_empty() {
            return;
        }
        let Some((starts_hour_value, starts_minute_value)) =
            parse_planner_time(&starts_hour, &starts_minute)
        else {
            starts_hour.add_css_class("error");
            starts_minute.add_css_class("error");
            return;
        };
        let Some((ends_hour_value, ends_minute_value)) =
            parse_planner_time(&ends_hour, &ends_minute)
        else {
            ends_hour.add_css_class("error");
            ends_minute.add_css_class("error");
            return;
        };
        let event = CalendarEvent {
            id: existing.as_ref().map(|e| e.id).unwrap_or(0),
            title: title.text().to_string(),
            notes: text_view_contents(&notes),
            starts_at: planner_datetime(
                &starts_date.date(),
                starts_hour_value,
                starts_minute_value,
            ),
            ends_at: planner_datetime(&ends_date.date(), ends_hour_value, ends_minute_value),
            location: location.text().to_string(),
            message_id: existing
                .as_ref()
                .and_then(|e| e.message_id)
                .or_else(|| todo.as_ref().and_then(|todo| todo.message_id))
                .or_else(|| linked_message.as_ref().map(|message| message.id)),
        };
        let saved = if existing.is_some() {
            state_for_save
                .database
                .update_calendar_event(&event)
                .is_ok()
        } else {
            state_for_save
                .database
                .create_calendar_event(&event)
                .is_ok()
        };
        if saved {
            start_calendar_sync(state_for_save.clone());
            dialog_for_save.close();
            if return_to_planner {
                open_planner_window(state_for_save.clone(), PlannerTab::Calendar, None);
            }
        }
    });
    dialog.present();
}

fn planner_datetime(date: &glib::DateTime, hour: i32, minute: i32) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        date.year(),
        date.month(),
        date.day_of_month(),
        hour.clamp(0, 23),
        minute.clamp(0, 59)
    )
}

fn open_todo_dialog(
    state: Rc<AppState>,
    planner: gtk::Window,
    linked_message: Option<Message>,
    return_to_planner: bool,
    existing_todo: Option<TodoItem>,
) {
    let (dialog_w, dialog_h) = dialog_default_size(&planner, 500, 420);
    let dialog = adw::Window::builder()
        .transient_for(&planner)
        .modal(true)
        .title(if existing_todo.is_some() {
            "Edit todo"
        } else {
            "New todo"
        })
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.set_margin_start(24);
    root.set_margin_end(24);
    root.set_margin_top(22);
    root.set_margin_bottom(22);
    let title_value = existing_todo
        .as_ref()
        .map(|todo| todo.title.clone())
        .or_else(|| {
            linked_message
                .as_ref()
                .map(|message| message.subject.clone())
        })
        .unwrap_or_default();
    let date_time_format = state.preferences.borrow().date_time_format.clone();
    let (title_row, title) = planner_entry("Todo", &title_value);
    let preset_date = existing_todo
        .as_ref()
        .and_then(|todo| todo.due_at.as_deref())
        .and_then(|due| NaiveDate::parse_from_str(due, "%Y-%m-%d").ok());
    let (due_row, due_date, due_selected) =
        planner_date_picker("Due date", true, &date_time_format, preset_date);
    let notes_value = existing_todo
        .as_ref()
        .map(|todo| todo.notes.as_str())
        .unwrap_or_default();
    let (notes_row, notes) = planner_notes_editor("Notes", notes_value);
    let form = gtk::Box::new(gtk::Orientation::Vertical, 12);
    for row in [title_row, due_row, notes_row] {
        form.append(&row);
    }
    let form_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&form)
        .build();
    root.append(&form_scroll);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let add_to_calendar = gtk::Button::with_label("Add to calendar");
    add_to_calendar.set_tooltip_text(Some("Save this todo and create a calendar event"));
    let save = gtk::Button::with_label("Save todo");
    save.add_css_class("mail-accent-button");
    if let Some(todo) = existing_todo.as_ref() {
        let delete = gtk::Button::with_label("Delete");
        delete.add_css_class("mail-danger");
        let state_for_delete = state.clone();
        let dialog_for_delete = dialog.clone();
        let todo_id = todo.id;
        delete.connect_clicked(move |_| {
            match state_for_delete.database.delete_todo_item(todo_id) {
                Ok(()) => {
                    dialog_for_delete.close();
                    refresh_planner_todos(&state_for_delete);
                    if state_for_delete.preferences.borrow().google_tasks.is_some() {
                        start_calendar_sync(state_for_delete.clone());
                    }
                }
                Err(error) => set_status(
                    &state_for_delete,
                    &format!("Couldn’t delete the todo: {error}"),
                ),
            }
        });
        actions.append(&delete);
    }
    actions.append(&cancel);
    actions.append(&add_to_calendar);
    actions.append(&save);
    let error = gtk::Label::new(None);
    error.set_wrap(true);
    error.set_xalign(0.0);
    root.append(&error);
    root.append(&actions);
    dialog.set_content(Some(&root));
    let dialog_for_cancel = dialog.clone();
    cancel.connect_clicked(move |_| dialog_for_cancel.close());
    let state_for_save = state.clone();
    let planner_for_save = planner.clone();
    let dialog_for_save = dialog.clone();
    let save_todo = Rc::new(move |add_to_calendar: bool| {
        if title.text().trim().is_empty() {
            error.set_text("Enter a title for this todo.");
            title.grab_focus();
            return;
        }
        let mut item = TodoItem {
            id: existing_todo.as_ref().map(|todo| todo.id).unwrap_or(0),
            title: title.text().to_string(),
            notes: text_view_contents(&notes),
            due_at: due_selected.get().then(|| calendar_date_iso(&due_date)),
            completed: existing_todo.as_ref().is_some_and(|todo| todo.completed),
            message_id: existing_todo
                .as_ref()
                .and_then(|todo| todo.message_id)
                .or_else(|| linked_message.as_ref().map(|message| message.id)),
        };
        let result = if existing_todo.is_some() {
            state_for_save.database.update_todo_item(&item)
        } else {
            state_for_save
                .database
                .create_todo_item(&item)
                .map(|id| item.id = id)
        };
        if let Err(err) = result {
            error.set_text(&format!("Could not save todo: {err}"));
            return;
        }
        dialog_for_save.close();
        refresh_planner_todos(&state_for_save);
        if return_to_planner {
            open_planner_window(state_for_save.clone(), PlannerTab::Todos, None);
        }
        if add_to_calendar {
            let preset_date = item
                .due_at
                .as_deref()
                .and_then(|due| NaiveDate::parse_from_str(due, "%Y-%m-%d").ok());
            open_calendar_event_dialog(
                state_for_save.clone(),
                planner_for_save.clone(),
                None,
                return_to_planner,
                preset_date,
                Some(item),
                None,
            );
        }
    });
    let save_todo_for_calendar = save_todo.clone();
    add_to_calendar.connect_clicked(move |_| save_todo_for_calendar(true));
    save.connect_clicked(move |_| save_todo(false));
    dialog.present();
}

fn account_expander(account: &Account, state: Rc<AppState>) -> gtk::Expander {
    let title = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let dot = gtk::Label::new(Some("●"));
    dot.add_css_class("mail-unread-dot");
    title.append(&dot);
    let name = gtk::Label::new(Some(if account.display_name.is_empty() {
        &account.email
    } else {
        &account.display_name
    }));
    name.set_xalign(0.0);
    name.set_hexpand(true);
    name.add_css_class("mail-account-title");
    title.append(&name);
    let expander = gtk::Expander::new(None);
    expander.set_label_widget(Some(&title));

    let Some(account_id) = account.id else {
        expander.set_expanded(true);
        return expander;
    };
    let expanded = state
        .account_expanded
        .borrow()
        .get(&account_id)
        .copied()
        .unwrap_or_else(|| {
            !state
                .preferences
                .borrow()
                .account_is_collapsed(&account.email)
        });
    expander.set_expanded(expanded);
    let known_folders = state
        .folders
        .borrow()
        .iter()
        .filter(|folder| folder.account_id == account_id)
        .cloned()
        .collect::<Vec<_>>();
    let folders = gtk::Box::new(gtk::Orientation::Vertical, 2);
    folders.set_margin_start(14);
    folders.set_margin_top(2);
    for name in [
        "Inbox", "Drafts", "Sent", "Outbox", "Archive", "Spam", "Trash",
    ] {
        let count = if name == "Outbox" {
            state
                .database
                .pending_sends(Some(account_id))
                .map(|sends| Some(sends.len()))
                .unwrap_or(Some(0))
        } else {
            state
                .database
                .unread_count(Some(account_id), name)
                .ok()
                .or_else(|| {
                    known_folders
                        .iter()
                        .find(|folder| folder.name.eq_ignore_ascii_case(name))
                        .map(|folder| folder.unread_count as usize)
                })
        };
        folders.append(&sidebar_action_row(
            &state,
            name,
            "folder-symbolic",
            count,
            MailScope::Account {
                id: account_id,
                folder: name.into(),
            },
        ));
    }
    let custom = known_folders
        .iter()
        .filter(|folder| folder.kind == "custom")
        .collect::<Vec<_>>();
    if !custom.is_empty() {
        let custom_expander = gtk::Expander::new(Some("Folders"));
        let custom_rows = gtk::Box::new(gtk::Orientation::Vertical, 2);
        custom_rows.set_margin_start(10);
        for folder in custom {
            custom_rows.append(&sidebar_action_row(
                &state,
                &folder.name,
                "folder-symbolic",
                state
                    .database
                    .unread_count(Some(account_id), &folder.name)
                    .ok()
                    .or(Some(folder.unread_count as usize)),
                MailScope::Account {
                    id: account_id,
                    folder: folder.name.clone(),
                },
            ));
        }
        custom_expander.set_child(Some(&custom_rows));
        folders.append(&custom_expander);
    }
    let new_folder = gtk::Button::with_label("New folder");
    new_folder.set_has_frame(false);
    new_folder.set_halign(gtk::Align::Start);
    new_folder.set_margin_start(8);
    new_folder.set_margin_top(4);
    new_folder.add_css_class("mail-sidebar-secondary");
    let state_for_new_folder = state.clone();
    new_folder
        .connect_clicked(move |_| open_new_folder_dialog(state_for_new_folder.clone(), account_id));
    folders.append(&new_folder);
    expander.set_child(Some(&folders));
    let account_email = account.email.clone();
    let state_for_expander = state.clone();
    expander.connect_expanded_notify(move |expander| {
        let expanded = expander.is_expanded();
        state_for_expander
            .account_expanded
            .borrow_mut()
            .insert(account_id, expanded);
        let mut preferences = state_for_expander.preferences.borrow_mut();
        preferences.set_account_collapsed(&account_email, !expanded);
        let _ = preferences::save(&preferences);
    });
    expander
}

fn sidebar_row(label: &str, icon: &str, count: Option<usize>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.add_css_class("mail-sidebar-row");
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(16);
    row.append(&image);
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    row.append(&text);
    if let Some(count) = count.filter(|count| *count > 0) {
        let count_label = gtk::Label::new(Some(&count.to_string()));
        count_label.add_css_class("mail-count");
        row.append(&count_label);
    }
    row
}

fn sidebar_action_row(
    state: &Rc<AppState>,
    label: &str,
    icon: &str,
    count: Option<usize>,
    scope: MailScope,
) -> gtk::Button {
    let accessible_label = match count {
        Some(count) if count > 0 => format!("Show {label}, {count} unread"),
        _ => format!("Show {label}"),
    };
    let row = sidebar_row(label, icon, None);
    let badge = gtk::Label::new(Some(&count.unwrap_or_default().to_string()));
    badge.add_css_class("mail-count");
    badge.set_visible(count.is_some_and(|count| count > 0));
    row.append(&badge);
    if *state.scope.borrow() == scope {
        row.add_css_class("selected");
    }
    let button = gtk::Button::new();
    button.set_has_frame(false);
    button.add_css_class("mail-sidebar-button");
    button.set_halign(gtk::Align::Fill);
    button.set_child(Some(&row));
    button.set_tooltip_text(Some(&format!("Show {label}")));
    button.update_property(&[gtk::accessible::Property::Label(&accessible_label)]);
    state.sidebar_rows.borrow_mut().push((
        scope.clone(),
        button.clone(),
        row.clone(),
        badge,
        label.to_string(),
    ));
    let state_for_click = state.clone();
    let scope_for_click = scope.clone();
    button.connect_clicked(move |_| select_scope(&state_for_click, scope_for_click.clone()));
    if let MailScope::Account { id, folder } = &scope {
        let account_id = *id;
        let local_name = folder.clone();
        let state_for_menu = state.clone();
        let gesture = gtk::GestureClick::new();
        gesture.set_button(3);
        gesture.connect_pressed(move |gesture, _, x, y| {
            let Some(widget) = gesture.widget() else {
                return;
            };
            let Ok(button) = widget.downcast::<gtk::Button>() else {
                return;
            };
            open_folder_menu(
                state_for_menu.clone(),
                &button,
                account_id,
                &local_name,
                x,
                y,
            );
        });
        button.add_controller(gesture);
    }
    button
}

fn select_scope(state: &Rc<AppState>, scope: MailScope) {
    let account_scope = match &scope {
        MailScope::Account { id, folder } => Some((*id, folder.clone())),
        MailScope::Unified(_) => None,
    };
    state.scope.replace(scope);
    state.selected_message.replace(None);
    state.messages.replace(Vec::new());
    load_messages_for_scope(state);
    render_sidebar(state);
    render_messages(state, state.search_entry.text().as_str());
    render_reader(state, None);
    if let Some((account_id, folder)) = account_scope.filter(|(_, folder)| folder != "Outbox") {
        sync_folder_for_scope(state, account_id, &folder);
    }
}

fn open_empty_trash_dialog(state: Rc<AppState>) {
    let scope = state.scope.borrow().clone();
    let account_ids = match &scope {
        MailScope::Unified(folder) if folder.eq_ignore_ascii_case("Trash") => None,
        MailScope::Account { id, folder } if folder.eq_ignore_ascii_case("Trash") => {
            Some(vec![*id])
        }
        _ => return,
    };
    let accounts = {
        let configured = state.accounts.borrow();
        configured
            .iter()
            .filter(|account| {
                let matches_scope = account_ids.as_ref().is_none_or(|ids| {
                    account
                        .id
                        .is_some_and(|account_id| ids.contains(&account_id))
                });
                let available = account_ids.is_some() || account.enabled;
                matches_scope && available
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    if accounts.is_empty() {
        set_status(&state, "No email accounts are available to empty.");
        return;
    }

    let scope_summary = if accounts.len() == 1 {
        let account = &accounts[0];
        if account.display_name.trim().is_empty() {
            account.email.clone()
        } else {
            format!("{} ({})", account.display_name, account.email)
        }
    } else {
        format!("{} enabled accounts", accounts.len())
    };
    let (dialog_w, dialog_h) = dialog_default_size(&state.window, 460, 260);
    let window = adw::Window::builder()
        .transient_for(&state.window)
        .modal(true)
        .title("Empty Trash")
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    window.add_css_class("mail-dialog");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_margin_start(28);
    root.set_margin_end(28);
    root.set_margin_top(26);
    root.set_margin_bottom(26);
    let title = gtk::Label::new(Some("Empty Trash?"));
    title.set_xalign(0.0);
    title.add_css_class("mail-reader-subject");
    root.append(&title);
    let hint = gtk::Label::new(Some(&format!(
        "Every message in Trash for {scope_summary} will be permanently deleted. This cannot be undone."
    )));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("mail-empty-body");
    hint.set_margin_top(8);
    root.append(&hint);
    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.add_css_class("mail-danger");
    status.set_margin_top(12);
    root.append(&status);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.set_margin_top(18);
    let cancel = gtk::Button::with_label("Cancel");
    let empty = gtk::Button::with_label("Empty Trash");
    empty.add_css_class("destructive-action");
    actions.append(&cancel);
    actions.append(&empty);
    root.append(&actions);
    window.set_content(Some(&root));

    let window_for_cancel = window.clone();
    cancel.connect_clicked(move |_| window_for_cancel.close());

    let state_for_empty = state.clone();
    let window_for_empty = window.clone();
    let status_for_empty = status.clone();
    let cancel_for_empty = cancel.clone();
    let accounts_for_empty = accounts.clone();
    empty.connect_clicked(move |button| {
        button.set_sensitive(false);
        cancel_for_empty.set_sensitive(false);
        status_for_empty.set_text("Emptying Trash…");
        start_empty_trash(
            state_for_empty.clone(),
            accounts_for_empty.clone(),
            window_for_empty.clone(),
            button.clone(),
            cancel_for_empty.clone(),
            status_for_empty.clone(),
        );
    });

    window.present();
}

fn start_empty_trash(
    state: Rc<AppState>,
    accounts: Vec<Account>,
    window: adw::Window,
    button: gtk::Button,
    cancel: gtk::Button,
    status: gtk::Label,
) {
    let database = state.database.clone();
    let folders = state.folders.borrow().clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut emptied_accounts = Vec::new();
        let mut errors = Vec::new();
        for account in accounts {
            let result: Result<(), String> = (|| {
                let account_id = account
                    .id
                    .ok_or_else(|| "This account has no local identity yet.".to_string())?;
                let auth = mail::credentials::load_auth_material(
                    &account.email,
                    "imap",
                    &account.incoming.auth,
                )
                .map_err(|error| {
                    mail::credentials::friendly_load_error("IMAP", &account.incoming.auth, &error)
                })?;

                let actions = database
                    .pending_actions(account_id)
                    .map_err(|error| format!("Couldn’t load queued changes: {error}"))?;
                if !actions.is_empty() {
                    let applied =
                        mail::imap::reconcile_actions(&account, &auth, &actions, &folders)
                            .map_err(|error| format!("Couldn’t finish queued changes: {error}"))?;
                    if applied.len() != actions.len() {
                        return Err(
                            "Some queued changes could not be reconciled; reconnect and try again."
                                .into(),
                        );
                    }
                    for action_id in applied {
                        database
                            .delete_pending_action(action_id)
                            .map_err(|error| format!("Couldn’t clear queued change: {error}"))?;
                    }
                }

                let remote_name = remote_trash_name(&folders, account_id);
                mail::imap::empty_trash(&account, &auth, &remote_name)
                    .map_err(|error| format!("Couldn’t empty Trash: {error}"))?;
                database
                    .delete_messages_in_folder(account_id, "Trash")
                    .map_err(|error| format!("Couldn’t clear the local Trash cache: {error}"))?;
                Ok(())
            })();
            match result {
                Ok(()) => {
                    if let Some(account_id) = account.id {
                        emptied_accounts.push(account_id);
                    }
                }
                Err(error) => errors.push(format!("{}: {error}", account.email)),
            }
        }
        let _ = sender.send_blocking(EmptyTrashReport {
            emptied_accounts,
            errors,
        });
    });

    let state_for_result = state.clone();
    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(report) if report.errors.is_empty() => {
                clear_selected_rows(&state_for_result);
                state_for_result.selected_message.replace(None);
                window.close();
                refresh_cached_view(&state_for_result);
                set_status(&state_for_result, "Trash emptied");
            }
            Ok(report) => {
                if !report.emptied_accounts.is_empty() {
                    clear_selected_rows(&state_for_result);
                    state_for_result.selected_message.replace(None);
                    refresh_cached_view(&state_for_result);
                }
                button.set_sensitive(true);
                cancel.set_sensitive(true);
                let message = if report.emptied_accounts.is_empty() {
                    format!("Couldn’t empty Trash: {}", report.errors.join(" · "))
                } else {
                    format!(
                        "Trash emptied for {} account(s), but some accounts failed: {}",
                        report.emptied_accounts.len(),
                        report.errors.join(" · ")
                    )
                };
                status.set_text(&message);
                set_status(&state_for_result, &message);
            }
            Err(_) => {
                button.set_sensitive(true);
                cancel.set_sensitive(true);
                status.set_text("The empty-trash worker stopped unexpectedly.");
            }
        }
    });
}

fn load_messages_for_scope(state: &Rc<AppState>) {
    if state.demo_mode {
        return;
    }
    let generation = state.cache_load_generation.get().wrapping_add(1);
    state.cache_load_generation.set(generation);
    state.cache_load_pending.set(true);
    // Background sync must not discard pages the user has already loaded.
    let page_limit = state.messages.borrow().len().max(MESSAGE_PAGE_SIZE);
    state.message_offset.set(0);
    state.has_more_messages.set(false);
    let scope = state.scope.borrow().clone();
    let scope_for_worker = scope.clone();
    let accounts = state.accounts.borrow().clone();
    let database = state.database.clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = match &scope_for_worker {
            MailScope::Unified(folder) if folder == "Outbox" => {
                load_outbox_messages(&database, &accounts, None)
            }
            MailScope::Account { id, folder } if folder == "Outbox" => {
                load_outbox_messages(&database, &accounts, Some(*id))
            }
            MailScope::Unified(folder) if folder == "Starred" => {
                database.list_messages_filtered_page(None, None, true, page_limit, 0)
            }
            MailScope::Unified(folder) => {
                database.list_messages_filtered_page(None, Some(folder), false, page_limit, 0)
            }
            MailScope::Account { id, folder } => {
                database.list_messages_filtered_page(Some(*id), Some(folder), false, page_limit, 0)
            }
        };
        let _ = sender.send_blocking(result);
    });
    let state_for_result = state.clone();
    glib::MainContext::default().spawn_local(async move {
        let result = receiver.recv().await;
        if state_for_result.cache_load_generation.get() != generation
            || *state_for_result.scope.borrow() != scope
        {
            return;
        }
        state_for_result.cache_load_pending.set(false);
        match result {
            Ok(Ok(messages)) => {
                state_for_result
                    .has_more_messages
                    .set(messages.len() == page_limit);
                state_for_result.message_offset.set(messages.len());
                state_for_result.messages.replace(messages);
                render_sidebar(&state_for_result);
                render_messages(
                    &state_for_result,
                    state_for_result.search_entry.text().as_str(),
                );
                let selected_id = *state_for_result.selected_message.borrow();
                let selected = selected_id.and_then(|id| {
                    state_for_result
                        .messages
                        .borrow()
                        .iter()
                        .find(|message| message.id == id)
                        .cloned()
                });
                render_reader(&state_for_result, selected);
            }
            Ok(Err(error)) => {
                render_messages(
                    &state_for_result,
                    state_for_result.search_entry.text().as_str(),
                );
                set_status(
                    &state_for_result,
                    &format!("Couldn’t load cached messages: {error}"),
                );
            }
            Err(_) => {
                render_messages(
                    &state_for_result,
                    state_for_result.search_entry.text().as_str(),
                );
                set_status(
                    &state_for_result,
                    "The cached message worker stopped unexpectedly.",
                );
            }
        }
    });
}

fn load_more_messages(state: &Rc<AppState>) {
    if state.demo_mode {
        return;
    }
    let query = state.search_entry.text();
    if !query.trim().is_empty() {
        set_status(state, "Search results are shown from the local index");
        return;
    }
    let scope = state.scope.borrow().clone();
    let (account_id, folder, starred_only) = match &scope {
        MailScope::Unified(folder) if folder == "Starred" => (None, None, true),
        MailScope::Unified(folder) => (None, Some(folder.clone()), false),
        MailScope::Account { id, folder } => (Some(*id), Some(folder.clone()), false),
    };
    if folder.as_deref() == Some("Outbox") {
        return;
    }
    let offset = state.message_offset.get();
    let load_generation = state.cache_load_generation.get();
    state.load_more.set_sensitive(false);
    let database = state.database.clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = database.list_messages_filtered_page(
            account_id,
            folder.as_deref(),
            starred_only,
            MESSAGE_PAGE_SIZE,
            offset,
        );
        let _ = sender.send_blocking(result);
    });
    let state_for_result = state.clone();
    glib::MainContext::default().spawn_local(async move {
        state_for_result.load_more.set_sensitive(true);
        match receiver.recv().await {
            Ok(Ok(messages)) => {
                if state_for_result.cache_load_generation.get() != load_generation
                    || *state_for_result.scope.borrow() != scope
                {
                    return;
                }
                let loaded = messages.len();
                state_for_result.messages.borrow_mut().extend(messages);
                state_for_result
                    .message_offset
                    .set(offset.saturating_add(loaded));
                state_for_result
                    .has_more_messages
                    .set(loaded == MESSAGE_PAGE_SIZE);
                render_messages(
                    &state_for_result,
                    state_for_result.search_entry.text().as_str(),
                );
                if loaded == 0 {
                    set_status(&state_for_result, "All messages loaded");
                } else {
                    set_status(&state_for_result, &format!("Loaded {loaded} more messages"));
                }
            }
            Ok(Err(error)) => {
                set_status(
                    &state_for_result,
                    &format!("Couldn’t load more messages: {error}"),
                );
            }
            Err(_) => set_status(
                &state_for_result,
                "The message loading worker stopped unexpectedly.",
            ),
        }
    });
}

fn load_outbox_messages(
    database: &Database,
    accounts: &[Account],
    account_id: Option<i64>,
) -> Result<Vec<Message>, crate::database::DatabaseError> {
    database.pending_sends(account_id).map(|sends| {
        sends
            .into_iter()
            .filter_map(|send| {
                accounts
                    .iter()
                    .find(|account| account.id == Some(send.account_id))
                    .map(|account| pending_send_message(&send, account))
            })
            .collect()
    })
}

fn pending_send_message(send: &PendingSend, account: &Account) -> Message {
    let mut recipients = send.to.clone();
    if !send.cc.is_empty() {
        recipients.push_str(&format!("\nCc: {}", send.cc.join(", ")));
    }
    if !send.bcc.is_empty() {
        recipients.push_str(&format!("\nBcc: {}", send.bcc.join(", ")));
    }
    let attachments = send
        .attachments
        .iter()
        .map(|attachment| AttachmentInfo {
            filename: attachment.filename.clone(),
            content_type: "application/octet-stream".into(),
            size: std::fs::metadata(&attachment.path)
                .map(|metadata| metadata.len())
                .unwrap_or_default(),
            cache_path: attachment.path.clone(),
            content_id: None,
        })
        .collect::<Vec<_>>();
    Message {
        id: -send.id,
        account_id: Some(send.account_id),
        folder: "Outbox".into(),
        remote_uid: None,
        uidvalidity: None,
        message_id: None,
        thread_key: Some(format!("outbox:{}", send.id)),
        sender_name: account.display_name.clone(),
        sender_email: account.email.clone(),
        recipients,
        subject: if send.subject.trim().is_empty() {
            "(no subject)".into()
        } else {
            send.subject.clone()
        },
        preview: send
            .body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(160)
            .collect(),
        body: send.body.clone(),
        body_html: send.body_html.clone(),
        received_at: send.created_at.clone(),
        unread: false,
        starred: false,
        has_attachments: !attachments.is_empty(),
        attachments,
        thread_size: 1,
        list_unsubscribe: None,
        list_unsubscribe_one_click: false,
    }
}

fn sync_folder_for_scope(state: &Rc<AppState>, account_id: i64, local_name: &str) {
    let Some(account) = state
        .accounts
        .borrow()
        .iter()
        .find(|account| account.id == Some(account_id))
        .cloned()
    else {
        return;
    };
    let remote_name = state
        .folders
        .borrow()
        .iter()
        .find(|folder| folder.account_id == account_id && folder.name == local_name)
        .map(|folder| folder.remote_name.clone())
        .unwrap_or_else(|| default_remote_folder(local_name).to_string());
    set_status(state, &format!("Loading {local_name}…"));
    let (sender, receiver) = async_channel::bounded(1);
    crate::mail::sync::spawn_folder_sync(
        account,
        state.database.clone(),
        remote_name,
        local_name.to_string(),
        sender,
    );
    let state = state.clone();
    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(report) if report.error.is_none() => {
                load_messages_for_scope(&state);
                render_sidebar(&state);
                render_messages(&state, state.search_entry.text().as_str());
                let suffix = if report.skipped_messages == 0 {
                    String::new()
                } else {
                    format!(" · skipped {} malformed", report.skipped_messages)
                };
                set_status(
                    &state,
                    &format!(
                        "{} ready · {} new{suffix}",
                        report.folder, report.new_messages
                    ),
                );
            }
            Ok(report) => set_status(
                &state,
                &format!(
                    "Couldn’t load {}: {}",
                    report.folder,
                    report.error.unwrap_or_default()
                ),
            ),
            Err(_) => set_status(&state, "The folder worker stopped unexpectedly."),
        }
    });
}

fn default_remote_folder(local_name: &str) -> &str {
    match local_name {
        "Inbox" => "INBOX",
        "Drafts" => "Drafts",
        "Sent" => "Sent",
        "Archive" => "Archive",
        "Spam" => "Spam",
        "Trash" => "Trash",
        other => other,
    }
}

fn remote_trash_name(folders: &[MailFolder], account_id: i64) -> String {
    folders
        .iter()
        .find(|folder| {
            folder.account_id == account_id
                && (folder.kind.eq_ignore_ascii_case("trash")
                    || folder.name.eq_ignore_ascii_case("Trash"))
        })
        .map(|folder| folder.remote_name.clone())
        .unwrap_or_else(|| default_remote_folder("Trash").to_string())
}

fn start_message_search(state: &Rc<AppState>, query: &str) {
    let query = query.trim().to_string();
    state
        .server_search
        .set_visible(!query.is_empty() && !state.demo_mode);
    let generation = state.search_generation.get().wrapping_add(1);
    state.search_generation.set(generation);
    state.search_results.replace(None);

    let is_outbox_scope = matches!(
        &*state.scope.borrow(),
        MailScope::Unified(folder) | MailScope::Account { folder, .. } if folder == "Outbox"
    );
    if query.is_empty() || state.demo_mode || is_outbox_scope {
        state.search_pending.set(false);
        render_messages(state, &query);
        return;
    }

    state.search_pending.set(true);
    render_messages(state, &query);
    let database = state.database.clone();
    let query_for_worker = query.clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = database.search_messages_page(&query_for_worker, MESSAGE_PAGE_SIZE, 0);
        let _ = sender.send_blocking(result);
    });
    let state_for_result = state.clone();
    glib::MainContext::default().spawn_local(async move {
        let result = receiver.recv().await;
        if state_for_result.search_generation.get() != generation
            || state_for_result.search_entry.text().trim() != query
        {
            return;
        }
        state_for_result.search_pending.set(false);
        match result {
            Ok(Ok(messages)) => {
                state_for_result
                    .search_results
                    .replace(Some((query.clone(), messages)));
                render_messages(&state_for_result, &query);
            }
            Ok(Err(error)) => set_status(
                &state_for_result,
                &format!("Couldn’t search cached messages: {error}"),
            ),
            Err(_) => set_status(&state_for_result, "The search worker stopped unexpectedly."),
        }
    });
}

// Removing/replacing focused widgets can make GTK select the first row. These
// are layout side effects, not user navigation: suppress callbacks throughout
// the refresh and restore selection by identity, never by position.
struct MessageSelectionRefresh<'a> {
    state: &'a Rc<AppState>,
    selected: HashSet<i64>,
    focused_row: Option<i64>,
    anchor: Option<i64>,
    adjustment: Option<(gtk::Adjustment, f64)>,
    was_refreshing: bool,
}

fn message_row_id(row: &gtk::ListBoxRow) -> Option<i64> {
    row.widget_name().strip_prefix("message-row-")?.parse().ok()
}

impl<'a> MessageSelectionRefresh<'a> {
    fn new(state: &'a Rc<AppState>) -> Self {
        let focus = gtk::prelude::GtkWindowExt::focus(&state.window);
        let focused_row = focus.and_then(|widget| {
            let row = widget
                .clone()
                .downcast::<gtk::ListBoxRow>()
                .ok()
                .or_else(|| {
                    widget
                        .ancestor(gtk::ListBoxRow::static_type())
                        .and_downcast::<gtk::ListBoxRow>()
                })?;
            (row.parent().as_ref() == Some(state.message_list.upcast_ref()))
                .then(|| message_row_id(&row))
                .flatten()
        });
        let adjustment = state
            .message_list
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
            .map(|scroll| {
                let adjustment = scroll.vadjustment();
                let value = adjustment.value();
                (adjustment, value)
            });
        Self {
            state,
            selected: state
                .message_list
                .selected_rows()
                .iter()
                .filter_map(message_row_id)
                .collect(),
            focused_row,
            anchor: state
                .selection_anchor
                .get()
                .and_then(|index| state.message_list.row_at_index(index))
                .as_ref()
                .and_then(message_row_id),
            adjustment,
            was_refreshing: state.refreshing_selection.replace(true),
        }
    }
}

impl Drop for MessageSelectionRefresh<'_> {
    fn drop(&mut self) {
        let list = &self.state.message_list;
        let mut retained = HashSet::new();
        let mut index = 0;
        let mut anchor = None;
        while let Some(row) = list.row_at_index(index) {
            if let Some(id) = message_row_id(&row) {
                if self.selected.contains(&id) {
                    if !row.is_selected() {
                        list.select_row(Some(&row));
                    }
                    retained.insert(id);
                } else if row.is_selected() {
                    list.unselect_row(&row);
                }
                let focus_still_inside = gtk::prelude::GtkWindowExt::focus(&self.state.window)
                    .is_some_and(|focus| {
                        focus == *row.upcast_ref::<gtk::Widget>() || focus.is_ancestor(&row)
                    });
                if self.focused_row == Some(id) && !focus_still_inside {
                    row.grab_focus();
                }
                if self.anchor == Some(id) {
                    anchor = Some(index);
                }
            }
            index += 1;
        }
        self.state.selected_messages.replace(retained);
        self.state.selection_anchor.set(anchor);
        if let Some((adjustment, value)) = &self.adjustment {
            adjustment.set_value(*value);
        }
        self.state.refreshing_selection.set(self.was_refreshing);
        update_selection_summary(self.state);
    }
}

fn row_content(mut message: Message) -> Message {
    message.unread = false;
    message.starred = false;
    message
}

fn update_message_row_flags(row: &gtk::ListBoxRow, message: &Message, format: &str) {
    if message.unread {
        row.add_css_class("unread");
    } else {
        row.remove_css_class("unread");
    }
    row.update_property(
        &[gtk::accessible::Property::Label(&message_accessible_label(
            message, format,
        ))],
    );
    fn visit(widget: &gtk::Widget, message: &Message) {
        if widget.has_css_class("mail-unread-dot") {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                label.set_text(if message.unread { "●" } else { " " });
            }
        }
        if widget.has_css_class("mail-star") {
            if let Some(button) = widget.downcast_ref::<gtk::Button>() {
                button.set_icon_name(if message.starred {
                    "starred-symbolic"
                } else {
                    "non-starred-symbolic"
                });
            }
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            visit(&current, message);
            child = current.next_sibling();
        }
    }
    visit(row.upcast_ref(), message);
}

fn render_messages(state: &Rc<AppState>, query: &str) {
    let _selection = MessageSelectionRefresh::new(state);
    let raw_query = query.trim();
    let query = raw_query.to_lowercase();
    let scope = state.scope.borrow().clone();
    let filters = state.search_filters.borrow().clone();
    let is_outbox_scope = matches!(
        &scope,
        MailScope::Unified(folder) | MailScope::Account { folder, .. } if folder == "Outbox"
    );
    let is_trash_scope = match &scope {
        MailScope::Unified(folder) | MailScope::Account { folder, .. } => {
            folder.eq_ignore_ascii_case("Trash")
        }
    };
    let can_empty_trash = if is_trash_scope && !state.demo_mode {
        let accounts = state.accounts.borrow();
        match &scope {
            MailScope::Unified(_) => accounts.iter().any(|account| account.enabled),
            MailScope::Account { id, .. } => accounts.iter().any(|account| account.id == Some(*id)),
        }
    } else {
        false
    };
    state.empty_trash_button.set_visible(can_empty_trash);
    let messages = if raw_query.is_empty() || state.demo_mode || is_outbox_scope {
        state.messages.borrow().clone()
    } else {
        state
            .search_results
            .borrow()
            .as_ref()
            .filter(|(search_query, _)| search_query == raw_query)
            .map(|(_, messages)| messages.clone())
            .unwrap_or_default()
    };
    let can_load_more = raw_query.is_empty()
        && !state.demo_mode
        && !is_outbox_scope
        && state.has_more_messages.get();
    let mut visible = messages
        .into_iter()
        .filter(|message| {
            let in_scope = match &scope {
                MailScope::Unified(folder) if folder == "Starred" => message.starred,
                MailScope::Unified(folder) => message.folder.eq_ignore_ascii_case(folder),
                MailScope::Account { id, folder } => {
                    message.account_id == Some(*id) && message.folder.eq_ignore_ascii_case(folder)
                }
            };
            in_scope
                && search_filters_match(message, &filters)
                && search_text_matches(message, &query)
        })
        .collect::<Vec<_>>();
    if visible.is_empty() {
        state.displayed_messages.borrow_mut().clear();
        state.message_list.unselect_all();
        state.selected_messages.borrow_mut().clear();
        state.selection_anchor.set(None);
        update_selection_summary(state);
        clear(&state.message_list);
        let (title, subtitle) = if !raw_query.is_empty() && state.search_pending.get() {
            ("Searching…", "Looking through your cached messages.")
        } else if !raw_query.is_empty() {
            ("No messages found", "Try a different search.")
        } else if state.cache_load_pending.get() {
            ("Loading messages…", "Reading your cached mailbox.")
        } else if is_outbox_scope {
            (
                "Outbox is clear",
                "Messages waiting to send will appear here.",
            )
        } else if matches!(&scope, MailScope::Unified(folder) if folder == "Inbox") {
            ("You’re all caught up", "New messages will appear here.")
        } else {
            ("No messages yet", "There’s nothing here to show.")
        };
        append_empty_message_state(&state.message_list, title, subtitle);
        state.load_more.set_visible(can_load_more);
        return;
    }
    visible.sort_by(compare_received_newest);
    let visible = if state.preferences.borrow().conversation_view {
        group_messages(visible)
    } else {
        visible
    };
    // Reconcile rows in place when membership/order is unchanged. In particular,
    // auto-read and no-op sync must not clear selection or steal keyboard focus.
    let previous = state.displayed_messages.borrow().clone();
    let date_format = state.preferences.borrow().date_time_format.clone();
    let format_changed = *state.displayed_date_format.borrow() != date_format;
    state.displayed_date_format.replace(date_format);
    if !previous.is_empty()
        && previous
            .iter()
            .map(|message| message.id)
            .eq(visible.iter().map(|message| message.id))
    {
        for (index, message) in visible.iter().enumerate() {
            if !format_changed && previous[index] == *message {
                continue;
            }
            if let Some(row) = state.message_list.row_at_index(index as i32) {
                if !format_changed
                    && row_content(previous[index].clone()) == row_content(message.clone())
                {
                    update_message_row_flags(
                        &row,
                        message,
                        &state.preferences.borrow().date_time_format,
                    );
                    continue;
                }
                let (replacement, star) =
                    message_row(message, &state.preferences.borrow().date_time_format);
                let child = replacement.child();
                replacement.set_child(None::<&gtk::Widget>);
                row.set_child(child.as_ref());
                if message.unread {
                    row.add_css_class("unread");
                } else {
                    row.remove_css_class("unread");
                }
                row.update_property(&[gtk::accessible::Property::Label(
                    &message_accessible_label(
                        message,
                        &state.preferences.borrow().date_time_format,
                    ),
                )]);
                let state = state.clone();
                let id = message.id;
                star.connect_clicked(move |_| {
                    if id >= 0 {
                        apply_message_action(&state, id, "star");
                    }
                });
            }
        }
        state.displayed_messages.replace(visible);
        state.load_more.set_visible(can_load_more);
        return;
    }
    state.displayed_messages.replace(visible.clone());
    state.message_list.unselect_all();
    state.selected_messages.borrow_mut().clear();
    state.selection_anchor.set(None);
    update_selection_summary(state);
    clear(&state.message_list);
    for message in visible.iter() {
        let date_time_format = state.preferences.borrow().date_time_format.clone();
        let (row, star) = message_row(message, &date_time_format);
        connect_message_selection(state, &row);
        let message_id = message.id;
        let state_for_star = state.clone();
        star.connect_clicked(move |_| {
            if message_id >= 0 {
                apply_message_action(&state_for_star, message_id, "star");
            }
        });

        if message_id >= 0 {
            let gesture = gtk::GestureClick::new();
            gesture.set_button(3);
            let state_for_menu = state.clone();
            gesture.connect_pressed(move |gesture, _, x, y| {
                let Some(widget) = gesture.widget() else {
                    return;
                };
                let Ok(row) = widget.downcast::<gtk::ListBoxRow>() else {
                    return;
                };
                open_message_menu(state_for_menu.clone(), &row, message_id, x, y);
            });
            row.add_controller(gesture);
        }
        state.message_list.append(&row);
    }
    state.load_more.set_visible(can_load_more);
}

fn search_filters_match(message: &Message, filters: &SearchFilters) -> bool {
    filters
        .account_id
        .is_none_or(|account_id| message.account_id == Some(account_id))
        && filters
            .folder
            .as_deref()
            .is_none_or(|folder| message.folder.eq_ignore_ascii_case(folder))
        && (!filters.unread || message.unread)
        && (!filters.starred || message.starred)
        && (!filters.attachments || message.has_attachments)
        && filters
            .after
            .as_deref()
            .is_none_or(|date| message_date_matches(message, date, true))
        && filters
            .before
            .as_deref()
            .is_none_or(|date| message_date_matches(message, date, false))
}

fn search_text_matches(message: &Message, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    let fields = [
        message.sender_name.as_str(),
        message.sender_email.as_str(),
        message.recipients.as_str(),
        message.subject.as_str(),
        message.body.as_str(),
    ]
    .iter()
    .map(|value| value.to_lowercase())
    .collect::<Vec<_>>();
    query
        .split_whitespace()
        .all(|term| fields.iter().any(|field| field.contains(term)))
}

fn message_date_matches(message: &Message, value: &str, after: bool) -> bool {
    let Ok(filter_date) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") else {
        return true;
    };
    let Ok(timestamp) = chrono::DateTime::parse_from_rfc3339(&message.received_at) else {
        return false;
    };
    if after {
        timestamp.date_naive() >= filter_date
    } else {
        timestamp.date_naive() <= filter_date
    }
}

fn append_empty_message_state(list: &gtk::ListBox, title: &str, subtitle: &str) {
    let row = gtk::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
    empty.set_halign(gtk::Align::Center);
    empty.set_valign(gtk::Align::Center);
    empty.set_margin_top(72);
    empty.set_margin_bottom(72);
    let title_label = gtk::Label::new(Some(title));
    title_label.add_css_class("mail-empty-title");
    let subtitle_label = gtk::Label::new(Some(subtitle));
    subtitle_label.add_css_class("mail-empty-body");
    empty.append(&title_label);
    empty.append(&subtitle_label);
    row.set_child(Some(&empty));
    list.append(&row);
}

fn conversation_identity(message: &Message) -> (Option<i64>, String, String) {
    (
        message.account_id,
        message.folder.clone(),
        message
            .thread_key
            .clone()
            .unwrap_or_else(|| format!("message:{}", message.id)),
    )
}

fn group_messages(messages: Vec<Message>) -> Vec<Message> {
    let mut grouped: Vec<((Option<i64>, String, String), Message, usize)> = Vec::new();
    for message in messages {
        let identity = conversation_identity(&message);
        if let Some((_, representative, count)) = grouped
            .iter_mut()
            .find(|(known_identity, _, _)| *known_identity == identity)
        {
            *count += 1;
            representative.unread |= message.unread;
            representative.starred |= message.starred;
            representative.has_attachments |= message.has_attachments;
            representative.thread_size = *count as u32;
        } else {
            let mut representative = message;
            representative.thread_size = 1;
            grouped.push((identity, representative, 1));
        }
    }
    grouped
        .into_iter()
        .map(|(_, representative, _)| representative)
        .collect()
}

fn sync_all(state: Rc<AppState>, notify: bool) {
    let accounts = state
        .accounts
        .borrow()
        .iter()
        .filter(|account| account.enabled)
        .cloned()
        .collect::<Vec<_>>();
    if accounts.is_empty() {
        set_status(&state, "Add an account before synchronising");
        return;
    }

    set_status(&state, "Synchronising…");
    let account_count = accounts.len();
    let (sender, receiver) = async_channel::bounded(account_count);
    for account in accounts {
        crate::mail::sync::spawn_account_sync(account, state.database.clone(), sender.clone());
    }
    drop(sender);

    glib::MainContext::default().spawn_local(async move {
        let mut completed = 0;
        let mut errors = Vec::new();
        let mut skipped_messages = 0;
        while let Ok(report) = receiver.recv().await {
            completed += 1;
            skipped_messages += report.skipped_messages;
            if let Some(error) = report.error {
                errors.push(format!("{}: {error}", report.email));
            } else if notify
                && report.new_messages > 0
                && notifications_allowed(&state, report.account_id)
            {
                crate::mail::sync::notify_new_mail(
                    &report.email,
                    report.new_messages,
                    report.newest_message.as_ref(),
                );
            }
            if let Ok(folders) = state.database.load_folders() {
                state.folders.replace(folders);
            }
            load_messages_for_scope(&state);
            render_sidebar(&state);
            render_messages(&state, state.search_entry.text().as_str());
            set_status(&state, &format!("Synchronised {completed}/{account_count}"));
        }
        if errors.is_empty() {
            if skipped_messages == 0 {
                set_status(&state, "All accounts are up to date");
            } else {
                set_status(
                    &state,
                    &format!(
                        "All accounts are up to date · skipped {skipped_messages} malformed message(s)"
                    ),
                );
            }
        } else {
            set_status(
                &state,
                &format!("Sync needs attention: {}", errors.join(" · ")),
            );
        }
    });
}

fn notifications_allowed(state: &AppState, account_id: Option<i64>) -> bool {
    state.preferences.borrow().notifications_enabled
        && state
            .accounts
            .borrow()
            .iter()
            .find(|account| account.id == account_id)
            .map(|account| account.notify)
            .unwrap_or(true)
}

fn start_account_monitors(state: Rc<AppState>) {
    let accounts = state
        .accounts
        .borrow()
        .iter()
        .filter(|account| account.enabled)
        .cloned()
        .collect::<Vec<_>>();
    for account in accounts {
        start_account_monitor(&state, account);
    }
}

fn start_account_monitor(state: &Rc<AppState>, account: Account) {
    let Some(account_id) = account.id else {
        return;
    };
    if state.monitor_stops.borrow().contains_key(&account_id) {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    state
        .monitor_stops
        .borrow_mut()
        .insert(account_id, stop.clone());
    let outbox_account = account.clone();
    mail::sync::spawn_account_monitor(
        account,
        state.database.clone(),
        state.monitor_sender.clone(),
        stop,
    );
    start_account_outbox_monitor(state, outbox_account);
}

fn start_account_outbox_monitor(state: &Rc<AppState>, account: Account) {
    let Some(account_id) = account.id else {
        return;
    };
    if state.outbox_stops.borrow().contains_key(&account_id) {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    state
        .outbox_stops
        .borrow_mut()
        .insert(account_id, stop.clone());
    mail::sync::spawn_outbox_monitor(
        account,
        state.database.clone(),
        state.outbox_sender.clone(),
        stop,
    );
}

fn listen_for_monitor_reports(
    state: Rc<AppState>,
    receiver: async_channel::Receiver<mail::sync::SyncReport>,
) {
    glib::MainContext::default().spawn_local(async move {
        while let Ok(report) = receiver.recv().await {
            let should_notify = !report.initial
                && report.new_messages > 0
                && report.error.is_none()
                && notifications_allowed(&state, report.account_id);
            if should_notify {
                mail::sync::notify_new_mail(
                    &report.email,
                    report.new_messages,
                    report.newest_message.as_ref(),
                );
            }

            if let Ok(folders) = state.database.load_folders() {
                state.folders.replace(folders);
            }
            load_messages_for_scope(&state);
            render_sidebar(&state);
            render_messages(&state, state.search_entry.text().as_str());

            if let Some(error) = report.error {
                set_status(&state, &format!("{}: {error}", report.email));
            } else if report.new_messages > 0 {
                set_status(
                    &state,
                    &format!("{} · {} new", report.email, report.new_messages),
                );
            } else {
                let suffix = if report.skipped_messages == 0 {
                    String::new()
                } else {
                    format!(" · skipped {} malformed", report.skipped_messages)
                };
                set_status(
                    &state,
                    &format!(
                        "{} is up to date · {} cached{suffix}",
                        report.email, report.fetched
                    ),
                );
            }
        }
    });
}

fn listen_for_outbox_reports(
    state: Rc<AppState>,
    receiver: async_channel::Receiver<mail::sync::OutboxReport>,
) {
    glib::MainContext::default().spawn_local(async move {
        while let Ok(report) = receiver.recv().await {
            if report.sent > 0 {
                refresh_cached_view(&state);
                set_status(
                    &state,
                    &format!(
                        "{} queued message{} sent",
                        report.sent,
                        if report.sent == 1 { "" } else { "s" }
                    ),
                );
            }
            if let Some(error) = report.error {
                set_status(&state, &format!("{} · {error}", report.email));
            }
        }
    });
}

fn message_accessible_label(message: &Message, date_time_format: &str) -> String {
    let mut accessible_label = String::new();
    if message.unread {
        accessible_label.push_str("Unread. ");
    }
    accessible_label.push_str(&message.sender_name);
    accessible_label.push_str(". ");
    accessible_label.push_str(&message.subject);
    if !message.preview.trim().is_empty() {
        accessible_label.push_str(". ");
        accessible_label.push_str(&message.preview);
    }
    accessible_label.push_str(". ");
    accessible_label.push_str(&format_message_date_with_format(
        &message.received_at,
        date_time_format,
    ));
    if message.has_attachments {
        accessible_label.push_str(". Has attachments");
    }
    accessible_label
}

fn message_row(message: &Message, date_time_format: &str) -> (gtk::ListBoxRow, gtk::Button) {
    let row = gtk::ListBoxRow::new();
    row.set_widget_name(&format!("message-row-{}", message.id));
    row.add_css_class("mail-message-row");
    row.update_property(
        &[gtk::accessible::Property::Label(&message_accessible_label(
            message,
            date_time_format,
        ))],
    );
    if message.unread {
        row.add_css_class("unread");
    }

    let layout = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    layout.set_hexpand(true);
    layout.set_size_request(0, -1);
    let indicator = gtk::Label::new(Some(if message.unread { "●" } else { " " }));
    indicator.add_css_class("mail-unread-dot");
    indicator.set_valign(gtk::Align::Start);
    indicator.set_size_request(12, -1);
    layout.append(&indicator);

    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_size_request(0, -1);
    let sender = gtk::Label::new(Some(&message.sender_name));
    sender.set_xalign(0.0);
    sender.set_single_line_mode(true);
    sender.set_ellipsize(gtk::pango::EllipsizeMode::End);
    sender.set_width_chars(1);
    sender.set_size_request(0, -1);
    sender.add_css_class("mail-sender");
    text.append(&sender);

    let subject = gtk::Label::new(Some(&message.subject));
    subject.set_xalign(0.0);
    subject.set_single_line_mode(true);
    subject.set_ellipsize(gtk::pango::EllipsizeMode::End);
    subject.set_width_chars(1);
    subject.set_size_request(0, -1);
    subject.add_css_class("mail-subject");
    text.append(&subject);
    let preview = gtk::Label::new(Some(&message.preview));
    preview.set_xalign(0.0);
    preview.set_single_line_mode(true);
    preview.set_ellipsize(gtk::pango::EllipsizeMode::End);
    preview.set_width_chars(1);
    preview.set_size_request(0, -1);
    preview.add_css_class("mail-preview");
    text.append(&preview);
    layout.append(&text);

    let trailing = gtk::Box::new(gtk::Orientation::Vertical, 2);
    trailing.set_valign(gtk::Align::Start);
    trailing.set_size_request(84, -1);
    let date = gtk::Label::new(Some(&format_message_date_with_format(
        &message.received_at,
        date_time_format,
    )));
    date.set_single_line_mode(true);
    date.set_halign(gtk::Align::End);
    date.set_xalign(1.0);
    date.add_css_class("mail-date");
    trailing.append(&date);
    let markers = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    markers.set_halign(gtk::Align::End);
    if message.has_attachments {
        let attachment = gtk::Image::from_icon_name("mail-attachment-symbolic");
        attachment.add_css_class("mail-attachment");
        markers.append(&attachment);
    }
    if message.thread_size > 1 {
        let thread = gtk::Label::new(Some(&message.thread_size.to_string()));
        thread.add_css_class("mail-count");
        markers.append(&thread);
    }
    let star = icon_button(
        if message.starred {
            "starred-symbolic"
        } else {
            "non-starred-symbolic"
        },
        "Star or unstar message",
    );
    star.set_has_frame(false);
    star.add_css_class("mail-star");
    star.set_sensitive(message.id >= 0);
    star.set_widget_name(&format!("star-{}", message.id));
    markers.append(&star);
    trailing.append(&markers);
    layout.append(&trailing);
    row.set_child(Some(&layout));
    (row, star)
}

fn format_message_date(value: &str) -> String {
    format_message_date_with_format(value, "day-month-24-hour")
}

fn format_message_date_with_format(value: &str, format: &str) -> String {
    format_message_date_at_with_format(value, chrono::Local::now().date_naive(), format)
}

fn format_message_date_at(value: &str, today: chrono::NaiveDate) -> String {
    format_message_date_at_with_format(value, today, "day-month-24-hour")
}

fn format_message_date_at_with_format(
    value: &str,
    today: chrono::NaiveDate,
    format: &str,
) -> String {
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(value) else {
        return value.to_string();
    };
    let local = parsed.with_timezone(&chrono::Local);
    let date = local.date_naive();
    if date == today {
        if is_12_hour_format(format) {
            format!("Today, {}", local.format("%-I:%M %p"))
        } else {
            format!("Today, {}", local.format("%H:%M"))
        }
    } else if date == today - chrono::Duration::days(1) {
        "Yesterday".into()
    } else if date.year() == today.year() {
        if is_us_date_format(format) {
            local.format("%b %-d").to_string()
        } else {
            local.format("%-d %b").to_string()
        }
    } else {
        if is_us_date_format(format) {
            local.format("%b %-d, %Y").to_string()
        } else {
            local.format("%-d %b %Y").to_string()
        }
    }
}

fn format_message_datetime(value: &str) -> String {
    format_message_datetime_with_format(value, "day-month-24-hour")
}

fn format_message_datetime_with_format(value: &str, format: &str) -> String {
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(value) else {
        return value.to_string();
    };
    let local = parsed.with_timezone(&chrono::Local);
    if is_us_date_format(format) {
        local.format("%a, %b %-d, %Y at %-I:%M %p").to_string()
    } else if is_12_hour_format(format) {
        local.format("%a, %-d %B %Y at %-I:%M %p").to_string()
    } else {
        local.format("%a, %-d %B %Y at %H:%M").to_string()
    }
}

fn open_folder_menu(
    state: Rc<AppState>,
    parent: &gtk::Button,
    account_id: i64,
    local_name: &str,
    x: f64,
    y: f64,
) {
    let popover = gtk::Popover::new();
    popover.set_has_arrow(true);
    popover.set_parent(parent);
    popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    let menu = gtk::Box::new(gtk::Orientation::Vertical, 2);
    menu.set_margin_top(6);
    menu.set_margin_bottom(6);
    menu.set_margin_start(6);
    menu.set_margin_end(6);

    let new_folder = gtk::Button::with_label("New folder…");
    new_folder.set_has_frame(false);
    let state_for_new = state.clone();
    let popover_for_new = popover.clone();
    new_folder.connect_clicked(move |_| {
        open_new_folder_dialog(state_for_new.clone(), account_id);
        popover_for_new.popdown();
    });
    menu.append(&new_folder);

    let folder = state
        .folders
        .borrow()
        .iter()
        .find(|folder| {
            folder.account_id == account_id
                && folder.name.eq_ignore_ascii_case(local_name)
                && folder.kind == "custom"
        })
        .cloned();
    if let Some(folder) = folder {
        let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
        separator.set_margin_top(4);
        separator.set_margin_bottom(4);
        menu.append(&separator);

        let rename = gtk::Button::with_label("Rename folder…");
        rename.set_has_frame(false);
        let state_for_rename = state.clone();
        let popover_for_rename = popover.clone();
        let folder_for_rename = folder.clone();
        rename.connect_clicked(move |_| {
            open_rename_folder_dialog(state_for_rename.clone(), folder_for_rename.clone());
            popover_for_rename.popdown();
        });
        menu.append(&rename);

        let delete = gtk::Button::with_label("Delete folder…");
        delete.set_has_frame(false);
        let state_for_delete = state.clone();
        let popover_for_delete = popover.clone();
        delete.connect_clicked(move |_| {
            open_delete_folder_dialog(state_for_delete.clone(), folder.clone());
            popover_for_delete.popdown();
        });
        menu.append(&delete);
    }
    popover.set_child(Some(&menu));
    popover.popup();
}

fn open_new_folder_dialog(state: Rc<AppState>, account_id: i64) {
    open_folder_name_dialog(state, account_id, None);
}

fn open_rename_folder_dialog(state: Rc<AppState>, folder: MailFolder) {
    open_folder_name_dialog(state, folder.account_id, Some(folder));
}

fn open_folder_name_dialog(state: Rc<AppState>, account_id: i64, existing: Option<MailFolder>) {
    let renaming = existing.is_some();
    let (dialog_w, dialog_h) = dialog_default_size(&state.window, 460, 260);
    let window = adw::Window::builder()
        .transient_for(&state.window)
        .modal(true)
        .title(if renaming {
            "Rename folder"
        } else {
            "Create folder"
        })
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    window.add_css_class("mail-dialog");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_margin_start(28);
    root.set_margin_end(28);
    root.set_margin_top(26);
    root.set_margin_bottom(26);

    let title = gtk::Label::new(Some(if renaming {
        "Rename folder"
    } else {
        "Create a folder"
    }));
    title.set_xalign(0.0);
    title.add_css_class("mail-reader-subject");
    root.append(&title);
    let hint = gtk::Label::new(Some(if renaming {
        "Choose a new name for this custom mailbox. The server will keep its folder hierarchy."
    } else {
        "The new mailbox will be created on your email server and appear under this account."
    }));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("mail-empty-body");
    hint.set_margin_top(6);
    hint.set_margin_bottom(16);
    root.append(&hint);

    let name = gtk::Entry::builder()
        .placeholder_text("Folder name")
        .hexpand(true)
        .build();
    if let Some(folder) = &existing {
        name.set_text(&folder.name);
    }
    root.append(&form_row("Name", &name));

    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.add_css_class("mail-danger");
    status.set_margin_top(12);
    root.append(&status);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.set_margin_top(18);
    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::with_label(if renaming { "Rename" } else { "Create" });
    save.add_css_class("mail-accent-button");
    actions.append(&cancel);
    actions.append(&save);
    root.append(&actions);
    window.set_content(Some(&root));

    let window_for_cancel = window.clone();
    cancel.connect_clicked(move |_| window_for_cancel.close());

    let state_for_save = state.clone();
    let window_for_save = window.clone();
    let existing_for_save = existing.clone();
    let name_for_save = name.clone();
    let status_for_save = status.clone();
    save.connect_clicked(move |button| {
        let new_name = name_for_save.text().trim().to_string();
        if new_name.is_empty() {
            status_for_save.set_text("Enter a folder name.");
            return;
        }
        let operation = if let Some(folder) = &existing_for_save {
            if folder.name.eq_ignore_ascii_case(&new_name) {
                status_for_save.set_text("Choose a different folder name.");
                return;
            }
            FolderOperation::Rename {
                account_id,
                old_local_name: folder.name.clone(),
                old_remote_name: folder.remote_name.clone(),
                new_local_name: new_name.clone(),
                new_remote_name: renamed_remote_name(&folder.remote_name, &new_name),
            }
        } else {
            FolderOperation::Create {
                account_id,
                local_name: new_name.clone(),
                remote_name: new_name,
            }
        };
        start_folder_operation(
            state_for_save.clone(),
            operation,
            window_for_save.clone(),
            button.clone(),
            status_for_save.clone(),
        );
    });

    window.present();
}

fn open_delete_folder_dialog(state: Rc<AppState>, folder: MailFolder) {
    let (dialog_w, dialog_h) = dialog_default_size(&state.window, 460, 260);
    let window = adw::Window::builder()
        .transient_for(&state.window)
        .modal(true)
        .title("Delete folder")
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    window.add_css_class("mail-dialog");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_margin_start(28);
    root.set_margin_end(28);
    root.set_margin_top(26);
    root.set_margin_bottom(26);
    let title = gtk::Label::new(Some("Delete this folder?"));
    title.set_xalign(0.0);
    title.add_css_class("mail-reader-subject");
    root.append(&title);
    let hint = gtk::Label::new(Some(&format!(
        "“{}” and its messages will be removed from the server. This cannot be undone.",
        folder.name
    )));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("mail-empty-body");
    hint.set_margin_top(8);
    root.append(&hint);
    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.add_css_class("mail-danger");
    status.set_margin_top(12);
    root.append(&status);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.set_margin_top(18);
    let cancel = gtk::Button::with_label("Cancel");
    let delete = gtk::Button::with_label("Delete folder");
    delete.add_css_class("destructive-action");
    actions.append(&cancel);
    actions.append(&delete);
    root.append(&actions);
    window.set_content(Some(&root));

    let window_for_cancel = window.clone();
    cancel.connect_clicked(move |_| window_for_cancel.close());
    let operation = FolderOperation::Delete {
        account_id: folder.account_id,
        local_name: folder.name.clone(),
        remote_name: folder.remote_name.clone(),
    };
    let state_for_delete = state.clone();
    let window_for_delete = window.clone();
    let status_for_delete = status.clone();
    delete.connect_clicked(move |button| {
        start_folder_operation(
            state_for_delete.clone(),
            operation.clone(),
            window_for_delete.clone(),
            button.clone(),
            status_for_delete.clone(),
        );
    });
    window.present();
}

fn renamed_remote_name(old_remote_name: &str, new_local_name: &str) -> String {
    old_remote_name
        .rsplit_once('/')
        .map(|(parent, _)| format!("{parent}/{new_local_name}"))
        .unwrap_or_else(|| new_local_name.to_string())
}

fn start_folder_operation(
    state: Rc<AppState>,
    operation: FolderOperation,
    window: adw::Window,
    button: gtk::Button,
    status: gtk::Label,
) {
    let account_id = match &operation {
        FolderOperation::Create { account_id, .. }
        | FolderOperation::Rename { account_id, .. }
        | FolderOperation::Delete { account_id, .. } => *account_id,
    };
    let Some(account) = state
        .accounts
        .borrow()
        .iter()
        .find(|account| account.id == Some(account_id))
        .cloned()
    else {
        status.set_text("This account is no longer available.");
        return;
    };
    button.set_sensitive(false);
    status.set_text("Updating the mail server…");
    set_status(&state, "Updating folders…");
    let database = state.database.clone();
    let operation_for_worker = operation.clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result =
            mail::credentials::load_auth_material(&account.email, "imap", &account.incoming.auth)
                .map_err(|error| {
                    mail::credentials::friendly_load_error("IMAP", &account.incoming.auth, &error)
                })
                .and_then(|auth| {
                    let server_result = match &operation_for_worker {
                        FolderOperation::Create { remote_name, .. } => {
                            mail::imap::create_folder(&account, &auth, remote_name)
                        }
                        FolderOperation::Rename {
                            old_remote_name,
                            new_remote_name,
                            ..
                        } => mail::imap::rename_folder(
                            &account,
                            &auth,
                            old_remote_name,
                            new_remote_name,
                        ),
                        FolderOperation::Delete { remote_name, .. } => {
                            mail::imap::delete_folder(&account, &auth, remote_name)
                        }
                    };
                    server_result.map_err(|error| error.to_string())
                })
                .and_then(|_| match &operation_for_worker {
                    FolderOperation::Create {
                        account_id,
                        local_name,
                        remote_name,
                    } => database
                        .create_folder(&MailFolder {
                            account_id: *account_id,
                            name: local_name.clone(),
                            remote_name: remote_name.clone(),
                            kind: "custom".into(),
                            unread_count: 0,
                        })
                        .map_err(|error| error.to_string()),
                    FolderOperation::Rename {
                        account_id,
                        old_remote_name,
                        new_local_name,
                        new_remote_name,
                        ..
                    } => database
                        .rename_folder(
                            *account_id,
                            old_remote_name,
                            new_local_name,
                            new_remote_name,
                        )
                        .map_err(|error| error.to_string()),
                    FolderOperation::Delete {
                        account_id,
                        local_name,
                        remote_name,
                    } => database
                        .delete_folder(*account_id, remote_name, local_name)
                        .map_err(|error| error.to_string()),
                });
        let _ = sender.send_blocking(result);
    });
    let state_for_result = state.clone();
    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(Ok(())) => {
                apply_folder_operation_to_state(&state_for_result, &operation);
                window.close();
                set_status(
                    &state_for_result,
                    match operation {
                        FolderOperation::Create { .. } => "Folder created",
                        FolderOperation::Rename { .. } => "Folder renamed",
                        FolderOperation::Delete { .. } => "Folder deleted",
                    },
                );
            }
            Ok(Err(error)) => {
                button.set_sensitive(true);
                status.set_text(&format!("Couldn’t update this folder: {error}"));
                set_status(
                    &state_for_result,
                    "The folder change could not be completed",
                );
            }
            Err(_) => {
                button.set_sensitive(true);
                status.set_text("The folder worker stopped unexpectedly.");
            }
        }
    });
}

fn apply_folder_operation_to_state(state: &Rc<AppState>, operation: &FolderOperation) {
    match operation {
        FolderOperation::Create {
            account_id,
            local_name,
            remote_name,
        } => {
            state.folders.borrow_mut().push(MailFolder {
                account_id: *account_id,
                name: local_name.clone(),
                remote_name: remote_name.clone(),
                kind: "custom".into(),
                unread_count: 0,
            });
        }
        FolderOperation::Rename {
            account_id,
            old_local_name,
            old_remote_name,
            new_local_name,
            new_remote_name,
        } => {
            if let Some(folder) = state.folders.borrow_mut().iter_mut().find(|folder| {
                folder.account_id == *account_id
                    && (folder.remote_name == *old_remote_name
                        || folder.name.eq_ignore_ascii_case(old_local_name))
            }) {
                folder.name = new_local_name.clone();
                folder.remote_name = new_remote_name.clone();
            }
            let mut scope = state.scope.borrow_mut();
            if *scope
                == (MailScope::Account {
                    id: *account_id,
                    folder: old_local_name.clone(),
                })
            {
                *scope = MailScope::Account {
                    id: *account_id,
                    folder: new_local_name.clone(),
                };
            }
        }
        FolderOperation::Delete {
            account_id,
            local_name,
            remote_name,
        } => {
            state.folders.borrow_mut().retain(|folder| {
                !(folder.account_id == *account_id
                    && (folder.remote_name == *remote_name
                        || folder.name.eq_ignore_ascii_case(local_name)))
            });
            if *state.scope.borrow()
                == (MailScope::Account {
                    id: *account_id,
                    folder: local_name.clone(),
                })
            {
                state.scope.replace(MailScope::Account {
                    id: *account_id,
                    folder: "Inbox".into(),
                });
            }
            state.selected_message.replace(None);
        }
    }
    refresh_cached_view(state);
}

fn open_message_menu(state: Rc<AppState>, row: &gtk::ListBoxRow, message_id: i64, x: f64, y: f64) {
    let popover = gtk::Popover::new();
    popover.set_has_arrow(true);
    popover.set_parent(row);
    let point = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
    popover.set_pointing_to(Some(&point));
    let menu = gtk::Box::new(gtk::Orientation::Vertical, 2);
    menu.set_margin_top(6);
    menu.set_margin_bottom(6);
    menu.set_margin_start(6);
    menu.set_margin_end(6);
    for (label, action) in [("Mark read / unread", "read"), ("Star / unstar", "star")] {
        let button = gtk::Button::with_label(label);
        button.set_has_frame(false);
        let state = state.clone();
        let popover = popover.clone();
        button.connect_clicked(move |_| {
            apply_message_action(&state, message_id, action);
            popover.popdown();
        });
        menu.append(&button);
    }
    let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
    separator.set_margin_top(4);
    separator.set_margin_bottom(4);
    menu.append(&separator);
    for (label, action) in [("Move to…", "move"), ("Copy to…", "copy")] {
        let button = gtk::Button::with_label(label);
        button.set_has_frame(false);
        let state = state.clone();
        let row = row.clone();
        let popover = popover.clone();
        button.connect_clicked(move |_| {
            open_message_destination_menu(state.clone(), &row, message_id, action);
            popover.popdown();
        });
        menu.append(&button);
    }
    let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
    separator.set_margin_top(4);
    separator.set_margin_bottom(4);
    menu.append(&separator);
    for (label, action) in [("Archive", "archive"), ("Move to Trash", "trash")] {
        let button = gtk::Button::with_label(label);
        button.set_has_frame(false);
        let state = state.clone();
        let popover = popover.clone();
        button.connect_clicked(move |_| {
            apply_message_action(&state, message_id, action);
            popover.popdown();
        });
        menu.append(&button);
    }
    popover.set_child(Some(&menu));
    popover.popup();
}

fn account_destination_folders(state: &Rc<AppState>, account_id: i64) -> Vec<MailFolder> {
    let mut folders = state
        .folders
        .borrow()
        .iter()
        .filter(|folder| folder.account_id == account_id)
        .cloned()
        .collect::<Vec<_>>();
    for (name, remote_name, kind) in [
        ("Inbox", "INBOX", "inbox"),
        ("Drafts", "Drafts", "drafts"),
        ("Sent", "Sent", "sent"),
        ("Archive", "Archive", "archive"),
        ("Spam", "Spam", "spam"),
        ("Trash", "Trash", "trash"),
    ] {
        if !folders.iter().any(|folder| {
            folder.name.eq_ignore_ascii_case(name)
                || folder.remote_name.eq_ignore_ascii_case(remote_name)
        }) {
            folders.push(MailFolder {
                account_id,
                name: name.into(),
                remote_name: remote_name.into(),
                kind: kind.into(),
                unread_count: 0,
            });
        }
    }
    folders.sort_by_key(|folder| (folder.kind == "custom", folder.name.to_ascii_lowercase()));
    folders
}

fn open_message_destination_menu(
    state: Rc<AppState>,
    row: &gtk::ListBoxRow,
    message_id: i64,
    action: &str,
) {
    let Some(message) = state
        .messages
        .borrow()
        .iter()
        .find(|message| message.id == message_id)
        .cloned()
    else {
        return;
    };
    let Some(account_id) = message.account_id else {
        set_status(&state, "This message is not linked to an email account");
        return;
    };
    let popover = gtk::Popover::new();
    popover.set_has_arrow(true);
    popover.set_parent(row);
    let menu = gtk::Box::new(gtk::Orientation::Vertical, 2);
    menu.set_margin_top(6);
    menu.set_margin_bottom(6);
    menu.set_margin_start(6);
    menu.set_margin_end(6);
    let heading = gtk::Label::new(Some(if action == "move" {
        "Move message to"
    } else {
        "Copy message to"
    }));
    heading.set_xalign(0.0);
    heading.add_css_class("mail-section-label");
    heading.set_margin_start(8);
    heading.set_margin_end(8);
    heading.set_margin_bottom(4);
    menu.append(&heading);

    let destinations = account_destination_folders(&state, account_id);
    let mut added = false;
    for folder in destinations {
        if folder.name.eq_ignore_ascii_case(&message.folder) {
            continue;
        }
        added = true;
        let button = gtk::Button::with_label(&folder.name);
        button.set_has_frame(false);
        button.set_halign(gtk::Align::Fill);
        let state_for_action = state.clone();
        let popover_for_action = popover.clone();
        let action = action.to_string();
        let target = folder.name.clone();
        button.connect_clicked(move |_| {
            apply_message_transfer(&state_for_action, message_id, &action, &target);
            popover_for_action.popdown();
        });
        menu.append(&button);
    }
    if !added {
        let empty = gtk::Label::new(Some("No other folders available"));
        empty.add_css_class("mail-empty-body");
        menu.append(&empty);
    }
    popover.set_child(Some(&menu));
    popover.popup();
}

fn apply_message_transfer(
    state: &Rc<AppState>,
    message_id: i64,
    action: &str,
    target_folder: &str,
) {
    let Some(message) = state
        .messages
        .borrow()
        .iter()
        .find(|message| message.id == message_id)
        .cloned()
    else {
        return;
    };
    if message.folder.eq_ignore_ascii_case(target_folder) {
        set_status(state, "The message is already in that folder");
        return;
    }
    let (Some(account_id), Some(remote_uid), Some(uidvalidity)) =
        (message.account_id, message.remote_uid, message.uidvalidity)
    else {
        set_status(
            state,
            "This message cannot be moved or copied on the server",
        );
        return;
    };
    if action != "move" && action != "copy" {
        return;
    }

    if action == "move" {
        if let Some(message) = state
            .messages
            .borrow_mut()
            .iter_mut()
            .find(|message| message.id == message_id)
        {
            message.folder = target_folder.to_string();
        }
        let source_folder = message.folder.clone();
        let target_folder = target_folder.to_string();
        queue_move_action(
            state,
            UndoAction {
                account_id,
                message_id,
                source_folder,
                target_folder: target_folder.clone(),
            },
            format!("Moved to {target_folder}"),
        );
        state.selected_message.replace(None);
        render_reader(state, None);
    } else {
        let database = state.database.clone();
        let source = message.folder.clone();
        let target = target_folder.to_string();
        std::thread::spawn(move || {
            let _ = database.queue_action(
                Some(account_id),
                Some(message_id),
                "copy",
                &serde_json::json!({
                    "folder": target,
                    "source_folder": source,
                })
                .to_string(),
            );
        });
        set_status(state, &format!("Copy to {target_folder} queued"));
    }
    let _ = remote_uid;
    let _ = uidvalidity;
    render_sidebar(state);
    render_messages(state, state.search_entry.text().as_str());
}

fn apply_bulk_flag(state: &Rc<AppState>, kind: &str, enabled: bool) {
    let ids = selected_message_ids(state);
    if ids.is_empty() {
        return;
    }
    let updates = {
        let mut messages = state.messages.borrow_mut();
        messages
            .iter_mut()
            .filter(|message| ids.contains(&message.id) && message.id >= 0)
            .map(|message| {
                let value = if kind == "read" {
                    message.unread = !enabled;
                    !enabled
                } else {
                    message.starred = enabled;
                    enabled
                };
                (
                    message.id,
                    message.account_id,
                    message.folder.clone(),
                    value,
                )
            })
            .collect::<Vec<_>>()
    };
    if updates.is_empty() {
        clear_selected_rows(state);
        return;
    }
    let database = state.database.clone();
    let kind_for_worker = kind.to_string();
    std::thread::spawn(move || {
        for (message_id, account_id, folder, value) in updates {
            if kind_for_worker == "read" {
                let _ = database.set_unread(message_id, value);
            } else {
                let _ = database.set_starred(message_id, value);
            }
            if let Some(account_id) = account_id {
                let _ = database.queue_action(
                    Some(account_id),
                    Some(message_id),
                    &kind_for_worker,
                    &serde_json::json!({ "value": value, "folder": folder }).to_string(),
                );
            }
        }
    });
    clear_selected_rows(state);
    render_sidebar(state);
    render_messages(state, state.search_entry.text().as_str());
    set_status(
        state,
        match (kind, enabled) {
            ("read", true) => "Selected messages marked read",
            ("read", false) => "Selected messages marked unread",
            ("star", true) => "Selected messages starred",
            _ => "Selected messages updated",
        },
    );
}

fn apply_bulk_move(state: &Rc<AppState>, target_folder: &str) {
    let ids = selected_message_ids(state);
    if ids.is_empty() {
        return;
    }
    let updates = {
        let mut messages = state.messages.borrow_mut();
        messages
            .iter_mut()
            .filter(|message| {
                ids.contains(&message.id)
                    && message.id >= 0
                    && message.account_id.is_some()
                    && message.remote_uid.is_some()
                    && message.uidvalidity.is_some()
                    && !message.folder.eq_ignore_ascii_case(target_folder)
            })
            .map(|message| {
                let source_folder = message.folder.clone();
                let account_id = message.account_id.expect("filtered account id");
                message.folder = target_folder.to_string();
                (
                    message.id,
                    account_id,
                    source_folder,
                    target_folder.to_string(),
                )
            })
            .collect::<Vec<_>>()
    };
    if updates.is_empty() {
        clear_selected_rows(state);
        set_status(state, "The selected messages are already there");
        return;
    }
    let database = state.database.clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut errors = Vec::new();
        for (message_id, account_id, source_folder, target_folder) in updates {
            if let Err(error) = database.move_message_and_queue_action(
                account_id,
                message_id,
                &source_folder,
                &target_folder,
            ) {
                errors.push(error.to_string());
            }
        }
        let _ = sender.send_blocking(errors);
    });
    let state_for_result = state.clone();
    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(errors) if errors.is_empty() => {}
            Ok(errors) => {
                refresh_cached_view(&state_for_result);
                set_status(
                    &state_for_result,
                    &format!("Some moves could not be queued: {}", errors.join(" · ")),
                );
            }
            Err(_) => {
                refresh_cached_view(&state_for_result);
                set_status(
                    &state_for_result,
                    "The batch move worker stopped unexpectedly.",
                );
            }
        }
    });
    clear_selected_rows(state);
    state.selected_message.replace(None);
    render_reader(state, None);
    render_sidebar(state);
    render_messages(state, state.search_entry.text().as_str());
    set_status(
        state,
        if target_folder == "Trash" {
            "Selected messages moved to Trash"
        } else {
            "Selected messages archived"
        },
    );
}

fn apply_message_action(state: &Rc<AppState>, message_id: i64, action: &str) {
    let mut persist = None;
    let replacement_row_index = if matches!(action, "archive" | "trash") {
        state.message_list.selected_row().map(|row| row.index())
    } else {
        None
    };
    match action {
        "read" => {
            let (unread, folder) = {
                let mut messages = state.messages.borrow_mut();
                let Some(message) = messages.iter_mut().find(|message| message.id == message_id)
                else {
                    return;
                };
                message.unread = !message.unread;
                (message.unread, message.folder.clone())
            };
            persist = Some(("read", unread, folder));
        }
        "star" => {
            let (starred, folder) = {
                let mut messages = state.messages.borrow_mut();
                let Some(message) = messages.iter_mut().find(|message| message.id == message_id)
                else {
                    return;
                };
                message.starred = !message.starred;
                (message.starred, message.folder.clone())
            };
            persist = Some(("star", starred, folder));
        }
        "archive" | "trash" => {
            let folder = if action == "archive" {
                "Archive"
            } else {
                "Trash"
            };
            let (account_id, source_folder) = {
                let messages = state.messages.borrow();
                let Some(message) = messages.iter().find(|message| message.id == message_id) else {
                    return;
                };
                let account_id = message.account_id;
                let source_folder = message.folder.clone();
                (account_id, source_folder)
            };
            let folder = folder.to_string();
            if let Some(account_id) = account_id {
                if let Some(message) = state
                    .messages
                    .borrow_mut()
                    .iter_mut()
                    .find(|message| message.id == message_id)
                {
                    message.folder = folder.clone();
                }
                let status = if action == "archive" {
                    "Archived"
                } else {
                    "Moved to Trash"
                };
                queue_move_action(
                    state,
                    UndoAction {
                        account_id,
                        message_id,
                        source_folder,
                        target_folder: folder,
                    },
                    status.into(),
                );
            } else {
                set_status(state, "This message cannot be moved on the server");
            }
        }
        _ => {}
    }
    if let Some((kind, value, folder)) = persist {
        let database = state.database.clone();
        let account_id = state
            .messages
            .borrow()
            .iter()
            .find(|message| message.id == message_id)
            .and_then(|message| message.account_id);
        std::thread::spawn(move || {
            if kind == "read" {
                let _ = database.set_unread(message_id, value);
            } else {
                let _ = database.set_starred(message_id, value);
            }
            let _ = database.queue_action(
                account_id,
                Some(message_id),
                kind,
                &serde_json::json!({ "value": value, "folder": folder }).to_string(),
            );
        });
        set_status(state, "Message updated");
    }
    render_sidebar(state);
    render_messages(state, state.search_entry.text().as_str());
    if let Some(index) = replacement_row_index {
        select_message_row_at(state, index);
    }
}

// Read/star flags affect the list, not the displayed document. Keep the WebView
// (and its scroll position) alive when sync changes only those flags.
#[derive(Debug, PartialEq, Eq)]
struct ReaderSnapshot {
    selected_id: i64,
    messages: Vec<Message>,
    remote_images: Vec<bool>,
    date_time_format: String,
    narrow: bool,
}

fn reader_content(mut message: Message) -> Message {
    message.unread = false;
    message.starred = false;
    message.thread_size = 0;
    message
}

fn render_reader(state: &Rc<AppState>, message: Option<Message>) {
    if state.narrow_mode.get() {
        state.middle.set_visible(message.is_none());
        state.reader.set_visible(message.is_some());
    }
    let conversation = message
        .as_ref()
        .map(|message| conversation_messages(state, message))
        .unwrap_or_default();
    let snapshot = message
        .as_ref()
        .filter(|message| message.folder != "Outbox")
        .map(|message| ReaderSnapshot {
            selected_id: message.id,
            messages: std::iter::once(message.clone())
                .chain(conversation.clone())
                .map(reader_content)
                .collect(),
            remote_images: std::iter::once(message)
                .chain(conversation.iter())
                .map(|message| remote_images_allowed(state, message))
                .collect(),
            date_time_format: state.preferences.borrow().date_time_format.clone(),
            narrow: state.narrow_mode.get(),
        });
    if snapshot.is_some() && *state.reader_snapshot.borrow() == snapshot {
        return;
    }
    state.reader_snapshot.replace(snapshot);
    clear(&state.reader);
    if let Some(message) = message {
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .hexpand(true)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let h_margin = if state.narrow_mode.get() { 18 } else { 24 };
        content.set_margin_start(h_margin);
        content.set_margin_end(h_margin);
        content.set_margin_top(22);
        content.set_margin_bottom(22);

        if state.narrow_mode.get() {
            let back = icon_button("go-previous-symbolic", "Back to messages");
            back.set_label("Messages");
            back.set_use_underline(false);
            back.set_halign(gtk::Align::Start);
            let state_for_back = state.clone();
            back.connect_clicked(move |_| {
                state_for_back.selected_message.replace(None);
                state_for_back.message_list.unselect_all();
                render_reader(&state_for_back, None);
            });
            content.append(&back);
        }

        let subject = gtk::Label::new(Some(&message.subject));
        subject.set_xalign(0.0);
        subject.set_wrap(true);
        subject.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        subject.add_css_class("mail-reader-subject");
        content.append(&subject);

        let sender_line = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        sender_line.set_margin_top(16);
        let sender_name = if message.folder == "Drafts" {
            "Draft"
        } else {
            message.sender_name.as_str()
        };
        let sender = gtk::Label::new(Some(sender_name));
        sender.set_ellipsize(gtk::pango::EllipsizeMode::End);
        sender.add_css_class("mail-reader-sender");
        sender_line.append(&sender);
        let sender_address = if message.folder == "Drafts" {
            "saved locally".to_string()
        } else {
            format!("<{}>", message.sender_email)
        };
        let email = gtk::Label::new(Some(&sender_address));
        email.set_ellipsize(gtk::pango::EllipsizeMode::End);
        email.add_css_class("mail-reader-meta");
        sender_line.append(&email);
        let date = gtk::Label::new(Some(&format_message_datetime_with_format(
            &message.received_at,
            &state.preferences.borrow().date_time_format,
        )));
        date.add_css_class("mail-reader-meta");
        date.set_hexpand(true);
        date.set_xalign(1.0);
        sender_line.append(&date);
        content.append(&sender_line);

        let recipients = gtk::Label::new(Some(&format!("To {}", message.recipients)));
        recipients.set_xalign(0.0);
        recipients.set_wrap(true);
        recipients.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        recipients.add_css_class("mail-reader-meta");
        content.append(&recipients);

        if let Some(body_html) = message.body_html.as_deref() {
            if let Some(notice) = remote_image_block_notice(state, &message, body_html) {
                content.append(&notice);
            }
        }

        let pending_send = if message.folder == "Outbox" {
            message.id.checked_neg().and_then(|send_id| {
                state
                    .database
                    .pending_sends(None)
                    .ok()?
                    .into_iter()
                    .find(|send| send.id == send_id)
            })
        } else {
            None
        };
        if let Some(send) = pending_send {
            append_outbox_controls(&content, state, &send);
        } else if message.folder == "Drafts" {
            let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);

            let edit = icon_button("document-edit-symbolic", "Continue editing this draft");
            edit.set_label("Edit draft");
            edit.set_use_underline(false);
            let state_for_edit = state.clone();
            let draft_for_edit = message.clone();
            edit.connect_clicked(move |_| {
                open_compose_with_context(
                    state_for_edit.clone(),
                    Some(ComposeContext::Draft(draft_for_edit.clone())),
                );
            });
            actions.append(&edit);

            let delete = icon_button("user-trash-symbolic", "Delete this draft");
            delete.set_label("Delete");
            delete.set_use_underline(false);
            let state_for_delete = state.clone();
            let draft_id = message.id;
            delete.connect_clicked(move |_| delete_local_message(&state_for_delete, draft_id));
            actions.append(&delete);
            let actions_strip = horizontal_action_strip(&actions);
            actions_strip.set_margin_top(20);
            content.append(&actions_strip);
        } else {
            let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            actions.add_css_class("mail-reader-actions");
            let reader_message_id = message.id;
            for (label, icon) in [
                ("Reply", "mail-reply-sender-symbolic"),
                ("Reply all", "mail-reply-all-symbolic"),
                ("Forward", "mail-forward-symbolic"),
                ("Archive", "archive-symbolic"),
                ("Delete", "user-trash-symbolic"),
            ] {
                let button = icon_button(icon, label);
                button.set_label(label);
                button.set_use_underline(false);
                let state = state.clone();
                let label_owned = label.to_string();
                let message_for_compose = message.clone();
                let action = match label {
                    "Archive" => Some("archive"),
                    "Delete" => Some("trash"),
                    _ => None,
                };
                button.connect_clicked(move |_| {
                    if let Some(action) = action {
                        apply_message_action(&state, reader_message_id, action);
                    } else if label_owned == "Reply" {
                        open_compose_with_context(
                            state.clone(),
                            Some(ComposeContext::Reply {
                                message: message_for_compose.clone(),
                                reply_all: false,
                            }),
                        );
                    } else if label_owned == "Reply all" {
                        open_compose_with_context(
                            state.clone(),
                            Some(ComposeContext::Reply {
                                message: message_for_compose.clone(),
                                reply_all: true,
                            }),
                        );
                    } else if label_owned == "Forward" {
                        open_compose_with_context(
                            state.clone(),
                            Some(ComposeContext::Forward(message_for_compose.clone())),
                        );
                    } else {
                        set_status(&state, &format!("{label_owned} ready"));
                    }
                });
                actions.append(&button);
            }
            let message_for_calendar = message.clone();
            let state_for_calendar = state.clone();
            let calendar = gtk::Button::with_label("Add to calendar");
            calendar.set_has_frame(false);
            calendar.connect_clicked(move |_| {
                open_calendar_event_dialog(
                    state_for_calendar.clone(),
                    state_for_calendar.window.clone().upcast(),
                    Some(message_for_calendar.clone()),
                    false,
                    None,
                    None,
                    None,
                )
            });
            // Secondary tools sit on their own row so the main actions never overflow.
            let secondary = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            secondary.add_css_class("mail-reader-actions");
            secondary.append(&calendar);
            let message_for_todo = message.clone();
            let state_for_todo = state.clone();
            let todo = gtk::Button::with_label("Create todo");
            todo.set_has_frame(false);
            todo.connect_clicked(move |_| {
                open_todo_dialog(
                    state_for_todo.clone(),
                    state_for_todo.window.clone().upcast(),
                    Some(message_for_todo.clone()),
                    false,
                    None,
                )
            });
            secondary.append(&todo);
            extras::append_message_tools(&secondary, &content, state, &message);
            let actions_strip = horizontal_action_strip(&actions);
            actions_strip.set_margin_top(20);
            content.append(&actions_strip);
            let secondary_strip = horizontal_action_strip(&secondary);
            secondary_strip.set_margin_top(6);
            content.append(&secondary_strip);
        }

        let rule = gtk::Separator::new(gtk::Orientation::Horizontal);
        rule.set_margin_top(22);
        rule.set_margin_bottom(24);
        content.append(&rule);

        if conversation.len() > 1 {
            let conversation_label = gtk::Label::new(Some(&format!(
                "Conversation · {} messages",
                conversation.len()
            )));
            conversation_label.set_xalign(0.0);
            conversation_label.add_css_class("mail-conversation-label");
            conversation_label.set_margin_bottom(8);
            content.append(&conversation_label);

            for related in conversation
                .iter()
                .filter(|related| related.id != message.id)
            {
                let title = format!(
                    "{}  ·  {}",
                    related.sender_name,
                    format_message_datetime_with_format(
                        &related.received_at,
                        &state.preferences.borrow().date_time_format,
                    )
                );
                let expander = gtk::Expander::new(Some(&title));
                expander.add_css_class("mail-conversation-expander");
                expander.set_margin_bottom(8);
                expander.set_expanded(false);
                let older = gtk::Box::new(gtk::Orientation::Vertical, 0);
                older.set_margin_start(10);
                older.set_margin_end(10);
                older.set_margin_top(10);
                older.set_margin_bottom(10);
                append_message_content(&older, state, related);
                expander.set_child(Some(&older));
                content.append(&expander);
            }
        }
        append_message_content(&content, state, &message);
        scroll.set_child(Some(&content));
        state.reader.append(&scroll);
    } else if state.accounts.borrow().is_empty() && !state.demo_mode {
        let welcome = gtk::Box::new(gtk::Orientation::Vertical, 12);
        welcome.set_valign(gtk::Align::Center);
        welcome.set_halign(gtk::Align::Center);
        welcome.set_margin_start(24);
        welcome.set_margin_end(24);
        let title = gtk::Label::new(Some("Welcome to Omarchy Mail"));
        title.add_css_class("mail-empty-title");
        let subtitle = gtk::Label::new(Some("Email without the clutter."));
        subtitle.add_css_class("mail-empty-body");
        let add = gtk::Button::with_label("Add email account");
        add.add_css_class("mail-accent-button");
        let state_for_account = state.clone();
        add.connect_clicked(move |_| open_account_dialog(state_for_account.clone()));
        welcome.append(&title);
        welcome.append(&subtitle);
        welcome.append(&add);
        state.reader.append(&welcome);
    } else {
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 10);
        empty.set_valign(gtk::Align::Center);
        empty.set_halign(gtk::Align::Center);
        empty.set_margin_top(72);
        let title = gtk::Label::new(Some("Select a message to read it"));
        title.add_css_class("mail-empty-title");
        let body = gtk::Label::new(Some("Your conversations will appear here."));
        body.add_css_class("mail-empty-body");
        empty.append(&title);
        empty.append(&body);
        state.reader.append(&empty);
    }
}

fn conversation_messages(state: &Rc<AppState>, selected: &Message) -> Vec<Message> {
    let identity = conversation_identity(selected);
    let mut messages = state
        .messages
        .borrow()
        .iter()
        .filter(|message| conversation_identity(message) == identity)
        .cloned()
        .collect::<Vec<_>>();
    if !messages.iter().any(|message| message.id == selected.id) {
        messages.push(selected.clone());
    }
    messages.sort_by(|left, right| compare_received_newest(right, left));
    messages
}

fn compare_received_newest(left: &Message, right: &Message) -> std::cmp::Ordering {
    match (
        chrono::DateTime::parse_from_rfc3339(&left.received_at),
        chrono::DateTime::parse_from_rfc3339(&right.received_at),
    ) {
        (Ok(left), Ok(right)) => right.cmp(&left),
        _ => std::cmp::Ordering::Equal,
    }
}

fn append_outbox_controls(content: &gtk::Box, state: &Rc<AppState>, send: &PendingSend) {
    let scheduled = mail::outbox::is_scheduled(send).then(|| {
        send.next_attempt_at
            .as_deref()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .map(|at| {
                format!(
                    "Scheduled to send {}. Choose Send now to send it immediately.",
                    at.with_timezone(&Local).format("%a %-d %b at %H:%M")
                )
            })
            .unwrap_or_default()
    });
    let status = gtk::Label::new(Some(&scheduled.clone().unwrap_or_else(|| {
        if send.retryable {
            "Waiting to send when the connection is available.".into()
        } else {
            "This message needs attention before it can be sent.".into()
        }
    })));
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.add_css_class(if send.retryable {
        "mail-status"
    } else {
        "mail-danger"
    });
    status.set_margin_top(18);
    content.append(&status);
    if let Some(error) = &send.last_error {
        let details = gtk::Label::new(Some(&format!("Last attempt: {error}")));
        details.set_xalign(0.0);
        details.set_wrap(true);
        details.add_css_class("mail-reader-meta");
        details.set_margin_top(6);
        content.append(&details);
    }

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let retry = gtk::Button::with_label(if scheduled.is_some() {
        "Send now"
    } else {
        "Retry now"
    });
    retry.add_css_class("mail-accent-button");
    let delete = gtk::Button::with_label("Discard");
    delete.add_css_class("mail-danger");
    let state_for_retry = state.clone();
    let retry_id = send.id;
    retry.connect_clicked(
        move |_| match state_for_retry.database.retry_pending_send(retry_id) {
            Ok(()) => {
                refresh_cached_view(&state_for_retry);
                set_status(&state_for_retry, "Message queued for retry");
            }
            Err(error) => set_status(
                &state_for_retry,
                &format!("Couldn’t retry this message: {error}"),
            ),
        },
    );
    let state_for_delete = state.clone();
    let send_for_delete = send.clone();
    delete.connect_clicked(move |_| {
        match state_for_delete
            .database
            .delete_pending_send(send_for_delete.id)
        {
            Ok(()) => {
                mail::outbox::remove_staged_files(&send_for_delete);
                state_for_delete.selected_message.replace(None);
                refresh_cached_view(&state_for_delete);
                set_status(&state_for_delete, "Outbox message discarded");
            }
            Err(error) => set_status(
                &state_for_delete,
                &format!("Couldn’t discard this message: {error}"),
            ),
        }
    });
    actions.append(&retry);
    actions.append(&delete);
    let actions_strip = horizontal_action_strip(&actions);
    actions_strip.set_margin_top(18);
    content.append(&actions_strip);
}

fn append_message_content(content: &gtk::Box, state: &Rc<AppState>, message: &Message) {
    if let Some(body_html) = message.body_html.as_deref() {
        append_html_content(content, state, message, body_html);
    } else {
        let body = gtk::TextView::new();
        body.set_wrap_mode(gtk::WrapMode::WordChar);
        body.set_editable(false);
        body.set_cursor_visible(false);
        body.set_hexpand(true);
        body.set_left_margin(0);
        body.set_right_margin(0);
        body.set_top_margin(0);
        body.set_bottom_margin(0);
        body.add_css_class("mail-reader-body");
        body.buffer().set_text(&message.body);
        content.append(&body);
    }

    let inline_images = message
        .attachments
        .iter()
        .filter(|attachment| {
            is_inline_image(attachment)
                && !message.body_html.as_deref().is_some_and(|html| {
                    html_references_content_id(html, attachment.content_id.as_deref())
                })
        })
        .collect::<Vec<_>>();
    if !inline_images.is_empty() {
        let images = gtk::Box::new(gtk::Orientation::Vertical, 8);
        images.set_margin_top(24);
        images.add_css_class("mail-inline-images");
        let heading = gtk::Label::new(Some("Inline images"));
        heading.set_xalign(0.0);
        heading.add_css_class("mail-reader-meta");
        images.append(&heading);
        for attachment in &inline_images {
            if !attachment_available(attachment) {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let unavailable = gtk::Label::new(Some("Inline image unavailable"));
                unavailable.set_xalign(0.0);
                unavailable.set_hexpand(true);
                unavailable.add_css_class("mail-empty-body");
                row.append(&unavailable);
                let download = gtk::Button::with_label("Download");
                connect_attachment_download(&download, state, message, attachment);
                row.append(&download);
                images.append(&row);
                continue;
            }
            let picture = gtk::Picture::for_filename(&attachment.cache_path);
            picture.add_css_class("mail-inline-image");
            picture.set_alternative_text(Some(&attachment.filename));
            picture.set_content_fit(gtk::ContentFit::Contain);
            picture.set_can_shrink(true);
            picture.set_halign(gtk::Align::Start);
            picture.set_hexpand(true);
            picture.set_margin_bottom(8);
            images.append(&picture);
        }
        content.append(&images);
    }

    let file_attachments = message
        .attachments
        .iter()
        .filter(|attachment| !is_inline_image(attachment))
        .collect::<Vec<_>>();
    if !file_attachments.is_empty() {
        let attachments = gtk::Box::new(gtk::Orientation::Vertical, 8);
        attachments.set_margin_top(30);
        let heading = gtk::Label::new(Some("Attachments"));
        heading.set_xalign(0.0);
        heading.add_css_class("mail-reader-meta");
        attachments.append(&heading);
        for attachment in file_attachments {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.add_css_class("mail-attachment-chip");
            let icon = gtk::Image::from_icon_name("mail-attachment-symbolic");
            row.append(&icon);
            let label = gtk::Label::new(Some(&format_attachment_label(attachment)));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            row.append(&label);
            let save = gtk::Button::with_label(if attachment_available(attachment) {
                "Save"
            } else {
                "Download"
            });
            if attachment_available(attachment) {
                let state_for_attachment = state.clone();
                let attachment = attachment.clone();
                save.connect_clicked(move |_| {
                    save_attachment(state_for_attachment.clone(), attachment.clone())
                });
            } else {
                connect_attachment_download(&save, state, message, attachment);
            }
            row.append(&save);
            attachments.append(&row);
        }
        content.append(&attachments);
    } else if message.has_attachments && inline_images.is_empty() {
        let attachments = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        attachments.set_margin_top(30);
        let chip = gtk::Label::new(Some("  attachment unavailable  "));
        chip.add_css_class("mail-attachment-chip");
        attachments.append(&chip);
        content.append(&attachments);
    }
}

fn append_html_content(
    content: &gtk::Box,
    state: &Rc<AppState>,
    message: &Message,
    body_html: &str,
) {
    let remote_allowed = remote_images_allowed(state, message);
    let settings = webkit6::Settings::builder()
        .allow_file_access_from_file_urls(false)
        .allow_universal_access_from_file_urls(false)
        .allow_top_navigation_to_data_urls(false)
        .auto_load_images(remote_allowed)
        .enable_javascript(false)
        .enable_javascript_markup(false)
        .enable_media(false)
        .enable_webgl(false)
        .enable_html5_database(false)
        .enable_html5_local_storage(false)
        .build();
    let webview = webkit6::WebView::builder().settings(&settings).build();
    webview.set_hexpand(true);
    webview.set_vexpand(true);
    webview.set_size_request(-1, 320);
    webview.add_css_class("mail-html-webview");
    if let Ok(background) = webkit6::gdk::RGBA::parse(&theme::ThemePalette::load().background) {
        webview.set_background_color(&background);
    }
    webview.connect_decide_policy(|_, decision, decision_type| {
        if matches!(
            decision_type,
            webkit6::PolicyDecisionType::NavigationAction
                | webkit6::PolicyDecisionType::NewWindowAction
        ) {
            if let Some(navigation) = decision.downcast_ref::<webkit6::NavigationPolicyDecision>() {
                let mut action = navigation.navigation_action();
                let uri = action
                    .as_mut()
                    .and_then(|action| action.request())
                    .and_then(|request| request.uri())
                    .map(|uri| uri.to_string());
                if let Some(ref uri) = uri
                    && (uri.starts_with("https://")
                        || uri.starts_with("http://")
                        || uri.starts_with("mailto:"))
                {
                    let _ =
                        gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
                    decision.ignore();
                    return true;
                }
                // load_html() uses this local document URI. It must be allowed
                // through the policy callback or the reader stays blank.
                if uri.as_deref() == Some("about:blank") {
                    decision.use_();
                    return true;
                }
                decision.ignore();
                return true;
            }
        }
        false
    });
    let prepared = crate::mail::mime::prepare_html_for_webview(
        body_html,
        &message.attachments,
        remote_allowed,
        &theme::ThemePalette::load().foreground,
    );
    webview.load_html(&prepared, Some("about:blank"));
    content.append(&webview);
}

fn append_html_children(
    parent: &gtk::Box,
    state: &Rc<AppState>,
    message: &Message,
    children: &[crate::mail::mime::HtmlNode],
) {
    let mut inline_markup = String::new();
    for child in children {
        if is_html_block(child) {
            append_inline_markup(parent, state, message, &mut inline_markup);
            parent.append(&render_html_block(state, message, child));
        } else {
            inline_markup.push_str(&crate::mail::mime::html_node_markup(child));
        }
    }
    append_inline_markup(parent, state, message, &mut inline_markup);
}

fn append_inline_markup(
    parent: &gtk::Box,
    state: &Rc<AppState>,
    message: &Message,
    markup: &mut String,
) {
    if markup.is_empty() || markup.trim().is_empty() {
        markup.clear();
        return;
    }
    append_html_inline(parent, state, message, markup);
    markup.clear();
}

fn render_html_block(
    state: &Rc<AppState>,
    message: &Message,
    node: &crate::mail::mime::HtmlNode,
) -> gtk::Widget {
    let crate::mail::mime::HtmlNode::Element {
        name,
        attributes,
        children,
    } = node
    else {
        let fallback = gtk::Box::new(gtk::Orientation::Vertical, 0);
        append_html_children(&fallback, state, message, std::slice::from_ref(node));
        return fallback.upcast();
    };

    match name.as_str() {
        "table" => render_html_table(state, message, attributes, children),
        "tr" => render_html_row(state, message, attributes, children),
        "td" | "th" => render_html_cell(state, message, name, attributes, children),
        "ul" | "ol" => render_html_list(state, message, name, attributes, children),
        "li" => render_html_list_item(state, message, attributes, children),
        "hr" => {
            let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
            separator.set_margin_top(8);
            separator.set_margin_bottom(8);
            separator.upcast()
        }
        "blockquote" => {
            let block = gtk::Box::new(gtk::Orientation::Vertical, 0);
            block.add_css_class("mail-html-blockquote");
            block.set_margin_start(16);
            block.set_margin_top(5);
            block.set_margin_bottom(7);
            apply_html_box_layout(&block, attributes);
            append_html_children(&block, state, message, children);
            block.upcast()
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let heading = gtk::Box::new(gtk::Orientation::Vertical, 0);
            heading.set_margin_top(8);
            heading.set_margin_bottom(5);
            apply_html_box_layout(&heading, attributes);
            append_html_children(&heading, state, message, children);
            heading.upcast()
        }
        "p" => {
            let paragraph = gtk::Box::new(gtk::Orientation::Vertical, 0);
            paragraph.set_margin_top(3);
            paragraph.set_margin_bottom(8);
            apply_html_box_layout(&paragraph, attributes);
            append_html_children(&paragraph, state, message, children);
            paragraph.upcast()
        }
        "center" => {
            let center = gtk::Box::new(gtk::Orientation::Vertical, 0);
            center.set_halign(gtk::Align::Center);
            center.set_hexpand(true);
            apply_html_box_layout(&center, attributes);
            append_html_children(&center, state, message, children);
            center.upcast()
        }
        _ => {
            let block = gtk::Box::new(gtk::Orientation::Vertical, 0);
            apply_html_box_layout(&block, attributes);
            append_html_children(&block, state, message, children);
            block.upcast()
        }
    }
}

fn render_html_table(
    state: &Rc<AppState>,
    message: &Message,
    attributes: &[(String, String)],
    children: &[crate::mail::mime::HtmlNode],
) -> gtk::Widget {
    let table = gtk::Box::new(gtk::Orientation::Vertical, 0);
    table.set_hexpand(true);
    table.add_css_class("mail-html-table");
    apply_html_box_layout(&table, attributes);
    append_html_table_rows(&table, state, message, children);
    table.upcast()
}

fn append_html_table_rows(
    table: &gtk::Box,
    state: &Rc<AppState>,
    message: &Message,
    children: &[crate::mail::mime::HtmlNode],
) {
    for child in children {
        if let Some((name, attributes, nested)) = html_element_parts(child) {
            if name == "tr" {
                table.append(&render_html_row(state, message, attributes, nested));
            } else if matches!(name, "tbody" | "thead" | "tfoot" | "table") {
                append_html_table_rows(table, state, message, nested);
            }
        }
    }
}

fn render_html_row(
    state: &Rc<AppState>,
    message: &Message,
    attributes: &[(String, String)],
    children: &[crate::mail::mime::HtmlNode],
) -> gtk::Widget {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.set_hexpand(true);
    row.set_valign(gtk::Align::Start);
    row.add_css_class("mail-html-row");
    apply_html_box_layout(&row, attributes);
    for child in children {
        if let Some((name, cell_attributes, cell_children)) = html_element_parts(child)
            && matches!(name, "td" | "th")
        {
            row.append(&render_html_cell(
                state,
                message,
                name,
                cell_attributes,
                cell_children,
            ));
        }
    }
    row.upcast()
}

fn render_html_cell(
    state: &Rc<AppState>,
    message: &Message,
    name: &str,
    attributes: &[(String, String)],
    children: &[crate::mail::mime::HtmlNode],
) -> gtk::Widget {
    let cell = gtk::Box::new(gtk::Orientation::Vertical, 0);
    cell.set_hexpand(true);
    cell.set_valign(gtk::Align::Start);
    cell.add_css_class("mail-html-cell");
    if name == "th" {
        cell.add_css_class("mail-html-header-cell");
    }
    apply_html_box_layout(&cell, attributes);
    append_html_children(&cell, state, message, children);
    cell.upcast()
}

fn render_html_list(
    state: &Rc<AppState>,
    message: &Message,
    name: &str,
    attributes: &[(String, String)],
    children: &[crate::mail::mime::HtmlNode],
) -> gtk::Widget {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.set_margin_top(3);
    list.set_margin_bottom(8);
    apply_html_box_layout(&list, attributes);
    let mut index = 1;
    for child in children {
        if let Some((child_name, child_attributes, child_children)) = html_element_parts(child)
            && child_name == "li"
        {
            let item = render_html_list_item_with_marker(
                state,
                message,
                child_attributes,
                child_children,
                if name == "ol" {
                    let marker = format!("{index}. ");
                    index += 1;
                    marker
                } else {
                    "• ".into()
                },
            );
            list.append(&item);
        }
    }
    list.upcast()
}

fn render_html_list_item(
    state: &Rc<AppState>,
    message: &Message,
    attributes: &[(String, String)],
    children: &[crate::mail::mime::HtmlNode],
) -> gtk::Widget {
    render_html_list_item_with_marker(state, message, attributes, children, "• ".into()).upcast()
}

fn render_html_list_item_with_marker(
    state: &Rc<AppState>,
    message: &Message,
    attributes: &[(String, String)],
    children: &[crate::mail::mime::HtmlNode],
    marker: String,
) -> gtk::Box {
    let item = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    item.set_hexpand(true);
    item.set_valign(gtk::Align::Start);
    let marker_label = gtk::Label::new(Some(&marker));
    marker_label.set_valign(gtk::Align::Start);
    item.append(&marker_label);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_hexpand(true);
    apply_html_box_layout(&body, attributes);
    append_html_children(&body, state, message, children);
    item.append(&body);
    item
}

fn is_html_block(node: &crate::mail::mime::HtmlNode) -> bool {
    html_element_parts(node).is_some_and(|(name, _, _)| {
        matches!(
            name,
            "blockquote"
                | "center"
                | "div"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "hr"
                | "li"
                | "ol"
                | "p"
                | "table"
                | "tbody"
                | "td"
                | "tfoot"
                | "th"
                | "thead"
                | "tr"
                | "ul"
        )
    })
}

fn html_element_parts(
    node: &crate::mail::mime::HtmlNode,
) -> Option<(&str, &[(String, String)], &[crate::mail::mime::HtmlNode])> {
    match node {
        crate::mail::mime::HtmlNode::Element {
            name,
            attributes,
            children,
        } => Some((name, attributes, children)),
        _ => None,
    }
}

fn apply_html_box_layout(widget: &impl IsA<gtk::Widget>, attributes: &[(String, String)]) {
    let padding = html_style_value(attributes, "padding")
        .and_then(parse_html_length)
        .or_else(|| html_attribute(attributes, "cellpadding").and_then(parse_html_length));
    if let Some(padding) = padding {
        widget.set_margin_start(padding);
        widget.set_margin_end(padding);
        widget.set_margin_top(padding);
        widget.set_margin_bottom(padding);
    }
    let align = html_attribute(attributes, "align")
        .or_else(|| html_style_value(attributes, "text-align"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    match align.as_str() {
        "center" => widget.set_halign(gtk::Align::Center),
        "right" | "end" => widget.set_halign(gtk::Align::End),
        "left" | "start" => widget.set_halign(gtk::Align::Start),
        _ => {}
    }
}

fn html_attribute<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attributes
        .iter()
        .find(|(attribute, _)| attribute == name)
        .map(|(_, value)| value.as_str())
}

fn html_style_value<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let style = html_attribute(attributes, "style")?;
    style.split(';').find_map(|declaration| {
        let (property, value) = declaration.split_once(':')?;
        property
            .trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim())
    })
}

fn parse_html_length(value: &str) -> Option<i32> {
    let value = value.trim().strip_suffix("px").unwrap_or(value.trim());
    if value.contains('%') {
        return None;
    }
    let length = value.parse::<i32>().ok()?;
    (0..=2400).contains(&length).then_some(length)
}

fn append_html_inline(content: &gtk::Box, state: &Rc<AppState>, message: &Message, markup: &str) {
    let fragments = crate::mail::mime::html_fragments(markup);
    let contains_image = fragments
        .iter()
        .any(|fragment| matches!(fragment, crate::mail::mime::HtmlFragment::Image { .. }));

    if !contains_image {
        let rendered = fragments
            .into_iter()
            .filter_map(|fragment| match fragment {
                crate::mail::mime::HtmlFragment::Markup(markup) => Some(markup),
                crate::mail::mime::HtmlFragment::Image { .. } => None,
            })
            .collect::<String>();
        if rendered.trim().is_empty() {
            return;
        }
        let body = gtk::Label::new(None);
        body.set_use_markup(true);
        body.set_markup(&rendered);
        body.set_xalign(0.0);
        body.set_yalign(0.0);
        body.set_wrap(true);
        body.set_selectable(true);
        body.set_hexpand(true);
        body.set_margin_top(2);
        body.set_margin_bottom(2);
        body.add_css_class("mail-reader-body");
        content.append(&body);
        return;
    }

    let body = gtk::TextView::new();
    body.set_wrap_mode(gtk::WrapMode::WordChar);
    body.set_editable(false);
    body.set_cursor_visible(false);
    body.set_hexpand(true);
    body.set_vexpand(false);
    body.set_size_request(-1, 28);
    body.set_left_margin(0);
    body.set_right_margin(0);
    body.set_top_margin(0);
    body.set_bottom_margin(0);
    body.set_pixels_above_lines(2);
    body.set_pixels_below_lines(2);
    body.add_css_class("mail-reader-body");

    let buffer = body.buffer();
    let remote_allowed = remote_images_allowed(state, message);
    for fragment in fragments {
        match fragment {
            crate::mail::mime::HtmlFragment::Markup(markup) => {
                let mut end = buffer.end_iter();
                buffer.insert_markup(&mut end, &markup);
            }
            crate::mail::mime::HtmlFragment::Image { src, alt } => {
                if let Some(attachment) = inline_attachment_for_source(message, &src) {
                    if attachment_available(attachment) {
                        queue_inline_image(
                            &buffer,
                            gio::File::for_path(&attachment.cache_path),
                            &alt,
                        );
                    } else {
                        insert_image_placeholder(&buffer, &alt, "Inline image unavailable");
                    }
                } else if remote_allowed {
                    queue_inline_image(&buffer, gio::File::for_uri(&src), &alt);
                } else {
                    insert_image_placeholder(&buffer, &alt, "Remote image blocked");
                }
            }
        }
    }
    content.append(&body);
}

fn remote_images_allowed(state: &Rc<AppState>, message: &Message) -> bool {
    let sender_allowed = state
        .preferences
        .borrow()
        .remote_images_allowed_for_sender(&message.sender_email);
    !state.preferences.borrow().block_remote_images
        || sender_allowed
        || state.allowed_remote_images.borrow().contains(&message.id)
}

fn remote_image_block_notice(
    state: &Rc<AppState>,
    message: &Message,
    body_html: &str,
) -> Option<gtk::Box> {
    let urls = crate::mail::mime::remote_image_urls(body_html);
    if urls.is_empty() || remote_images_allowed(state, message) {
        return None;
    }

    let notice = gtk::Box::new(gtk::Orientation::Vertical, 6);
    notice.set_margin_top(14);
    notice.set_margin_bottom(2);
    notice.add_css_class("mail-remote-image-notice");

    let heading = gtk::Label::new(Some("Remote images blocked"));
    heading.set_xalign(0.0);
    heading.add_css_class("mail-reader-meta");
    notice.append(&heading);
    let details = gtk::Label::new(Some(&format!(
        "{} image{} hidden to protect your privacy.",
        urls.len(),
        if urls.len() == 1 { " is" } else { "s are" }
    )));
    details.set_xalign(0.0);
    details.set_wrap(true);
    details.add_css_class("mail-empty-body");
    notice.append(&details);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let load = gtk::Button::with_label("Load for this message");
    let state_for_message = state.clone();
    let message_id = message.id;
    load.connect_clicked(move |_| {
        state_for_message
            .allowed_remote_images
            .borrow_mut()
            .insert(message_id);
        rerender_selected_reader(&state_for_message);
    });
    actions.append(&load);
    let always = gtk::Button::with_label("Always allow from sender");
    let state_for_sender = state.clone();
    let sender_email = message.sender_email.clone();
    always.connect_clicked(move |_| {
        let result = {
            let mut preferences = state_for_sender.preferences.borrow_mut();
            preferences.allow_remote_images_for_sender(&sender_email);
            preferences::save(&preferences)
        };
        if let Err(error) = result {
            set_status(
                &state_for_sender,
                &format!("Couldn’t save image preference: {error}"),
            );
        }
        rerender_selected_reader(&state_for_sender);
    });
    actions.append(&always);
    notice.append(&actions);

    Some(notice)
}

fn inline_attachment_for_source<'a>(
    message: &'a Message,
    source: &str,
) -> Option<&'a AttachmentInfo> {
    let content_id = source.strip_prefix("cid:")?.trim_matches(['<', '>']);
    message.attachments.iter().find(|attachment| {
        attachment
            .content_id
            .as_deref()
            .is_some_and(|known| known.eq_ignore_ascii_case(content_id))
    })
}

fn html_references_content_id(html: &str, content_id: Option<&str>) -> bool {
    let Some(content_id) = content_id else {
        return false;
    };
    let content_id = content_id.trim_matches(['<', '>']);
    html.to_ascii_lowercase()
        .contains(&format!("cid:{}", content_id.to_ascii_lowercase()))
}

fn insert_image_placeholder(buffer: &gtk::TextBuffer, alt: &str, label: &str) {
    let mut end = buffer.end_iter();
    let placeholder = image_placeholder_text(alt, label);
    buffer.insert_markup(&mut end, &glib::markup_escape_text(&placeholder));
}

fn image_placeholder_text(alt: &str, label: &str) -> String {
    if alt.trim().is_empty() {
        format!("[{label}]")
    } else {
        format!("[{label}: {}]", alt.trim())
    }
}

fn queue_inline_image(buffer: &gtk::TextBuffer, file: gio::File, alt: &str) {
    let mut end = buffer.end_iter();
    let offset = end.offset();
    buffer.insert(&mut end, "\u{FFFC}");
    let start = buffer.iter_at_offset(offset);
    let mark = buffer.create_mark(None, &start, true);
    let buffer_for_image = buffer.clone();
    let alt = alt.to_string();
    file.load_bytes_async(None::<&gio::Cancellable>, move |result| {
        let texture = match result {
            Ok((bytes, _)) if bytes.len() <= 8 * 1024 * 1024 => {
                gdk::Texture::from_bytes(&bytes).ok()
            }
            _ => None,
        };
        replace_inline_image(&buffer_for_image, &mark, texture.as_ref(), &alt);
    });
}

fn replace_inline_image(
    buffer: &gtk::TextBuffer,
    mark: &gtk::TextMark,
    texture: Option<&gdk::Texture>,
    alt: &str,
) {
    let mut start = buffer.iter_at_mark(mark);
    let mut end = start.clone();
    end.forward_char();
    buffer.delete(&mut start, &mut end);
    if let Some(texture) = texture {
        buffer.insert_paintable(&mut start, texture);
    } else {
        let placeholder = image_placeholder_text(alt, "Image unavailable");
        buffer.insert_markup(&mut start, &glib::markup_escape_text(&placeholder));
    }
    buffer.delete_mark(mark);
}

fn rerender_selected_reader(state: &Rc<AppState>) {
    let Some(id) = *state.selected_message.borrow() else {
        return;
    };
    let message = state
        .messages
        .borrow()
        .iter()
        .find(|message| message.id == id)
        .cloned();
    render_reader(state, message);
}

fn is_inline_image(attachment: &AttachmentInfo) -> bool {
    attachment.content_id.is_some()
        && attachment
            .content_type
            .to_ascii_lowercase()
            .starts_with("image/")
}

fn attachment_available(attachment: &AttachmentInfo) -> bool {
    !attachment.cache_path.is_empty() && Path::new(&attachment.cache_path).is_file()
}

fn connect_attachment_download(
    button: &gtk::Button,
    state: &Rc<AppState>,
    message: &Message,
    attachment: &AttachmentInfo,
) {
    let state = state.clone();
    let message = message.clone();
    let attachment = attachment.clone();
    button.connect_clicked(move |button| {
        button.set_sensitive(false);
        button.set_label("Downloading…");
        download_attachment(
            state.clone(),
            message.clone(),
            attachment.clone(),
            button.clone(),
        );
    });
}

fn download_attachment(
    state: Rc<AppState>,
    message: Message,
    attachment: AttachmentInfo,
    button: gtk::Button,
) {
    if state.demo_mode {
        button.set_sensitive(true);
        button.set_label("Download");
        set_status(&state, "Preview messages have no remote attachments");
        return;
    }
    let Some(account_id) = message.account_id else {
        button.set_sensitive(true);
        button.set_label("Download");
        set_status(&state, "This message has no source account");
        return;
    };
    let Some(account) = state
        .accounts
        .borrow()
        .iter()
        .find(|account| account.id == Some(account_id))
        .cloned()
    else {
        button.set_sensitive(true);
        button.set_label("Download");
        set_status(&state, "The source account is no longer configured");
        return;
    };
    let remote_name = state
        .folders
        .borrow()
        .iter()
        .find(|folder| folder.account_id == account_id && folder.name == message.folder)
        .map(|folder| folder.remote_name.clone())
        .or_else(|| {
            matches!(
                message.folder.as_str(),
                "Inbox" | "Drafts" | "Sent" | "Archive" | "Spam" | "Trash"
            )
            .then(|| default_remote_folder(&message.folder).to_string())
        });
    let Some(remote_name) = remote_name else {
        button.set_sensitive(true);
        button.set_label("Download");
        set_status(
            &state,
            "Refresh this account before downloading from that folder",
        );
        return;
    };
    set_status(&state, &format!("Downloading {}…", attachment.filename));
    let (sender, receiver) = async_channel::bounded(1);
    mail::sync::spawn_message_fetch(
        account,
        state.database.clone(),
        message,
        remote_name,
        sender,
    );
    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(report) if report.error.is_none() => {
                refresh_cached_view(&state);
                if report
                    .message
                    .as_ref()
                    .map(|message| {
                        message
                            .attachments
                            .iter()
                            .any(|candidate| same_attachment(candidate, &attachment))
                    })
                    .unwrap_or(false)
                {
                    set_status(&state, "Attachment downloaded");
                } else {
                    set_status(
                        &state,
                        "The message downloaded, but that attachment was not found",
                    );
                }
            }
            Ok(report) => {
                button.set_sensitive(true);
                button.set_label("Download");
                set_status(
                    &state,
                    &format!(
                        "Couldn’t download attachment: {}",
                        report.error.unwrap_or_else(|| "unknown error".into())
                    ),
                );
            }
            Err(_) => {
                button.set_sensitive(true);
                button.set_label("Download");
                set_status(&state, "The attachment worker stopped unexpectedly.");
            }
        }
    });
}

fn same_attachment(left: &AttachmentInfo, right: &AttachmentInfo) -> bool {
    match (&left.content_id, &right.content_id) {
        (Some(left), Some(right)) => left == right,
        _ => left.filename == right.filename && left.content_type == right.content_type,
    }
}

fn refresh_cached_view(state: &Rc<AppState>) {
    load_messages_for_scope(state);
    render_sidebar(state);
    render_messages(state, state.search_entry.text().as_str());
    let selected_id = *state.selected_message.borrow();
    let selected = selected_id.and_then(|id| {
        state
            .messages
            .borrow()
            .iter()
            .find(|message| message.id == id)
            .cloned()
    });
    render_reader(state, selected);
}

fn format_attachment_label(attachment: &AttachmentInfo) -> String {
    let size = if attachment.size < 1024 {
        format!("{} B", attachment.size)
    } else if attachment.size < 1024 * 1024 {
        format!("{:.1} KB", attachment.size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", attachment.size as f64 / (1024.0 * 1024.0))
    };
    format!("{}  ·  {}", attachment.filename, size)
}

fn save_attachment(state: Rc<AppState>, attachment: AttachmentInfo) {
    if !attachment_available(&attachment) {
        set_status(
            &state,
            "This attachment is not available in the local cache",
        );
        return;
    }
    let dialog = gtk::FileDialog::builder()
        .title("Save attachment")
        .accept_label("Save")
        .initial_name(&attachment.filename)
        .build();
    let window = state.window.clone();
    dialog.save(
        Some(&window),
        None::<&gio::Cancellable>,
        move |result| match result {
            Ok(file) => {
                let Some(destination) = file.path() else {
                    set_status(&state, "That destination is not available locally");
                    return;
                };
                let source = PathBuf::from(&attachment.cache_path);
                let (sender, receiver) = async_channel::bounded(1);
                std::thread::spawn(move || {
                    let result = std::fs::copy(source, destination)
                        .map(|_| ())
                        .map_err(|error| error.to_string());
                    let _ = sender.send_blocking(result);
                });
                let state_for_result = state.clone();
                glib::MainContext::default().spawn_local(async move {
                    match receiver.recv().await {
                        Ok(Ok(())) => set_status(&state_for_result, "Attachment saved"),
                        Ok(Err(error)) => set_status(
                            &state_for_result,
                            &format!("Couldn’t save attachment: {error}"),
                        ),
                        Err(_) => {
                            set_status(&state_for_result, "The save worker stopped unexpectedly.")
                        }
                    }
                });
            }
            Err(error) if error.matches(gio::IOErrorEnum::Cancelled) => {}
            Err(error) => set_status(&state, &format!("Couldn’t save attachment: {error}")),
        },
    );
}

struct AccountEditorFields {
    display_name: gtk::Entry,
    incoming_host: gtk::Entry,
    incoming_username: gtk::Entry,
    incoming_port: gtk::SpinButton,
    incoming_security: gtk::DropDown,
    incoming_auth: gtk::DropDown,
    incoming_secret: gtk::Entry,
    outgoing_host: gtk::Entry,
    outgoing_username: gtk::Entry,
    outgoing_port: gtk::SpinButton,
    outgoing_security: gtk::DropDown,
    outgoing_auth: gtk::DropDown,
    outgoing_secret: gtk::Entry,
}

impl AccountEditorFields {
    fn new(account: &Account) -> Self {
        let display_name = gtk::Entry::builder()
            .text(&account.display_name)
            .hexpand(true)
            .build();
        let incoming_host = gtk::Entry::builder()
            .text(&account.incoming.hostname)
            .hexpand(true)
            .build();
        let incoming_username = gtk::Entry::builder()
            .text(&account.incoming.username)
            .hexpand(true)
            .build();
        let incoming_port = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
        incoming_port.set_value(account.incoming.port as f64);
        let incoming_security = gtk::DropDown::from_strings(&["TLS", "STARTTLS", "None"]);
        incoming_security.set_selected(security_index(&account.incoming.security));
        let incoming_auth = gtk::DropDown::from_strings(&["Password", "OAuth2 access token"]);
        incoming_auth.set_selected(auth_index(&account.incoming.auth));
        let incoming_secret = secret_entry("Leave empty to keep the stored IMAP credential");

        let outgoing_host = gtk::Entry::builder()
            .text(&account.outgoing.hostname)
            .hexpand(true)
            .build();
        let outgoing_username = gtk::Entry::builder()
            .text(&account.outgoing.username)
            .hexpand(true)
            .build();
        let outgoing_port = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
        outgoing_port.set_value(account.outgoing.port as f64);
        let outgoing_security = gtk::DropDown::from_strings(&["TLS", "STARTTLS", "None"]);
        outgoing_security.set_selected(security_index(&account.outgoing.security));
        let outgoing_auth = gtk::DropDown::from_strings(&["Password", "OAuth2 access token"]);
        outgoing_auth.set_selected(auth_index(&account.outgoing.auth));
        let outgoing_secret = secret_entry("Leave empty to keep the stored SMTP credential");

        let incoming_secret_for_auth = incoming_secret.clone();
        incoming_auth.connect_selected_notify(move |auth| {
            incoming_secret_for_auth.set_placeholder_text(Some(if auth.selected() == 1 {
                "Leave empty to keep the stored IMAP token"
            } else {
                "Leave empty to keep the stored IMAP password"
            }));
        });
        let outgoing_secret_for_auth = outgoing_secret.clone();
        outgoing_auth.connect_selected_notify(move |auth| {
            outgoing_secret_for_auth.set_placeholder_text(Some(if auth.selected() == 1 {
                "Leave empty to keep the stored SMTP token"
            } else {
                "Leave empty to keep the stored SMTP password"
            }));
        });

        Self {
            display_name,
            incoming_host,
            incoming_username,
            incoming_port,
            incoming_security,
            incoming_auth,
            incoming_secret,
            outgoing_host,
            outgoing_username,
            outgoing_port,
            outgoing_security,
            outgoing_auth,
            outgoing_secret,
        }
    }

    fn view(&self) -> gtk::Box {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&form_row("Display name", &self.display_name));

        let credentials = gtk::Label::new(Some(
            "Passwords and access tokens are never shown here. Enter a new value only when you want to replace the stored credential.",
        ));
        credentials.set_xalign(0.0);
        credentials.set_wrap(true);
        credentials.add_css_class("mail-empty-body");
        credentials.set_margin_top(14);
        root.append(&credentials);
        root.append(&form_row("New IMAP credential", &self.incoming_secret));
        root.append(&form_row("New SMTP credential", &self.outgoing_secret));

        let advanced = gtk::Expander::new(Some("Connection details"));
        advanced.set_margin_top(14);
        let details = gtk::Box::new(gtk::Orientation::Vertical, 8);
        details.set_margin_top(10);
        details.append(&form_row("IMAP authentication", &self.incoming_auth));
        details.append(&form_row("IMAP server", &self.incoming_host));
        details.append(&form_row("IMAP username", &self.incoming_username));
        details.append(&form_row("IMAP port", &self.incoming_port));
        details.append(&form_row("IMAP security", &self.incoming_security));
        details.append(&form_row("SMTP authentication", &self.outgoing_auth));
        details.append(&form_row("SMTP server", &self.outgoing_host));
        details.append(&form_row("SMTP username", &self.outgoing_username));
        details.append(&form_row("SMTP port", &self.outgoing_port));
        details.append(&form_row("SMTP security", &self.outgoing_security));
        advanced.set_child(Some(&details));
        root.append(&advanced);
        root
    }

    fn account(&self, original: &Account) -> Result<Account, String> {
        let display_name = if self.display_name.text().trim().is_empty() {
            original
                .email
                .split('@')
                .next()
                .unwrap_or("Account")
                .to_string()
        } else {
            self.display_name.text().trim().to_string()
        };
        let incoming = read_server_config(
            "IMAP",
            &self.incoming_host,
            &self.incoming_username,
            &self.incoming_port,
            &self.incoming_security,
            &self.incoming_auth,
        )?;
        let outgoing = read_server_config(
            "SMTP",
            &self.outgoing_host,
            &self.outgoing_username,
            &self.outgoing_port,
            &self.outgoing_security,
            &self.outgoing_auth,
        )?;
        Ok(Account {
            id: original.id,
            email: original.email.clone(),
            display_name,
            incoming,
            outgoing,
            enabled: original.enabled,
            notify: original.notify,
        })
    }
}

fn secret_entry(placeholder: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder()
        .placeholder_text(placeholder)
        .hexpand(true)
        .build();
    entry.set_visibility(false);
    entry
}

fn auth_index(auth: &AuthMethod) -> u32 {
    match auth {
        AuthMethod::Password => 0,
        AuthMethod::OAuth2 => 1,
    }
}

fn security_index(security: &SecurityMode) -> u32 {
    match security {
        SecurityMode::Tls => 0,
        SecurityMode::StartTls => 1,
        SecurityMode::None => 2,
    }
}

fn auth_method_for_index(index: u32) -> AuthMethod {
    if index == 1 {
        AuthMethod::OAuth2
    } else {
        AuthMethod::Password
    }
}

fn security_for_index(index: u32) -> SecurityMode {
    match index {
        1 => SecurityMode::StartTls,
        2 => SecurityMode::None,
        _ => SecurityMode::Tls,
    }
}

fn read_server_config(
    protocol: &str,
    host: &gtk::Entry,
    username: &gtk::Entry,
    port: &gtk::SpinButton,
    security: &gtk::DropDown,
    auth: &gtk::DropDown,
) -> Result<ServerConfig, String> {
    let hostname = host.text().trim().to_string();
    if hostname.is_empty() {
        return Err(format!("Enter an {protocol} server hostname."));
    }
    let username = username.text().trim().to_string();
    if username.is_empty() {
        return Err(format!("Enter an {protocol} username."));
    }
    Ok(ServerConfig {
        hostname,
        port: port.value_as_int().clamp(1, 65535) as u16,
        security: security_for_index(security.selected()),
        username,
        auth: auth_method_for_index(auth.selected()),
    })
}

fn auth_material_for_secret(method: &AuthMethod, secret: &str) -> mail::credentials::AuthMaterial {
    match method {
        AuthMethod::Password => mail::credentials::AuthMaterial::Password(secret.to_string()),
        AuthMethod::OAuth2 => {
            mail::credentials::AuthMaterial::OAuth2AccessToken(secret.to_string())
        }
    }
}

fn oauth_protocols(
    email: &str,
    incoming_auth: &gtk::DropDown,
    outgoing_auth: &gtk::DropDown,
) -> Vec<String> {
    if mail::oauth::provider_for_email(email).is_none() {
        return Vec::new();
    }
    let mut protocols = Vec::new();
    if incoming_auth.selected() == 1 {
        protocols.push("imap".to_string());
    }
    if outgoing_auth.selected() == 1 {
        protocols.push("smtp".to_string());
    }
    protocols
}

fn update_oauth_button(
    button: &gtk::Button,
    email: &str,
    incoming_auth: &gtk::DropDown,
    outgoing_auth: &gtk::DropDown,
) {
    let available = !oauth_protocols(email, incoming_auth, outgoing_auth).is_empty();
    button.set_visible(available);
    if available && let Some(provider) = mail::oauth::provider_for_email(email) {
        button.set_label(&format!("Authorize with {} in browser…", provider.label()));
    }
}

fn start_oauth_authorization(
    email: String,
    protocols: Vec<String>,
    button: gtk::Button,
    status: gtk::Label,
) {
    if protocols.is_empty() {
        status.set_text("Choose OAuth2 for IMAP or SMTP first.");
        return;
    }
    let request = match mail::oauth::begin(&email) {
        Ok(request) => request,
        Err(error) => {
            status.set_text(&error.to_string());
            return;
        }
    };
    if let Err(error) = gio::AppInfo::launch_default_for_uri(
        &request.authorization_url,
        None::<&gio::AppLaunchContext>,
    ) {
        status.set_text(&format!("Couldn’t open the browser: {error}"));
        return;
    }

    button.set_sensitive(false);
    status.set_text("Waiting for browser authorization…");
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = mail::oauth::complete(request)
            .map_err(|error| error.to_string())
            .and_then(|tokens| {
                for protocol in protocols {
                    mail::credentials::store_oauth2_tokens(&email, &protocol, &tokens)
                        .map_err(|error| error.to_string())?;
                }
                Ok::<(), String>(())
            });
        let _ = sender.send_blocking(result);
    });

    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(Ok(())) => status.set_text(
                "Browser sign-in complete. Save the account to use the new authorization.",
            ),
            Ok(Err(error)) => status.set_text(&format!("Browser sign-in failed: {error}")),
            Err(_) => status.set_text("The browser sign-in worker stopped unexpectedly."),
        }
        button.set_sensitive(true);
    });
}

fn open_account_editor(state: Rc<AppState>, original: Account) {
    let (dialog_w, dialog_h) = dialog_default_size(&state.window, 620, 720);
    let compact = dialog_h < 560;
    let window = adw::Window::builder()
        .transient_for(&state.window)
        .modal(true)
        .title("Edit email account")
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    window.add_css_class("mail-dialog");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let (h_margin, v_margin) = if compact { (18, 16) } else { (28, 24) };
    root.set_margin_start(h_margin);
    root.set_margin_end(h_margin);
    root.set_margin_top(v_margin);
    root.set_margin_bottom(v_margin);

    let title = gtk::Label::new(Some("Edit email account"));
    title.set_xalign(0.0);
    title.add_css_class("mail-reader-subject");
    root.append(&title);
    let identity = gtk::Label::new(Some(&format!(
        "{} · {}",
        original.email, original.incoming.hostname
    )));
    identity.set_xalign(0.0);
    identity.add_css_class("mail-empty-body");
    identity.set_ellipsize(gtk::pango::EllipsizeMode::End);
    root.append(&identity);

    let scrolled = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let fields = Rc::new(AccountEditorFields::new(&original));
    let fields_view = fields.view();
    scrolled.set_child(Some(&fields_view));
    root.append(&scrolled);

    let oauth_button = gtk::Button::with_label("Authorize in browser…");
    oauth_button.set_halign(gtk::Align::Start);
    oauth_button.add_css_class("mail-secondary-button");
    oauth_button.set_margin_top(12);
    root.append(&oauth_button);

    let status = gtk::Label::new(Some(
        "The email address is the account identity and cannot be changed here.",
    ));
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.add_css_class("mail-empty-body");
    status.set_margin_top(14);
    root.append(&status);

    update_oauth_button(
        &oauth_button,
        &original.email,
        &fields.incoming_auth,
        &fields.outgoing_auth,
    );
    let oauth_button_for_imap = oauth_button.clone();
    let fields_for_imap_oauth = fields.clone();
    let original_email_for_imap_oauth = original.email.clone();
    fields.incoming_auth.connect_selected_notify(move |_| {
        update_oauth_button(
            &oauth_button_for_imap,
            &original_email_for_imap_oauth,
            &fields_for_imap_oauth.incoming_auth,
            &fields_for_imap_oauth.outgoing_auth,
        );
    });
    let oauth_button_for_smtp = oauth_button.clone();
    let fields_for_smtp_oauth = fields.clone();
    let original_email_for_smtp_oauth = original.email.clone();
    fields.outgoing_auth.connect_selected_notify(move |_| {
        update_oauth_button(
            &oauth_button_for_smtp,
            &original_email_for_smtp_oauth,
            &fields_for_smtp_oauth.incoming_auth,
            &fields_for_smtp_oauth.outgoing_auth,
        );
    });
    let original_email_for_oauth = original.email.clone();
    let fields_for_oauth = fields.clone();
    let oauth_status = status.clone();
    oauth_button.connect_clicked(move |button| {
        let protocols = oauth_protocols(
            &original_email_for_oauth,
            &fields_for_oauth.incoming_auth,
            &fields_for_oauth.outgoing_auth,
        );
        start_oauth_authorization(
            original_email_for_oauth.clone(),
            protocols,
            button.clone(),
            oauth_status.clone(),
        );
    });

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.set_margin_top(18);
    let cancel = gtk::Button::with_label("Cancel");
    let check = gtk::Button::with_label("Check IMAP connection");
    let save = gtk::Button::with_label("Save changes");
    save.add_css_class("mail-accent-button");
    actions.append(&cancel);
    actions.append(&check);
    actions.append(&save);
    root.append(&actions);
    window.set_content(Some(&root));

    let window_for_cancel = window.clone();
    cancel.connect_clicked(move |_| window_for_cancel.close());

    let original_for_check = original.clone();
    let fields_for_check = fields.clone();
    let status_for_check = status.clone();
    check.connect_clicked(move |button| {
        let account = match fields_for_check.account(&original_for_check) {
            Ok(account) => account,
            Err(error) => {
                status_for_check.set_text(&error);
                return;
            }
        };
        let supplied_secret = fields_for_check.incoming_secret.text().to_string();
        let method = account.incoming.auth.clone();
        let email = account.email.clone();
        button.set_sensitive(false);
        status_for_check.set_text("Checking IMAP connection…");
        let button_for_async = button.clone();
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let result = if supplied_secret.is_empty() {
                mail::credentials::load_auth_material(&email, "imap", &method).map_err(|error| {
                    mail::credentials::friendly_load_error("IMAP", &method, &error)
                })
            } else {
                Ok(auth_material_for_secret(&method, &supplied_secret))
            }
            .and_then(|auth| {
                mail::imap::test_connection(&account, &auth).map_err(|error| error.to_string())
            });
            let _ = sender.send_blocking(result);
        });
        let status = status_for_check.clone();
        glib::MainContext::default().spawn_local(async move {
            match receiver.recv().await {
                Ok(Ok(())) => status.set_text(
                    "IMAP connection successful. Your settings are accepted by the server.",
                ),
                Ok(Err(error)) => status.set_text(&format!("Couldn’t connect to IMAP: {error}")),
                Err(_) => status.set_text("The connection check stopped unexpectedly."),
            }
            button_for_async.set_sensitive(true);
        });
    });

    let state_for_save = state.clone();
    let original_for_save = original.clone();
    let fields_for_save = fields.clone();
    let window_for_save = window.clone();
    let status_for_save = status.clone();
    save.connect_clicked(move |button| {
        let updated = match fields_for_save.account(&original_for_save) {
            Ok(account) => account,
            Err(error) => {
                status_for_save.set_text(&error);
                return;
            }
        };
        let imap_secret = fields_for_save.incoming_secret.text().to_string();
        let smtp_secret = fields_for_save.outgoing_secret.text().to_string();
        let database = state_for_save.database.clone();
        let original_id = original_for_save.id;
        let email = updated.email.clone();
        let imap_method = updated.incoming.auth.clone();
        let smtp_method = updated.outgoing.auth.clone();
        button.set_sensitive(false);
        status_for_save.set_text("Saving account securely…");
        let button_for_async = button.clone();
        let status_for_async = status_for_save.clone();
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let result = if imap_secret.is_empty() {
                Ok(())
            } else {
                mail::credentials::store_auth_material(&email, "imap", &imap_method, &imap_secret)
                    .map_err(|error| error.to_string())
            }
            .and_then(|_| {
                if smtp_secret.is_empty() {
                    Ok(())
                } else {
                    mail::credentials::store_auth_material(
                        &email,
                        "smtp",
                        &smtp_method,
                        &smtp_secret,
                    )
                    .map_err(|error| error.to_string())
                }
            })
            .and_then(|_| {
                database
                    .save_account(&updated)
                    .map(|id| {
                        let mut updated = updated;
                        updated.id = Some(id);
                        updated
                    })
                    .map_err(|error| error.to_string())
            });
            let _ = sender.send_blocking(result);
        });
        let state = state_for_save.clone();
        let window = window_for_save.clone();
        glib::MainContext::default().spawn_local(async move {
            match receiver.recv().await {
                Ok(Ok(updated)) => {
                    if let Some(account_id) = original_id {
                        if let Some(stop) = state.monitor_stops.borrow_mut().remove(&account_id) {
                            stop.store(true, Ordering::Relaxed);
                        }
                        if let Some(stop) = state.outbox_stops.borrow_mut().remove(&account_id) {
                            stop.store(true, Ordering::Relaxed);
                        }
                    }
                    let monitor_account = updated.clone();
                    if let Some(account_id) = updated.id {
                        state
                            .accounts
                            .borrow_mut()
                            .retain(|stored| stored.id != Some(account_id));
                    }
                    state.accounts.borrow_mut().push(updated);
                    start_account_monitor(&state, monitor_account);
                    render_sidebar(&state);
                    window.close();
                    set_status(&state, "Account updated securely");
                }
                Ok(Err(error)) => {
                    button_for_async.set_sensitive(true);
                    status_for_async.set_text(&format!("Couldn’t save this account: {error}"));
                }
                Err(_) => {
                    button_for_async.set_sensitive(true);
                    status_for_async.set_text("The account update worker stopped unexpectedly.");
                }
            }
        });
    });

    window.present();
}

fn open_account_dialog(state: Rc<AppState>) {
    let (dialog_w, dialog_h) = dialog_default_size(&state.window, 560, 620);
    let compact = dialog_h < 560;
    let dialog = adw::Window::builder()
        .transient_for(&state.window)
        .modal(true)
        .title("Add email account")
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    dialog.add_css_class("mail-dialog");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let (h_margin, v_margin) = if compact { (18, 16) } else { (28, 24) };
    root.set_margin_start(h_margin);
    root.set_margin_end(h_margin);
    root.set_margin_top(v_margin);
    root.set_margin_bottom(v_margin);
    let title = gtk::Label::new(Some("Add email account"));
    title.set_xalign(0.0);
    title.add_css_class("mail-reader-subject");
    root.append(&title);
    let hint = gtk::Label::new(Some(
        "We’ll keep your password or access token in the system keyring. It will never be written to Omarchy Mail’s database.",
    ));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("mail-empty-body");
    hint.set_margin_top(6);
    hint.set_margin_bottom(if compact { 12 } else { 20 });
    root.append(&hint);

    let form = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let form_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&form)
        .build();
    root.append(&form_scroll);

    let email = gtk::Entry::builder()
        .placeholder_text("you@example.com")
        .hexpand(true)
        .build();
    let display_name = gtk::Entry::builder()
        .placeholder_text("Your name")
        .hexpand(true)
        .build();
    let password = gtk::Entry::builder()
        .placeholder_text("Password, app password, or OAuth2 token")
        .hexpand(true)
        .build();
    password.set_visibility(false);
    form.append(&form_row("Email address", &email));
    form.append(&form_row("Display name", &display_name));
    form.append(&form_row("Password / token", &password));

    let advanced = gtk::Expander::new(Some("Connection details"));
    advanced.set_margin_top(12);
    let details = gtk::Box::new(gtk::Orientation::Vertical, 8);
    details.set_margin_top(10);
    let incoming_host = gtk::Entry::builder()
        .text("imap.example.com")
        .hexpand(true)
        .build();
    let incoming_auth = gtk::DropDown::from_strings(&["Password", "OAuth2 access token"]);
    incoming_auth.set_selected(0);
    incoming_auth.connect_selected_notify({
        let password = password.clone();
        move |auth| {
            password.set_placeholder_text(Some(if auth.selected() == 1 {
                "Paste IMAP OAuth2 access token"
            } else {
                "Password or app password"
            }));
        }
    });
    let incoming_username = gtk::Entry::builder()
        .placeholder_text("IMAP username (defaults to email)")
        .hexpand(true)
        .build();
    let incoming_port = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
    incoming_port.set_value(993.0);
    let incoming_security = gtk::DropDown::from_strings(&["TLS", "STARTTLS", "None"]);
    incoming_security.set_selected(0);
    let outgoing_host = gtk::Entry::builder()
        .text("smtp.example.com")
        .hexpand(true)
        .build();
    let outgoing_auth = gtk::DropDown::from_strings(&["Password", "OAuth2 access token"]);
    outgoing_auth.set_selected(0);
    let outgoing_username = gtk::Entry::builder()
        .placeholder_text("SMTP username (defaults to email)")
        .hexpand(true)
        .build();
    let outgoing_port = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
    outgoing_port.set_value(465.0);
    let outgoing_security = gtk::DropDown::from_strings(&["TLS", "STARTTLS", "None"]);
    outgoing_security.set_selected(0);
    let outgoing_password = gtk::Entry::builder()
        .placeholder_text("Leave empty to reuse IMAP password")
        .hexpand(true)
        .build();
    outgoing_password.set_visibility(false);
    outgoing_auth.connect_selected_notify({
        let outgoing_password = outgoing_password.clone();
        move |auth| {
            outgoing_password.set_placeholder_text(Some(if auth.selected() == 1 {
                "Paste SMTP OAuth2 access token"
            } else {
                "Leave empty to reuse IMAP password"
            }));
        }
    });
    details.append(&form_row("IMAP authentication", &incoming_auth));
    details.append(&form_row("IMAP server", &incoming_host));
    details.append(&form_row("IMAP username", &incoming_username));
    details.append(&form_row("IMAP port", &incoming_port));
    details.append(&form_row("IMAP security", &incoming_security));
    details.append(&form_row("SMTP authentication", &outgoing_auth));
    details.append(&form_row("SMTP server", &outgoing_host));
    details.append(&form_row("SMTP username", &outgoing_username));
    details.append(&form_row("SMTP port", &outgoing_port));
    details.append(&form_row("SMTP security", &outgoing_security));
    details.append(&form_row("SMTP password / token", &outgoing_password));
    let note = gtk::Label::new(Some(
        "TLS is used by default. IMAP and SMTP usernames may differ. For Gmail or Microsoft accounts, choose OAuth2 above and authorize securely in your browser.",
    ));
    note.set_wrap(true);
    note.add_css_class("mail-empty-body");
    details.append(&note);
    advanced.set_child(Some(&details));
    form.append(&advanced);

    let oauth_button = gtk::Button::with_label("Authorize in browser…");
    oauth_button.set_halign(gtk::Align::Start);
    oauth_button.add_css_class("mail-secondary-button");
    oauth_button.set_margin_top(12);
    oauth_button.set_visible(false);
    form.append(&oauth_button);

    let oauth_button_for_imap = oauth_button.clone();
    let email_for_imap_oauth = email.clone();
    let outgoing_auth_for_imap_oauth = outgoing_auth.clone();
    incoming_auth.connect_selected_notify(move |auth| {
        update_oauth_button(
            &oauth_button_for_imap,
            email_for_imap_oauth.text().as_str(),
            auth,
            &outgoing_auth_for_imap_oauth,
        );
    });
    let oauth_button_for_smtp = oauth_button.clone();
    let email_for_smtp_oauth = email.clone();
    let incoming_auth_for_smtp_oauth = incoming_auth.clone();
    outgoing_auth.connect_selected_notify(move |auth| {
        update_oauth_button(
            &oauth_button_for_smtp,
            email_for_smtp_oauth.text().as_str(),
            &incoming_auth_for_smtp_oauth,
            auth,
        );
    });

    email.connect_changed({
        let incoming_host = incoming_host.clone();
        let incoming_port = incoming_port.clone();
        let outgoing_host = outgoing_host.clone();
        let outgoing_port = outgoing_port.clone();
        let outgoing_security = outgoing_security.clone();
        let incoming_username = incoming_username.clone();
        let outgoing_username = outgoing_username.clone();
        let oauth_button = oauth_button.clone();
        let incoming_auth = incoming_auth.clone();
        let outgoing_auth = outgoing_auth.clone();
        move |entry| {
            update_oauth_button(
                &oauth_button,
                entry.text().as_str(),
                &incoming_auth,
                &outgoing_auth,
            );
            if mail::valid_email(entry.text().as_str()) {
                let (imap_host, imap_port, smtp_host, smtp_port) =
                    mail::discover_servers(entry.text().as_str());
                incoming_host.set_text(&imap_host);
                incoming_port.set_value(imap_port as f64);
                outgoing_host.set_text(&smtp_host);
                outgoing_port.set_value(smtp_port as f64);
                outgoing_security.set_selected(if smtp_port == 587 { 1 } else { 0 });
                if incoming_username.text().is_empty() {
                    incoming_username.set_text(entry.text().as_str());
                }
                if outgoing_username.text().is_empty() {
                    outgoing_username.set_text(entry.text().as_str());
                }
            }
        }
    });

    let error = gtk::Label::new(None);
    error.set_xalign(0.0);
    error.set_wrap(true);
    error.add_css_class("mail-danger");
    error.set_margin_top(14);
    root.append(&error);

    let email_for_oauth = email.clone();
    let incoming_auth_for_oauth = incoming_auth.clone();
    let outgoing_auth_for_oauth = outgoing_auth.clone();
    let error_for_oauth = error.clone();
    oauth_button.connect_clicked(move |button| {
        let protocols = oauth_protocols(
            email_for_oauth.text().as_str(),
            &incoming_auth_for_oauth,
            &outgoing_auth_for_oauth,
        );
        start_oauth_authorization(
            email_for_oauth.text().trim().to_string(),
            protocols,
            button.clone(),
            error_for_oauth.clone(),
        );
    });

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.set_margin_top(20);
    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::with_label("Add account");
    save.add_css_class("mail-accent-button");
    actions.append(&cancel);
    actions.append(&save);
    root.append(&actions);
    dialog.set_content(Some(&root));

    let dialog_for_cancel = dialog.clone();
    cancel.connect_clicked(move |_| dialog_for_cancel.close());
    let state_for_save = state.clone();
    let dialog_for_save = dialog.clone();
    save.connect_clicked(move |button| {
        let address = email.text().trim().to_string();
        if !mail::valid_email(&address) {
            error.set_text("Enter a valid email address.");
            return;
        }
        let secret = password.text().to_string();
        let auth_method_for_index = |index| {
            if index == 1 {
                AuthMethod::OAuth2
            } else {
                AuthMethod::Password
            }
        };
        let incoming_auth_method = auth_method_for_index(incoming_auth.selected());
        let outgoing_auth_method = auth_method_for_index(outgoing_auth.selected());
        if incoming_auth_method == AuthMethod::Password && secret.is_empty() {
            error.set_text("Enter your password or app password.");
            return;
        }
        if outgoing_auth_method == AuthMethod::Password
            && incoming_auth_method == AuthMethod::OAuth2
            && outgoing_password.text().is_empty()
        {
            error.set_text(
                "Enter an SMTP password when IMAP uses OAuth2, or choose OAuth2 for SMTP too.",
            );
            return;
        }
        let name = if display_name.text().trim().is_empty() {
            address.split('@').next().unwrap_or("Account").to_string()
        } else {
            display_name.text().trim().to_string()
        };
        let incoming_login = if incoming_username.text().trim().is_empty() {
            address.clone()
        } else {
            incoming_username.text().trim().to_string()
        };
        let outgoing_login = if outgoing_username.text().trim().is_empty() {
            address.clone()
        } else {
            outgoing_username.text().trim().to_string()
        };
        let outgoing_secret = if outgoing_password.text().is_empty() {
            if outgoing_auth_method == AuthMethod::Password {
                secret.clone()
            } else {
                String::new()
            }
        } else {
            outgoing_password.text().to_string()
        };
        let security_for_index = |index| match index {
            1 => SecurityMode::StartTls,
            2 => SecurityMode::None,
            _ => SecurityMode::Tls,
        };
        let mut account = Account::new(&address, name);
        account.incoming = ServerConfig {
            hostname: incoming_host.text().trim().to_string(),
            port: incoming_port.value_as_int().max(1) as u16,
            security: security_for_index(incoming_security.selected()),
            username: incoming_login.clone(),
            auth: incoming_auth_method,
        };
        account.outgoing = ServerConfig {
            hostname: outgoing_host.text().trim().to_string(),
            port: outgoing_port.value_as_int().max(1) as u16,
            security: security_for_index(outgoing_security.selected()),
            username: outgoing_login.clone(),
            auth: outgoing_auth_method,
        };
        button.set_sensitive(false);
        error.set_text("Saving securely…");
        let button_for_async = button.clone();
        let error_for_async = error.clone();

        let database = state_for_save.database.clone();
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let result = if secret.is_empty() {
                Ok(())
            } else {
                mail::credentials::store_auth_material(
                    &address,
                    "imap",
                    &account.incoming.auth,
                    &secret,
                )
                .map_err(|error| error.to_string())
            }
            .and_then(|_| {
                if outgoing_secret.is_empty() {
                    Ok(())
                } else {
                    mail::credentials::store_auth_material(
                        &address,
                        "smtp",
                        &account.outgoing.auth,
                        &outgoing_secret,
                    )
                    .map_err(|error| error.to_string())
                }
            })
            .and_then(|_| {
                database
                    .save_account(&account)
                    .map_err(|error| error.to_string())
                    .map(|id| {
                        let mut account = account;
                        account.id = Some(id);
                        account
                    })
            });
            let _ = sender.send_blocking(result);
        });

        let state = state_for_save.clone();
        let dialog = dialog_for_save.clone();
        glib::MainContext::default().spawn_local(async move {
            match receiver.recv().await {
                Ok(Ok(account)) => {
                    let monitor_account = account.clone();
                    state.accounts.borrow_mut().push(account);
                    start_account_monitor(&state, monitor_account);
                    dialog.close();
                    render_sidebar(&state);
                    render_reader(&state, None);
                    set_status(&state, "Account added securely");
                }
                Ok(Err(message)) => {
                    button_for_async.set_sensitive(true);
                    error_for_async.set_text(&format!("Couldn’t add this account: {message}"));
                }
                Err(_) => {
                    button_for_async.set_sensitive(true);
                    error_for_async.set_text("The account setup worker stopped unexpectedly.");
                }
            }
        });
    });

    dialog.present();
}

fn mark_settings_dirty(session: &Rc<SettingsSession>, save_button: &gtk::Button) {
    session.dirty.set(true);
    save_button.set_sensitive(true);
}

fn restore_settings_session(state: &Rc<AppState>, session: &SettingsSession) {
    state
        .preferences
        .replace(session.original_preferences.clone());
    for account in state.accounts.borrow_mut().iter_mut() {
        if let Some(notify) = account
            .id
            .and_then(|id| session.original_account_notifications.get(&id))
        {
            account.notify = *notify;
        }
    }
    session.dirty.set(false);
}

fn save_settings_session(
    state: Rc<AppState>,
    session: Rc<SettingsSession>,
    settings_window: adw::Window,
    save_button: gtk::Button,
    status: gtk::Label,
    continuation: Option<SettingsContinuation>,
) {
    if !session.dirty.get() {
        settings_window.close();
        if let Some(continuation) = continuation {
            continuation();
        }
        return;
    }

    save_button.set_sensitive(false);
    status.set_text("Saving settings…");
    let preferences = state.preferences.borrow().clone();
    let accounts = state.accounts.borrow().clone();
    let database = state.database.clone();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = preferences::save(&preferences)
            .map_err(|error| format!("preferences: {error}"))
            .and_then(|_| {
                accounts.iter().try_for_each(|account| {
                    database
                        .save_account(account)
                        .map(|_| ())
                        .map_err(|error| format!("account {}: {error}", account.email))
                })
            });
        let _ = sender.send_blocking(result);
    });

    let state_for_result = state.clone();
    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(Ok(())) => {
                session.dirty.set(false);
                save_button.set_sensitive(false);
                status.set_text("Settings saved");
                settings_window.close();
                set_status(&state_for_result, "Settings saved");
                start_calendar_sync(state_for_result.clone());
                if let Some(continuation) = continuation {
                    continuation();
                }
            }
            Ok(Err(error)) => {
                save_button.set_sensitive(true);
                status.set_text(&format!("Couldn’t save settings: {error}"));
            }
            Err(_) => {
                save_button.set_sensitive(true);
                status.set_text("The settings worker stopped unexpectedly.");
            }
        }
    });
}

fn open_unsaved_settings_warning(
    state: Rc<AppState>,
    settings_window: adw::Window,
    session: Rc<SettingsSession>,
    save_button: gtk::Button,
    status: gtk::Label,
    continuation: Option<SettingsContinuation>,
) {
    if session.warning_open.replace(true) {
        return;
    }

    let (dialog_w, dialog_h) = dialog_default_size(&settings_window, 420, 220);
    let warning = adw::Window::builder()
        .transient_for(&settings_window)
        .modal(true)
        .title("Unsaved changes")
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    warning.add_css_class("mail-settings-confirmation");

    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_start(24);
    content.set_margin_end(24);
    content.set_margin_top(24);
    content.set_margin_bottom(20);
    let title = gtk::Label::new(Some("Save changes to settings?"));
    title.set_xalign(0.0);
    title.add_css_class("mail-empty-title");
    content.append(&title);
    let body = gtk::Label::new(Some("You have settings that haven’t been saved yet."));
    body.set_xalign(0.0);
    body.set_wrap(true);
    body.add_css_class("mail-empty-body");
    content.append(&body);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.add_css_class("mail-settings-confirmation-actions");
    let cancel = gtk::Button::with_label("Cancel");
    cancel.add_css_class("mail-secondary-button");
    let discard = gtk::Button::with_label("Don’t Save");
    discard.add_css_class("mail-secondary-button");
    let save = gtk::Button::with_label("Save");
    save.add_css_class("mail-accent-button");
    actions.append(&cancel);
    actions.append(&discard);
    actions.append(&save);
    content.append(&actions);
    warning.set_content(Some(&content));

    let session_for_close = session.clone();
    warning.connect_close_request(move |_| {
        session_for_close.warning_open.set(false);
        glib::Propagation::Proceed
    });

    let warning_for_cancel = warning.clone();
    cancel.connect_clicked(move |_| warning_for_cancel.close());

    let state_for_discard = state.clone();
    let settings_window_for_discard = settings_window.clone();
    let session_for_discard = session.clone();
    let warning_for_discard = warning.clone();
    let continuation_for_discard = continuation.clone();
    discard.connect_clicked(move |_| {
        restore_settings_session(&state_for_discard, &session_for_discard);
        warning_for_discard.close();
        settings_window_for_discard.close();
        if let Some(continuation) = continuation_for_discard.clone() {
            continuation();
        }
    });

    let state_for_save = state.clone();
    let settings_window_for_save = settings_window.clone();
    let session_for_save = session.clone();
    let save_button_for_save = save_button.clone();
    let status_for_save = status.clone();
    let warning_for_save = warning.clone();
    save.connect_clicked(move |_| {
        warning_for_save.close();
        save_settings_session(
            state_for_save.clone(),
            session_for_save.clone(),
            settings_window_for_save.clone(),
            save_button_for_save.clone(),
            status_for_save.clone(),
            continuation.clone(),
        );
    });

    let warning_for_escape = warning.clone();
    let key_controller = gtk::EventControllerKey::new();
    key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            warning_for_escape.close();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    warning.add_controller(key_controller);
    warning.present();
}

fn render_subscription_settings(
    list: &gtk::Box,
    state: Rc<AppState>,
    session: Rc<SettingsSession>,
    save: gtk::Button,
) {
    clear(list);
    for feed in state.preferences.borrow().calendar_subscriptions.clone() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let show = gtk::CheckButton::with_label(&format!("◆ {}", feed.name));
        show.set_active(feed.visible);
        show.set_hexpand(true);
        let url = feed.url.clone();
        let state_for_show = state.clone();
        let session_for_show = session.clone();
        let save_for_show = save.clone();
        show.connect_toggled(move |button| {
            if let Some(feed) = state_for_show
                .preferences
                .borrow_mut()
                .calendar_subscriptions
                .iter_mut()
                .find(|feed| feed.url == url)
            {
                feed.visible = button.is_active();
            }
            mark_settings_dirty(&session_for_show, &save_for_show);
        });
        row.append(&show);
        let remove = gtk::Button::with_label("Remove");
        remove.set_tooltip_text(Some(
            "Remove this subscription from Omarchy Mail only. Save Changes to confirm.",
        ));
        let state = state.clone();
        let session = session.clone();
        let save = save.clone();
        let list_for_remove = list.clone();
        remove.connect_clicked(move |_| {
            state
                .preferences
                .borrow_mut()
                .calendar_subscriptions
                .retain(|item| item.url != feed.url);
            mark_settings_dirty(&session, &save);
            render_subscription_settings(
                &list_for_remove,
                state.clone(),
                session.clone(),
                save.clone(),
            );
        });
        row.append(&remove);
        list.append(&row);
    }
}

fn build_subscription_settings(
    state: Rc<AppState>,
    session: Rc<SettingsSession>,
    save: gtk::Button,
) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let title = gtk::Label::new(Some("Calendars to display"));
    title.set_xalign(0.0);
    title.add_css_class("mail-section-label");
    page.append(&title);
    let personal = gtk::CheckButton::with_label("● Show personal calendars (iCloud / Google)");
    personal.set_active(state.preferences.borrow().show_personal_calendar);
    let personal_state = state.clone();
    let personal_session = session.clone();
    let personal_save = save.clone();
    personal.connect_toggled(move |button| {
        personal_state
            .preferences
            .borrow_mut()
            .show_personal_calendar = button.is_active();
        mark_settings_dirty(&personal_session, &personal_save);
    });
    page.append(&personal);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    render_subscription_settings(&list, state.clone(), session.clone(), save.clone());
    page.append(&list);
    let help = gtk::Label::new(Some(
        "Subscriptions appear alongside your own events. They are read-only, refresh every five minutes while open, and stay cached offline. Add the same link on other devices; feeds are not uploaded to iCloud. Save Changes to keep visibility or subscription changes.",
    ));
    help.set_wrap(true);
    help.set_xalign(0.0);
    page.append(&help);
    let (name_row, name) = planner_entry("Subscription name", "");
    let (url_row, url) = planner_entry("Calendar URL (webcal:// or https://)", "");
    page.append(&name_row);
    page.append(&url_row);
    let add = gtk::Button::with_label("Add subscription");
    page.append(&add);
    let status = gtk::Label::new(None);
    status.set_wrap(true);
    status.set_xalign(0.0);
    page.append(&status);
    add.connect_clicked(move |button| {
        let label = name.text().trim().to_string();
        if label.is_empty() {
            status.set_text("Give the subscription a name.");
            return;
        }
        let address = match crate::subscriptions::normalize_url(url.text().as_str()) {
            Ok(url) => url,
            Err(error) => {
                status.set_text(&error);
                return;
            }
        };
        if state
            .preferences
            .borrow()
            .calendar_subscriptions
            .iter()
            .any(|feed| feed.url == address)
        {
            status.set_text("This subscription has already been added.");
            return;
        }
        let feed = crate::subscriptions::Subscription {
            name: label,
            url: address,
            visible: true,
        };
        button.set_sensitive(false);
        status.set_text("Checking and downloading calendar…");
        let (sender, receiver) = async_channel::bounded(1);
        let feed_for_worker = feed.clone();
        std::thread::spawn(move || {
            let _ = sender.send_blocking(crate::subscriptions::refresh(&feed_for_worker));
        });
        let state = state.clone();
        let session = session.clone();
        let save = save.clone();
        let status = status.clone();
        let button = button.clone();
        let list = list.clone();
        let name = name.clone();
        let url = url.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = receiver.recv().await;
            button.set_sensitive(true);
            if list.root().is_none() {
                return;
            }
            match result {
                Ok(Ok(count)) => {
                    state
                        .preferences
                        .borrow_mut()
                        .calendar_subscriptions
                        .push(feed);
                    mark_settings_dirty(&session, &save);
                    render_subscription_settings(&list, state, session, save);
                    name.set_text("");
                    url.set_text("");
                    status.set_text(&format!(
                        "Downloaded {count} events. Save Changes to keep this subscription."
                    ));
                }
                Ok(Err(error)) => status.set_text(&error),
                Err(_) => status.set_text("Subscription check stopped. Try again."),
            }
        });
    });
    page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    page
}

fn build_icloud_settings(
    state: Rc<AppState>,
    session: Rc<SettingsSession>,
    save: gtk::Button,
) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&build_subscription_settings(
        state.clone(),
        session.clone(),
        save.clone(),
    ));
    let help = gtk::Label::new(Some(
        "Connect iCloud Calendar with your Apple Account and an app-specific password. Events sync every five minutes while the app is open. Recurring events are shown from one year ago to two years ahead. Todos remain local.",
    ));
    help.set_wrap(true);
    help.set_xalign(0.0);
    page.append(&help);
    let link = gtk::LinkButton::with_label(
        "https://support.apple.com/en-gb/102654",
        "How to create an app-specific password",
    );
    link.set_halign(gtk::Align::Start);
    page.append(&link);
    let configured = state.preferences.borrow().icloud_calendar.clone();
    let (email_row, email) = planner_entry(
        "Apple Account email",
        configured
            .as_ref()
            .map(|a| a.username.as_str())
            .unwrap_or(""),
    );
    page.append(&email_row);
    let password = gtk::PasswordEntry::new();
    password.set_placeholder_text(Some(if configured.is_some() {
        "Password saved in keyring — leave blank to keep it"
    } else {
        "App-specific password"
    }));
    password.set_show_peek_icon(true);
    page.append(&password);
    let upload = gtk::CheckButton::with_label("Also upload my existing local calendar events");
    page.append(&upload);
    let status = gtk::Label::new(Some(
        &configured
            .as_ref()
            .map(|a| {
                format!(
                    "Connected: {}. Use Save Changes after changing the calendar.",
                    a.calendar_name
                )
            })
            .unwrap_or("Not connected".into()),
    ));
    status.set_wrap(true);
    status.set_xalign(0.0);
    page.append(&status);
    let results = gtk::Box::new(gtk::Orientation::Vertical, 8);
    if let Some(account) = configured.as_ref() {
        let saved_calendar = gtk::DropDown::from_strings(&[account.calendar_name.as_str()]);
        saved_calendar.set_tooltip_text(Some(
            "Saved calendar. Refresh the list below to choose another.",
        ));
        results.append(&saved_calendar);
    }
    page.append(&results);
    let find = gtk::Button::with_label(if configured.is_some() {
        "Refresh calendar list"
    } else {
        "Find iCloud calendars"
    });
    page.append(&find);
    let disconnect = gtk::Button::with_label("Disconnect calendar");
    page.append(&disconnect);
    let disconnect_state = state.clone();
    let disconnect_session = session.clone();
    let disconnect_save = save.clone();
    let disconnect_status = status.clone();
    disconnect.connect_clicked(move |_| {
        disconnect_state.preferences.borrow_mut().icloud_calendar = None;
        mark_settings_dirty(&disconnect_session, &disconnect_save);
        disconnect_status.set_text("Disconnected. After Save Changes, this calendar’s events are removed from this computer (not from iCloud).");
    });
    find.connect_clicked(move |button| {
        if state.calendar_sync_busy.get() { status.set_text("Wait for the current sync to finish."); return; }
        let username = email.text().trim().to_string();
        let secret = password.text().to_string();
        if username.is_empty() { status.set_text("Enter your Apple Account email."); return; }
        button.set_sensitive(false);
        status.set_text("Finding iCloud calendars…");
        let (sender, receiver) = async_channel::bounded(1);
        let user_for_worker = username.clone();
        std::thread::spawn(move || {
            let secret = if secret.is_empty() {
                mail::credentials::load_password(&user_for_worker,"icloud-calendar")
                    .map_err(|_| "No saved password for this account. Enter an app-specific password.".to_string())
            } else { Ok(secret) };
            let result = secret.and_then(|secret| crate::icloud::discover(&user_for_worker, &secret).and_then(|calendars| {
                mail::credentials::store_password(&user_for_worker,"icloud-calendar", &secret)
                    .map_err(|_| "Could not save the password in the system keyring.".to_string())?;
                Ok(calendars)
            }));
            let _ = sender.send_blocking(result);
        });
        let state = state.clone(); let session = session.clone(); let save = save.clone();
        let status = status.clone(); let results = results.clone(); let button = button.clone();
        let password = password.clone();
        let include_existing = upload.is_active();
        glib::MainContext::default().spawn_local(async move {
            let found = receiver.recv().await;
            button.set_sensitive(true);
            if results.root().is_none() { return; }
            match found {
                Ok(Ok(calendars)) => {
                    password.set_text("");
                    clear(&results);
                    let names = calendars.iter().map(|c| c.name.as_str()).collect::<Vec<_>>();
                    let dropdown = gtk::DropDown::from_strings(&names);
                    let old = state.preferences.borrow().icloud_calendar.clone();
                    let selected = old.as_ref().and_then(|account| calendars.iter().position(|calendar| calendar.url == account.calendar_url)).unwrap_or(0) as u32;
                    dropdown.set_selected(selected);
                    let cutoff = if include_existing { 0 } else {
                        state.database.list_calendar_events().unwrap_or_default().iter().map(|e|e.id).max().unwrap_or(0)
                    };
                    let namespace = old.as_ref().map(|a|a.namespace.clone()).unwrap_or_else(||glib::uuid_string_random().to_string());
                    let calendars = Rc::new(calendars);
                    let configure = Rc::new(move |index: u32| {
                        if let Some(calendar) = calendars.get(index as usize) {
                            state.preferences.borrow_mut().icloud_calendar = Some(crate::icloud::CalendarAccount {
                                username: username.clone(), calendar_url: calendar.url.clone(), calendar_name: calendar.name.clone(),
                                namespace: namespace.clone(), upload_after: old.as_ref().filter(|a| a.username == username && a.calendar_url == calendar.url)
                                    .map(|a|if include_existing { 0 } else { a.upload_after }).unwrap_or(cutoff),
                            });
                            mark_settings_dirty(&session,&save);
                        }
                    });
                    configure(selected);
                    dropdown.connect_selected_notify(move |d| configure(d.selected()));
                    results.append(&dropdown);
                    status.set_text("Choose a calendar, then Save Changes. Imported events can be edited in Apple Calendar; new Omarchy events upload here.");
                }
                Ok(Err(error)) => status.set_text(&error),
                Err(_) => status.set_text("Calendar connection stopped."),
            }
        });
    });
    page
}

fn build_new_event_calendar_setting(
    state: Rc<AppState>,
    session: Rc<SettingsSession>,
    save: gtk::Button,
) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.set_margin_top(6);
    let label = gtk::Label::new(Some("New events upload to"));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    row.append(&label);
    let choices = ["Automatic (iCloud first)", "iCloud", "Google"];
    let dropdown = gtk::DropDown::from_strings(&choices);
    dropdown.set_tooltip_text(Some(
        "When both iCloud and Google are connected, events you create in Omarchy Mail upload to one of them only.",
    ));
    dropdown.set_selected(
        match state.preferences.borrow().new_event_calendar.as_deref() {
            Some("icloud") => 1,
            Some("google") => 2,
            _ => 0,
        },
    );
    dropdown.connect_selected_notify(move |dropdown| {
        state.preferences.borrow_mut().new_event_calendar = match dropdown.selected() {
            1 => Some("icloud".into()),
            2 => Some("google".into()),
            _ => None,
        };
        mark_settings_dirty(&session, &save);
    });
    row.append(&dropdown);
    row
}

fn build_google_calendar_settings(
    state: Rc<AppState>,
    session: Rc<SettingsSession>,
    save: gtk::Button,
) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let title = gtk::Label::new(Some("Google Calendar"));
    title.set_xalign(0.0);
    title.add_css_class("mail-section-label");
    page.append(&title);
    let help = gtk::Label::new(Some(
        "Sign in with Google in your browser to sync a Google calendar. This uses the Google OAuth client from ~/.config/omarchy-mail/oauth.json; enable the Google Calendar API for that client in Google Cloud Console. The sign-in is kept in the system keyring.",
    ));
    help.set_wrap(true);
    help.set_xalign(0.0);
    page.append(&help);
    let configured = state.preferences.borrow().google_calendar.clone();
    let (email_row, email) = planner_entry(
        "Google account email",
        configured.as_ref().map(|a| a.email.as_str()).unwrap_or(""),
    );
    page.append(&email_row);
    let upload = gtk::CheckButton::with_label("Also upload my existing local calendar events");
    page.append(&upload);
    let status = gtk::Label::new(Some(
        &configured
            .as_ref()
            .map(|a| format!("Connected: {} ({})", a.calendar_name, a.email))
            .unwrap_or("Not connected".into()),
    ));
    status.set_wrap(true);
    status.set_xalign(0.0);
    page.append(&status);
    let results = gtk::Box::new(gtk::Orientation::Vertical, 8);
    if let Some(account) = configured.as_ref() {
        let saved = gtk::DropDown::from_strings(&[account.calendar_name.as_str()]);
        saved.set_tooltip_text(Some("Saved calendar. Refresh the list to choose another."));
        results.append(&saved);
    }
    page.append(&results);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let sign_in = gtk::Button::with_label("Sign in with Google…");
    sign_in.add_css_class("mail-accent-button");
    let refresh = gtk::Button::with_label("Refresh calendar list");
    refresh.set_visible(configured.is_some());
    let disconnect = gtk::Button::with_label("Disconnect Google Calendar");
    disconnect.set_visible(configured.is_some());
    buttons.append(&sign_in);
    buttons.append(&refresh);
    buttons.append(&disconnect);
    page.append(&buttons);

    {
        let state = state.clone();
        let session = session.clone();
        let save = save.clone();
        let status = status.clone();
        disconnect.connect_clicked(move |_| {
            state.preferences.borrow_mut().google_calendar = None;
            mark_settings_dirty(&session, &save);
            status.set_text(
                "Disconnected. After Save Changes, this calendar’s events are removed from this computer (not from Google).",
            );
        });
    }

    // Shared continuation: discover calendars with a token, then offer a picker.
    let discover: Rc<dyn Fn(gtk::Button, String, Option<mail::oauth::AuthorizationRequest>)> = {
        let state = state.clone();
        let status = status.clone();
        let results = results.clone();
        let upload = upload.clone();
        Rc::new(move |button, account_email, authorization| {
            button.set_sensitive(false);
            let (sender, receiver) = async_channel::bounded(1);
            let email_for_worker = account_email.clone();
            std::thread::spawn(move || {
                let token = match authorization {
                    Some(request) => mail::oauth::complete(request)
                        .map_err(|error| format!("Google sign-in failed: {error}"))
                        .and_then(|tokens| {
                            if tokens.refresh_token.is_none() {
                                return Err("Google did not grant offline access. Remove Omarchy Mail from your Google account’s third-party access and sign in again.".to_string());
                            }
                            crate::google_calendar::store_tokens(&email_for_worker, &tokens)?;
                            Ok(tokens.access_token)
                        }),
                    None => crate::google_calendar::access_token(&email_for_worker),
                };
                let _ = sender.send_blocking(
                    token.and_then(|token| crate::google_calendar::discover(&token)),
                );
            });
            let state = state.clone();
            let session = session.clone();
            let save = save.clone();
            let status = status.clone();
            let results = results.clone();
            let include_existing = upload.is_active();
            glib::MainContext::default().spawn_local(async move {
                let found = receiver.recv().await;
                button.set_sensitive(true);
                if results.root().is_none() {
                    return;
                }
                match found {
                    Ok(Ok(calendars)) => {
                        clear(&results);
                        let names = calendars
                            .iter()
                            .map(|c| c.name.as_str())
                            .collect::<Vec<_>>();
                        let dropdown = gtk::DropDown::from_strings(&names);
                        let old = state.preferences.borrow().google_calendar.clone();
                        let selected = old
                            .as_ref()
                            .and_then(|a| calendars.iter().position(|c| c.url == a.calendar_id))
                            .unwrap_or(0) as u32;
                        dropdown.set_selected(selected);
                        let cutoff = if include_existing {
                            0
                        } else {
                            state
                                .database
                                .list_calendar_events()
                                .unwrap_or_default()
                                .iter()
                                .map(|e| e.id)
                                .max()
                                .unwrap_or(0)
                        };
                        let namespace = old
                            .as_ref()
                            .map(|a| a.namespace.clone())
                            .unwrap_or_else(|| glib::uuid_string_random().to_string());
                        let calendars = Rc::new(calendars);
                        let configure = Rc::new(move |index: u32| {
                            let Some(calendar) = calendars.get(index as usize) else {
                                return;
                            };
                            let upload_after = old
                                .as_ref()
                                .filter(|a| {
                                    a.email == account_email && a.calendar_id == calendar.url
                                })
                                .map(|a| if include_existing { 0 } else { a.upload_after })
                                .unwrap_or(cutoff);
                            state.preferences.borrow_mut().google_calendar =
                                Some(crate::google_calendar::GoogleCalendarAccount {
                                    email: account_email.clone(),
                                    calendar_id: calendar.url.clone(),
                                    calendar_name: calendar.name.clone(),
                                    namespace: namespace.clone(),
                                    upload_after,
                                });
                            mark_settings_dirty(&session, &save);
                        });
                        configure(selected);
                        dropdown.connect_selected_notify(move |d| configure(d.selected()));
                        results.append(&dropdown);
                        status.set_text("Choose a Google calendar, then Save Changes.");
                    }
                    Ok(Err(error)) => status.set_text(&error),
                    Err(_) => status.set_text("Google Calendar connection stopped."),
                }
            });
        })
    };

    {
        let discover = discover.clone();
        let email = email.clone();
        let status = status.clone();
        sign_in.connect_clicked(move |button| {
            let account_email = email.text().trim().to_string();
            if !account_email.contains('@') {
                status.set_text("Enter your Google account email.");
                return;
            }
            let request = match mail::oauth::begin_with_scope(
                mail::oauth::Provider::Google,
                mail::oauth::GOOGLE_CALENDAR_SCOPE,
                &account_email,
                true,
            ) {
                Ok(request) => request,
                Err(error) => {
                    status.set_text(&error.to_string());
                    return;
                }
            };
            if let Err(error) = gio::AppInfo::launch_default_for_uri(
                &request.authorization_url,
                None::<&gio::AppLaunchContext>,
            ) {
                status.set_text(&format!("Couldn’t open the browser: {error}"));
                return;
            }
            status.set_text("Waiting for Google sign-in in your browser…");
            discover(button.clone(), account_email, Some(request));
        });
    }
    refresh.connect_clicked(move |button| {
        let account_email = email.text().trim().to_string();
        status.set_text("Finding Google calendars…");
        discover(button.clone(), account_email, None);
    });
    page
}

fn backup_section_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class("mail-section-label");
    label
}

fn backup_help(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_wrap(true);
    label.set_xalign(0.0);
    label.add_css_class("mail-empty-body");
    label
}

fn backup_passphrase(placeholder: &str) -> gtk::PasswordEntry {
    let entry = gtk::PasswordEntry::new();
    entry.set_placeholder_text(Some(placeholder));
    entry.set_show_peek_icon(true);
    entry
}

/// Restarts the app after a restore was staged. The relaunch waits for this
/// process to exit so the single-instance check cannot hand off to it.
fn restart_application(state: &AppState) {
    let pid = std::process::id().to_string();
    if let Ok(executable) = std::env::current_exe() {
        let _ = std::process::Command::new("sh")
            .args([
                "-c",
                "while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; exec \"$2\"",
                "omarchy-mail-restart",
                &pid,
            ])
            .arg(executable)
            .stdin(std::process::Stdio::null())
            .spawn();
    }
    if let Some(application) = state.window.application() {
        application.quit();
    }
}

fn build_backup_settings(state: Rc<AppState>, parent: adw::Window) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&backup_section_label("Create a backup"));
    page.append(&backup_help(
        "Saves accounts, settings, cached mail, drafts, the Outbox, calendar events, todos, and subscriptions into one encrypted file. It can be restored into another Omarchy Mail installation. The passphrase cannot be recovered — keep it somewhere safe.",
    ));
    let include_secrets = gtk::CheckButton::with_label(
        "Include passwords and sign-in tokens (no need to sign in again)",
    );
    include_secrets.set_active(true);
    page.append(&include_secrets);
    let passphrase = backup_passphrase("Passphrase (at least 8 characters)");
    let confirm = backup_passphrase("Repeat passphrase");
    page.append(&passphrase);
    page.append(&confirm);
    let create = gtk::Button::with_label("Create backup…");
    create.add_css_class("mail-accent-button");
    create.set_halign(gtk::Align::Start);
    page.append(&create);
    let create_status = backup_help("");
    page.append(&create_status);

    {
        let state = state.clone();
        let parent = parent.clone();
        create.connect_clicked(move |button| {
            let secret = passphrase.text().to_string();
            if secret.chars().count() < 8 {
                create_status.set_text("Use a passphrase of at least 8 characters.");
                return;
            }
            if secret != confirm.text().as_str() {
                create_status.set_text("The passphrases do not match.");
                return;
            }
            let name = format!(
                "omarchy-mail-{}.{}",
                Local::now().format("%Y-%m-%d"),
                crate::backup::EXTENSION
            );
            let dialog = gtk::FileDialog::builder()
                .title("Save backup")
                .accept_label("Save")
                .initial_name(&name)
                .build();
            let state = state.clone();
            let button = button.clone();
            let status = create_status.clone();
            let passphrase = passphrase.clone();
            let confirm = confirm.clone();
            let include = include_secrets.is_active();
            dialog.save(Some(&parent), None::<&gio::Cancellable>, move |result| {
                let Ok(file) = result else { return };
                let Some(destination) = file.path() else {
                    status.set_text("That destination is not available locally.");
                    return;
                };
                button.set_sensitive(false);
                status.set_text(
                    "Creating encrypted backup… this can take a minute for a large mailbox.",
                );
                let database = state.database.clone();
                let preferences = state.preferences.borrow().clone();
                let (sender, receiver) = async_channel::bounded(1);
                std::thread::spawn(move || {
                    let secrets = if include {
                        crate::backup::collect_secrets(&database, &preferences)
                    } else {
                        Vec::new()
                    };
                    let result = crate::backup::create_backup(
                        &crate::backup::Locations::current(),
                        &destination,
                        &secret,
                        &secrets,
                        include,
                    )
                    .map(|manifest| (manifest, destination, secrets.len()))
                    .map_err(|error| error.to_string());
                    let _ = sender.send_blocking(result);
                });
                glib::MainContext::default().spawn_local(async move {
                    button.set_sensitive(true);
                    match receiver.recv().await {
                        Ok(Ok((manifest, path, secrets))) => {
                            passphrase.set_text("");
                            confirm.set_text("");
                            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                            status.set_text(&format!(
                                "Backup saved to {} ({:.1} MB, {} account(s){}).",
                                path.display(),
                                size as f64 / 1_048_576.0,
                                manifest.accounts.len(),
                                if include {
                                    format!(", {secrets} saved credential(s)")
                                } else {
                                    String::new()
                                }
                            ));
                        }
                        Ok(Err(error)) => status.set_text(&format!("Backup failed: {error}")),
                        Err(_) => status.set_text("The backup worker stopped unexpectedly."),
                    }
                });
            });
        });
    }

    page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    page.append(&backup_section_label("Restore from a backup"));
    page.append(&backup_help(
        "Replaces this installation’s accounts, settings, and cached data with the backup. Your current data is kept in ~/.local/share/omarchy-mail-recovery/. The restore finishes when Omarchy Mail restarts.",
    ));
    let chosen: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    let file_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let choose = gtk::Button::with_label("Choose backup file…");
    let file_label = gtk::Label::new(Some("No file chosen"));
    file_label.set_xalign(0.0);
    file_label.set_hexpand(true);
    file_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    file_row.append(&choose);
    file_row.append(&file_label);
    page.append(&file_row);
    let restore_passphrase = backup_passphrase("Backup passphrase");
    page.append(&restore_passphrase);
    let restore = gtk::Button::with_label("Restore…");
    restore.add_css_class("mail-secondary-button");
    restore.set_halign(gtk::Align::Start);
    page.append(&restore);
    let restart = gtk::Button::with_label("Restart now to finish restoring");
    restart.add_css_class("mail-accent-button");
    restart.set_halign(gtk::Align::Start);
    restart.set_visible(false);
    page.append(&restart);
    let restore_status = backup_help("");
    page.append(&restore_status);

    {
        let parent = parent.clone();
        let chosen = chosen.clone();
        choose.connect_clicked(move |_| {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Omarchy Mail backups"));
            filter.add_pattern(&format!("*.{}", crate::backup::EXTENSION));
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dialog = gtk::FileDialog::builder()
                .title("Choose a backup")
                .accept_label("Choose")
                .filters(&filters)
                .build();
            let chosen = chosen.clone();
            let file_label = file_label.clone();
            dialog.open(Some(&parent), None::<&gio::Cancellable>, move |result| {
                if let Ok(file) = result
                    && let Some(path) = file.path()
                {
                    file_label.set_text(&path.display().to_string());
                    *chosen.borrow_mut() = Some(path);
                }
            });
        });
    }
    {
        let state = state.clone();
        restart.connect_clicked(move |_| restart_application(&state));
    }
    restore.connect_clicked(move |button| {
        let Some(path) = chosen.borrow().clone() else {
            restore_status.set_text("Choose a backup file first.");
            return;
        };
        let secret = restore_passphrase.text().to_string();
        if secret.is_empty() {
            restore_status.set_text("Enter the backup passphrase.");
            return;
        }
        if state.demo_mode {
            restore_status.set_text("Restore is unavailable in demo mode.");
            return;
        }
        button.set_sensitive(false);
        restore_status.set_text("Decrypting and checking the backup…");
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let result = crate::backup::stage_restore(
                &crate::backup::Locations::current(),
                &path,
                &secret,
            )
            .map_err(|error| error.to_string())
            .map(|staged| {
                // Secrets go straight from memory into the keyring.
                let keyring = crate::backup::store_secrets(&staged.secrets).err();
                (staged.manifest, staged.secrets.len(), keyring)
            });
            let _ = sender.send_blocking(result);
        });
        let button = button.clone();
        let status = restore_status.clone();
        let passphrase = restore_passphrase.clone();
        let restart = restart.clone();
        glib::MainContext::default().spawn_local(async move {
            button.set_sensitive(true);
            match receiver.recv().await {
                Ok(Ok((manifest, secrets, keyring_error))) => {
                    passphrase.set_text("");
                    let mut text = format!(
                        "Backup from {} verified: {} account(s){}. Restart to finish restoring; until then nothing has changed.",
                        manifest.created_at.get(..10).unwrap_or(&manifest.created_at),
                        manifest.accounts.len(),
                        if secrets > 0 { format!(", {secrets} credential(s) saved to the keyring") } else { String::new() },
                    );
                    if !manifest.includes_secrets {
                        text.push_str(" This backup has no passwords; re-enter them in Settings → Accounts after restarting.");
                    }
                    if let Some(error) = keyring_error {
                        text.push(' ');
                        text.push_str(&error);
                    }
                    status.set_text(&text);
                    restart.set_visible(true);
                }
                Ok(Err(error)) => status.set_text(&format!("Restore failed: {error}")),
                Err(_) => status.set_text("The restore worker stopped unexpectedly."),
            }
        });
    });
    page
}

fn open_settings(state: Rc<AppState>) {
    let original_account_notifications = state
        .accounts
        .borrow()
        .iter()
        .filter_map(|account| account.id.map(|id| (id, account.notify)))
        .collect::<HashMap<_, _>>();
    let session = Rc::new(SettingsSession {
        original_preferences: state.preferences.borrow().clone(),
        original_account_notifications,
        dirty: Cell::new(false),
        warning_open: Cell::new(false),
    });
    let (dialog_w, dialog_h) = dialog_default_size(&state.window, 640, 720);
    let compact = dialog_h < 560;
    let window = adw::Window::builder()
        .transient_for(&state.window)
        .modal(true)
        .title("Omarchy Mail settings")
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    window.add_css_class("mail-settings-window");
    let save_button = gtk::Button::with_label("Save Changes");
    save_button.add_css_class("mail-accent-button");
    save_button.set_sensitive(false);
    let settings_status = gtk::Label::new(Some("Changes are saved when you choose Save Changes."));
    settings_status.set_xalign(0.0);
    settings_status.set_hexpand(true);
    settings_status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    settings_status.add_css_class("mail-status");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("mail-settings-root");
    root.set_spacing(if compact { 10 } else { 16 });
    root.set_margin_start(if compact { 18 } else { 28 });
    root.set_margin_end(if compact { 18 } else { 28 });
    root.set_margin_top(if compact { 16 } else { 24 });
    root.set_margin_bottom(if compact { 16 } else { 26 });
    let title = gtk::Label::new(Some("Settings"));
    title.set_xalign(0.0);
    title.add_css_class("mail-reader-subject");
    root.append(&title);
    let subtitle = gtk::Label::new(Some(
        "Accounts, reading, notifications, and composing preferences.",
    ));
    subtitle.set_xalign(0.0);
    subtitle.add_css_class("mail-settings-subtitle");
    root.append(&subtitle);

    let pages = gtk::Stack::new();
    pages.set_vexpand(true);
    pages.set_vhomogeneous(false);
    let general_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let accounts_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let calendar_page = build_icloud_settings(state.clone(), session.clone(), save_button.clone());
    calendar_page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    calendar_page.append(&build_google_calendar_settings(
        state.clone(),
        session.clone(),
        save_button.clone(),
    ));
    calendar_page.append(&build_new_event_calendar_setting(
        state.clone(),
        session.clone(),
        save_button.clone(),
    ));
    calendar_page.append(&extras::build_google_tasks_settings(
        state.clone(),
        session.clone(),
        save_button.clone(),
    ));
    calendar_page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    calendar_page.append(&extras::build_reminder_settings(
        state.clone(),
        session.clone(),
        save_button.clone(),
    ));
    let backup_page = build_backup_settings(state.clone(), window.clone());
    backup_page.append(&extras::build_auto_backup_settings(
        state.clone(),
        session.clone(),
        save_button.clone(),
        window.clone(),
    ));
    for (name, title, page) in [
        ("general", "General", &general_page),
        ("accounts", "Accounts", &accounts_page),
        ("calendar", "Calendar", &calendar_page),
        ("backup", "Backup", &backup_page),
    ] {
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(page)
            .build();
        pages.add_titled(&scroll, Some(name), title);
    }
    let switcher = gtk::StackSwitcher::new();
    switcher.set_stack(Some(&pages));
    switcher.set_halign(gtk::Align::Center);
    root.append(&switcher);
    root.append(&pages);

    let accounts = gtk::Label::new(Some("ACCOUNTS"));
    accounts.set_xalign(0.0);
    accounts.add_css_class("mail-section-label");
    accounts.set_margin_top(24);
    accounts_page.append(&accounts);
    let account_summary = gtk::Label::new(Some(&format!(
        "{} configured account(s)",
        state.accounts.borrow().len()
    )));
    account_summary.set_xalign(0.0);
    account_summary.add_css_class("mail-empty-body");
    accounts_page.append(&account_summary);

    let account_list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    account_list.add_css_class("mail-settings-account-list");
    account_list.set_margin_top(2);
    for account in state.accounts.borrow().iter().cloned() {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
        row.add_css_class("mail-settings-account-card");
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        header.add_css_class("mail-settings-account-header");
        let identity = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let label = gtk::Label::new(Some(if account.display_name.trim().is_empty() {
            &account.email
        } else {
            &account.display_name
        }));
        label.set_xalign(0.0);
        label.add_css_class("mail-reader-meta");
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let details = gtk::Label::new(Some(&format!(
            "{} · {} · {}",
            account.email, account.incoming.hostname, account.outgoing.hostname
        )));
        details.set_xalign(0.0);
        details.add_css_class("mail-empty-body");
        details.set_ellipsize(gtk::pango::EllipsizeMode::End);
        identity.append(&label);
        identity.append(&details);
        identity.set_hexpand(true);
        header.append(&identity);
        let edit = gtk::Button::with_label("Edit");
        edit.add_css_class("mail-secondary-button");
        edit.set_tooltip_text(Some("Edit server details or re-enter credentials"));
        let settings_window_for_edit = window.clone();
        let state_for_edit = state.clone();
        let account_for_edit = account.clone();
        let session_for_edit = session.clone();
        let save_button_for_edit = save_button.clone();
        let settings_status_for_edit = settings_status.clone();
        edit.connect_clicked(move |_| {
            let state_for_account_editor = state_for_edit.clone();
            let account_for_account_editor = account_for_edit.clone();
            let open_editor: SettingsContinuation = Rc::new(move || {
                open_account_editor(
                    state_for_account_editor.clone(),
                    account_for_account_editor.clone(),
                );
            });
            if session_for_edit.dirty.get() {
                open_unsaved_settings_warning(
                    state_for_edit.clone(),
                    settings_window_for_edit.clone(),
                    session_for_edit.clone(),
                    save_button_for_edit.clone(),
                    settings_status_for_edit.clone(),
                    Some(open_editor),
                );
            } else {
                settings_window_for_edit.close();
                open_editor();
            }
        });
        header.append(&edit);
        let notify_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        notify_row.add_css_class("mail-settings-account-toggle");
        let notify_label = gtk::Label::new(Some("New mail notifications"));
        notify_label.set_xalign(0.0);
        notify_label.set_hexpand(true);
        notify_label.add_css_class("mail-reader-meta");
        let notify = gtk::Switch::new();
        notify.set_active(account.notify);
        notify.set_tooltip_text(Some("Allow new-mail notifications for this account"));
        let state_for_notify = state.clone();
        let session_for_notify = session.clone();
        let save_button_for_notify = save_button.clone();
        let account_id_for_notify = account.id;
        notify.connect_active_notify(move |switcher| {
            if let Some(account_id) = account_id_for_notify {
                if let Some(account) = state_for_notify
                    .accounts
                    .borrow_mut()
                    .iter_mut()
                    .find(|account| account.id == Some(account_id))
                {
                    account.notify = switcher.is_active();
                    mark_settings_dirty(&session_for_notify, &save_button_for_notify);
                }
            }
        });
        notify_row.append(&notify_label);
        notify_row.append(&notify);
        let signature_value = state
            .preferences
            .borrow()
            .signatures
            .get(&account.email)
            .cloned()
            .unwrap_or_default();
        let signature = gtk::TextView::new();
        signature.set_wrap_mode(gtk::WrapMode::WordChar);
        signature.set_size_request(-1, 68);
        signature.buffer().set_text(&signature_value);
        signature.add_css_class("mail-settings-signature-editor");
        signature.set_hexpand(true);
        signature.set_tooltip_text(Some(
            "Signature (optional; leave empty to use the account identity)",
        ));
        let signature_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .min_content_height(76)
            .child(&signature)
            .build();
        signature_scroll.add_css_class("mail-settings-signature-scroll");
        let signature_heading = gtk::Label::new(Some("Signature"));
        signature_heading.set_xalign(0.0);
        signature_heading.add_css_class("mail-settings-field-title");
        let signature_hint =
            gtk::Label::new(Some("Optional · leave empty to use your account name"));
        signature_hint.set_xalign(0.0);
        signature_hint.add_css_class("mail-settings-field-hint");
        let signature_field = gtk::Box::new(gtk::Orientation::Vertical, 5);
        signature_field.add_css_class("mail-settings-signature-field");
        signature_field.append(&signature_heading);
        signature_field.append(&signature_hint);
        let signature_overlay = gtk::Overlay::new();
        signature_overlay.set_child(Some(&signature_scroll));
        let signature_placeholder =
            gtk::Label::new(Some("No custom signature — account name will be used"));
        signature_placeholder.set_xalign(0.0);
        signature_placeholder.set_valign(gtk::Align::Start);
        signature_placeholder.set_margin_start(12);
        signature_placeholder.set_margin_top(10);
        signature_placeholder.add_css_class("mail-settings-signature-placeholder");
        signature_placeholder.set_sensitive(false);
        signature_placeholder.set_visible(signature_value.trim().is_empty());
        signature_overlay.add_overlay(&signature_placeholder);
        signature_field.append(&signature_overlay);
        let state_for_signature = state.clone();
        let session_for_signature = session.clone();
        let save_button_for_signature = save_button.clone();
        let email_for_signature = account.email.clone();
        let signature_for_callback = signature.clone();
        let placeholder_for_signature = signature_placeholder.clone();
        signature.buffer().connect_changed(move |_| {
            let mut preferences = state_for_signature.preferences.borrow_mut();
            let value = text_view_contents(&signature_for_callback);
            placeholder_for_signature.set_visible(value.trim().is_empty());
            if value.trim().is_empty() {
                preferences.signatures.remove(&email_for_signature);
            } else {
                preferences
                    .signatures
                    .insert(email_for_signature.clone(), value);
            }
            drop(preferences);
            mark_settings_dirty(&session_for_signature, &save_button_for_signature);
        });
        let remove = gtk::Button::with_label("Remove");
        remove.add_css_class("mail-danger-button");
        remove.set_tooltip_text(Some("Remove this account and its local cache"));
        let state_for_remove = state.clone();
        let account_email = account.email.clone();
        remove.connect_clicked(move |button| {
            let Some(account_id) = account.id else {
                set_status(&state_for_remove, "This account has no local id yet");
                return;
            };
            button.set_sensitive(false);
            let database = state_for_remove.database.clone();
            let queued_sends = database.pending_sends(Some(account_id)).unwrap_or_default();
            let draft_ids = database
                .list_messages(Some(account_id), "Drafts")
                .unwrap_or_default()
                .into_iter()
                .map(|draft| draft.id)
                .collect::<Vec<_>>();
            let account_email = account_email.clone();
            let (sender, receiver) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let result = mail::credentials::delete_auth_materials(&account_email, "imap")
                    .map_err(|error| error.to_string())
                    .and_then(|_| {
                        mail::credentials::delete_auth_materials(&account_email, "smtp")
                            .map_err(|error| error.to_string())
                    })
                    .and_then(|_| {
                        database
                            .delete_account(account_id)
                            .map_err(|error| error.to_string())
                    })
                    .map(|_| {
                        for send in queued_sends {
                            mail::outbox::remove_staged_files(&send);
                        }
                        for draft_id in draft_ids {
                            mail::outbox::remove_draft_files(draft_id);
                        }
                    });
                let _ = sender.send_blocking(result);
            });
            let state = state_for_remove.clone();
            glib::MainContext::default().spawn_local(async move {
                match receiver.recv().await {
                    Ok(Ok(())) => {
                        if let Some(stop) = state.monitor_stops.borrow_mut().remove(&account_id) {
                            stop.store(true, Ordering::Relaxed);
                        }
                        if let Some(stop) = state.outbox_stops.borrow_mut().remove(&account_id) {
                            stop.store(true, Ordering::Relaxed);
                        }
                        state
                            .accounts
                            .borrow_mut()
                            .retain(|stored| stored.id != Some(account_id));
                        render_sidebar(&state);
                        set_status(&state, "Account removed; local mail cache cleared");
                    }
                    Ok(Err(error)) => {
                        set_status(&state, &format!("Couldn’t remove account: {error}"))
                    }
                    Err(_) => set_status(&state, "The account removal worker stopped unexpectedly"),
                }
            });
        });
        row.append(&header);
        let account_details = gtk::Box::new(gtk::Orientation::Vertical, 6);
        account_details.append(&notify_row);
        account_details.append(&signature_field);
        let account_actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        account_actions.set_halign(gtk::Align::End);
        account_actions.add_css_class("mail-settings-account-actions");
        account_actions.append(&remove);
        account_details.append(&account_actions);
        let expander = gtk::Expander::new(Some("Signature and account options"));
        expander.set_expanded(false);
        expander.set_child(Some(&account_details));
        row.append(&expander);
        account_list.append(&row);
    }
    accounts_page.append(&account_list);

    let reading = gtk::Label::new(Some("READING"));
    reading.set_xalign(0.0);
    reading.add_css_class("mail-section-label");
    reading.set_margin_top(24);
    root.append(&reading);
    root.append(&preference_switch_row(
        &state,
        &session,
        &save_button,
        "Block remote images by default",
        state.preferences.borrow().block_remote_images,
        |preferences, active| preferences.block_remote_images = active,
    ));
    root.append(&preference_switch_row(
        &state,
        &session,
        &save_button,
        "Group messages into conversations",
        state.preferences.borrow().conversation_view,
        |preferences, active| preferences.conversation_view = active,
    ));
    let date_time_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    date_time_row.add_css_class("mail-settings-preference-row");
    let date_time_label = gtk::Label::new(Some("Date and time format"));
    date_time_label.set_xalign(0.0);
    date_time_label.set_hexpand(true);
    let date_time_format = gtk::DropDown::from_strings(&[
        "UK · day/month/year · 24-hour",
        "UK · day/month/year · 12-hour",
        "US · month/day/year · 12-hour",
    ]);
    let current_format = state.preferences.borrow().date_time_format.clone();
    date_time_format.set_selected(match current_format.as_str() {
        "uk-12-hour" => 1,
        "us-12-hour" | "month-day-12-hour" => 2,
        _ => 0,
    });
    let state_for_date_time = state.clone();
    let session_for_date_time = session.clone();
    let save_button_for_date_time = save_button.clone();
    date_time_format.connect_selected_notify(move |dropdown| {
        let value = match dropdown.selected() {
            1 => "uk-12-hour",
            2 => "us-12-hour",
            _ => "day-month-24-hour",
        };
        state_for_date_time
            .preferences
            .borrow_mut()
            .date_time_format = value.into();
        mark_settings_dirty(&session_for_date_time, &save_button_for_date_time);
    });
    date_time_row.append(&date_time_label);
    date_time_row.append(&date_time_format);
    root.append(&date_time_row);

    let notifications = gtk::Label::new(Some("NOTIFICATIONS"));
    notifications.set_xalign(0.0);
    notifications.add_css_class("mail-section-label");
    notifications.set_margin_top(24);
    root.append(&notifications);
    root.append(&preference_switch_row(
        &state,
        &session,
        &save_button,
        "New mail notifications",
        state.preferences.borrow().notifications_enabled,
        |preferences, active| preferences.notifications_enabled = active,
    ));

    let composing = gtk::Label::new(Some("COMPOSING"));
    composing.set_xalign(0.0);
    composing.add_css_class("mail-section-label");
    composing.set_margin_top(24);
    root.append(&composing);
    root.append(&preference_switch_row(
        &state,
        &session,
        &save_button,
        "Ask before sending in plain text",
        state.preferences.borrow().plain_text_warning,
        |preferences, active| preferences.plain_text_warning = active,
    ));

    // Move preference rows into their own scrolling page, above a fixed footer.
    let mut preference = Some(reading.clone().upcast::<gtk::Widget>());
    while let Some(widget) = preference {
        preference = widget.next_sibling();
        root.remove(&widget);
        general_page.append(&widget);
    }
    general_page.append(&extras::build_undo_send_setting(
        state.clone(),
        session.clone(),
        save_button.clone(),
    ));
    pages.set_visible_child_name("general");

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    footer.add_css_class("mail-settings-footer");
    footer.set_margin_top(8);
    footer.append(&settings_status);
    let close = gtk::Button::with_label("Close");
    close.add_css_class("mail-secondary-button");
    let window_for_close = window.clone();
    close.connect_clicked(move |_| window_for_close.close());
    footer.append(&close);
    save_button.set_halign(gtk::Align::End);
    let state_for_save = state.clone();
    let session_for_save = session.clone();
    let window_for_save = window.clone();
    let save_button_for_save = save_button.clone();
    let settings_status_for_save = settings_status.clone();
    save_button.connect_clicked(move |_| {
        save_settings_session(
            state_for_save.clone(),
            session_for_save.clone(),
            window_for_save.clone(),
            save_button_for_save.clone(),
            settings_status_for_save.clone(),
            None,
        );
    });
    footer.append(&save_button);
    root.append(&footer);

    let state_for_close_request = state.clone();
    let session_for_close_request = session.clone();
    let save_button_for_close_request = save_button.clone();
    let settings_status_for_close_request = settings_status.clone();
    window.connect_close_request(move |window| {
        if session_for_close_request.dirty.get() {
            open_unsaved_settings_warning(
                state_for_close_request.clone(),
                window.clone(),
                session_for_close_request.clone(),
                save_button_for_close_request.clone(),
                settings_status_for_close_request.clone(),
                None,
            );
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });

    let window_for_escape = window.clone();
    let key_controller = gtk::EventControllerKey::new();
    key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            window_for_escape.close();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(key_controller);
    window.set_content(Some(&root));
    window.present();
}

fn open_compose(state: Rc<AppState>) {
    open_compose_with_context(state, None);
}

enum ComposeContext {
    Reply { message: Message, reply_all: bool },
    Forward(Message),
    Draft(Message),
}

struct ComposerFormatting {
    tag_table: gtk::TextTagTable,
    bold: gtk::TextTag,
    italic: gtk::TextTag,
    underline: gtk::TextTag,
    link_tags: RefCell<HashMap<String, gtk::TextTag>>,
    next_link: Cell<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ComposerMark {
    bold: bool,
    italic: bool,
    underline: bool,
    link: Option<String>,
}

fn build_composer_formatting(buffer: &gtk::TextBuffer) -> Rc<ComposerFormatting> {
    let tag_table = buffer.tag_table();
    let bold = gtk::TextTag::builder()
        .name("compose-bold")
        .weight(700)
        .build();
    let italic = gtk::TextTag::builder()
        .name("compose-italic")
        .style(gtk::pango::Style::Italic)
        .build();
    let underline = gtk::TextTag::builder()
        .name("compose-underline")
        .underline(gtk::pango::Underline::Single)
        .build();
    tag_table.add(&bold);
    tag_table.add(&italic);
    tag_table.add(&underline);
    Rc::new(ComposerFormatting {
        tag_table,
        bold,
        italic,
        underline,
        link_tags: RefCell::new(HashMap::new()),
        next_link: Cell::new(0),
    })
}

fn composer_link_tag(formatting: &Rc<ComposerFormatting>, url: &str) -> gtk::TextTag {
    if let Some(tag) = formatting.link_tags.borrow().get(url) {
        return tag.clone();
    }
    let name = format!("compose-link-{}", formatting.next_link.get());
    formatting.next_link.set(formatting.next_link.get() + 1);
    let tag = gtk::TextTag::builder()
        .name(&name)
        .underline(gtk::pango::Underline::Single)
        .build();
    formatting.tag_table.add(&tag);
    formatting
        .link_tags
        .borrow_mut()
        .insert(url.to_string(), tag.clone());
    tag
}

fn composer_mark(iter: &gtk::TextIter, formatting: &Rc<ComposerFormatting>) -> ComposerMark {
    let link = iter.tags().into_iter().find_map(|tag| {
        let name = tag.name()?.to_string();
        if !name.starts_with("compose-link-") {
            return None;
        }
        formatting
            .link_tags
            .borrow()
            .iter()
            .find(|(_, candidate)| candidate.name().as_deref() == Some(name.as_str()))
            .map(|(url, _)| url.clone())
    });
    ComposerMark {
        bold: iter.has_tag(&formatting.bold),
        italic: iter.has_tag(&formatting.italic),
        underline: iter.has_tag(&formatting.underline),
        link,
    }
}

fn composer_tags(mark: &ComposerMark, formatting: &Rc<ComposerFormatting>) -> Vec<gtk::TextTag> {
    let mut tags = Vec::new();
    if let Some(url) = mark.link.as_deref() {
        tags.push(composer_link_tag(formatting, url));
    }
    if mark.bold {
        tags.push(formatting.bold.clone());
    }
    if mark.italic {
        tags.push(formatting.italic.clone());
    }
    if mark.underline {
        tags.push(formatting.underline.clone());
    }
    tags
}

fn insert_composer_text(
    buffer: &gtk::TextBuffer,
    formatting: &Rc<ComposerFormatting>,
    mark: &ComposerMark,
    text: &str,
) {
    if text.is_empty() {
        return;
    }
    let tags = composer_tags(mark, formatting);
    let tag_refs = tags.iter().collect::<Vec<_>>();
    let mut end = buffer.end_iter();
    buffer.insert_with_tags(&mut end, text, &tag_refs);
}

fn decode_composer_entities(value: &str) -> String {
    value
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn composer_href(raw_tag: &str) -> Option<String> {
    let lower = raw_tag.to_ascii_lowercase();
    let start = lower.find("href=")? + "href=".len();
    let value = raw_tag[start..].trim_start();
    let value = if let Some(quoted) = value.strip_prefix('"') {
        quoted.split_once('"')?.0
    } else if let Some(quoted) = value.strip_prefix('\'') {
        quoted.split_once('\'')?.0
    } else {
        value.split_whitespace().next()?
    };
    let value = decode_composer_entities(value);
    (value.starts_with("https://") || value.starts_with("http://") || value.starts_with("mailto:"))
        .then_some(value)
}

fn composer_ends_with_newline(buffer: &gtk::TextBuffer) -> bool {
    let mut end = buffer.end_iter();
    end.backward_char() && end.char() == '\n'
}

fn composer_add_line_break(buffer: &gtk::TextBuffer) {
    if !buffer.start_iter().is_end() && !composer_ends_with_newline(buffer) {
        let mut end = buffer.end_iter();
        buffer.insert(&mut end, "\n");
    }
}

fn insert_composer_html(buffer: &gtk::TextBuffer, formatting: &Rc<ComposerFormatting>, html: &str) {
    let safe = mail::mime::sanitize_html(html);
    let mut mark = ComposerMark::default();
    let mut position = 0;
    while position < safe.len() {
        let Some(relative_start) = safe[position..].find('<') else {
            insert_composer_text(
                buffer,
                formatting,
                &mark,
                &decode_composer_entities(&safe[position..]),
            );
            break;
        };
        let start = position + relative_start;
        insert_composer_text(
            buffer,
            formatting,
            &mark,
            &decode_composer_entities(&safe[position..start]),
        );
        let Some(relative_end) = safe[start..].find('>') else {
            insert_composer_text(
                buffer,
                formatting,
                &mark,
                &decode_composer_entities(&safe[start..]),
            );
            break;
        };
        let end = start + relative_end;
        let raw_tag = &safe[start + 1..end];
        let normalized = raw_tag.trim().to_ascii_lowercase();
        let closing = normalized.starts_with('/');
        let name = normalized
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or_default();
        match (closing, name) {
            (_, "br") => {
                let mut end_iter = buffer.end_iter();
                buffer.insert(&mut end_iter, "\n");
            }
            (false, "a") => mark.link = composer_href(raw_tag),
            (true, "a") => mark.link = None,
            (false, "b") | (false, "strong") => mark.bold = true,
            (true, "b") | (true, "strong") => mark.bold = false,
            (false, "i") | (false, "em") => mark.italic = true,
            (true, "i") | (true, "em") => mark.italic = false,
            (false, "u") => mark.underline = true,
            (true, "u") => mark.underline = false,
            (true, "p") | (true, "div") | (true, "li") => composer_add_line_break(buffer),
            _ => {}
        }
        position = end + 1;
    }
}

fn composer_html_body(buffer: &gtk::TextBuffer, formatting: &Rc<ComposerFormatting>) -> String {
    let mut output = String::new();
    let mut current = ComposerMark::default();
    let mut iter = buffer.start_iter();
    while !iter.is_end() {
        let mark = composer_mark(&iter, formatting);
        if mark != current {
            if current.underline {
                output.push_str("</u>");
            }
            if current.italic {
                output.push_str("</em>");
            }
            if current.bold {
                output.push_str("</strong>");
            }
            if current.link.is_some() {
                output.push_str("</a>");
            }
            if mark.link.is_some() {
                let url = mark.link.as_deref().unwrap_or_default();
                output.push_str("<a href=\"");
                output.push_str(&glib::markup_escape_text(url));
                output.push_str("\">");
            }
            if mark.bold {
                output.push_str("<strong>");
            }
            if mark.italic {
                output.push_str("<em>");
            }
            if mark.underline {
                output.push_str("<u>");
            }
            current = mark;
        }
        if iter.char() == '\n' {
            if current.underline {
                output.push_str("</u>");
            }
            if current.italic {
                output.push_str("</em>");
            }
            if current.bold {
                output.push_str("</strong>");
            }
            if current.link.is_some() {
                output.push_str("</a>");
            }
            output.push_str("<br>\n");
            current = ComposerMark::default();
        } else {
            output.push_str(&glib::markup_escape_text(
                iter.char().encode_utf8(&mut [0; 4]),
            ));
        }
        if !iter.forward_char() {
            break;
        }
    }
    if current.underline {
        output.push_str("</u>");
    }
    if current.italic {
        output.push_str("</em>");
    }
    if current.bold {
        output.push_str("</strong>");
    }
    if current.link.is_some() {
        output.push_str("</a>");
    }
    if output.trim().is_empty() {
        String::new()
    } else {
        format!("<div>{output}</div>")
    }
}

fn composer_contents(
    body: &gtk::TextView,
    html_mode: bool,
    formatting: &Rc<ComposerFormatting>,
) -> (String, Option<String>) {
    let plain = text_view_contents(body);
    let html = html_mode
        .then(|| mail::mime::sanitize_html(&composer_html_body(&body.buffer(), formatting)))
        .filter(|html| !html.trim().is_empty());
    (plain, html)
}

fn toggle_composer_tag(body: &gtk::TextView, tag: &gtk::TextTag) -> bool {
    let Some((start, end)) = body.buffer().selection_bounds() else {
        return false;
    };
    if start.offset() == end.offset() {
        return false;
    }
    let mut cursor = start.clone();
    let mut fully_tagged = true;
    while cursor.offset() < end.offset() {
        if !cursor.has_tag(tag) {
            fully_tagged = false;
            break;
        }
        if !cursor.forward_char() {
            break;
        }
    }
    if fully_tagged {
        body.buffer().remove_tag(tag, &start, &end);
    } else {
        body.buffer().apply_tag(tag, &start, &end);
    }
    true
}

fn toggle_composer_bullet(body: &gtk::TextView) {
    let buffer = body.buffer();
    let Some(insert_mark) = buffer.mark("insert") else {
        return;
    };
    let cursor = buffer.iter_at_mark(&insert_mark);
    let mut start = cursor.clone();
    start.set_line_offset(0);
    let mut end = cursor.clone();
    end.forward_to_line_end();
    let line = start.text(&end).to_string();
    if line.starts_with("• ") {
        let mut remove_end = start.clone();
        remove_end.forward_chars(2);
        buffer.delete(&mut start, &mut remove_end);
    } else {
        buffer.insert(&mut start, "• ");
    }
}

fn open_composer_link_dialog(
    parent: &adw::Window,
    body: &gtk::TextView,
    formatting: &Rc<ComposerFormatting>,
    status: &gtk::Label,
    on_changed: &Rc<dyn Fn()>,
) {
    let Some((start, end)) = body.buffer().selection_bounds() else {
        status.set_text("Select some text before adding a link.");
        return;
    };
    if start.offset() == end.offset() {
        status.set_text("Select some text before adding a link.");
        return;
    }
    let dialog = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("Add link")
        .default_width(dialog_default_width(parent, 420))
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_spacing(10);
    content.set_margin_start(18);
    content.set_margin_end(18);
    content.set_margin_top(18);
    content.set_margin_bottom(18);
    let entry = gtk::Entry::builder()
        .placeholder_text("https://example.com")
        .build();
    let label = gtk::Label::new(Some("Link address"));
    label.set_xalign(0.0);
    label.set_mnemonic_widget(Some(&entry));
    content.append(&label);
    content.append(&entry);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let add = gtk::Button::with_label("Add link");
    add.add_css_class("suggested-action");
    actions.append(&cancel);
    actions.append(&add);
    content.append(&actions);
    dialog.set_content(Some(&content));
    let buffer = body.buffer();
    let start_offset = start.offset();
    let end_offset = end.offset();
    let formatting = formatting.clone();
    let status = status.clone();
    let on_changed = on_changed.clone();
    let dialog_for_cancel = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(dialog) = dialog_for_cancel.upgrade() {
            dialog.close();
        }
    });
    let dialog_for_add = dialog.downgrade();
    let entry_for_add = entry.clone();
    add.connect_clicked(move |_| {
        let url = entry_for_add.text().trim().to_string();
        if !(url.starts_with("https://")
            || url.starts_with("http://")
            || url.starts_with("mailto:"))
        {
            status.set_text("Use an http(s) or mailto link.");
            return;
        }
        let tag = composer_link_tag(&formatting, &url);
        let start = buffer.iter_at_offset(start_offset);
        let end = buffer.iter_at_offset(end_offset);
        buffer.apply_tag(&tag, &start, &end);
        status.set_text("Link added");
        on_changed();
        if let Some(dialog) = dialog_for_add.upgrade() {
            dialog.close();
        }
    });
    dialog.present();
    entry.grab_focus();
}

#[derive(Debug)]
enum SendDisposition {
    Sent,
    Queued { retryable: bool },
}

fn open_compose_with_context(state: Rc<AppState>, context: Option<ComposeContext>) {
    if state.accounts.borrow().is_empty() && !state.demo_mode {
        open_account_dialog(state);
        return;
    }

    let (
        initial_account_id,
        initial_draft_id,
        initial_to,
        initial_cc,
        initial_bcc,
        initial_subject,
        initial_body,
        initial_body_html,
        initial_attachments,
    ) = match context {
        Some(ComposeContext::Reply { message, reply_all }) => {
            let subject = if message.subject.to_lowercase().starts_with("re:") {
                message.subject.clone()
            } else {
                format!("Re: {}", message.subject)
            };
            let cc = if reply_all {
                message.recipients
            } else {
                String::new()
            };
            let quoted = message
                .body
                .lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            let body = format!(
                "\n\nOn {}, {} wrote:\n{}",
                message.received_at, message.sender_name, quoted
            );
            (
                message.account_id,
                None,
                message.sender_email,
                cc,
                String::new(),
                subject,
                body,
                None,
                Vec::new(),
            )
        }
        Some(ComposeContext::Forward(message)) => {
            let subject = if message.subject.to_lowercase().starts_with("fwd:") {
                message.subject.clone()
            } else {
                format!("Fwd: {}", message.subject)
            };
            let body = format!(
                "\n\n---------- Forwarded message ----------\nFrom: {} <{}>\nDate: {}\nSubject: {}\n\n{}",
                message.sender_name,
                message.sender_email,
                message.received_at,
                message.subject,
                message.body
            );
            (
                message.account_id,
                None,
                String::new(),
                String::new(),
                String::new(),
                subject,
                body,
                None,
                Vec::new(),
            )
        }
        Some(ComposeContext::Draft(message)) => {
            let recipients = parse_draft_recipients(&message.recipients);
            (
                message.account_id,
                Some(message.id),
                recipients.to,
                recipients.cc,
                recipients.bcc,
                message.subject,
                message.body,
                message.body_html,
                message.attachments,
            )
        }
        None => (
            None,
            None,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            None,
            Vec::new(),
        ),
    };
    let compose_title = if initial_draft_id.is_some() {
        "Edit draft"
    } else {
        "New message"
    };

    let (dialog_w, dialog_h) = dialog_default_size(&state.window, 760, 620);
    let compact = dialog_h < 560;
    let window = adw::Window::builder()
        .transient_for(&state.window)
        .modal(true)
        .title(compose_title)
        .default_width(dialog_w)
        .default_height(dialog_h)
        .build();
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let (h_margin, v_margin) = if compact { (16, 14) } else { (24, 18) };
    root.set_margin_start(h_margin);
    root.set_margin_end(h_margin);
    root.set_margin_top(v_margin);
    root.set_margin_bottom(v_margin);
    let title = gtk::Label::new(Some(compose_title));
    title.set_xalign(0.0);
    title.add_css_class("mail-reader-subject");
    root.append(&title);
    let to = gtk::Entry::builder().placeholder_text("Recipients").build();
    let cc = gtk::Entry::builder()
        .placeholder_text("Carbon copy recipients")
        .build();
    let bcc = gtk::Entry::builder()
        .placeholder_text("Blind carbon copy recipients")
        .build();
    let subject = gtk::Entry::builder().placeholder_text("Subject").build();
    let account_labels = if state.demo_mode && state.accounts.borrow().is_empty() {
        vec!["Preview account <demo@example.com>".to_string()]
    } else {
        state
            .accounts
            .borrow()
            .iter()
            .map(|account| {
                if account.display_name.is_empty() {
                    account.email.clone()
                } else {
                    format!("{} <{}>", account.display_name, account.email)
                }
            })
            .collect::<Vec<_>>()
    };
    let account_label_refs = account_labels
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let account_selector = gtk::DropDown::from_strings(&account_label_refs);
    account_selector.set_hexpand(true);
    account_selector.set_selected(0);
    if let Some(account_id) = initial_account_id {
        if let Some(index) = state
            .accounts
            .borrow()
            .iter()
            .position(|account| account.id == Some(account_id))
        {
            account_selector.set_selected(index as u32);
        }
    }
    root.append(&form_row("From", &account_selector));
    to.set_text(&initial_to);
    cc.set_text(&initial_cc);
    bcc.set_text(&initial_bcc);
    subject.set_text(&initial_subject);
    to.set_hexpand(true);
    let cc_toggle = gtk::ToggleButton::with_label("Cc");
    let bcc_toggle = gtk::ToggleButton::with_label("Bcc");
    cc_toggle.set_active(!initial_cc.trim().is_empty());
    bcc_toggle.set_active(!initial_bcc.trim().is_empty());
    let to_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    to_row.set_margin_top(8);
    to_row.append(&to);
    to_row.append(&cc_toggle);
    to_row.append(&bcc_toggle);
    root.append(&to_row);
    let cc_row = form_row("Cc", &cc);
    let bcc_row = form_row("Bcc", &bcc);
    cc_row.set_visible(cc_toggle.is_active());
    bcc_row.set_visible(bcc_toggle.is_active());
    root.append(&cc_row);
    root.append(&bcc_row);
    root.append(&subject);
    for entry in [&cc, &bcc, &subject] {
        entry.set_hexpand(true);
    }
    subject.set_margin_top(8);
    let contacts = extras::load_contacts(&state);
    for entry in [&to, &cc, &bcc] {
        extras::attach_address_completion(entry, contacts.clone());
    }
    let cc_row_for_toggle = cc_row.clone();
    cc_toggle.connect_toggled(move |button| {
        cc_row_for_toggle.set_visible(button.is_active());
    });
    let bcc_row_for_toggle = bcc_row.clone();
    bcc_toggle.connect_toggled(move |button| {
        bcc_row_for_toggle.set_visible(button.is_active());
    });
    let body = gtk::TextView::new();
    body.add_css_class("mail-compose-body");
    body.set_wrap_mode(gtk::WrapMode::WordChar);
    body.set_vexpand(true);
    body.set_top_margin(12);
    body.set_bottom_margin(12);
    body.set_left_margin(12);
    body.set_right_margin(12);
    let formatting = build_composer_formatting(&body.buffer());
    if let Some(html) = initial_body_html.as_deref() {
        insert_composer_html(&body.buffer(), &formatting, html);
    } else {
        body.buffer().set_text(&initial_body);
    }
    let start_iter = body.buffer().start_iter();
    body.buffer().place_cursor(&start_iter);

    let format_toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let format_label = gtk::Label::new(Some("Format"));
    format_label.add_css_class("mail-reader-meta");
    let format_selector = gtk::DropDown::from_strings(&["Plain text", "HTML"]);
    format_selector.set_selected(if initial_body_html.is_some() { 1 } else { 0 });
    let bold = gtk::Button::with_label("B");
    bold.set_tooltip_text(Some("Bold"));
    let italic = gtk::Button::with_label("I");
    italic.set_tooltip_text(Some("Italic"));
    let underline = gtk::Button::with_label("U");
    underline.set_tooltip_text(Some("Underline"));
    let bullet = gtk::Button::with_label("•");
    bullet.set_tooltip_text(Some("Toggle bullet on this line"));
    let link = gtk::Button::with_label("Link");
    link.set_tooltip_text(Some("Add a link to the selected text"));
    let signature = gtk::Button::with_label("Signature");
    signature.set_tooltip_text(Some("Insert the selected account's signature"));
    for button in [&bold, &italic, &underline, &bullet, &link] {
        button.add_css_class("mail-format-button");
    }
    format_toolbar.append(&format_label);
    format_toolbar.append(&format_selector);
    format_toolbar.append(&gtk::Separator::new(gtk::Orientation::Vertical));
    format_toolbar.append(&bold);
    format_toolbar.append(&italic);
    format_toolbar.append(&underline);
    format_toolbar.append(&bullet);
    format_toolbar.append(&link);
    format_toolbar.append(&signature);
    let format_controls_enabled = initial_body_html.is_some();
    for button in [&bold, &italic, &underline, &bullet, &link] {
        button.set_sensitive(format_controls_enabled);
    }
    let format_strip = horizontal_action_strip(&format_toolbar);
    format_strip.set_margin_top(if compact { 8 } else { 10 });
    format_strip.set_margin_bottom(4);
    root.append(&format_strip);
    let body_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .hexpand(true)
        .min_content_height(if compact { 60 } else { 120 })
        .child(&body)
        .build();
    body_scroll.add_css_class("mail-compose-body-scroll");
    root.append(&body_scroll);
    let attachment_paths: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(
        initial_attachments
            .iter()
            .filter_map(|attachment| {
                attachment_available(attachment).then(|| PathBuf::from(&attachment.cache_path))
            })
            .collect(),
    ));
    let draft_id: Rc<Cell<Option<i64>>> = Rc::new(Cell::new(initial_draft_id));
    let cancelled = Rc::new(Cell::new(false));
    let discard_on_cancel = initial_draft_id.is_none();
    let close_composer: Rc<dyn Fn()> = {
        let state = state.clone();
        let window = window.clone();
        let draft_id = draft_id.clone();
        let cancelled = cancelled.clone();
        Rc::new(move || {
            cancelled.set(true);
            if discard_on_cancel {
                discard_draft_async(state.clone(), draft_id.get());
            }
            window.close();
        })
    };
    let attachment_list = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    attachment_list.set_hexpand(true);
    let attachment_scroll = horizontal_action_strip(&attachment_list);
    attachment_scroll.set_margin_top(8);
    attachment_scroll.set_visible(!attachment_paths.borrow().is_empty());
    root.append(&attachment_scroll);
    for attachment in &initial_attachments {
        if attachment_available(attachment) {
            append_attachment_chip(&attachment_list, &attachment.filename);
        }
    }
    let compose_status = gtk::Label::new(None);
    compose_status.set_xalign(0.0);
    compose_status.set_wrap(true);
    compose_status.set_margin_top(6);
    compose_status.set_visible(false);
    compose_status.add_css_class("mail-status");
    compose_status.connect_notify_local(Some("label"), |label, _| {
        label.set_visible(!label.text().is_empty());
    });
    root.append(&compose_status);
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let attach = gtk::Button::with_label("Attach file");
    let draft = gtk::Button::with_label("Save draft");
    let cancel = gtk::Button::with_label("Cancel");
    let send = gtk::Button::with_label("Send");
    send.add_css_class("mail-accent-button");
    let send_later = gtk::Button::with_label("Send later…");
    send_later.set_tooltip_text(Some("Schedule this message"));
    toolbar.append(&attach);
    toolbar.append(&draft);
    toolbar.append(&cancel);
    toolbar.append(&send_later);
    toolbar.append(&send);
    toolbar.set_halign(gtk::Align::End);
    toolbar.set_hexpand(true);
    let toolbar_strip = horizontal_action_strip(&toolbar);
    toolbar_strip.add_css_class("mail-compose-toolbar");
    toolbar_strip.set_margin_top(10);
    root.append(&toolbar_strip);

    let close_for_cancel = close_composer.clone();
    cancel.connect_clicked(move |_| close_for_cancel());
    let close_for_escape = close_composer.clone();
    let key_controller = gtk::EventControllerKey::new();
    key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            close_for_escape();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(key_controller);

    let file_dialog = gtk::FileDialog::builder()
        .title("Attach a file")
        .accept_label("Attach")
        .build();
    let window_for_attach = window.clone();
    let paths_for_attach = attachment_paths.clone();
    let list_for_attach = attachment_list.clone();
    let scroll_for_attach = attachment_scroll.clone();
    let status_for_attach = compose_status.clone();
    attach.connect_clicked(move |_| {
        let dialog = file_dialog.clone();
        let paths = paths_for_attach.clone();
        let list = list_for_attach.clone();
        let attachment_scroll = scroll_for_attach.clone();
        let status = status_for_attach.clone();
        dialog.open(
            Some(&window_for_attach),
            None::<&gio::Cancellable>,
            move |result| match result {
                Ok(file) => {
                    let Some(path) = file.path() else {
                        status.set_text("That file is not available locally.");
                        return;
                    };
                    let name = path
                        .file_name()
                        .and_then(|value| value.to_str())
                        .unwrap_or("attachment")
                        .to_string();
                    paths.borrow_mut().push(path);
                    append_attachment_chip(&list, &name);
                    attachment_scroll.set_visible(true);
                    status.set_text("Attachment added");
                }
                Err(error) if error.matches(gio::IOErrorEnum::Cancelled) => {}
                Err(error) => status.set_text(&format!("Couldn’t attach that file: {error}")),
            },
        );
    });

    let state_for_draft = state.clone();
    let attachment_paths_for_draft = attachment_paths.clone();
    let draft_id_for_manual = draft_id.clone();
    let account_selector_for_draft = account_selector.clone();
    let to_for_draft = to.clone();
    let cc_for_draft = cc.clone();
    let bcc_for_draft = bcc.clone();
    let subject_for_draft = subject.clone();
    let body_for_draft = body.clone();
    let format_selector_for_draft = format_selector.clone();
    let formatting_for_draft = formatting.clone();
    let compose_status_for_draft = compose_status.clone();
    let cancelled_for_draft = cancelled.clone();
    draft.connect_clicked(move |_| {
        save_draft_async(
            state_for_draft.clone(),
            draft_id_for_manual.clone(),
            account_selector_for_draft.clone(),
            to_for_draft.clone(),
            cc_for_draft.clone(),
            bcc_for_draft.clone(),
            subject_for_draft.clone(),
            body_for_draft.clone(),
            format_selector_for_draft.clone(),
            formatting_for_draft.clone(),
            attachment_paths_for_draft.clone(),
            cancelled_for_draft.clone(),
            compose_status_for_draft.clone(),
            "Saving draft…",
        );
    });

    let draft_revision = Rc::new(Cell::new(0_u64));
    let schedule_autosave: Rc<dyn Fn()> = {
        let state = state.clone();
        let draft_id = draft_id.clone();
        let account_selector = account_selector.clone();
        let to = to.clone();
        let cc = cc.clone();
        let bcc = bcc.clone();
        let subject = subject.clone();
        let body = body.clone();
        let format_selector = format_selector.clone();
        let formatting = formatting.clone();
        let attachment_paths = attachment_paths.clone();
        let cancelled = cancelled.clone();
        let status = compose_status.clone();
        let revision = draft_revision.clone();
        Rc::new(move || {
            schedule_draft_autosave(
                state.clone(),
                draft_id.clone(),
                account_selector.clone(),
                to.clone(),
                cc.clone(),
                bcc.clone(),
                subject.clone(),
                body.clone(),
                format_selector.clone(),
                formatting.clone(),
                attachment_paths.clone(),
                cancelled.clone(),
                status.clone(),
                revision.clone(),
            )
        })
    };
    let bold_for_format = bold.clone();
    let italic_for_format = italic.clone();
    let underline_for_format = underline.clone();
    let bullet_for_format = bullet.clone();
    let link_for_format = link.clone();
    let schedule_for_format = schedule_autosave.clone();
    format_selector.connect_selected_notify(move |selector| {
        let enabled = selector.selected() == 1;
        bold_for_format.set_sensitive(enabled);
        italic_for_format.set_sensitive(enabled);
        underline_for_format.set_sensitive(enabled);
        bullet_for_format.set_sensitive(enabled);
        link_for_format.set_sensitive(enabled);
        schedule_for_format();
    });

    let body_for_bold = body.clone();
    let formatting_for_bold = formatting.clone();
    let schedule_for_bold = schedule_autosave.clone();
    bold.connect_clicked(move |_| {
        if toggle_composer_tag(&body_for_bold, &formatting_for_bold.bold) {
            schedule_for_bold();
        }
    });
    let body_for_italic = body.clone();
    let formatting_for_italic = formatting.clone();
    let schedule_for_italic = schedule_autosave.clone();
    italic.connect_clicked(move |_| {
        if toggle_composer_tag(&body_for_italic, &formatting_for_italic.italic) {
            schedule_for_italic();
        }
    });
    let body_for_underline = body.clone();
    let formatting_for_underline = formatting.clone();
    let schedule_for_underline = schedule_autosave.clone();
    underline.connect_clicked(move |_| {
        if toggle_composer_tag(&body_for_underline, &formatting_for_underline.underline) {
            schedule_for_underline();
        }
    });
    let body_for_bullet = body.clone();
    let schedule_for_bullet = schedule_autosave.clone();
    bullet.connect_clicked(move |_| {
        toggle_composer_bullet(&body_for_bullet);
        schedule_for_bullet();
    });
    let body_for_link = body.clone();
    let formatting_for_link = formatting.clone();
    let window_for_link = window.clone();
    let status_for_link = compose_status.clone();
    let schedule_for_link = schedule_autosave.clone();
    link.connect_clicked(move |_| {
        open_composer_link_dialog(
            &window_for_link,
            &body_for_link,
            &formatting_for_link,
            &status_for_link,
            &schedule_for_link,
        );
    });
    let body_for_signature = body.clone();
    let state_for_signature = state.clone();
    let account_selector_for_signature = account_selector.clone();
    let status_for_signature = compose_status.clone();
    let schedule_for_signature = schedule_autosave.clone();
    signature.connect_clicked(move |_| {
        let account = state_for_signature
            .accounts
            .borrow()
            .get(account_selector_for_signature.selected() as usize)
            .cloned();
        let Some(account) = account else {
            status_for_signature.set_text("Add an account before inserting a signature.");
            return;
        };
        let signature = state_for_signature
            .preferences
            .borrow()
            .signature_for(&account);
        let current = text_view_contents(&body_for_signature);
        if current.contains(&signature) {
            status_for_signature.set_text("That signature is already in the message.");
            return;
        }
        let buffer = body_for_signature.buffer();
        let mut end = buffer.end_iter();
        if !current.trim().is_empty() {
            buffer.insert(&mut end, "\n\n");
        }
        buffer.insert(&mut end, &signature);
        status_for_signature.set_text("Signature inserted");
        schedule_for_signature();
    });
    for entry in [&to, &cc, &bcc, &subject] {
        let schedule = schedule_autosave.clone();
        entry.connect_changed(move |_| schedule());
    }
    let schedule = schedule_autosave.clone();
    body.buffer().connect_changed(move |_| schedule());

    // Send later picks a time, then runs the normal Send checks with it.
    let scheduled_at: Rc<Cell<Option<chrono::DateTime<chrono::Utc>>>> = Rc::new(Cell::new(None));
    {
        let scheduled_at = scheduled_at.clone();
        let send = send.clone();
        let window = window.clone();
        send_later.connect_clicked(move |_| {
            let scheduled_at = scheduled_at.clone();
            let send = send.clone();
            extras::pick_send_later(&window, move |at| {
                scheduled_at.set(Some(at.with_timezone(&chrono::Utc)));
                send.emit_clicked();
            });
        });
    }
    let state_for_send = state.clone();
    let window_for_send = window.clone();
    let account_selector_for_send = account_selector.clone();
    let attachments_for_send = attachment_paths.clone();
    let draft_id_for_send = draft_id.clone();
    send.connect_clicked(move |button| {
        let schedule = scheduled_at.take();
        let to_value = to.text().trim().to_string();
        if to_value.is_empty() {
            compose_status.set_text("Add at least one recipient.");
            return;
        }
        if let Err(error) = mail::validate_recipients(&to_value) {
            compose_status.set_text(&error);
            return;
        }
        let subject_value = subject.text().to_string();
        let (body_value, body_html) =
            composer_contents(&body, format_selector.selected() == 1, &formatting);
        let cc_value = cc.text().trim().to_string();
        let bcc_value = bcc.text().trim().to_string();
        let cc_values = match mail::validate_recipients(&cc_value) {
            Ok(recipients) => recipients,
            Err(error) => {
                compose_status.set_text(&error);
                return;
            }
        };
        let bcc_values = match mail::validate_recipients(&bcc_value) {
            Ok(recipients) => recipients,
            Err(error) => {
                compose_status.set_text(&error);
                return;
            }
        };
        let attachments = attachments_for_send.borrow().clone();
        if state_for_send.demo_mode {
            if let Some(draft_id) = draft_id_for_send.get() {
                let database = state_for_send.database.clone();
                std::thread::spawn(move || {
                    let _ = database.delete_message(draft_id);
                    mail::outbox::remove_draft_files(draft_id);
                });
            }
            set_status(&state_for_send, "Preview message queued");
            window_for_send.close();
            return;
        }
        let Some(account) = state_for_send
            .accounts
            .borrow()
            .get(account_selector_for_send.selected() as usize)
            .cloned()
            .or_else(|| state_for_send.accounts.borrow().first().cloned())
        else {
            compose_status.set_text("Add an account before sending.");
            return;
        };
        let Some(account_id) = account.id else {
            compose_status.set_text("This account is not ready to send mail yet.");
            return;
        };
        let undo_seconds = state_for_send.preferences.borrow().undo_send_seconds;
        if schedule.is_some() || undo_seconds > 0 {
            let send_at = schedule.unwrap_or_else(|| {
                chrono::Utc::now() + chrono::Duration::seconds(undo_seconds as i64)
            });
            extras::queue_composed(
                state_for_send.clone(),
                window_for_send.clone(),
                button.clone(),
                compose_status.clone(),
                draft_id_for_send.clone(),
                extras::Composed {
                    account,
                    to: to_value,
                    cc: cc_values,
                    bcc: bcc_values,
                    subject: subject_value,
                    body: body_value,
                    body_html,
                    attachments,
                },
                send_at,
                schedule.is_none().then_some(undo_seconds),
            );
            return;
        }
        button.set_sensitive(false);
        compose_status.set_text("Sending securely…");
        let (sender, receiver) = async_channel::bounded(1);
        let database = state_for_send.database.clone();
        std::thread::spawn(move || {
            let result = mail::credentials::load_auth_material(
                &account.email,
                "smtp",
                &account.outgoing.auth,
            )
            .map_err(|error| {
                mail::credentials::friendly_load_error("SMTP", &account.outgoing.auth, &error)
            })
            .and_then(|auth| {
                match mail::smtp::send_text_with_auth(
                    &account,
                    &auth,
                    &to_value,
                    &cc_values,
                    &bcc_values,
                    &subject_value,
                    &body_value,
                    body_html.as_deref(),
                    &attachments,
                ) {
                    Ok(()) => Ok(SendDisposition::Sent),
                    Err(error) => {
                        let error_text = error.to_string();
                        let retryable = error.is_retryable();
                        mail::outbox::queue_failed_send(
                            &database,
                            account_id,
                            &to_value,
                            &cc_values,
                            &bcc_values,
                            &subject_value,
                            &body_value,
                            body_html.as_deref(),
                            &attachments,
                            &error_text,
                            retryable,
                        )
                        .map(|_| SendDisposition::Queued { retryable })
                        .map_err(|queue_error| {
                            format!("{error_text}; also could not save it to Outbox: {queue_error}")
                        })
                    }
                }
            });
            let _ = sender.send_blocking(result);
        });
        let state = state_for_send.clone();
        let window = window_for_send.clone();
        let button = button.clone();
        let compose_status = compose_status.clone();
        let draft_id = draft_id_for_send.clone();
        glib::MainContext::default().spawn_local(async move {
            match receiver.recv().await {
                Ok(Ok(SendDisposition::Sent)) => {
                    if let Some(draft_id) = draft_id.get() {
                        let database = state.database.clone();
                        std::thread::spawn(move || {
                            let _ = database.delete_message(draft_id);
                            mail::outbox::remove_draft_files(draft_id);
                        });
                    }
                    set_status(&state, "Message sent");
                    window.close();
                }
                Ok(Ok(SendDisposition::Queued { retryable })) => {
                    if let Some(draft_id) = draft_id.get() {
                        let database = state.database.clone();
                        std::thread::spawn(move || {
                            let _ = database.delete_message(draft_id);
                            mail::outbox::remove_draft_files(draft_id);
                        });
                    }
                    refresh_cached_view(&state);
                    set_status(
                        &state,
                        if retryable {
                            "Message saved to Outbox; it will retry when online"
                        } else {
                            "Message saved to Outbox; fix the issue and choose Retry now"
                        },
                    );
                    window.close();
                }
                Ok(Err(error)) => {
                    button.set_sensitive(true);
                    compose_status.set_text(&format!("Couldn’t send this message: {error}"));
                }
                Err(_) => {
                    button.set_sensitive(true);
                    compose_status.set_text("The send worker stopped unexpectedly.");
                }
            }
        });
    });
    let send_for_keyboard = send.clone();
    let send_key_controller = gtk::EventControllerKey::new();
    send_key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    send_key_controller.connect_key_pressed(move |_, key, _, modifiers| {
        if modifiers.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::Return {
            send_for_keyboard.emit_clicked();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(send_key_controller);
    let _ = attach;
    window.set_content(Some(&root));
    window.present();
}

fn schedule_draft_autosave(
    state: Rc<AppState>,
    draft_id: Rc<Cell<Option<i64>>>,
    account_selector: gtk::DropDown,
    to: gtk::Entry,
    cc: gtk::Entry,
    bcc: gtk::Entry,
    subject: gtk::Entry,
    body: gtk::TextView,
    format_selector: gtk::DropDown,
    formatting: Rc<ComposerFormatting>,
    attachment_paths: Rc<RefCell<Vec<PathBuf>>>,
    cancelled: Rc<Cell<bool>>,
    status: gtk::Label,
    revision: Rc<Cell<u64>>,
) {
    let token = revision.get().wrapping_add(1);
    revision.set(token);
    glib::timeout_add_local_once(Duration::from_secs(2), move || {
        if revision.get() == token {
            save_draft_async(
                state,
                draft_id,
                account_selector,
                to,
                cc,
                bcc,
                subject,
                body,
                format_selector,
                formatting,
                attachment_paths,
                cancelled,
                status,
                "Saving draft…",
            );
        }
    });
}

fn save_draft_async(
    state: Rc<AppState>,
    draft_id: Rc<Cell<Option<i64>>>,
    account_selector: gtk::DropDown,
    to: gtk::Entry,
    cc: gtk::Entry,
    bcc: gtk::Entry,
    subject: gtk::Entry,
    body: gtk::TextView,
    format_selector: gtk::DropDown,
    formatting: Rc<ComposerFormatting>,
    attachment_paths: Rc<RefCell<Vec<PathBuf>>>,
    cancelled: Rc<Cell<bool>>,
    status: gtk::Label,
    status_text: &'static str,
) {
    if cancelled.get() {
        return;
    }
    let to_value = to.text().trim().to_string();
    let cc_value = cc.text().trim().to_string();
    let bcc_value = bcc.text().trim().to_string();
    let recipients = compose_recipient_summary(&to_value, &cc_value, &bcc_value);
    let subject = subject.text().to_string();
    let (body, body_html) = composer_contents(&body, format_selector.selected() == 1, &formatting);
    let source_paths = attachment_paths.borrow().clone();
    if recipients.is_empty()
        && subject.trim().is_empty()
        && body.trim().is_empty()
        && source_paths.is_empty()
    {
        return;
    }
    let account_id = state
        .accounts
        .borrow()
        .get(account_selector.selected() as usize)
        .and_then(|account| account.id);
    let existing_id = draft_id.get();
    let database = state.database.clone();
    status.set_text(status_text);
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = (|| {
            let id = match existing_id {
                Some(existing_id) => existing_id,
                None => database.save_draft_with_html(
                    account_id,
                    &recipients,
                    &subject,
                    &body,
                    body_html.as_deref(),
                )?,
            };
            let staged = mail::outbox::stage_draft_attachments(id, &source_paths)
                .map_err(|error| crate::database::DatabaseError::InvalidValue(error.to_string()))?;
            let metadata = staged
                .iter()
                .map(|attachment| AttachmentInfo {
                    filename: attachment.filename.clone(),
                    content_type: "application/octet-stream".into(),
                    size: std::fs::metadata(&attachment.path)
                        .map(|metadata| metadata.len())
                        .unwrap_or_default(),
                    cache_path: attachment.path.clone(),
                    content_id: None,
                })
                .collect::<Vec<_>>();
            let id = database.update_draft_with_html_and_attachments(
                id,
                account_id,
                &recipients,
                &subject,
                &body,
                body_html.as_deref(),
                &metadata,
            )?;
            Ok::<_, crate::database::DatabaseError>((id, staged))
        })()
        .map_err(|error| error.to_string());
        let _ = sender.send_blocking(result);
    });
    glib::MainContext::default().spawn_local(async move {
        match receiver.recv().await {
            Ok(Ok((id, staged))) => {
                if cancelled.get() {
                    discard_draft_async(state.clone(), Some(id));
                    return;
                }
                draft_id.set(Some(id));
                let staged_paths = staged
                    .iter()
                    .map(|attachment| PathBuf::from(&attachment.path))
                    .collect::<Vec<_>>();
                *attachment_paths.borrow_mut() = staged_paths;
                status.set_text("Draft saved locally");
            }
            Ok(Err(error)) => status.set_text(&format!("Couldn’t save this draft: {error}")),
            Err(_) => status.set_text("The draft worker stopped unexpectedly."),
        }
    });
}

fn compose_recipient_summary(to: &str, cc: &str, bcc: &str) -> String {
    let mut fields = Vec::new();
    if !to.trim().is_empty() {
        fields.push(to.trim().to_string());
    }
    if !cc.trim().is_empty() {
        fields.push(format!("Cc: {}", cc.trim()));
    }
    if !bcc.trim().is_empty() {
        fields.push(format!("Bcc: {}", bcc.trim()));
    }
    fields.join("\n")
}

#[derive(Debug, Default, PartialEq, Eq)]
struct DraftRecipients {
    to: String,
    cc: String,
    bcc: String,
}

fn parse_draft_recipients(value: &str) -> DraftRecipients {
    let mut recipients = DraftRecipients::default();
    for line in value.lines() {
        let line = line.trim();
        let (field, address) = line
            .split_once(':')
            .map(|(field, address)| (Some(field.trim()), address.trim()))
            .unwrap_or((None, line));
        let target = match field.map(str::to_ascii_lowercase).as_deref() {
            Some("cc") => &mut recipients.cc,
            Some("bcc") => &mut recipients.bcc,
            _ => &mut recipients.to,
        };
        if address.is_empty() {
            continue;
        }
        if !target.is_empty() {
            target.push_str("; ");
        }
        target.push_str(address);
    }
    recipients
}

fn delete_local_message(state: &Rc<AppState>, message_id: i64) {
    state
        .messages
        .borrow_mut()
        .retain(|message| message.id != message_id);
    if *state.selected_message.borrow() == Some(message_id) {
        state.selected_message.replace(None);
        render_reader(state, None);
    }
    let database = state.database.clone();
    std::thread::spawn(move || {
        let _ = database.delete_message(message_id);
        mail::outbox::remove_draft_files(message_id);
    });
    set_status(state, "Draft deleted");
    render_sidebar(state);
    render_messages(state, state.search_entry.text().as_str());
}

fn discard_draft_async(state: Rc<AppState>, draft_id: Option<i64>) {
    let Some(draft_id) = draft_id else {
        return;
    };
    let database = state.database.clone();
    std::thread::spawn(move || {
        let _ = database.delete_message(draft_id);
        mail::outbox::remove_draft_files(draft_id);
    });
}

fn text_view_contents(view: &gtk::TextView) -> String {
    let buffer = view.buffer();
    buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .to_string()
}

fn form_row(label: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_margin_top(8);
    let label_widget = gtk::Label::new(Some(label));
    label_widget.set_width_chars(17);
    label_widget.set_xalign(0.0);
    label_widget.add_css_class("mail-reader-meta");
    row.append(&label_widget);
    row.append(widget);
    row
}

fn append_attachment_chip(list: &gtk::Box, filename: &str) {
    let chip = gtk::Label::new(Some(&format!("  {filename}  ")));
    chip.add_css_class("mail-attachment-chip");
    chip.set_max_width_chars(34);
    chip.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    list.append(&chip);
}

fn preference_switch_row<F>(
    state: &Rc<AppState>,
    session: &Rc<SettingsSession>,
    save_button: &gtk::Button,
    label: &str,
    active: bool,
    setter: F,
) -> gtk::Box
where
    F: Fn(&mut preferences::Preferences, bool) + 'static,
{
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("mail-settings-preference-row");
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    let switcher = gtk::Switch::new();
    switcher.set_valign(gtk::Align::Center);
    switcher.set_active(active);
    let state = state.clone();
    let session = session.clone();
    let save_button = save_button.clone();
    switcher.connect_active_notify(move |switcher| {
        let mut preferences = state.preferences.borrow_mut();
        setter(&mut preferences, switcher.is_active());
        drop(preferences);
        mark_settings_dirty(&session, &save_button);
    });
    row.append(&text);
    row.append(&switcher);
    row
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tooltip));
    button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    button.set_valign(gtk::Align::Center);
    button
}

fn clear(widget: &impl IsA<gtk::Widget>) {
    let widget = widget.as_ref();
    while let Some(child) = widget.first_child() {
        if let Ok(list) = widget.clone().downcast::<gtk::ListBox>() {
            list.remove(&child);
        } else if let Ok(container) = widget.clone().downcast::<gtk::Box>() {
            container.remove(&child);
        } else {
            break;
        }
    }
}

fn set_status(state: &AppState, message: &str) {
    state.status.set_text(message);
    state
        .status
        .set_tooltip_text((!message.is_empty()).then_some(message));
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
                let mut prefs = preferences::Preferences::default();
                prefs.show_personal_calendar = personal_visible;
                prefs
                    .calendar_subscriptions
                    .push(crate::subscriptions::Subscription {
                        name: "Spurs".into(),
                        url: "https://example.com/feed.ics".into(),
                        visible: feed_visible,
                    });
                let events =
                    combine_calendar_events(&prefs, vec![event.clone()], &HashMap::new(), |_| {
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
                    events.iter().filter(|event| event.subscription).count(),
                    usize::from(feed_visible)
                );
                if feed_visible {
                    assert!(events.iter().any(|event| event.source == "Spurs"));
                }
            }
        }
    }

    fn find_label(widget: &gtk::Widget, needle: &str) -> bool {
        if let Some(label) = widget.downcast_ref::<gtk::Label>()
            && label.text().contains(needle)
        {
            return true;
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if find_label(&current, needle) {
                return true;
            }
            child = current.next_sibling();
        }
        false
    }

    /// Saves a PNG of a widget when OMARCHY_MAIL_SHOTS names a directory.
    fn save_shot(widget: &impl IsA<gtk::Widget>, name: &str) {
        let Some(directory) = std::env::var_os("OMARCHY_MAIL_SHOTS") else {
            return;
        };
        let paintable = gtk::WidgetPaintable::new(Some(widget));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, widget.width() as f64, widget.height() as f64);
        if let (Some(node), Some(native)) = (snapshot.to_node(), widget.native())
            && let Some(renderer) = native.renderer()
        {
            let texture = renderer.render_texture(&node, None);
            let _ =
                texture.save_to_png(std::path::Path::new(&directory).join(format!("{name}.png")));
        }
    }

    fn find_widget<T: IsA<gtk::Widget>>(
        widget: &gtk::Widget,
        test: &dyn Fn(&T) -> bool,
    ) -> Option<T> {
        if let Some(found) = widget.downcast_ref::<T>()
            && test(found)
        {
            return Some(found.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_widget(&current, test) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }

    #[test]
    #[ignore = "Requires a GTK display; opens the new feature screens against a temporary database"]
    fn gtk_new_feature_screens_build_cleanly() {
        adw::init().unwrap();
        let pump = |duration| {
            let until = std::time::Instant::now() + duration;
            while std::time::Instant::now() < until {
                while glib::MainContext::default().pending() {
                    glib::MainContext::default().iteration(false);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let directory = tempfile::tempdir().unwrap();
        let database = Database::open(directory.path()).unwrap();
        let mut account = Account::new("jim@example.com", "Jim");
        account.id = Some(database.save_account(&account).unwrap());
        let invite_path = directory.path().join("invite.ics");
        std::fs::write(&invite_path, "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:x@example.com\r\nDTSTART:20261120T100000Z\r\nDTEND:20261120T110000Z\r\nSUMMARY:Quarterly review\r\nORGANIZER;CN=Ann:mailto:ann@example.com\r\nATTENDEE:mailto:jim@example.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n").unwrap();
        let mut messages = Message::demo_messages();
        for (index, message) in messages.iter_mut().enumerate() {
            message.account_id = account.id;
            message.folder = if index == 1 {
                "Sent".into()
            } else {
                "Inbox".into()
            };
            message.thread_key = Some(format!("smoke-{index}"));
            message.body_html = None;
            message.attachments.clear();
        }
        messages[1].recipients = "Anna Karenina <anna@example.com>".into();
        messages[0].list_unsubscribe = Some("<https://list.example/u>".into());
        messages[0].list_unsubscribe_one_click = true;
        messages[0].attachments = vec![AttachmentInfo {
            filename: "invite.ics".into(),
            content_type: "text/calendar".into(),
            size: 300,
            cache_path: invite_path.to_string_lossy().into(),
            content_id: None,
        }];
        database.upsert_messages(&messages).unwrap();
        let event_id = database
            .create_calendar_event(&CalendarEvent {
                id: 0,
                title: "Smoke event".into(),
                notes: String::new(),
                starts_at: format!("{} 09:00", Local::now().format("%Y-%m-%d")),
                ends_at: format!("{} 10:00", Local::now().format("%Y-%m-%d")),
                location: "Here".into(),
                message_id: None,
            })
            .unwrap();
        let vertical = || gtk::Box::new(gtk::Orientation::Vertical, 0);
        let middle = vertical();
        let list = gtk::ListBox::new();
        middle.append(&list);
        let (monitor_sender, _) = async_channel::unbounded();
        let (outbox_sender, _) = async_channel::unbounded();
        let state = Rc::new(AppState {
            window: adw::ApplicationWindow::builder()
                .title("Feature smoke test")
                .default_width(1000)
                .default_height(700)
                .build(),
            database,
            accounts: RefCell::new(vec![account]),
            preferences: RefCell::new(preferences::Preferences::default()),
            folders: RefCell::new(Vec::new()),
            messages: RefCell::new(messages.clone()),
            sidebar: vertical(),
            sidebar_structure: RefCell::new(None),
            sidebar_rows: RefCell::new(Vec::new()),
            message_list: list,
            displayed_messages: RefCell::new(Vec::new()),
            displayed_date_format: RefCell::new(String::new()),
            refreshing_selection: Cell::new(false),
            middle: middle.clone(),
            sidebar_scroll: gtk::ScrolledWindow::new(),
            reader: vertical(),
            reader_snapshot: RefCell::new(None),
            navigation: gtk::Button::new(),
            search_entry: gtk::SearchEntry::new(),
            empty_trash_button: gtk::Button::new(),
            search_results: RefCell::new(None),
            search_generation: Cell::new(0),
            search_pending: Cell::new(false),
            cache_load_generation: Cell::new(0),
            cache_load_pending: Cell::new(false),
            scope: RefCell::new(MailScope::Unified("Inbox".into())),
            search_filters: RefCell::new(SearchFilters::default()),
            selected_message: RefCell::new(None),
            read_dwell_generation: Cell::new(0),
            calendar_sync_busy: Cell::new(false),
            calendar_sync_status: RefCell::new(String::new()),
            planner: RefCell::new(None),
            account_expanded: RefCell::new(HashMap::new()),
            narrow_mode: Cell::new(false),
            mobile_mode: Cell::new(false),
            sidebar_revealed: Cell::new(false),
            allowed_remote_images: RefCell::new(HashSet::new()),
            monitor_sender,
            monitor_stops: RefCell::new(HashMap::new()),
            outbox_sender,
            outbox_stops: RefCell::new(HashMap::new()),
            status: gtk::Label::new(None),
            selection_bar: vertical(),
            selection_count: gtk::Label::new(None),
            selected_messages: RefCell::new(HashSet::new()),
            selection_anchor: Cell::new(None),
            undo_button: gtk::Button::new(),
            undo_action: RefCell::new(None),
            undo_send: RefCell::new(None),
            undo_send_generation: Cell::new(0),
            server_search: gtk::Button::new(),
            auto_backup_running: Cell::new(false),
            undo_generation: Cell::new(0),
            load_more: gtk::Button::new(),
            message_offset: Cell::new(0),
            has_more_messages: Cell::new(false),
            demo_mode: false,
        });
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.append(&state.sidebar);
        content.append(&state.reader);
        state.window.set_content(Some(&content));
        state.window.present();
        render_sidebar(&state);
        assert!(find_label(state.sidebar.upcast_ref(), "Snoozed"));

        // Reader: Snooze, Unsubscribe and the parsed invitation banner.
        state.selected_message.replace(Some(messages[0].id));
        render_reader(&state, Some(messages[0].clone()));
        pump(Duration::from_millis(2500));
        let reader: gtk::Widget = state.reader.clone().upcast();
        assert!(find_label(&reader, "Unsubscribe"));
        assert!(find_label(&reader, "Snooze"));
        assert!(
            find_label(&reader, "Invitation: Quarterly review"),
            "invitation banner"
        );
        assert!(find_label(&reader, "Accept"));
        save_shot(&state.window, "reader");

        // Snoozing hides it from the Inbox and shows it under Snoozed.
        state
            .database
            .snooze_message(messages[0].id, "2099-01-01T00:00:00+00:00")
            .unwrap();
        assert!(
            state
                .database
                .list_messages(None, "Inbox")
                .unwrap()
                .iter()
                .all(|m| m.id != messages[0].id)
        );
        state.reader_snapshot.replace(None);
        render_reader(&state, Some(messages[0].clone()));
        pump(Duration::from_millis(100));
        assert!(find_label(state.reader.upcast_ref(), "Snoozed until"));

        // Planner: month, week and agenda views; details; editor.
        open_planner_window(state.clone(), PlannerTab::Calendar, None);
        pump(Duration::from_millis(300));
        let (planner, _) = live_planner(&state).unwrap();
        assert!(find_label(planner.upcast_ref(), "Smoke event"));
        save_shot(&planner, "planner-month");
        let views = find_widget::<gtk::DropDown>(planner.upcast_ref(), &|d| {
            d.tooltip_text().as_deref() == Some("Calendar view")
        })
        .unwrap();
        views.set_selected(1);
        pump(Duration::from_millis(200));
        save_shot(&planner, "planner-week");
        views.set_selected(2);
        pump(Duration::from_millis(200));
        assert!(find_label(planner.upcast_ref(), "Smoke event"));
        save_shot(&planner, "planner-agenda");
        let event = visible_calendar_events(&state)
            .into_iter()
            .find(|e| e.id == event_id)
            .unwrap();
        extras::open_event_details(
            &state,
            &planner.clone().upcast(),
            &event,
            "day-month-24-hour",
        );
        open_calendar_event_dialog(
            state.clone(),
            planner.clone().upcast(),
            None,
            false,
            None,
            None,
            Some(event.event.clone()),
        );
        pump(Duration::from_millis(200));

        // Settings (all pages) and the composer with address suggestions.
        open_settings(state.clone());
        pump(Duration::from_millis(300));
        let settings = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Window>().ok())
            .find(|w| w.title().as_deref() == Some("Omarchy Mail settings"))
            .unwrap();
        let stack = find_widget::<gtk::Stack>(settings.upcast_ref(), &|s| {
            s.child_by_name("backup").is_some()
        })
        .unwrap();
        for page in ["general", "calendar", "backup"] {
            stack.set_visible_child_name(page);
            pump(Duration::from_millis(200));
            save_shot(&settings, &format!("settings-{page}"));
            if let Some(scroll) = stack.visible_child().and_downcast::<gtk::ScrolledWindow>() {
                let adjustment = scroll.vadjustment();
                adjustment.set_value(adjustment.upper());
                pump(Duration::from_millis(200));
                save_shot(&settings, &format!("settings-{page}-bottom"));
            }
        }
        open_compose_with_context(state.clone(), None);
        pump(Duration::from_millis(500));
        let compose = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Window>().ok())
            .find(|w| w.title().as_deref() == Some("New message"))
            .expect("composer open");
        assert!(find_label(compose.upcast_ref(), "Send later"));
        let mut entries = Vec::new();
        fn collect(widget: &gtk::Widget, out: &mut Vec<gtk::Entry>) {
            if let Some(entry) = widget.downcast_ref::<gtk::Entry>() {
                out.push(entry.clone());
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                collect(&current, out);
                child = current.next_sibling();
            }
        }
        collect(compose.upcast_ref(), &mut entries);
        let to = entries
            .iter()
            .find(|e| e.placeholder_text().as_deref() == Some("Recipients"))
            .unwrap();
        to.grab_focus();
        to.set_text("ann");
        pump(Duration::from_millis(200));
        let popover = to
            .last_child()
            .and_then(|w| w.downcast::<gtk::Popover>().ok())
            .expect("suggestions");
        assert!(popover.is_visible());
        assert!(find_label(popover.upcast_ref(), "anna@example.com"));
        save_shot(&compose, "compose");
        pump(Duration::from_millis(1500));
        for window in gtk::Window::list_toplevels() {
            if let Ok(window) = window.downcast::<gtk::Window>() {
                window.close();
            }
        }
        pump(Duration::from_millis(100));
    }

    #[test]
    #[ignore = "Requires a GTK display; uses only an isolated temporary database and demo messages"]
    fn gtk_refresh_keeps_non_top_email_selected() {
        adw::init().unwrap();
        let pump = |duration| {
            let until = std::time::Instant::now() + duration;
            while std::time::Instant::now() < until {
                while glib::MainContext::default().pending() {
                    glib::MainContext::default().iteration(false);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let directory = tempfile::tempdir().unwrap();
        let vertical = || gtk::Box::new(gtk::Orientation::Vertical, 0);
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Multiple);
        let middle = vertical();
        middle.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .vexpand(true)
                .build(),
        );
        let (monitor_sender, _) = async_channel::unbounded();
        let (outbox_sender, _) = async_channel::unbounded();
        let mut messages = Message::demo_messages();
        for (index, message) in messages.iter_mut().enumerate() {
            message.folder = "Inbox".into();
            message.thread_key = Some(format!("test-{index}"));
            message.unread = true;
            message.body_html = None;
            message.attachments.clear();
        }
        let state = Rc::new(AppState {
            window: adw::ApplicationWindow::builder()
                .title("Mail refresh regression test")
                .default_width(900)
                .default_height(600)
                .build(),
            database: Database::open(directory.path()).unwrap(),
            accounts: RefCell::new(Vec::new()),
            preferences: RefCell::new(preferences::Preferences::default()),
            folders: RefCell::new(Vec::new()),
            messages: RefCell::new(messages),
            sidebar: vertical(),
            sidebar_structure: RefCell::new(None),
            sidebar_rows: RefCell::new(Vec::new()),
            message_list: list,
            displayed_messages: RefCell::new(Vec::new()),
            displayed_date_format: RefCell::new(String::new()),
            refreshing_selection: Cell::new(false),
            middle: middle.clone(),
            sidebar_scroll: gtk::ScrolledWindow::new(),
            reader: vertical(),
            reader_snapshot: RefCell::new(None),
            navigation: gtk::Button::new(),
            search_entry: gtk::SearchEntry::new(),
            empty_trash_button: gtk::Button::new(),
            search_results: RefCell::new(None),
            search_generation: Cell::new(0),
            search_pending: Cell::new(false),
            cache_load_generation: Cell::new(0),
            cache_load_pending: Cell::new(false),
            scope: RefCell::new(MailScope::Unified("Inbox".into())),
            search_filters: RefCell::new(SearchFilters::default()),
            selected_message: RefCell::new(None),
            read_dwell_generation: Cell::new(0),
            calendar_sync_busy: Cell::new(false),
            calendar_sync_status: RefCell::new(String::new()),
            planner: RefCell::new(None),
            account_expanded: RefCell::new(HashMap::new()),
            narrow_mode: Cell::new(false),
            mobile_mode: Cell::new(false),
            sidebar_revealed: Cell::new(false),
            allowed_remote_images: RefCell::new(HashSet::new()),
            monitor_sender,
            monitor_stops: RefCell::new(HashMap::new()),
            outbox_sender,
            outbox_stops: RefCell::new(HashMap::new()),
            status: gtk::Label::new(None),
            selection_bar: vertical(),
            selection_count: gtk::Label::new(None),
            selected_messages: RefCell::new(HashSet::new()),
            selection_anchor: Cell::new(None),
            undo_button: gtk::Button::new(),
            undo_action: RefCell::new(None),
            undo_send: RefCell::new(None),
            undo_send_generation: Cell::new(0),
            server_search: gtk::Button::new(),
            auto_backup_running: Cell::new(false),
            undo_generation: Cell::new(0),
            load_more: gtk::Button::new(),
            message_offset: Cell::new(0),
            has_more_messages: Cell::new(false),
            demo_mode: true,
        });
        let pane = build_middle_and_reader(state.clone(), &middle);
        state.window.set_content(Some(&pane));
        render_messages(&state, "");
        state.window.present();
        pump(Duration::from_millis(100));
        select_message_row_at(&state, 2);
        let id = state.selected_message.borrow().unwrap();
        let row = state.message_list.row_at_index(2).unwrap();
        let original_child = row.child().unwrap();
        let reader = state.reader.first_child().unwrap();
        pump(READ_DWELL + Duration::from_millis(150));
        assert!(
            !state
                .messages
                .borrow()
                .iter()
                .find(|message| message.id == id)
                .unwrap()
                .unread
        );
        assert_eq!(*state.selected_message.borrow(), Some(id));
        assert_eq!(
            row.child().unwrap(),
            original_child,
            "read flags must not replace focused row content"
        );
        assert_eq!(state.reader.first_child().unwrap(), reader);
        assert!(row.is_selected());
        // A new arrival changes membership, forcing the rebuild path.
        let mut incoming = state.messages.borrow()[0].clone();
        incoming.id = 999999;
        incoming.thread_key = Some("new-arrival".into());
        incoming.received_at = "2099-01-01T12:00:00Z".into();
        state.messages.borrow_mut().push(incoming);
        render_messages(&state, "");
        pump(Duration::from_millis(100));
        assert_eq!(*state.selected_message.borrow(), Some(id));
        assert_eq!(
            state
                .message_list
                .selected_rows()
                .iter()
                .filter_map(message_row_id)
                .collect::<Vec<_>>(),
            vec![id]
        );
        assert_eq!(state.reader.first_child().unwrap(), reader);
        for _ in 0..3 {
            render_sidebar(&state);
            render_messages(&state, "");
            rerender_selected_reader(&state);
            pump(Duration::from_millis(50));
        }
        assert_eq!(*state.selected_message.borrow(), Some(id));
        // The new unrelated message does not change the displayed conversation.
        assert_eq!(state.reader.first_child().unwrap(), reader);
        state.window.close();
    }

    #[test]
    fn reader_content_ignores_list_only_flags() {
        let message = Message::demo_messages().remove(0);
        let mut updated = message.clone();
        updated.unread = !message.unread;
        updated.starred = !message.starred;
        updated.thread_size += 1;
        assert_eq!(reader_content(message), reader_content(updated));
    }

    #[test]
    fn reader_content_detects_document_and_identity_changes() {
        let message = Message::demo_messages().remove(0);
        for change in 0..4 {
            let mut updated = message.clone();
            match change {
                0 => updated.body.push_str("new content"),
                1 => updated.body_html = Some("<p>Updated</p>".into()),
                2 => updated.id += 1,
                _ => updated.folder = "Drafts".into(),
            }
            assert_ne!(reader_content(message.clone()), reader_content(updated));
        }
    }

    #[test]
    fn reader_snapshot_tracks_permissions_layout_and_new_replies() {
        let make_snapshot = || ReaderSnapshot {
            selected_id: 1,
            messages: vec![reader_content(Message::demo_messages().remove(0))],
            remote_images: vec![false],
            date_time_format: "day-month-24-hour".into(),
            narrow: false,
        };
        for change in 0..4 {
            let mut updated = make_snapshot();
            match change {
                0 => updated.remote_images[0] = true,
                1 => updated.narrow = true,
                2 => updated.date_time_format = "us-12-hour".into(),
                _ => updated
                    .messages
                    .push(reader_content(Message::demo_messages().remove(1))),
            }
            assert_ne!(make_snapshot(), updated);
        }
    }

    #[test]
    fn groups_messages_by_account_folder_and_thread() {
        let mut messages = Message::demo_messages();
        messages[1].thread_key = messages[0].thread_key.clone();
        let grouped = group_messages(messages);

        assert_eq!(grouped.len(), 4);
        assert_eq!(grouped[0].thread_size, 2);
        assert!(grouped[0].unread);
        assert!(grouped[0].starred);
    }

    #[test]
    fn matches_refetched_attachments_by_content_id_or_safe_metadata() {
        let inline = AttachmentInfo {
            filename: "inline-image".into(),
            content_type: "image/png".into(),
            size: 10,
            cache_path: String::new(),
            content_id: Some("logo@example.com".into()),
        };
        let refreshed_inline = AttachmentInfo {
            cache_path: "/tmp/logo.png".into(),
            ..inline.clone()
        };
        assert!(same_attachment(&inline, &refreshed_inline));

        let file = AttachmentInfo {
            filename: "notes.txt".into(),
            content_type: "text/plain".into(),
            size: 5,
            cache_path: String::new(),
            content_id: None,
        };
        let refreshed_file = AttachmentInfo {
            cache_path: "/tmp/notes.txt".into(),
            size: 99,
            ..file.clone()
        };
        assert!(same_attachment(&file, &refreshed_file));
    }

    #[test]
    fn preserves_compose_recipient_fields_without_leaking_empty_rows() {
        assert_eq!(
            compose_recipient_summary(
                "jane@example.com; team@example.com",
                "copy@example.com",
                "archive@example.com"
            ),
            "jane@example.com; team@example.com\nCc: copy@example.com\nBcc: archive@example.com"
        );
        assert_eq!(
            compose_recipient_summary("jane@example.com", "", ""),
            "jane@example.com"
        );
    }

    #[test]
    fn rehydrates_draft_recipient_fields() {
        let recipients = parse_draft_recipients(
            "jane@example.com; team@example.com\nCc: copy@example.com\nBcc: archive@example.com",
        );
        assert_eq!(
            recipients,
            DraftRecipients {
                to: "jane@example.com; team@example.com".into(),
                cc: "copy@example.com".into(),
                bcc: "archive@example.com".into(),
            }
        );
    }

    #[test]
    fn formats_message_dates_for_list_density() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
        assert_eq!(
            format_message_date_at("2026-09-01T09:04:00+01:00", today),
            "Today, 09:04"
        );
        assert_eq!(
            format_message_date_at("2026-08-31T21:04:00+01:00", today),
            "Yesterday"
        );
        assert_eq!(
            format_message_date_at("2026-01-02T11:30:00+01:00", today),
            "2 Jan"
        );
        assert_eq!(
            format_message_date_at("2025-12-31T11:30:00+00:00", today),
            "31 Dec 2025"
        );
        assert_eq!(format_message_date_at("not-a-date", today), "not-a-date");
    }

    #[test]
    fn formats_reader_dates_with_localized_full_context() {
        let formatted = format_message_datetime("2026-09-01T09:04:00+00:00");
        assert!(formatted.contains("1 September 2026 at"));
        assert!(formatted.ends_with(":04"));
    }

    #[test]
    fn combines_text_and_local_search_filters() {
        let mut message = Message::demo_messages().remove(0);
        message.sender_name = "Élodie".into();
        message.body = "Café plans for the garden photos".into();
        message.account_id = Some(7);
        message.folder = "Sent".into();
        message.received_at = "2026-08-31T14:32:00+00:00".into();
        let filters = SearchFilters {
            unread: true,
            starred: true,
            attachments: true,
            account_id: Some(7),
            folder: Some("Sent".into()),
            after: Some("2026-08-01".into()),
            before: Some("2026-08-31".into()),
        };
        assert!(search_filters_match(&message, &filters));
        assert!(search_text_matches(&message, "garden photos"));
        assert!(search_text_matches(&message, "CAFÉ"));
        assert!(!search_text_matches(&message, "garden unrelated"));
        assert!(!search_filters_match(
            &message,
            &SearchFilters {
                folder: Some("Inbox".into()),
                ..filters
            }
        ));
    }

    #[test]
    fn clamps_dialog_and_main_window_sizes_to_laptop_monitors() {
        // Desktop monitors keep preferred sizes unchanged.
        assert_eq!(clamp_dialog_size(760, 620, 2560, 1440), (760, 620));
        assert_eq!(clamp_dialog_size(640, 720, 1920, 1080), (640, 720));
        assert_eq!(clamp_main_window_size(1440, 900, 2560, 1440), (1440, 900));
        assert_eq!(clamp_main_window_size(1440, 900, 1920, 1080), (1440, 900));

        // Laptop and HiDPI-scaled monitors clamp dialogs and main window cleanly.
        for (mon_w, mon_h) in [
            (1280, 800),
            (1366, 768),
            (1280, 720),
            (1200, 675),
            (960, 540),
        ] {
            let (dw, dh) = clamp_dialog_size(760, 620, mon_w, mon_h);
            assert!(dw <= mon_w && dw > 0, "dialog w={dw} > mon_w={mon_w}");
            assert!(dh <= mon_h && dh > 0, "dialog h={dh} > mon_h={mon_h}");

            let (sw, sh) = clamp_dialog_size(640, 720, mon_w, mon_h);
            assert!(
                sw <= mon_w && sh < mon_h,
                "settings ({sw},{sh}) for ({mon_w},{mon_h})"
            );

            let (mw, mh) = clamp_main_window_size(1440, 900, mon_w, mon_h);
            assert!(
                mw < mon_w && mh < mon_h,
                "main ({mw},{mh}) for ({mon_w},{mon_h})"
            );
        }
        assert_eq!(clamp_dialog_size(760, 620, 960, 540), (760, 444));
        assert_eq!(clamp_dialog_width(420, 320), 320);
        assert_eq!(clamp_dialog_size(760, 620, 0, 0), (760, 620));
    }

    #[test]
    fn clamps_pane_widths_for_narrow_and_laptop_screens() {
        // Desktop width preserves saved desktop preferences.
        assert_eq!(responsive_pane_widths(1920, 320, 520), (320, 520));
        assert_eq!(responsive_pane_widths(1440, 258, 440), (258, 440));

        // Oversized desktop widths restored on laptop screens leave room for all reader actions.
        for width in [1280, 1128, 980] {
            let (sidebar, middle) = responsive_pane_widths(width, 380, 750);
            let min_expected = if width >= 1060 { 520 } else { 490 };
            assert!(
                width - sidebar - middle >= min_expected,
                "width={width} sidebar={sidebar} middle={middle} left {} (< {min_expected})",
                width - sidebar - middle
            );
        }

        // Narrow (2-pane) and mobile modes clamp sidebar cleanly.
        let (narrow_sidebar, _) = responsive_pane_widths(850, 380, 750);
        assert!(narrow_sidebar <= 255);
        let (mobile_sidebar, _) = responsive_pane_widths(600, 380, 750);
        assert!(mobile_sidebar <= 240);
    }

    #[test]
    #[ignore = "Requires a GTK display; verifies dialogs and reply buttons stay on-screen on laptop displays"]
    fn gtk_dialogs_and_reply_buttons_fit_on_laptop_screens() {
        adw::init().unwrap();
        theme::install();
        let pump = |duration| {
            let until = std::time::Instant::now() + duration;
            while std::time::Instant::now() < until {
                while glib::MainContext::default().pending() {
                    glib::MainContext::default().iteration(false);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let (mon_w, mon_h) = primary_monitor_bounds().expect("primary monitor bounds");

        fn collect_widgets<T: IsA<gtk::Widget>>(widget: &gtk::Widget, out: &mut Vec<T>) {
            if let Ok(found) = widget.clone().downcast::<T>() {
                out.push(found);
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                collect_widgets(&current, out);
                child = current.next_sibling();
            }
        }

        fn find_button(search_root: &gtk::Widget, label: &str) -> gtk::Button {
            find_widget::<gtk::Button>(search_root, &|button| {
                button.is_visible()
                    && (button.label().as_deref() == Some(label)
                        || find_widget::<gtk::Label>(button.upcast_ref(), &|l| l.text() == label)
                            .is_some())
            })
            .unwrap_or_else(|| panic!("missing button '{label}'"))
        }

        fn assert_dialog_and_buttons_fit(
            window: &gtk::Window,
            search_root: &gtk::Widget,
            mon_w: i32,
            mon_h: i32,
            buttons: &[&str],
        ) {
            let w = window.width();
            let h = window.height();
            assert!(
                w > 0 && w <= mon_w && h > 0 && h <= mon_h,
                "window {:?} size {w}x{h} exceeds monitor {mon_w}x{mon_h}",
                window.title()
            );
            for label in buttons {
                let button = find_button(search_root, label);
                let bounds = button
                    .compute_bounds(window)
                    .unwrap_or_else(|| panic!("no bounds for button '{label}'"));
                let (x, y, bw, bh) = (bounds.x(), bounds.y(), bounds.width(), bounds.height());
                assert!(
                    x >= -0.5 && y >= -0.5 && x + bw <= w as f32 + 1.0 && y + bh <= h as f32 + 1.0,
                    "button '{label}' bounds ({x},{y},{bw}x{bh}) outside {:?} ({w}x{h}) on monitor {mon_w}x{mon_h}",
                    window.title()
                );
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let database = Database::open(directory.path()).unwrap();
        let mut account = Account::new("laptop@example.com", "Laptop User");
        account.id = Some(database.save_account(&account).unwrap());
        let long_body = (1..=120)
            .map(|i| format!("Line {i}: This is a quoted email line that would previously stretch the compose window past the bottom edge."))
            .collect::<Vec<_>>()
            .join("\n");
        let many_recipients = (1..=15)
            .map(|i| format!("recipient{i}@example.com"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut demo = Message::demo_messages();
        for (i, message) in demo.iter_mut().enumerate() {
            message.account_id = account.id;
            message.folder = "Inbox".into();
            message.thread_key = Some(format!("laptop-{i}"));
            message.body_html = None;
            message.attachments.clear();
        }
        demo[0].subject =
            "Quarterly laptop resolution check with a fairly long subject line".into();
        demo[0].recipients = many_recipients;
        demo[0].body = long_body;
        database.upsert_messages(&demo).unwrap();
        let messages = database.list_messages(None, "Inbox").unwrap();
        let msg = messages
            .iter()
            .find(|m| m.subject.starts_with("Quarterly laptop resolution check"))
            .cloned()
            .expect("long message");

        let (default_w, default_h) = main_window_default_size();
        let status = gtk::Label::new(Some("Ready"));
        status.add_css_class("mail-status");
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        status.set_max_width_chars(36);
        let (header, _compose, _refresh, _settings, navigation, undo_button) =
            build_header(&status);
        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&sidebar)
            .build();
        let message_list = gtk::ListBox::new();
        message_list.set_selection_mode(gtk::SelectionMode::Multiple);
        let middle = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let (filter_bar, search_entry, _filter_btn, empty_trash_button) = build_filter_bar();
        let (selection_bar, selection_count, ..) = build_selection_bar();
        middle.append(&filter_bar);
        middle.append(&selection_bar);
        middle.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&message_list)
                .build(),
        );
        let reader = gtk::Box::new(gtk::Orientation::Vertical, 0);
        reader.set_vexpand(true);
        let main_window = adw::ApplicationWindow::builder()
            .title("Laptop layout test")
            .default_width(default_w)
            .default_height(default_h)
            .build();
        let content = gtk::Paned::new(gtk::Orientation::Horizontal);
        content.set_start_child(Some(&sidebar_scroll));
        content.set_resize_start_child(false);
        content.set_shrink_start_child(true);
        content.set_resize_end_child(true);
        content.set_shrink_end_child(true);
        let shell = gtk::Box::new(gtk::Orientation::Vertical, 0);
        shell.append(&header);
        shell.append(&content);
        main_window.set_content(Some(&shell));

        let (monitor_sender, _) = async_channel::unbounded();
        let (outbox_sender, _) = async_channel::unbounded();
        let mut prefs = preferences::Preferences::default();
        prefs.sidebar_width = 380;
        prefs.message_list_width = 750;
        let state = Rc::new(AppState {
            window: main_window.clone(),
            database,
            accounts: RefCell::new(vec![account]),
            preferences: RefCell::new(prefs),
            folders: RefCell::new(Vec::new()),
            messages: RefCell::new(messages.clone()),
            sidebar,
            sidebar_structure: RefCell::new(None),
            sidebar_rows: RefCell::new(Vec::new()),
            message_list,
            displayed_messages: RefCell::new(Vec::new()),
            displayed_date_format: RefCell::new(String::new()),
            refreshing_selection: Cell::new(false),
            middle: middle.clone(),
            sidebar_scroll,
            reader,
            reader_snapshot: RefCell::new(None),
            navigation,
            search_entry,
            empty_trash_button,
            search_results: RefCell::new(None),
            search_generation: Cell::new(0),
            search_pending: Cell::new(false),
            cache_load_generation: Cell::new(0),
            cache_load_pending: Cell::new(false),
            scope: RefCell::new(MailScope::Unified("Inbox".into())),
            search_filters: RefCell::new(SearchFilters::default()),
            selected_message: RefCell::new(None),
            read_dwell_generation: Cell::new(0),
            calendar_sync_busy: Cell::new(false),
            calendar_sync_status: RefCell::new(String::new()),
            planner: RefCell::new(None),
            account_expanded: RefCell::new(HashMap::new()),
            narrow_mode: Cell::new(false),
            mobile_mode: Cell::new(false),
            sidebar_revealed: Cell::new(false),
            allowed_remote_images: RefCell::new(HashSet::new()),
            monitor_sender,
            monitor_stops: RefCell::new(HashMap::new()),
            outbox_sender,
            outbox_stops: RefCell::new(HashMap::new()),
            status,
            selection_bar,
            selection_count,
            selected_messages: RefCell::new(HashSet::new()),
            selection_anchor: Cell::new(None),
            undo_button,
            undo_action: RefCell::new(None),
            undo_send: RefCell::new(None),
            undo_send_generation: Cell::new(0),
            server_search: gtk::Button::new(),
            auto_backup_running: Cell::new(false),
            undo_generation: Cell::new(0),
            load_more: gtk::Button::new(),
            message_offset: Cell::new(0),
            has_more_messages: Cell::new(false),
            demo_mode: true,
        });
        let reader_pane = build_middle_and_reader(state.clone(), &middle);
        content.set_end_child(Some(&reader_pane));
        let applying_layout = Rc::new(Cell::new(false));
        let last_width = Rc::new(Cell::new(0));
        render_sidebar(&state);
        render_messages(&state, "");
        set_status(
            &state,
            "Synchronising a very long status message with detailed IMAP server diagnostics that previously pushed the entire Omarchy Mail main window past the laptop edge",
        );
        state.window.present();
        pump(Duration::from_millis(250));
        let actual_w = state.window.width();
        apply_responsive_layout(&state, actual_w);
        clamp_panes_for_width(
            &state,
            &content,
            &reader_pane,
            actual_w,
            &applying_layout,
            &last_width,
        );
        pump(Duration::from_millis(250));

        // Verify compact sidebar and message row heights.
        let sidebar_button = find_widget::<gtk::Button>(state.sidebar.upcast_ref(), &|b| {
            b.has_css_class("mail-sidebar-button") && b.is_visible()
        })
        .expect("sidebar row button");
        assert!(
            sidebar_button.height() > 0 && sidebar_button.height() <= 36,
            "sidebar row height {} exceeds 36px",
            sidebar_button.height()
        );
        let first_row = state
            .message_list
            .row_at_index(0)
            .expect("first message row");
        assert!(
            first_row.height() > 0 && first_row.height() <= 78,
            "message row height {} exceeds 78px",
            first_row.height()
        );

        // Select two messages and verify every bulk-action button fits inside middle and window.
        let second_row = state
            .message_list
            .row_at_index(1)
            .expect("second message row");
        state.refreshing_selection.set(true);
        state.message_list.select_row(Some(&first_row));
        state.message_list.select_row(Some(&second_row));
        state.refreshing_selection.set(false);
        state
            .selected_messages
            .replace([messages[0].id, messages[1].id].into_iter().collect());
        update_selection_summary(&state);
        pump(Duration::from_millis(200));
        assert!(state.selection_bar.is_visible(), "selection bar visible");
        let middle_w = state.middle.width() as f32;
        let middle_h = state.middle.height() as f32;
        for label in ["Read", "Unread", "Star", "Archive", "Trash", "Clear"] {
            let button = find_button(state.selection_bar.upcast_ref(), label);
            let mb = button
                .compute_bounds(&state.middle)
                .unwrap_or_else(|| panic!("no middle bounds for selection button '{label}'"));
            assert!(
                mb.x() >= -0.5
                    && mb.y() >= -0.5
                    && mb.x() + mb.width() <= middle_w + 1.0
                    && mb.y() + mb.height() <= middle_h + 1.0,
                "selection button '{label}' bounds ({},{},{}x{}) outside middle ({middle_w}x{middle_h}) on monitor {mon_w}x{mon_h}",
                mb.x(),
                mb.y(),
                mb.width(),
                mb.height()
            );
        }
        assert_dialog_and_buttons_fit(
            state.window.upcast_ref(),
            state.selection_bar.upcast_ref(),
            mon_w,
            mon_h,
            &["Read", "Unread", "Star", "Archive", "Trash", "Clear"],
        );
        save_shot(&state.window, "laptop-multiselect");

        // Clear multi-select and verify reader action buttons.
        clear_selected_rows(&state);
        state.selected_message.replace(Some(msg.id));
        render_reader(&state, Some(msg.clone()));
        pump(Duration::from_millis(250));
        assert_dialog_and_buttons_fit(
            state.window.upcast_ref(),
            state.reader.upcast_ref(),
            mon_w,
            mon_h,
            &["Reply", "Reply all", "Forward", "Archive", "Delete"],
        );
        save_shot(&state.window, "laptop-reader");

        let find_toplevel = |title: &str| {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Window>().ok())
                .find(|w| w.title().as_deref() == Some(title))
                .unwrap_or_else(|| panic!("window '{title}' not found"))
        };

        // 1. Reply to 120-line email
        open_compose_with_context(
            state.clone(),
            Some(ComposeContext::Reply {
                message: msg.clone(),
                reply_all: false,
            }),
        );
        pump(Duration::from_millis(250));
        let reply_win = find_toplevel("New message");
        let to_entry = find_widget::<gtk::Entry>(reply_win.upcast_ref(), &|entry| {
            entry.placeholder_text().as_deref() == Some("Recipients")
        })
        .expect("To entry in composer");
        assert!(
            to_entry
                .last_child()
                .and_downcast::<gtk::Popover>()
                .is_some(),
            "address suggestions popover must remain last_child of To entry"
        );
        assert_dialog_and_buttons_fit(
            &reply_win,
            reply_win.upcast_ref(),
            mon_w,
            mon_h,
            &["Attach file", "Save draft", "Cancel", "Send later…", "Send"],
        );
        save_shot(&reply_win, "laptop-reply");
        reply_win.close();
        pump(Duration::from_millis(100));

        // 2. Reply all with Bcc toggled open
        open_compose_with_context(
            state.clone(),
            Some(ComposeContext::Reply {
                message: msg.clone(),
                reply_all: true,
            }),
        );
        pump(Duration::from_millis(250));
        let reply_all_win = find_toplevel("New message");
        let bcc_toggle = find_widget::<gtk::ToggleButton>(reply_all_win.upcast_ref(), &|b| {
            b.label().as_deref() == Some("Bcc")
        })
        .unwrap();
        bcc_toggle.set_active(true);
        pump(Duration::from_millis(200));
        assert_dialog_and_buttons_fit(
            &reply_all_win,
            reply_all_win.upcast_ref(),
            mon_w,
            mon_h,
            &["Attach file", "Save draft", "Cancel", "Send later…", "Send"],
        );
        save_shot(&reply_all_win, "laptop-reply-all");
        reply_all_win.close();
        pump(Duration::from_millis(100));

        // 3. Settings
        open_settings(state.clone());
        pump(Duration::from_millis(250));
        let settings_win = find_toplevel("Omarchy Mail settings");
        assert_dialog_and_buttons_fit(
            &settings_win,
            settings_win.upcast_ref(),
            mon_w,
            mon_h,
            &["Close", "Save Changes"],
        );
        save_shot(&settings_win, "laptop-settings");
        settings_win.close();
        pump(Duration::from_millis(100));

        // 4. Add email account with Connection details expanded
        open_account_dialog(state.clone());
        pump(Duration::from_millis(200));
        let add_win = find_toplevel("Add email account");
        if let Some(expander) = find_widget::<gtk::Expander>(add_win.upcast_ref(), &|e| {
            e.label().as_deref() == Some("Connection details")
        }) {
            expander.set_expanded(true);
        }
        pump(Duration::from_millis(250));
        assert_dialog_and_buttons_fit(
            &add_win,
            add_win.upcast_ref(),
            mon_w,
            mon_h,
            &["Cancel", "Add account"],
        );
        save_shot(&add_win, "laptop-add-account");
        add_win.close();
        pump(Duration::from_millis(100));

        // 5. Edit email account with Connection details expanded
        let existing_account = state.accounts.borrow()[0].clone();
        open_account_editor(state.clone(), existing_account);
        pump(Duration::from_millis(200));
        let edit_win = find_toplevel("Edit email account");
        if let Some(expander) = find_widget::<gtk::Expander>(edit_win.upcast_ref(), &|e| {
            e.label().as_deref() == Some("Connection details")
        }) {
            expander.set_expanded(true);
        }
        pump(Duration::from_millis(250));
        assert_dialog_and_buttons_fit(
            &edit_win,
            edit_win.upcast_ref(),
            mon_w,
            mon_h,
            &["Cancel", "Check IMAP connection", "Save changes"],
        );
        edit_win.close();
        pump(Duration::from_millis(100));

        // 6. Planner (Month and Week views)
        open_planner_window(state.clone(), PlannerTab::Calendar, None);
        pump(Duration::from_millis(250));
        let (planner, _) = live_planner(&state).unwrap();
        let planner_win: gtk::Window = planner.clone().upcast();
        assert_dialog_and_buttons_fit(
            &planner_win,
            planner_win.upcast_ref(),
            mon_w,
            mon_h,
            &["Cancel", "New event"],
        );
        save_shot(&planner_win, "laptop-planner-month");
        let views = find_widget::<gtk::DropDown>(planner_win.upcast_ref(), &|d| {
            d.tooltip_text().as_deref() == Some("Calendar view")
        })
        .unwrap();
        views.set_selected(1);
        pump(Duration::from_millis(250));
        assert_dialog_and_buttons_fit(
            &planner_win,
            planner_win.upcast_ref(),
            mon_w,
            mon_h,
            &["Cancel", "New event"],
        );

        // 7. Calendar event dialog with both calendars revealed
        open_calendar_event_dialog(
            state.clone(),
            planner_win.clone(),
            None,
            false,
            None,
            None,
            None,
        );
        pump(Duration::from_millis(200));
        let event_win = find_toplevel("New calendar event");
        let mut revealers = Vec::<gtk::Revealer>::new();
        collect_widgets(event_win.upcast_ref(), &mut revealers);
        for revealer in revealers {
            revealer.set_reveal_child(true);
        }
        pump(Duration::from_millis(250));
        assert_dialog_and_buttons_fit(
            &event_win,
            event_win.upcast_ref(),
            mon_w,
            mon_h,
            &["Cancel", "Save event"],
        );
        event_win.close();
        pump(Duration::from_millis(100));

        // 8. Todo dialog with due date calendar revealed
        open_todo_dialog(state.clone(), planner_win.clone(), None, false, None);
        pump(Duration::from_millis(200));
        let todo_win = find_toplevel("New todo");
        let mut todo_revealers = Vec::<gtk::Revealer>::new();
        collect_widgets(todo_win.upcast_ref(), &mut todo_revealers);
        for revealer in todo_revealers {
            revealer.set_reveal_child(true);
        }
        pump(Duration::from_millis(250));
        assert_dialog_and_buttons_fit(
            &todo_win,
            todo_win.upcast_ref(),
            mon_w,
            mon_h,
            &["Cancel", "Add to calendar", "Save todo"],
        );
        todo_win.close();
        planner_win.close();
        state.window.close();
        pump(Duration::from_millis(100));
    }
}
