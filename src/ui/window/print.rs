//! Native message printing via an offscreen light-mode WebKitGTK WebView.
use super::*;
use std::rc::Weak;

pub(super) struct ActivePrint {
    host_window: gtk::Window,
    webview: webkit6::WebView,
    operation: Option<webkit6::PrintOperation>,
}

impl Drop for ActivePrint {
    fn drop(&mut self) {
        self.host_window.set_child(None::<&gtk::Widget>);
        self.host_window.destroy();
    }
}

fn build_print_webview() -> (gtk::Window, webkit6::WebView) {
    let settings = webkit6::Settings::builder()
        .allow_file_access_from_file_urls(false)
        .allow_universal_access_from_file_urls(false)
        .allow_top_navigation_to_data_urls(false)
        .auto_load_images(true)
        .enable_javascript(false)
        .enable_javascript_markup(false)
        .enable_media(false)
        .enable_webgl(false)
        .enable_html5_database(false)
        .enable_html5_local_storage(false)
        .print_backgrounds(true)
        .build();
    let webview = webkit6::WebView::builder()
        .settings(&settings)
        .network_session(&webkit6::NetworkSession::new_ephemeral())
        .build();
    webview.set_size_request(800, 1000);
    webview.set_background_color(&webkit6::gdk::RGBA::WHITE);
    webview.connect_decide_policy(|_, decision, decision_type| {
        if matches!(
            decision_type,
            webkit6::PolicyDecisionType::NavigationAction
                | webkit6::PolicyDecisionType::NewWindowAction
        ) && let Some(navigation) = decision.downcast_ref::<webkit6::NavigationPolicyDecision>()
        {
            let mut action = navigation.navigation_action();
            let uri = action
                .as_mut()
                .and_then(|action| action.request())
                .and_then(|request| request.uri())
                .map(|uri| uri.to_string());
            if uri.as_deref() == Some("about:blank") {
                decision.use_();
            } else {
                decision.ignore();
            }
            return true;
        }
        false
    });

    let host_window = gtk::Window::builder()
        .default_width(800)
        .default_height(1000)
        .decorated(false)
        .build();
    host_window.set_child(Some(&webview));
    (host_window, webview)
}

fn default_page_setup() -> gtk::PageSetup {
    let setup = gtk::PageSetup::new();
    setup.set_top_margin(12.7, gtk::Unit::Mm);
    setup.set_bottom_margin(12.7, gtk::Unit::Mm);
    setup.set_left_margin(12.7, gtk::Unit::Mm);
    setup.set_right_margin(12.7, gtk::Unit::Mm);
    setup
}

fn default_print_settings(job_title: &str) -> gtk::PrintSettings {
    let settings = gtk::PrintSettings::new();
    settings.set(
        gtk::PRINT_SETTINGS_OUTPUT_BASENAME.as_str(),
        Some(job_title),
    );
    settings
}

fn lookup_message(state: &AppState, message_id: i64) -> Option<Message> {
    if let Some(message) = state
        .messages
        .borrow()
        .iter()
        .find(|message| message.id == message_id)
        .cloned()
    {
        return Some(message);
    }
    state.database.message(message_id).ok().flatten()
}

pub(super) fn print_selected_message(state: &Rc<AppState>) {
    let Some(message_id) = *state.selected_message.borrow() else {
        return;
    };
    print_message_by_id(state, message_id);
}

pub(super) fn print_message_by_id(state: &Rc<AppState>, message_id: i64) {
    let Some(message) = lookup_message(state, message_id) else {
        set_status(state, "Message is no longer available to print");
        return;
    };
    print_message(state, &message);
}

pub(super) fn print_message(state: &Rc<AppState>, message: &Message) {
    let formatted_date = format_message_datetime_with_format(
        &message.received_at,
        &state.preferences.borrow().date_time_format,
    );
    let remote_allowed = remote_images_allowed(state, message);
    let html =
        crate::mail::mime::prepare_message_for_print(message, remote_allowed, &formatted_date);
    let job_title = crate::mail::mime::print_job_title(&message.subject);

    let print_id = state.print_generation.get().wrapping_add(1);
    state.print_generation.set(print_id);

    let (host_window, webview) = build_print_webview();

    let fail_weak: Weak<AppState> = Rc::downgrade(state);
    webview.connect_load_failed(move |_, _, _, _| {
        if let Some(state) = fail_weak.upgrade() {
            state.active_prints.borrow_mut().remove(&print_id);
            set_status(&state, "Couldn’t prepare this message for printing");
        }
        true
    });

    let term_weak: Weak<AppState> = Rc::downgrade(state);
    webview.connect_web_process_terminated(move |_, _| {
        if let Some(state) = term_weak.upgrade() {
            state.active_prints.borrow_mut().remove(&print_id);
            set_status(&state, "Couldn’t prepare this message for printing");
        }
    });

    let load_weak: Weak<AppState> = Rc::downgrade(state);
    let launched = Rc::new(Cell::new(false));
    webview.connect_load_changed(move |_, event| {
        if event != webkit6::LoadEvent::Finished || launched.get() {
            return;
        }
        launched.set(true);
        let weak = load_weak.clone();
        let job_title = job_title.clone();
        glib::idle_add_local_once(move || {
            let Some(state) = weak.upgrade() else {
                return;
            };
            let Some(webview) = state
                .active_prints
                .borrow()
                .get(&print_id)
                .map(|active| active.webview.clone())
            else {
                return;
            };

            let operation = webkit6::PrintOperation::new(&webview);
            operation.set_page_setup(&default_page_setup());
            operation.set_print_settings(&default_print_settings(&job_title));

            let done_weak = Rc::downgrade(&state);
            operation.connect_finished(move |_| {
                if let Some(state) = done_weak.upgrade() {
                    state.active_prints.borrow_mut().remove(&print_id);
                    set_status(&state, "Print complete");
                }
            });

            let err_weak = Rc::downgrade(&state);
            operation.connect_failed(move |_, error| {
                if let Some(state) = err_weak.upgrade() {
                    state.active_prints.borrow_mut().remove(&print_id);
                    set_status(&state, &format!("Couldn’t print: {error}"));
                }
            });

            {
                let mut active_prints = state.active_prints.borrow_mut();
                if let Some(active) = active_prints.get_mut(&print_id) {
                    active.operation = Some(operation.clone());
                } else {
                    return;
                }
            }

            match operation.run_dialog(Some(&state.window)) {
                webkit6::PrintOperationResponse::Print => {
                    if state.active_prints.borrow().contains_key(&print_id) {
                        set_status(&state, "Printing…");
                    }
                }
                _ => {
                    state.active_prints.borrow_mut().remove(&print_id);
                    set_status(&state, "");
                }
            }
        });
    });

    state.active_prints.borrow_mut().insert(
        print_id,
        ActivePrint {
            host_window,
            webview: webview.clone(),
            operation: None,
        },
    );
    set_status(state, "Preparing to print…");
    webview.load_html(&html, Some("about:blank"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Requires a GTK display; renders a message through WebKitGTK 6 to a PDF file"]
    fn gtk_print_message_generates_non_empty_pdf() {
        adw::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("email.pdf");
        let pdf_uri = gio::File::for_path(&pdf_path).uri();

        let message = Message {
            id: 42,
            account_id: Some(1),
            folder: "Inbox".into(),
            remote_uid: None,
            uidvalidity: None,
            message_id: None,
            thread_key: None,
            sender_name: "Jane Smith".into(),
            sender_email: "jane@example.com".into(),
            recipients: "jim@example.com".into(),
            subject: "Quarterly Print Test".into(),
            preview: String::new(),
            body: "Plain fallback".into(),
            body_html: Some("<p><b>Hello</b> from print test.</p>".into()),
            received_at: "2026-11-25T10:00:00Z".into(),
            unread: false,
            starred: false,
            answered: false,
            has_attachments: true,
            attachments: vec![AttachmentInfo {
                filename: "notes.txt".into(),
                content_type: "text/plain".into(),
                size: 512,
                cache_path: String::new(),
                content_id: None,
            }],
            thread_size: 1,
            list_unsubscribe: None,
            list_unsubscribe_one_click: false,
        };
        let html = crate::mail::mime::prepare_message_for_print(
            &message,
            false,
            "Wed, 25 November 2026 at 10:00",
        );

        let (host_window, webview) = build_print_webview();
        let done = Rc::new(Cell::new(false));
        let failure: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let active_op: Rc<RefCell<Option<webkit6::PrintOperation>>> = Rc::new(RefCell::new(None));

        let job_title = crate::mail::mime::print_job_title(&message.subject);
        let launched = Rc::new(Cell::new(false));
        let done_for_load = done.clone();
        let failure_for_load = failure.clone();
        let op_slot = active_op.clone();
        let webview_for_load = webview.clone();
        let pdf_uri_string = pdf_uri.to_string();
        webview.connect_load_changed(move |_, event| {
            if event != webkit6::LoadEvent::Finished || launched.get() {
                return;
            }
            launched.set(true);
            let webview = webview_for_load.clone();
            let done = done_for_load.clone();
            let failure = failure_for_load.clone();
            let op_slot = op_slot.clone();
            let pdf_uri = pdf_uri_string.clone();
            let job_title = job_title.clone();
            glib::idle_add_local_once(move || {
                let operation = webkit6::PrintOperation::new(&webview);
                operation.set_page_setup(&default_page_setup());
                let settings = default_print_settings(&job_title);
                settings.set(gtk::PRINT_SETTINGS_PRINTER.as_str(), Some("Print to File"));
                settings.set(gtk::PRINT_SETTINGS_OUTPUT_FILE_FORMAT.as_str(), Some("pdf"));
                settings.set(gtk::PRINT_SETTINGS_OUTPUT_URI.as_str(), Some(&pdf_uri));
                operation.set_print_settings(&settings);

                let done_ok = done.clone();
                operation.connect_finished(move |_| done_ok.set(true));

                let done_err = done.clone();
                let failure_err = failure.clone();
                operation.connect_failed(move |_, error| {
                    *failure_err.borrow_mut() = Some(error.to_string());
                    done_err.set(true);
                });

                *op_slot.borrow_mut() = Some(operation.clone());
                operation.print();
            });
        });

        webview.load_html(&html, Some("about:blank"));

        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !done.get() && std::time::Instant::now() < deadline {
            while glib::MainContext::default().pending() {
                glib::MainContext::default().iteration(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        host_window.set_child(None::<&gtk::Widget>);
        host_window.destroy();

        assert!(done.get(), "WebKitGTK print operation timed out");
        assert_eq!(*failure.borrow(), None);
        let bytes = std::fs::read(&pdf_path).expect("generated PDF should exist");
        assert!(bytes.starts_with(b"%PDF-"), "output is not a PDF");
        assert!(
            bytes.len() > 1000,
            "PDF unexpectedly small ({} bytes)",
            bytes.len()
        );
    }
}
