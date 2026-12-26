//! Persisted boolean toggles for fork-owned features.

use gpui::AppContext as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FORK_CONFIG_FILE: &str = "kizra-fork.json";
const MAX_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
const FORK_CONFIG_BACKUP_FILE: &str = "kizra-fork.json.corrupt";
const KNOWN_TOGGLE_KEYS: [&str; 15] = [
    "permissions_presets_enabled",
    "markdown_preview_parity_enabled",
    "markdown_custom_css_enabled",
    "markdown_in_tab_preview_enabled",
    "vscode_extensions_enabled",
    "new_thread_split_button_enabled",
    "chat_sticky_scroll_enabled",
    "chat_slash_prompts_enabled",
    "chat_prompt_files_enabled",
    "chat_copilotignore_enabled",
    "chat_skills_dirs_enabled",
    "chat_vscode_import_enabled",
    "chat_custom_agents_enabled",
    "chat_participants_enabled",
    "chat_checkpoints_enabled",
];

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

/// Writes a persisted boolean toggle atomically, preserving other keys.
pub fn save_bool(key: &str, value: bool) -> bool {
    let path = config_file_path();
    let existing = match read_regular_config(&path) {
        Ok(existing) => existing,
        Err(error) => {
            log::warn!("kizra-fork: failed to read {}: {error}", path.display());
            return false;
        }
    };
    let Some((contents, repaired)) =
        merge_bool_or_repair(existing.as_deref().unwrap_or("{}"), key, value)
    else {
        log::warn!("kizra-fork: failed to serialize {FORK_CONFIG_FILE}");
        return false;
    };
    if repaired {
        log::warn!(
            "kizra-fork: invalid {FORK_CONFIG_FILE}; all toggles were off, writing a repaired config"
        );
        if let Some(corrupt) = existing.as_deref()
            && !backup_corrupt_config(&path, corrupt)
        {
            return false;
        }
    }
    write_config_atomically(&path, &contents)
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
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_custom_agents_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_participants_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"chat_checkpoints_enabled"));
        assert!(KNOWN_TOGGLE_KEYS.contains(&"markdown_custom_css_enabled"));
        assert_eq!(KNOWN_TOGGLE_KEYS.len(), 15);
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
}
