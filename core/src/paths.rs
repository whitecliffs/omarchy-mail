//! Where Omarchy Mail keeps its files on each platform.
//!
//! Linux follows XDG (`~/.local/share`, `~/.config`, `~/.cache`). macOS uses
//! `~/Library/Application Support/Omarchy Mail` (settings in its `Settings`
//! folder) and `~/Library/Caches/Omarchy Mail`. `OMARCHY_MAIL_HOME` moves all
//! three under one folder, which tests and screenshot runs use.
use std::path::PathBuf;

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn override_root() -> Option<PathBuf> {
    std::env::var_os("OMARCHY_MAIL_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(not(target_os = "macos"))]
fn xdg(variable: &str, fallback: &str) -> PathBuf {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(fallback))
        .join("omarchy-mail")
}

/// Mail database, drafts, Outbox files and calendar caches.
pub fn data_dir() -> PathBuf {
    if let Some(root) = override_root() {
        return root.join("data");
    }
    #[cfg(target_os = "macos")]
    return home().join("Library/Application Support/Omarchy Mail");
    #[cfg(not(target_os = "macos"))]
    return xdg("XDG_DATA_HOME", ".local/share");
}

/// `preferences.json` and `oauth.json`.
pub fn config_dir() -> PathBuf {
    if let Some(root) = override_root() {
        return root.join("config");
    }
    #[cfg(target_os = "macos")]
    return data_dir().join("Settings");
    #[cfg(not(target_os = "macos"))]
    return xdg("XDG_CONFIG_HOME", ".config");
}

/// Disposable attachment cache.
pub fn cache_dir() -> PathBuf {
    if let Some(root) = override_root() {
        return root.join("cache");
    }
    #[cfg(target_os = "macos")]
    return home().join("Library/Caches/Omarchy Mail");
    #[cfg(not(target_os = "macos"))]
    return xdg("XDG_CACHE_HOME", ".cache");
}

/// Folder that keeps data replaced by a restore.
pub fn recovery_dir() -> PathBuf {
    data_dir()
        .parent()
        .map(|parent| parent.join("omarchy-mail-recovery"))
        .unwrap_or_else(|| PathBuf::from("omarchy-mail-recovery"))
}
