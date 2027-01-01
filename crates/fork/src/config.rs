//! Persisted boolean toggles for fork-owned features.

use gpui::AppContext as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FORK_CONFIG_FILE: &str = "kizra-fork.json";
const MAX_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
const FORK_CONFIG_BACKUP_FILE: &str = "kizra-fork.json.corrupt";
pub(crate) const KNOWN_TOGGLE_KEYS: [&str; 20] = [
    "permissions_presets_enabled",
    "markdown_preview_parity_enabled",
    "markdown_custom_css_enabled",
    "markdown_in_tab_preview_enabled",
    "vscode_extensions_enabled",
    "new_thread_split_button_enabled",
    "chat_sticky_scroll_enabled",
    "chat_fork_from_here_enabled",
    "chat_slash_prompts_enabled",
    "chat_prompt_files_enabled",
    "chat_copilotignore_enabled",
    "chat_skills_dirs_enabled",
    "chat_vscode_import_enabled",
    "editor_config_import_enabled",
    "chat_custom_agents_enabled",
    "chat_participants_enabled",
    "chat_checkpoints_enabled",
    "fonts_enabled",
    "app_zoom_enabled",
    "git_publish_enabled",
];

/// Numeric setting keys persisted in the fork config.
///
/// Like string modes, a corrupt-config repair drops these so the value
/// fails closed to its getter's default (the app zoom level falls back
/// to 1.0) instead of silently keeping the pre-repair value.
const NUMBER_KEYS: [&str; 1] = ["app_zoom_level"];

/// String mode keys (some mirrored by legacy boolean toggles).
///
/// Corrupt-config repair drops these (except a key being written in the same
/// merge) so string features fail closed on repair exactly like booleans:
/// a preserved valid string would otherwise outrank the repaired-off bool
/// at the next init and silently resurrect the feature. Keys without a bool
/// mirror (`markdown_source_button_side`) instead fail closed to their
/// getter's default (`"right"`) when dropped.
const STRING_MODE_KEYS: [&str; 5] = [
    "markdown_in_tab_mode",
    "vscode_extension_source",
    "markdown_source_button_side",
    "zoom_scope",
    "new_thread_default_agent",
];

/// String-list keys (JSON arrays of strings) in the fork config.
///
/// Like string modes, a corrupt-config repair drops these so the list fails
/// closed instead of silently keeping stale entries (for the disabled
/// extensions list that means extensions are re-enabled, never lost data
/// beyond the list itself).
const STRING_LIST_KEYS: [&str; 1] = ["vscode_extensions_disabled"];

fn drop_string_mode_keys(object: &mut serde_json::Map<String, serde_json::Value>) {
    for key in STRING_MODE_KEYS {
        object.remove(key);
    }
    for key in STRING_LIST_KEYS {
        object.remove(key);
    }
    for key in NUMBER_KEYS {
        object.remove(key);
    }
}

static CONFIG_WRITE_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn config_file_path() -> PathBuf {
    paths::config_dir().join(FORK_CONFIG_FILE)
}

fn read_regular_config(path: &Path) -> std::io::Result<Option<String>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "config path is not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "config file is too large",
        ));
    }
    let contents = String::from_utf8(bytes).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "config is not UTF-8")
    })?;
    Ok(Some(contents))
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

fn write_config_atomically(path: &Path, contents: &str) -> bool {
    let Some(parent) = path.parent() else {
        log::warn!("kizra-fork: config path has no parent directory");
        return false;
    };
    if let Err(error) = create_private_dir(parent) {
        log::warn!(
            "kizra-fork: failed to create config dir {}: {error}",
            parent.display()
        );
        return false;
    }
    let tmp_path = path.with_file_name(format!(
        "{FORK_CONFIG_FILE}.{}.{}.tmp",
        std::process::id(),
        CONFIG_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = create_private_file(&tmp_path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp_path, path)
    })();
    match result {
        Ok(()) => true,
        Err(error) => {
            if let Err(cleanup_error) = std::fs::remove_file(&tmp_path)
                && cleanup_error.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!(
                    "kizra-fork: failed to remove {}: {cleanup_error}",
                    tmp_path.display()
                );
            }
            log::warn!("kizra-fork: failed to write {}: {error}", path.display());
            false
        }
    }
}

fn backup_corrupt_config(path: &Path, contents: &str) -> bool {
    let backup_path = path.with_file_name(FORK_CONFIG_BACKUP_FILE);
    let mut file = match create_private_file(&backup_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            log::warn!(
                "kizra-fork: keeping existing corrupt-config backup at {}",
                backup_path.display()
            );
            return true;
        }
        Err(error) => {
            log::warn!(
                "kizra-fork: failed to create corrupt-config backup {}: {error}",
                backup_path.display()
            );
            return false;
        }
    };
    let result = file
        .write_all(contents.as_bytes())
        .and_then(|_| file.sync_all());
    if let Err(error) = result {
        if let Err(cleanup_error) = std::fs::remove_file(&backup_path) {
            log::warn!(
                "kizra-fork: failed to remove {}: {cleanup_error}",
                backup_path.display()
            );
        }
        log::warn!(
            "kizra-fork: failed to write corrupt-config backup {}: {error}",
            backup_path.display()
        );
        return false;
    }
    log::warn!(
        "kizra-fork: saved corrupt config to {}",
        backup_path.display()
    );
    true
}

/// Reads a persisted boolean toggle, defaulting to enabled when absent.
pub fn load_bool(key: &str) -> bool {
    let path = config_file_path();
    match read_regular_config(&path) {
        Ok(Some(contents)) => parse_bool(&contents, key),
        Ok(None) => true,
        Err(error) => {
            log::warn!("kizra-fork: failed to read {}: {error}", path.display());
            false
        }
    }
}

fn write_merged_config(
    existing: Option<&str>,
    merged: Option<(String, bool)>,
    mut cx: Option<&mut gpui::App>,
) -> bool {
    let path = config_file_path();
    let Some((contents, repaired)) = merged else {
        log::warn!("kizra-fork: failed to serialize {FORK_CONFIG_FILE}");
        return false;
    };
    if repaired {
        log::warn!(
            "kizra-fork: invalid {FORK_CONFIG_FILE}; all toggles were off, writing a repaired config"
        );
        if let Some(corrupt) = existing
            && !backup_corrupt_config(&path, corrupt)
        {
            return false;
        }
    }
    let written = write_config_atomically(&path, &contents);
    // A repair forces every toggle off and drops mode/numeric keys on disk;
    // sync the zoom globals (the only numeric-key owner) so the in-memory
    // state cannot disagree with the repaired file. Callers without an App
    // handle (`save_bool`) skip this; their own `set_enabled` writes the
    // global afterwards, and zoom's `set_enabled` does too.
    if written && repaired {
        if let Some(cx) = cx.as_deref_mut() {
            crate::zoom::sync_after_config_repair(cx);
            crate::new_thread_button::sync_after_config_repair(cx);
        }
    }
    written
}

fn read_existing_config() -> Option<Option<String>> {
    let path = config_file_path();
    match read_regular_config(&path) {
        Ok(existing) => Some(existing),
        Err(error) => {
            log::warn!("kizra-fork: failed to read {}: {error}", path.display());
            None
        }
    }
}

/// Writes a persisted boolean toggle atomically, preserving other keys.
pub fn save_bool(key: &str, value: bool) -> bool {
    let Some(existing) = read_existing_config() else {
        return false;
    };
    let merged = merge_bool_or_repair(existing.as_deref().unwrap_or("{}"), key, value);
    write_merged_config(existing.as_deref(), merged, None)
}

/// Reads a persisted string setting, returning `None` when absent or invalid.
///
/// String keys are deliberately not part of `KNOWN_TOGGLE_KEYS`: they carry
/// modes rather than booleans and have their own exact-match allowlist
/// validation in their getters (for example `markdown_in_tab_mode` and
/// `vscode_extension_source`), which map anything unexpected to a default.
/// A wrong-typed string key therefore yields `None` here, while a corrupt
/// file yields `None` here and fails closed in `load_bool` separately.
pub fn get_string(key: &str, _cx: &gpui::App) -> Option<String> {
    let path = config_file_path();
    match read_regular_config(&path) {
        Ok(Some(contents)) => parse_string(&contents, key),
        Ok(None) => None,
        Err(error) => {
            log::warn!("kizra-fork: failed to read {}: {error}", path.display());
            None
        }
    }
}

/// Writes a persisted string setting atomically, preserving other keys.
pub fn set_string(key: &str, value: &str, cx: &mut gpui::App) -> bool {
    let Some(existing) = read_existing_config() else {
        return false;
    };
    let merged = merge_string_or_repair(existing.as_deref().unwrap_or("{}"), key, value);
    write_merged_config(existing.as_deref(), merged, Some(cx))
}

/// Writes a string setting and a boolean toggle in one atomic merge.
///
/// Features that persist a mode as a string key plus a legacy boolean mirror
/// must use this so a failed save can never leave the string on disk while
/// reporting failure (the valid string wins over the stale bool at init).
pub fn set_string_and_bool(
    string_key: &str,
    string_value: &str,
    bool_key: &str,
    value: bool,
    cx: &mut gpui::App,
) -> bool {
    let Some(existing) = read_existing_config() else {
        return false;
    };
    let merged = merge_string_and_bool_or_repair(
        existing.as_deref().unwrap_or("{}"),
        string_key,
        string_value,
        bool_key,
        value,
    );
    write_merged_config(existing.as_deref(), merged, Some(cx))
}

/// Reads a persisted numeric setting, returning `None` when absent, wrong-typed,
/// or corrupt. Range/step validation belongs to the owning feature's getter.
pub fn get_f64(key: &str, _cx: &gpui::App) -> Option<f64> {
    let path = config_file_path();
    match read_regular_config(&path) {
        Ok(Some(contents)) => parse_f64(&contents, key),
        Ok(None) => None,
        Err(error) => {
            log::warn!("kizra-fork: failed to read {}: {error}", path.display());
            None
        }
    }
}

/// Writes a persisted numeric setting atomically, preserving other keys.
pub fn set_f64(key: &str, value: f64, cx: &mut gpui::App) -> bool {
    let Some(existing) = read_existing_config() else {
        return false;
    };
    let merged = merge_f64_or_repair(existing.as_deref().unwrap_or("{}"), key, value);
    write_merged_config(existing.as_deref(), merged, Some(cx))
}

/// Reads a persisted string-list setting, returning an empty list when absent,
/// wrong-typed, or corrupt (a lost disabled-extensions list re-enables those
/// extensions rather than hiding them).
pub fn get_string_list(key: &str, _cx: &gpui::App) -> Vec<String> {
    let path = config_file_path();
    match read_regular_config(&path) {
        Ok(Some(contents)) => parse_string_list(&contents, key),
        Ok(None) => Vec::new(),
        Err(error) => {
            log::warn!("kizra-fork: failed to read {}: {error}", path.display());
            Vec::new()
        }
    }
}

/// Writes a persisted string-list setting atomically, preserving other keys.
pub fn set_string_list(key: &str, values: &[String], cx: &mut gpui::App) -> bool {
    let Some(existing) = read_existing_config() else {
        return false;
    };
    let merged = merge_string_list_or_repair(existing.as_deref().unwrap_or("{}"), key, values);
    write_merged_config(existing.as_deref(), merged, Some(cx))
}

pub(crate) fn parse_string_list(contents: &str, key: &str) -> Vec<String> {
    let value: serde_json::Value = match serde_json::from_str(contents) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: {error}");
            return Vec::new();
        }
    };
    let Some(object) = value.as_object() else {
        log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: expected a JSON object");
        return Vec::new();
    };
    let Some(values) = object.get(key) else {
        return Vec::new();
    };
    let Some(items) = values.as_array() else {
        log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: expected an array of strings");
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| item.as_str())
        .filter(|text| !text.is_empty() && text.chars().count() <= 256)
        .take(500)
        .map(|text| text.to_lowercase())
        .collect()
}

pub(crate) fn merge_string_list_or_repair(
    existing: &str,
    key: &str,
    values: &[String],
) -> Option<(String, bool)> {
    let array = serde_json::Value::Array(
        values
            .iter()
            .map(|value| serde_json::Value::String(value.clone()))
            .collect(),
    );
    if let Some(mut object) = parse_valid_object(existing) {
        object.insert(key.to_string(), array);
        return serde_json::to_string_pretty(&object)
            .ok()
            .map(|contents| (contents, false));
    }
    let mut object = serde_json::from_str::<serde_json::Value>(existing)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for known in KNOWN_TOGGLE_KEYS {
        object.insert(known.to_string(), serde_json::Value::Bool(false));
    }
    drop_string_mode_keys(&mut object);
    object.insert(key.to_string(), array);
    serde_json::to_string_pretty(&serde_json::Value::Object(object))
        .ok()
        .map(|contents| (contents, true))
}

pub(crate) fn parse_f64(contents: &str, key: &str) -> Option<f64> {
    let value: serde_json::Value = match serde_json::from_str(contents) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: {error}");
            return None;
        }
    };
    let Some(object) = value.as_object() else {
        log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: expected a JSON object");
        return None;
    };
    match object.get(key) {
        Some(value) => match value.as_f64() {
            Some(number) if number.is_finite() => Some(number),
            _ => {
                log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: expected a number");
                None
            }
        },
        None => None,
    }
}

pub(crate) fn merge_f64_or_repair(existing: &str, key: &str, value: f64) -> Option<(String, bool)> {
    let number = serde_json::json!(value);
    if let Some(mut object) = parse_valid_object(existing) {
        object.insert(key.to_string(), number);
        return serde_json::to_string_pretty(&object)
            .ok()
            .map(|contents| (contents, false));
    }
    let mut object = serde_json::from_str::<serde_json::Value>(existing)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for known in KNOWN_TOGGLE_KEYS {
        object.insert(known.to_string(), serde_json::Value::Bool(false));
    }
    drop_string_mode_keys(&mut object);
    object.insert(key.to_string(), number);
    serde_json::to_string_pretty(&serde_json::Value::Object(object))
        .ok()
        .map(|contents| (contents, true))
}

pub(crate) fn parse_string(contents: &str, key: &str) -> Option<String> {
    let value: serde_json::Value = match serde_json::from_str(contents) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: {error}");
            return None;
        }
    };
    let Some(object) = value.as_object() else {
        log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: expected a JSON object");
        return None;
    };
    for known in KNOWN_TOGGLE_KEYS {
        if let Some(toggle) = object.get(known)
            && toggle.as_bool().is_none()
        {
            log::warn!(
                "kizra-fork: invalid {FORK_CONFIG_FILE}: {known} must be a boolean"
            );
            return None;
        }
    }
    match object.get(key) {
        Some(value) => match value.as_str() {
            Some(text) => Some(text.to_string()),
            None => {
                log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: expected a string");
                None
            }
        },
        None => None,
    }
}

pub(crate) fn parse_bool(contents: &str, key: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(contents) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: {error}");
            return false;
        }
    };
    let Some(object) = value.as_object() else {
        log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: expected a JSON object");
        return false;
    };
    for known in KNOWN_TOGGLE_KEYS {
        if let Some(toggle) = object.get(known)
            && toggle.as_bool().is_none()
        {
            log::warn!(
                "kizra-fork: invalid {FORK_CONFIG_FILE}: {known} must be a boolean"
            );
            return false;
        }
    }
    match object.get(key) {
        Some(value) => match value.as_bool() {
            Some(enabled) => enabled,
            None => {
                log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: expected a boolean");
                false
            }
        },
        None => true,
    }
}

#[cfg(test)]
pub(crate) fn merge_string(existing: &str, key: &str, value: &str) -> Option<String> {
    let mut object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(existing).ok()?;
    object.insert(
        key.to_string(),
        serde_json::Value::String(value.to_string()),
    );
    serde_json::to_string_pretty(&object).ok()
}

pub(crate) fn merge_string_or_repair(
    existing: &str,
    key: &str,
    value: &str,
) -> Option<(String, bool)> {
    if let Some(mut object) = parse_valid_object(existing) {
        object.insert(key.to_string(), serde_json::Value::String(value.to_string()));
        return serde_json::to_string_pretty(&object)
            .ok()
            .map(|contents| (contents, false));
    }
    let mut object = serde_json::from_str::<serde_json::Value>(existing)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for known in KNOWN_TOGGLE_KEYS {
        object.insert(known.to_string(), serde_json::Value::Bool(false));
    }
    drop_string_mode_keys(&mut object);
    object.insert(key.to_string(), serde_json::Value::String(value.to_string()));
    serde_json::to_string_pretty(&serde_json::Value::Object(object))
        .ok()
        .map(|contents| (contents, true))
}

pub(crate) fn merge_string_and_bool_or_repair(
    existing: &str,
    string_key: &str,
    string_value: &str,
    bool_key: &str,
    bool_value: bool,
) -> Option<(String, bool)> {
    if let Some(mut object) = parse_valid_object(existing) {
        object.insert(
            string_key.to_string(),
            serde_json::Value::String(string_value.to_string()),
        );
        object.insert(bool_key.to_string(), serde_json::Value::Bool(bool_value));
        return serde_json::to_string_pretty(&object)
            .ok()
            .map(|contents| (contents, false));
    }
    let mut object = serde_json::from_str::<serde_json::Value>(existing)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for known in KNOWN_TOGGLE_KEYS {
        object.insert(
            known.to_string(),
            serde_json::Value::Bool(known == bool_key && bool_value),
        );
    }
    drop_string_mode_keys(&mut object);
    object.insert(
        string_key.to_string(),
        serde_json::Value::String(string_value.to_string()),
    );
    if !KNOWN_TOGGLE_KEYS.contains(&bool_key) {
        object.insert(bool_key.to_string(), serde_json::Value::Bool(bool_value));
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(object))
        .ok()
        .map(|contents| (contents, true))
}

#[cfg(test)]
pub(crate) fn merge_bool(existing: &str, key: &str, value: bool) -> Option<String> {
    let mut object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(existing).ok()?;
    object.insert(key.to_string(), serde_json::Value::Bool(value));
    serde_json::to_string_pretty(&object).ok()
}

fn parse_valid_object(
    existing: &str,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let value: serde_json::Value = serde_json::from_str(existing).ok()?;
    let object = value.as_object()?.clone();
    for known in KNOWN_TOGGLE_KEYS {
        if let Some(toggle) = object.get(known)
            && toggle.as_bool().is_none()
        {
            return None;
        }
    }
    Some(object)
}

pub(crate) fn merge_bool_or_repair(
    existing: &str,
    key: &str,
    value: bool,
) -> Option<(String, bool)> {
    if let Some(mut object) = parse_valid_object(existing) {
        object.insert(key.to_string(), serde_json::Value::Bool(value));
        return serde_json::to_string_pretty(&object)
            .ok()
            .map(|contents| (contents, false));
    }
    let mut object = serde_json::from_str::<serde_json::Value>(existing)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for known in KNOWN_TOGGLE_KEYS {
        object.insert(
            known.to_string(),
            serde_json::Value::Bool(known == key && value),
        );
    }
    drop_string_mode_keys(&mut object);
    if !KNOWN_TOGGLE_KEYS.contains(&key) {
        object.insert(key.to_string(), serde_json::Value::Bool(value));
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(object))
        .ok()
        .map(|contents| (contents, true))
}

pub fn notify_save_error(cx: &mut gpui::App) {
    struct KizraSettingSaveError;
    let Some(window) = cx.active_window() else {
        log::warn!("kizra-fork: Could not save Kizra setting.");
        return;
    };
    if let Err(error) = window.update(cx, |_, window, cx| {
        if let Some(workspace) = workspace::Workspace::for_window(window, cx) {
            workspace.update(cx, |workspace, cx| {
                workspace.show_notification(
                    workspace::notifications::NotificationId::unique::<KizraSettingSaveError>(),
                    cx,
                    |cx| {
                        cx.new(|cx| {
                            workspace::notifications::simple_message_notification::MessageNotification::new(
                                "Could not save Kizra setting.",
                                cx,
                            )
                            .with_title("Kizra")
                        })
                    },
                );
            });
        }
    }) {
        log::warn!(
            "kizra-fork: failed to show Kizra setting save-error notification: {error}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_bool_missing_key_defaults_true() {
        assert!(parse_bool("{}", "feature_enabled"));
        assert!(parse_bool(r#"{"other": false}"#, "feature_enabled"));
    }

    #[test]
    fn test_parse_bool_false_round_trips() {
        for enabled in [true, false] {
            let contents = merge_bool("{}", "feature_enabled", enabled).expect("valid JSON");
            assert_eq!(parse_bool(&contents, "feature_enabled"), enabled);
        }
    }

    #[test]
    fn test_parse_bool_invalid_json_non_object_and_wrong_type_fail_closed() {
        assert!(!parse_bool("not json", "feature_enabled"));
        assert!(!parse_bool("[]", "feature_enabled"));
        assert!(!parse_bool(
            r#"{"feature_enabled": "false"}"#,
            "feature_enabled"
        ));
        assert!(!parse_bool(r#"{"feature_enabled": 0}"#, "feature_enabled"));
    }

    #[test]
    fn test_wrong_typed_known_toggle_disables_every_toggle() {
        assert!(KNOWN_TOGGLE_KEYS.contains(&"markdown_in_tab_preview_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_sticky_scroll_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_slash_prompts_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_prompt_files_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_copilotignore_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_skills_dirs_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_vscode_import_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"editor_config_import_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_custom_agents_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_participants_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_checkpoints_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"markdown_custom_css_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"fonts_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"app_zoom_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"git_publish_enabled"));
        assert_eq!(KNOWN_TOGGLE_KEYS.len(), 20);
        let contents = r#"{"permissions_presets_enabled": "false"}"#;
        for key in KNOWN_TOGGLE_KEYS {
            assert!(!parse_bool(contents, key), "{key} should fail closed");
        }
        assert!(!parse_bool(contents, "feature_enabled"));
    }

    #[test]
    fn test_merge_bool_preserves_other_keys() {
        let merged = merge_bool(
            r#"{"other": 42, "feature_enabled": true}"#,
            "feature_enabled",
            false,
        )
        .expect("valid JSON merges");
        let value: serde_json::Value = serde_json::from_str(&merged).expect("merged JSON");
        assert_eq!(value["other"], 42);
        assert_eq!(value["feature_enabled"], false);
        assert!(merge_bool("not json", "feature_enabled", false).is_none());
        assert!(merge_bool("[]", "feature_enabled", false).is_none());
    }

    #[test]
    fn test_merge_bool_or_repair_keeps_untouched_toggles_off() {
        for invalid in ["not json", "[]", "42"] {
            let (contents, repaired) =
                merge_bool_or_repair(invalid, "vscode_extensions_enabled", true)
                    .expect("repair produces JSON");
            assert!(repaired);
            let value: serde_json::Value =
                serde_json::from_str(&contents).expect("repaired JSON");
            assert_eq!(value["vscode_extensions_enabled"], true);
            for key in KNOWN_TOGGLE_KEYS {
                let expected = key == "vscode_extensions_enabled";
                assert_eq!(parse_bool(&contents, key), expected, "{key}");
            }
        }
    }

    #[test]
    fn test_merge_bool_or_repair_preserves_unknown_keys_from_valid_object() {
        let (contents, repaired) = merge_bool_or_repair(
            r#"{"permissions_presets_enabled": "no", "other": 7}"#,
            "permissions_presets_enabled",
            true,
        )
        .expect("repair produces JSON");
        assert!(repaired);
        let value: serde_json::Value = serde_json::from_str(&contents).expect("repaired JSON");
        assert_eq!(value["other"], 7);
        assert_eq!(value["permissions_presets_enabled"], true);
        assert_eq!(parse_bool(&contents, "vscode_extensions_enabled"), false);
    }

    #[test]
    fn test_parse_string_round_trips_and_missing_is_none() {
        assert_eq!(parse_string("{}", "mode"), None);
        assert_eq!(parse_string(r#"{"other": "x"}"#, "mode"), None);
        let contents = merge_string("{}", "mode", "side").expect("valid JSON");
        assert_eq!(parse_string(&contents, "mode").as_deref(), Some("side"));
        let contents = merge_string(&contents, "mode", "off").expect("valid JSON");
        assert_eq!(parse_string(&contents, "mode").as_deref(), Some("off"));
    }

    #[test]
    fn test_parse_string_wrong_type_and_corrupt_are_none() {
        assert_eq!(parse_string("not json", "mode"), None);
        assert_eq!(parse_string("[]", "mode"), None);
        assert_eq!(parse_string(r#"{"mode": true}"#, "mode"), None);
        assert_eq!(parse_string(r#"{"mode": 1}"#, "mode"), None);
        assert_eq!(
            parse_string(r#"{"permissions_presets_enabled": "no", "mode": "side"}"#, "mode"),
            None
        );
    }

    #[test]
    fn test_merge_string_preserves_unknown_keys() {
        let merged = merge_string(r#"{"other": 42, "mode": "off"}"#, "mode", "replace")
            .expect("valid JSON merges");
        let value: serde_json::Value = serde_json::from_str(&merged).expect("merged JSON");
        assert_eq!(value["other"], 42);
        assert_eq!(value["mode"], "replace");
        assert!(merge_string("not json", "mode", "off").is_none());
        assert!(merge_string("[]", "mode", "off").is_none());
    }

    #[test]
    fn test_merge_string_or_repair_sets_string_and_keeps_toggles_off() {
        for invalid in ["not json", "[]", "42"] {
            let (contents, repaired) =
                merge_string_or_repair(invalid, "markdown_in_tab_mode", "side")
                    .expect("repair produces JSON");
            assert!(repaired);
            assert_eq!(
                parse_string(&contents, "markdown_in_tab_mode").as_deref(),
                Some("side")
            );
            for key in KNOWN_TOGGLE_KEYS {
                assert!(!parse_bool(&contents, key), "{key}");
            }
        }
        let (contents, repaired) =
            merge_string_or_repair(r#"{"other": 7, "mode": "off"}"#, "mode", "side")
                .expect("valid merge");
        assert!(!repaired);
        let value: serde_json::Value = serde_json::from_str(&contents).expect("merged JSON");
        assert_eq!(value["other"], 7);
        assert_eq!(value["mode"], "side");
    }

    #[test]
    fn test_merge_string_and_bool_writes_both_keys_and_preserves_unknown() {
        let (contents, repaired) = merge_string_and_bool_or_repair(
            r#"{"other": 42, "markdown_in_tab_mode": "off", "markdown_in_tab_preview_enabled": true}"#,
            "markdown_in_tab_mode",
            "side",
            "markdown_in_tab_preview_enabled",
            true,
        )
        .expect("valid merge");
        assert!(!repaired);
        let value: serde_json::Value = serde_json::from_str(&contents).expect("merged JSON");
        assert_eq!(value["other"], 42);
        assert_eq!(value["markdown_in_tab_mode"], "side");
        assert_eq!(value["markdown_in_tab_preview_enabled"], true);
        assert_eq!(
            parse_string(&contents, "markdown_in_tab_mode").as_deref(),
            Some("side")
        );
        assert!(parse_bool(&contents, "markdown_in_tab_preview_enabled"));
    }

    #[test]
    fn test_repair_drops_string_mode_keys_except_the_written_one() {
        let corrupt = r#"{"permissions_presets_enabled": "no", "markdown_in_tab_mode": "side", "vscode_extension_source": "openvsx", "markdown_source_button_side": "left", "zoom_scope": "global", "new_thread_default_agent": "terminal"}"#;
        // Bool repair: all string modes fail closed.
        let (contents, repaired) =
            merge_bool_or_repair(corrupt, "chat_sticky_scroll_enabled", true)
                .expect("repair produces JSON");
        assert!(repaired);
        assert_eq!(parse_string(&contents, "markdown_in_tab_mode"), None);
        assert_eq!(parse_string(&contents, "vscode_extension_source"), None);
        assert_eq!(parse_string(&contents, "markdown_source_button_side"), None);
        assert_eq!(parse_string(&contents, "zoom_scope"), None);
        assert_eq!(parse_string(&contents, "new_thread_default_agent"), None);
        // Paired repair writing one string key keeps only that key.
        let (contents, repaired) = merge_string_and_bool_or_repair(
            corrupt,
            "vscode_extension_source",
            "local",
            "vscode_extensions_enabled",
            true,
        )
        .expect("repair produces JSON");
        assert!(repaired);
        assert_eq!(
            parse_string(&contents, "vscode_extension_source").as_deref(),
            Some("local")
        );
        assert_eq!(parse_string(&contents, "markdown_in_tab_mode"), None);
        assert_eq!(parse_string(&contents, "markdown_source_button_side"), None);
        assert!(parse_bool(&contents, "vscode_extensions_enabled"));
        assert!(!parse_bool(&contents, "chat_sticky_scroll_enabled"));
    }

    #[test]
    fn test_parse_f64_round_trips_and_invalid_is_none() {
        assert_eq!(parse_f64("{}", "app_zoom_level"), None);
        assert_eq!(parse_f64(r#"{"app_zoom_level": 1.3}"#, "app_zoom_level"), Some(1.3));
        assert_eq!(parse_f64(r#"{"app_zoom_level": "1.3"}"#, "app_zoom_level"), None);
        assert_eq!(parse_f64("not json", "app_zoom_level"), None);
        assert_eq!(parse_f64("[]", "app_zoom_level"), None);
    }

    #[test]
    fn test_merge_f64_or_repair_drops_zoom_level_on_repair_only() {
        let (contents, repaired) =
            merge_f64_or_repair(r#"{"other": 7}"#, "app_zoom_level", 1.5)
                .expect("valid merge");
        assert!(!repaired);
        assert_eq!(parse_f64(&contents, "app_zoom_level"), Some(1.5));

        let corrupt = r#"{"permissions_presets_enabled": "no", "app_zoom_level": 1.8}"#;
        let (contents, repaired) =
            merge_f64_or_repair(corrupt, "app_zoom_level", 0.7)
                .expect("repair produces JSON");
        assert!(repaired);
        assert_eq!(parse_f64(&contents, "app_zoom_level"), Some(0.7));
        assert!(!parse_bool(&contents, "app_zoom_enabled"));

        // A bool repair drops the numeric key so zoom fails closed to 1.0.
        let (contents, repaired) =
            merge_bool_or_repair(corrupt, "chat_sticky_scroll_enabled", true)
                .expect("repair produces JSON");
        assert!(repaired);
        assert_eq!(parse_f64(&contents, "app_zoom_level"), None);
    }

    #[test]
    fn test_parse_string_list_round_trips_and_missing_is_empty() {
        assert!(parse_string_list("{}", "disabled").is_empty());
        assert!(parse_string_list(r#"{"other": []}"#, "disabled").is_empty());
        let (contents, repaired) =
            merge_string_list_or_repair(r#"{"other": 7}"#, "disabled", &["a.b".to_string()])
                .expect("valid merge");
        assert!(!repaired);
        assert_eq!(parse_string_list(&contents, "disabled"), ["a.b"]);
        let value: serde_json::Value = serde_json::from_str(&contents).expect("merged JSON");
        assert_eq!(value["other"], 7);
    }

    #[test]
    fn test_parse_string_list_wrong_type_and_corrupt_are_empty() {
        assert!(parse_string_list("not json", "disabled").is_empty());
        assert!(parse_string_list("[]", "disabled").is_empty());
        assert!(parse_string_list(r#"{"disabled": "a.b"}"#, "disabled").is_empty());
        assert!(parse_string_list(r#"{"disabled": [1, true]}"#, "disabled").is_empty());
        assert_eq!(
            parse_string_list(r#"{"disabled": ["a.b", 3, "c.d"]}"#, "disabled"),
            ["a.b", "c.d"]
        );
    }

    #[test]
    fn test_repair_drops_string_list_keys_except_the_written_one() {
        let corrupt =
            r#"{"permissions_presets_enabled": "no", "vscode_extensions_disabled": ["a.b"]}"#;
        // Bool repair: the disabled list fails closed (extensions re-enable).
        let (contents, repaired) =
            merge_bool_or_repair(corrupt, "chat_sticky_scroll_enabled", true)
                .expect("repair produces JSON");
        assert!(repaired);
        assert!(parse_string_list(&contents, "vscode_extensions_disabled").is_empty());
        // List repair writing the list keeps only the new list.
        let (contents, repaired) = merge_string_list_or_repair(
            corrupt,
            "vscode_extensions_disabled",
            &["x.y".to_string()],
        )
        .expect("repair produces JSON");
        assert!(repaired);
        assert_eq!(
            parse_string_list(&contents, "vscode_extensions_disabled"),
            ["x.y"]
        );
        assert!(!parse_bool(&contents, "chat_sticky_scroll_enabled"));
    }
}
