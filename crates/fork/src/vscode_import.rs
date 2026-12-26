//! Fork-owned import of VS Code Copilot chat sessions as archived thread stubs.
//!
//! VS Code chat sessions cannot resume as Zed ACP sessions: they have no ACP
//! server to reconnect to and their transcripts are VS Code's own format. An
//! import therefore creates archived `ThreadMetadata` stubs (title, workspace
//! folders, timestamps) in the `agent_ui` seam, never live sessions. This
//! module only scans and parses; it knows nothing about `agent_ui` types.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{App, Global};
use serde_json::Value;

use crate::config;

gpui::actions!(
    kizra_vscode_import,
    [
        /// Turn off importing VS Code Copilot chat sessions as archived threads.
        DisableKizraChatVscodeImport,
        /// Turn on importing VS Code Copilot chat sessions as archived threads.
        EnableKizraChatVscodeImport,
        /// Import VS Code Copilot chat sessions as archived threads.
        ImportVsCodeChatSessions,
    ]
);

const ENABLED_KEY: &str = "chat_vscode_import_enabled";
const MAX_SESSION_FILE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_WORKSPACE_JSON_BYTES: u64 = 1024 * 1024;
const MAX_FILES_SCANNED: usize = 1000;
const MAX_TITLE_CHARS: usize = 120;
const MAX_FOLDER_SEARCH_DEPTH: usize = 6;

struct VsCodeImportEnabled(bool);

impl Global for VsCodeImportEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(VsCodeImportEnabled(config::load_bool(ENABLED_KEY)));
    cx.on_action(|_: &EnableKizraChatVscodeImport, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraChatVscodeImport, cx| {
        set_enabled(false, cx);
    });
    // `ImportVsCodeChatSessions` is intentionally not handled here: its
    // handler needs a `Workspace`, so `agent_ui` registers it beside the
    // cross-channel import action.
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<VsCodeImportEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<VsCodeImportEnabled>()
        .is_none_or(|enabled| enabled.0)
}

/// One VS Code Copilot chat session, reduced to what an archived stub needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VsCodeChatSessionStub {
    pub session_id: String,
    pub title: Option<String>,
    pub folder_paths: Vec<PathBuf>,
    /// Epoch milliseconds, as stored by VS Code (`Date.now()`).
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
}

/// `workspaceStorage` directories VS Code keeps chat sessions under.
pub fn scan_roots(home: &Path) -> Vec<PathBuf> {
    [
        ".config/Code/User/workspaceStorage",
        ".config/Code - Insiders/User/workspaceStorage",
        ".vscode-oss/User/workspaceStorage",
    ]
    .iter()
    .map(|relative| home.join(relative))
    .collect()
}

/// Result of scanning VS Code storage: the session stubs found, plus how
/// many files were skipped (oversize, unreadable, invalid, or a root that
/// could not be read).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VsCodeScanResult {
    pub stubs: Vec<VsCodeChatSessionStub>,
    pub skipped: usize,
}

/// Scans every known root under `home`.
pub fn scan_all(home: &Path) -> VsCodeScanResult {
    let mut result = VsCodeScanResult::default();
    for root in scan_roots(home) {
        let scanned = scan(&root);
        result.skipped += scanned.skipped;
        result.stubs.extend(scanned.stubs);
    }
    result
}

/// Parses one `chatSessions/*.json` file content leniently: any missing field
/// becomes `None`, and only empty or invalid JSON yields `None` overall.
pub fn parse_chat_session(file_name: &str, content: &str) -> Option<VsCodeChatSessionStub> {
    if content.trim().is_empty() {
        return None;
    }
    let value: Value = match serde_json::from_str(content) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("kizra-fork: invalid VS Code chat session {file_name}: {error}");
            return None;
        }
    };
    let session_id = Path::new(file_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned)
        .filter(|id| !id.is_empty())?;
    Some(VsCodeChatSessionStub {
        session_id,
        title: extract_title(&value),
        folder_paths: Vec::new(),
        created_at: extract_millis(&value, &["creationDate", "createdAt"]),
        updated_at: extract_millis(
            &value,
            &["modificationDate", "updatedAt", "lastMessageDate"],
        ),
    })
}

/// Walks one `workspaceStorage` root. Each subdirectory is a workspace;
/// sessions are only returned for workspaces whose `workspace.json` names a
/// folder, because a thread stub needs `worktree_paths` (mirroring ACP
/// import, which skips sessions without work dirs).
pub fn scan(root: &Path) -> VsCodeScanResult {
    let mut result = VsCodeScanResult::default();
    let mut scanned_files = 0usize;
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => {
            // A missing root just means VS Code (this variant) is not
            // installed; only count genuine read failures as skipped.
            if error.kind() != std::io::ErrorKind::NotFound {
                log::warn!(
                    "kizra-fork: skipping unreadable VS Code workspaceStorage root {}: {error}",
                    root.display()
                );
                result.skipped += 1;
            }
            return result;
        }
    };
    let mut workspace_dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_type()
                .map(|file_type| file_type.is_dir())
                .unwrap_or(false)
        })
        .map(|entry| entry.path())
        .collect();
    workspace_dirs.sort();

    'workspaces: for workspace_dir in workspace_dirs {
        let folder_paths = read_workspace_folders(&workspace_dir.join("workspace.json"));
        if folder_paths.is_empty() {
            continue;
        }
        let sessions_dir = workspace_dir.join("chatSessions");
        let Ok(entries) = std::fs::read_dir(&sessions_dir) else {
            continue;
        };
        let mut session_files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension().and_then(|extension| extension.to_str()) == Some("json")
            })
            .collect();
        session_files.sort();
        for session_file in session_files {
            if scanned_files >= MAX_FILES_SCANNED {
                break 'workspaces;
            }
            scanned_files += 1;
            let Some(file_name) = session_file
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
            else {
                result.skipped += 1;
                continue;
            };
            let Some(contents) = read_bounded_file(&session_file, MAX_SESSION_FILE_BYTES) else {
                log::warn!(
                    "kizra-fork: skipping unreadable or oversized VS Code chat session {}",
                    session_file.display()
                );
                result.skipped += 1;
                continue;
            };
            match parse_chat_session(&file_name, &contents) {
                Some(mut stub) => {
                    stub.folder_paths = folder_paths.clone();
                    result.stubs.push(stub);
                }
                None => {
                    result.skipped += 1;
                }
            }
        }
    }
    result
}

fn extract_title(value: &Value) -> Option<String> {
    let requests = value.get("requests")?.as_array()?;
    for request in requests {
        if let Some(text) = request
            .pointer("/message/text")
            .and_then(Value::as_str)
            .and_then(collapse_and_truncate)
        {
            return Some(text);
        }
        if let Some(parts) = request.pointer("/message/parts").and_then(Value::as_array) {
            let joined = parts
                .iter()
                .filter_map(|part| match part {
                    Value::String(text) => Some(text.as_str()),
                    other => other.get("text").and_then(Value::as_str),
                })
                .collect::<Vec<_>>()
                .join(" ");
            if let Some(text) = collapse_and_truncate(&joined) {
                return Some(text);
            }
        }
    }
    None
}

fn collapse_and_truncate(text: &str) -> Option<String> {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(collapsed.chars().take(MAX_TITLE_CHARS).collect())
}

fn extract_millis(value: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .filter_map(|key| value.get(key))
        .find_map(value_to_millis)
}

fn value_to_millis(value: &Value) -> Option<i64> {
    if let Some(numeric) = value.as_i64() {
        return Some(normalize_epoch_millis(numeric));
    }
    if let Some(numeric) = value.as_u64() {
        return i64::try_from(numeric).ok().map(normalize_epoch_millis);
    }
    if let Some(numeric) = value.as_f64() {
        return numeric
            .is_finite()
            .then(|| normalize_epoch_millis(numeric as i64));
    }
    let text = value.as_str()?.trim();
    if let Ok(numeric) = text.parse::<i64>() {
        return Some(normalize_epoch_millis(numeric));
    }
    parse_rfc3339_millis(text)
}

/// VS Code stores `Date.now()` milliseconds, but tolerate seconds too: values
/// below 1e11 (past year 5138 in millis, before 1973 in seconds) are seconds.
fn normalize_epoch_millis(value: i64) -> i64 {
    if value.abs() < 100_000_000_000 {
        value.checked_mul(1000).unwrap_or(value)
    } else {
        value
    }
}

fn parse_rfc3339_millis(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let digit_pair = |index: usize| -> Option<i64> {
        let high = *bytes.get(index)?;
        let low = *bytes.get(index + 1)?;
        let high = (high as char).to_digit(10)? as i64;
        let low = (low as char).to_digit(10)? as i64;
        Some(high * 10 + low)
    };
    let separator = |index: usize, expected: u8| -> Option<()> {
        (*bytes.get(index)? == expected).then_some(())
    };
    let year: i64 = (0..4)
        .map(|offset| {
            (*bytes.get(offset)? as char)
                .to_digit(10)
                .map(|digit| digit as i64)
        })
        .collect::<Option<Vec<_>>>()?
        .iter()
        .fold(0, |year, digit| year * 10 + digit);
    separator(4, b'-')?;
    let month = digit_pair(5)?;
    separator(7, b'-')?;
    let day = digit_pair(8)?;
    let time_separator = *bytes.get(10)?;
    if !matches!(time_separator, b'T' | b't' | b' ') {
        return None;
    }
    let hour = digit_pair(11)?;
    separator(13, b':')?;
    let minute = digit_pair(14)?;
    separator(16, b':')?;
    let second = digit_pair(17)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut index = 19;
    let mut fraction_millis: i64 = 0;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(|byte| byte.is_ascii_digit()) {
            index += 1;
        }
        let digits = text.get(start..index)?;
        if digits.is_empty() {
            return None;
        }
        fraction_millis = digits
            .chars()
            .take(3)
            .fold(0, |millis, digit| millis * 10 + digit as i64 - '0' as i64);
        for _ in digits.chars().take(3).count()..3 {
            fraction_millis *= 10;
        }
    }
    let offset_seconds: i64 = match bytes.get(index) {
        Some(b'Z' | b'z') => {
            if index + 1 != bytes.len() {
                return None;
            }
            0
        }
        Some(sign @ (b'+' | b'-')) => {
            let sign = if *sign == b'-' { -1 } else { 1 };
            let offset_hour = digit_pair(index + 1)?;
            let offset_minute = if bytes.get(index + 3) == Some(&b':') {
                digit_pair(index + 4)?
            } else {
                digit_pair(index + 3)?
            };
            let rest = if bytes.get(index + 3) == Some(&b':') {
                index + 6
            } else {
                index + 5
            };
            if rest != bytes.len() || offset_hour > 23 || offset_minute > 59 {
                return None;
            }
            sign * (offset_hour * 3600 + offset_minute * 60)
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    let epoch_seconds = ((days * 24 + hour) * 60 + minute) * 60 + second - offset_seconds;
    epoch_seconds
        .checked_mul(1000)
        .and_then(|millis| millis.checked_add(fraction_millis))
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let adjusted_year = if month <= 2 { year - 1 } else { year };
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let year_of_era = adjusted_year - era * 400;
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn read_bounded_file(path: &Path, max_bytes: u64) -> Option<String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.file_type().is_file() {
        return None;
    }
    let mut contents = Vec::new();
    // Read one byte beyond the cap so a file that grew after opening is rejected too.
    file.take(max_bytes + 1).read_to_end(&mut contents).ok()?;
    if contents.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(contents).ok()
}

fn read_workspace_folders(workspace_json: &Path) -> Vec<PathBuf> {
    let Some(contents) = read_bounded_file(workspace_json, MAX_WORKSPACE_JSON_BYTES) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        log::warn!(
            "kizra-fork: invalid workspace.json at {}",
            workspace_json.display()
        );
        return Vec::new();
    };
    folder_paths_from_workspace_json(&value)
}

fn folder_paths_from_workspace_json(value: &Value) -> Vec<PathBuf> {
    let mut folder_paths = Vec::new();
    if let Some(folder) = value
        .get("folder")
        .and_then(Value::as_str)
        .and_then(file_uri_to_path)
    {
        folder_paths.push(folder);
    }
    if folder_paths.is_empty()
        && let Some(folders) = value.get("folders").and_then(Value::as_array)
    {
        for folder in folders {
            if let Some(path) = folder_entry_path(folder) {
                push_unique(&mut folder_paths, path);
            }
        }
    }
    if folder_paths.is_empty()
        && let Some(path) = find_folder_uri(value, MAX_FOLDER_SEARCH_DEPTH)
    {
        folder_paths.push(path);
    }
    folder_paths
}

fn folder_entry_path(entry: &Value) -> Option<PathBuf> {
    if let Some(path) = entry.as_str().and_then(file_uri_to_path) {
        return Some(path);
    }
    if let Some(uri) = entry.get("uri") {
        if let Some(path) = uri.as_str().and_then(file_uri_to_path) {
            return Some(path);
        }
        if let Some(fs_path) = uri.get("fsPath").and_then(Value::as_str) {
            return percent_decode(fs_path).map(PathBuf::from);
        }
        if let Some(external) = uri.get("external").and_then(Value::as_str) {
            if let Some(path) = file_uri_to_path(external) {
                return Some(path);
            }
        }
        if let Some(path_text) = uri.get("path").and_then(Value::as_str) {
            return percent_decode(path_text).map(PathBuf::from);
        }
    }
    entry
        .get("folder")
        .and_then(Value::as_str)
        .and_then(file_uri_to_path)
}

fn find_folder_uri(value: &Value, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    match value {
        Value::Object(object) => {
            for key in ["folder", "folderUri"] {
                if let Some(path) = object
                    .get(key)
                    .and_then(Value::as_str)
                    .and_then(file_uri_to_path)
                {
                    return Some(path);
                }
            }
            object
                .values()
                .find_map(|child| find_folder_uri(child, depth - 1))
        }
        Value::Array(items) => items
            .iter()
            .find_map(|child| find_folder_uri(child, depth - 1)),
        _ => None,
    }
}

fn push_unique(folder_paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !folder_paths.contains(&path) {
        folder_paths.push(path);
    }
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_text = if rest.starts_with('/') {
        let bytes = rest.as_bytes();
        // Windows drive paths arrive as file:///C:/...; drop the leading slash.
        if bytes.len() >= 3 && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
            &rest[1..]
        } else {
            rest
        }
    } else {
        // file://host/path: drop the authority.
        let slash = rest.find('/')?;
        &rest[slash..]
    };
    percent_decode(path_text)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = (*bytes.get(index + 1)? as char).to_digit(16)?;
            let low = (*bytes.get(index + 2)? as char).to_digit(16)?;
            decoded.push((high * 16 + low) as u8);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vscode_import_key() {
        assert_eq!(ENABLED_KEY, "chat_vscode_import_enabled");
    }

    #[test]
    fn test_parse_numeric_dates_and_message_text() {
        let content = r#"{
            "creationDate": 1736935200000,
            "modificationDate": 1736938800000,
            "requests": [
                {"message": {"text": "  Fix   the\n\tbug  please "}}
            ]
        }"#;
        let stub = parse_chat_session("abc-123.json", content).expect("valid session");
        assert_eq!(stub.session_id, "abc-123");
        assert_eq!(stub.title.as_deref(), Some("Fix the bug please"));
        assert_eq!(stub.created_at, Some(1736935200000));
        assert_eq!(stub.updated_at, Some(1736938800000));
        assert!(stub.folder_paths.is_empty());
    }

    #[test]
    fn test_parse_string_dates_and_parts_fallback() {
        let content = r#"{
            "creationDate": "2025-01-15T10:00:00Z",
            "modificationDate": "2025-01-15T13:00:00+02:00",
            "requests": [
                {"message": {"parts": [{"text": "Hello"}, {"text": "world"}]}}
            ]
        }"#;
        let stub = parse_chat_session("parts.json", content).expect("valid session");
        assert_eq!(stub.created_at, Some(1736935200000));
        // 13:00 at +02:00 is 11:00 UTC.
        assert_eq!(stub.updated_at, Some(1736938800000));
        assert_eq!(stub.title.as_deref(), Some("Hello world"));
    }

    #[test]
    fn test_parse_missing_fields_are_none_not_fatal() {
        let stub = parse_chat_session("bare.json", r#"{"requests": []}"#).expect("lenient parse");
        assert_eq!(stub.session_id, "bare");
        assert_eq!(stub.title, None);
        assert_eq!(stub.created_at, None);
        assert_eq!(stub.updated_at, None);
    }

    #[test]
    fn test_parse_invalid_or_empty_json_is_none() {
        assert!(parse_chat_session("bad.json", "not json").is_none());
        assert!(parse_chat_session("empty.json", "   ").is_none());
        assert!(parse_chat_session(".json", "{}").is_none());
    }

    #[test]
    fn test_title_truncation_respects_char_boundaries() {
        let long = "é".repeat(200);
        let content = format!(r#"{{"requests": [{{"message": {{"text": "{long}"}}}}]}}"#);
        let stub = parse_chat_session("long.json", &content).expect("valid session");
        let title = stub.title.expect("title present");
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS);
        assert!(title.chars().all(|ch| ch == 'é'));
    }

    #[test]
    fn test_percent_decode_cases() {
        assert_eq!(
            percent_decode("/my%20project").as_deref(),
            Some("/my project")
        );
        assert_eq!(percent_decode("%2Ftmp%2Fx").as_deref(), Some("/tmp/x"));
        assert_eq!(percent_decode("%C3%A9").as_deref(), Some("é"));
        assert_eq!(percent_decode("plain"), Some("plain".to_string()));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%2"), None);
        assert_eq!(percent_decode("%FF"), None);
    }

    #[test]
    fn test_file_uri_to_path_cases() {
        assert_eq!(
            file_uri_to_path("file:///home/me/my%20proj"),
            Some(PathBuf::from("/home/me/my proj"))
        );
        assert_eq!(
            file_uri_to_path("file://host/shared/proj"),
            Some(PathBuf::from("/shared/proj"))
        );
        assert_eq!(file_uri_to_path("https://example.com/x"), None);
        assert_eq!(file_uri_to_path("file:///bad%zz"), None);
    }

    #[test]
    fn test_scan_roots_covers_stable_insiders_and_oss() {
        let roots = scan_roots(Path::new("/home/me"));
        assert_eq!(
            roots,
            [
                PathBuf::from("/home/me/.config/Code/User/workspaceStorage"),
                PathBuf::from("/home/me/.config/Code - Insiders/User/workspaceStorage"),
                PathBuf::from("/home/me/.vscode-oss/User/workspaceStorage"),
            ]
        );
    }

    #[test]
    fn test_scan_returns_only_sessions_with_folders() {
        static TEST_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "kizra-vscode-import-scan-{}-{}",
            std::process::id(),
            TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                if let Err(error) = std::fs::remove_dir_all(&self.0)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    log::warn!(
                        "kizra-fork: failed to remove test temp dir {}: {error}",
                        self.0.display()
                    );
                }
            }
        }
        let _guard = TempDirGuard(root.clone());

        let with_folder = root.join("ws-one");
        let without_folder = root.join("ws-two");
        for workspace_dir in [&with_folder, &without_folder] {
            std::fs::create_dir_all(workspace_dir.join("chatSessions"))
                .expect("create chatSessions dir");
        }
        std::fs::write(
            with_folder.join("workspace.json"),
            r#"{"folder": "file:///tmp/my%20proj"}"#,
        )
        .expect("write workspace.json");
        let session =
            r#"{"creationDate": 1736935200000, "requests": [{"message": {"text": "Hi"}}]}"#;
        std::fs::write(with_folder.join("chatSessions/one.json"), session)
            .expect("write session one");
        std::fs::write(without_folder.join("chatSessions/two.json"), session)
            .expect("write session two");

        let scanned = scan(&root);
        assert_eq!(scanned.stubs.len(), 1);
        assert_eq!(scanned.skipped, 0);
        assert_eq!(scanned.stubs[0].session_id, "one");
        assert_eq!(scanned.stubs[0].folder_paths, [PathBuf::from("/tmp/my proj")]);
        assert_eq!(scanned.stubs[0].title.as_deref(), Some("Hi"));
    }

    #[test]
    fn test_scan_missing_root_is_empty() {
        let scanned = scan(Path::new("/nonexistent/kizra-vscode-import"));
        assert!(scanned.stubs.is_empty());
        // NotFound roots are not counted as skipped.
        assert_eq!(scanned.skipped, 0);
    }
}
