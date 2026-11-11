//! C ABI for the macOS app. Requests and responses are JSON strings; see
//! `include/omarchy_mail.h`. Commands live in `service.rs`.
#[cfg(target_os = "android")]
mod android;
mod service;

use serde_json::{Value, json};
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::RwLock;

type Listener = extern "C" fn(*const c_char, *mut c_void);

/// The registered event callback and its context pointer (as an address so
/// it can cross threads; the Swift side keeps the context alive).
static LISTENER: RwLock<Option<(Listener, usize)>> = RwLock::new(None);

/// Sends a background event to the app, if it is listening.
pub(crate) fn emit(event: Value) {
    #[cfg(target_os = "android")]
    android::emit(&event);
    let Ok(guard) = LISTENER.read() else { return };
    let Some((listener, context)) = *guard else {
        return;
    };
    if let Ok(text) = CString::new(event.to_string()) {
        listener(text.as_ptr(), context as *mut c_void);
    }
}

fn respond(result: Result<Value, String>) -> *mut c_char {
    let body = match result {
        Ok(value) => json!({ "ok": value }),
        Err(error) => json!({ "error": error }),
    };
    CString::new(body.to_string())
        .unwrap_or_else(|_| CString::new("{\"error\":\"invalid response\"}").unwrap())
        .into_raw()
}

/// # Safety
/// `request` must be a valid NUL-terminated UTF-8 string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn omail_call(request: *const c_char) -> *mut c_char {
    if request.is_null() {
        return respond(Err("empty request".into()));
    }
    // SAFETY: the caller guarantees a valid C string.
    let text = unsafe { CStr::from_ptr(request) }
        .to_string_lossy()
        .into_owned();
    let outcome = std::panic::catch_unwind(|| {
        serde_json::from_str::<Value>(&text)
            .map_err(|error| format!("invalid request: {error}"))
            .and_then(service::call)
    });
    respond(outcome.unwrap_or_else(|_| Err("internal error".into())))
}

/// # Safety
/// `value` must come from `omail_call` and be freed only once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn omail_free(value: *mut c_char) {
    if !value.is_null() {
        // SAFETY: created by CString::into_raw in `respond`.
        drop(unsafe { CString::from_raw(value) });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn omail_set_listener(listener: Option<Listener>, context: *mut c_void) {
    if let Ok(mut guard) = LISTENER.write() {
        *guard = listener.map(|listener| (listener, context as usize));
    }
}

/// Runs a JSON request and returns the JSON response text.
pub fn call_text(request: &str) -> String {
    let outcome = std::panic::catch_unwind(|| {
        serde_json::from_str::<Value>(request)
            .map_err(|error| format!("invalid request: {error}"))
            .and_then(service::call)
    });
    match outcome.unwrap_or_else(|_| Err("internal error".into())) {
        Ok(value) => json!({ "ok": value }).to_string(),
        Err(error) => json!({ "error": error }).to_string(),
    }
}

/// In-process entry point for Rust tests.
pub fn call_json(request: &str) -> Value {
    let request = CString::new(request).unwrap();
    // SAFETY: valid C string; result freed below.
    unsafe {
        let raw = omail_call(request.as_ptr());
        let value = serde_json::from_str(&CStr::from_ptr(raw).to_string_lossy()).unwrap();
        omail_free(raw);
        value
    }
}
