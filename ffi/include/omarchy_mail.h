// C interface to the Omarchy Mail core (Rust). All strings are UTF-8 JSON.
#ifndef OMARCHY_MAIL_H
#define OMARCHY_MAIL_H

#ifdef __cplusplus
extern "C" {
#endif

/// Runs one request: {"command": "...", ...}. Returns {"ok": ...} or
/// {"error": "..."}. Free the result with omail_free. Safe to call from any
/// thread; long-running commands block, so call them off the main thread.
char *omail_call(const char *request);

/// Frees a string returned by omail_call.
void omail_free(char *value);

/// Receives background events ({"event": "sync", ...}). The callback runs on
/// a Rust worker thread; pass NULL to stop receiving.
typedef void (*omail_listener)(const char *event, void *context);
void omail_set_listener(omail_listener listener, void *context);

#ifdef __cplusplus
}
#endif

#endif
