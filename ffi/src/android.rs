//! JNI entry points for the Android app (`org.omarchy.mail.core.Core`). They
//! wrap the same JSON command bridge the macOS app uses.
use jni::JNIEnv;
use jni::JavaVM;
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JString, JValue};
use jni::sys::jstring;
use serde_json::{Value, json};
use std::sync::{Mutex, OnceLock};

static VM: OnceLock<JavaVM> = OnceLock::new();
static LISTENER: Mutex<Option<GlobalRef>> = Mutex::new(None);

fn to_java(env: &mut JNIEnv, text: &str) -> jstring {
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// Points the core at the app's private storage, unlocks the secret store
/// and lets OpenSSL find Android's trusted certificates.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_omarchy_mail_core_Core_init(
    mut env: JNIEnv,
    _class: JClass,
    home: JString,
    key: JByteArray,
) -> jstring {
    let result = (|| -> Result<(), String> {
        let home: String = env.get_string(&home).map_err(|e| e.to_string())?.into();
        let key = env.convert_byte_array(&key).map_err(|e| e.to_string())?;
        let key: [u8; 32] = key
            .try_into()
            .map_err(|_| "the secret key must be 32 bytes".to_string())?;
        // SAFETY: called once at start-up before any worker threads exist.
        unsafe {
            std::env::set_var("OMARCHY_MAIL_HOME", &home);
            std::env::set_var("SSL_CERT_DIR", "/system/etc/security/cacerts");
        }
        omarchy_mail_core::mail::secret_store::file_store::set_key(key);
        if let Ok(vm) = env.get_java_vm() {
            let _ = VM.set(vm);
        }
        Ok(())
    })();
    let body = match result {
        Ok(()) => json!({"ok": true}),
        Err(error) => json!({"error": error}),
    };
    to_java(&mut env, &body.to_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_omarchy_mail_core_Core_call(
    mut env: JNIEnv,
    _class: JClass,
    request: JString,
) -> jstring {
    let request: String = match env.get_string(&request) {
        Ok(text) => text.into(),
        Err(error) => return to_java(&mut env, &json!({"error": error.to_string()}).to_string()),
    };
    let response = crate::call_text(&request);
    to_java(&mut env, &response)
}

/// Registers an object with `void onEvent(String json)` for background events.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_omarchy_mail_core_Core_setListener(
    env: JNIEnv,
    _class: JClass,
    listener: JObject,
) {
    let global = if listener.is_null() {
        None
    } else {
        env.new_global_ref(listener).ok()
    };
    if let Ok(mut slot) = LISTENER.lock() {
        *slot = global;
    }
}

/// Delivers an event to the Java listener from any Rust thread.
pub(crate) fn emit(event: &Value) {
    let (Some(vm), Ok(slot)) = (VM.get(), LISTENER.lock()) else {
        return;
    };
    let Some(listener) = slot.as_ref() else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread_permanently() else {
        return;
    };
    if let Ok(text) = env.new_string(event.to_string()) {
        let _ = env.call_method(
            listener.as_obj(),
            "onEvent",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&text)],
        );
        let _ = env.exception_clear();
    }
}
