//! VS Code extension compatibility host for fork-owned command palette integration.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use clock::Global as BufferVersion;
use command_palette_hooks::{
    CommandInterceptItem, CommandInterceptResult, GlobalCommandPaletteInterceptor,
};
use editor::Editor;
use gpui::{Action, AnyWindowHandle, App, AppContext as _, Entity, Global, Task, WeakEntity};
use language::{File as _, LocalFile as _};
use project::ProjectPath;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use smol::io::{AsyncRead, AsyncReadExt};
use smol::process::Command;
use workspace::Workspace;
use workspace::notifications::{NotificationId, simple_message_notification::MessageNotification};

use crate::config;

const ENABLED_KEY: &str = "vscode_extensions_enabled";
const SOURCE_KEY: &str = "vscode_extension_source";
pub(crate) const DISABLED_EXTENSIONS_KEY: &str = "vscode_extensions_disabled";
const HOST_SCRIPT: &str = include_str!("vscode_host.js");
const HOST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_MATCHES: usize = 50;
const MAX_PACKAGE_JSON_BYTES: u64 = 2 * 1024 * 1024;
const MAX_NLS_BYTES: u64 = 1024 * 1024;
const MAX_EXTENSIONS: usize = 500;
const MAX_COMMANDS_PER_EXTENSION: usize = 200;
const MAX_MESSAGE_CHARS: usize = 2000;
const MAX_HOST_MESSAGES: usize = 32;
const MAX_STDOUT_BYTES: usize = 512 * 1024;
const MAX_STDERR_BYTES: usize = 8 * 1024;
const MAX_EXTENSION_SCAN: usize = 2000;
const MAX_HOST_SCRIPT_BYTES: u64 = 1024 * 1024;
const MAX_NAME_CHARS: usize = 128;
const MAX_COMMAND_ID_CHARS: usize = 256;
const MAX_ACTIVE_EDITOR_BYTES: usize = 10 * 1024 * 1024;
const MAX_HOST_EDITS: usize = 100;
const MAX_HOST_SELECTIONS: usize = 16;

static HOST_SCRIPT_WRITE_COUNTER: AtomicUsize = AtomicUsize::new(0);

gpui::actions!(
    kizra_vscode,
    [
        /// Turn off the VS Code extension compatibility host.
        DisableKizraVsCodeExtensions,
        /// Turn on the VS Code extension compatibility host.
        EnableKizraVsCodeExtensions,
    ]
);

#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = kizra_vscode)]
#[serde(deny_unknown_fields)]
pub struct RunVsCodeExtensionCommand {
    pub extension_id: String,
    pub command_id: String,
    pub extension_dir: String,
    pub command_title: String,
}

struct VsCodeExtensionsEnabled(&'static str);

impl Global for VsCodeExtensionsEnabled {}

struct VsCodeCatalog {
    loaded: bool,
    extensions: Vec<VsCodeExtension>,
}

impl Global for VsCodeCatalog {}

#[derive(Clone)]
pub(crate) struct VsCodeExtension {
    pub(crate) id: String,
    pub(crate) display_name: String,
    pub(crate) version: Option<String>,
    pub(crate) dir: PathBuf,
    pub(crate) commands: Vec<VsCodeCommand>,
    pub(crate) activation_events: Vec<String>,
    pub(crate) configuration_defaults: Vec<(String, Value)>,
}

#[derive(Clone)]
pub(crate) struct VsCodeCommand {
    pub(crate) id: String,
    pub(crate) title: String,
    id_lower: String,
    title_lower: String,
}

enum HostRun {
    Finished {
        success: bool,
        stdout: String,
        stderr: String,
    },
    IoError(String),
    TimedOut,
}

#[derive(Debug)]
struct HostOutcome {
    messages: Vec<(String, String)>,
    result: Option<String>,
    /// One frame per `edit()` call in the host, in emission order. Each
    /// frame's ranges are UTF-16 code-unit offsets against the document
    /// text as it was when that `edit()` ran.
    frames: Vec<HostEditFrame>,
}

#[derive(Debug, Clone)]
struct HostEditFrame {
    file_name: Option<String>,
    edits: Vec<HostEdit>,
}

#[derive(Debug, Clone)]
struct HostEdit {
    /// UTF-16 code-unit offset (VS Code `TextDocument.offsetAt` semantics).
    start: usize,
    /// UTF-16 code-unit offset (VS Code `TextDocument.offsetAt` semantics).
    end: usize,
    text: String,
}

/// Snapshot of the active editor captured at spawn time. `version` is
/// compared against the buffer's version when the host's edits come back;
/// a mismatch means the buffer moved under the one-shot host and its
/// offsets no longer describe the current text.
#[derive(Clone)]
pub(crate) struct ActiveCapture {
    pub(crate) project_path: ProjectPath,
    pub(crate) file_name: String,
    pub(crate) version: BufferVersion,
    pub(crate) json: String,
}

#[derive(Deserialize)]
struct HostEvent {
    #[serde(rename = "type")]
    kind: String,
    level: Option<String>,
    message: Option<String>,
    result: Option<String>,
    #[serde(rename = "fileName")]
    file_name: Option<String>,
    edits: Option<Vec<RawHostEdit>>,
}

#[derive(Deserialize)]
struct RawHostEdit {
    start: usize,
    end: usize,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPackageJson {
    name: Option<String>,
    publisher: Option<String>,
    display_name: Option<String>,
    version: Option<String>,
    activation_events: Option<Vec<serde_json::Value>>,
    contributes: Option<Value>,
}

/// Resolves the extension source from the stored string and legacy bool.
///
/// A valid stored source wins; anything else derives from the legacy
/// boolean key (`"local"` when enabled, `"off"` otherwise).
fn resolve_extension_source(stored: Option<&str>, legacy_enabled: bool) -> &'static str {
    match stored {
        Some("off") => "off",
        Some("local") => "local",
        Some("openvsx") => "openvsx",
        _ => {
            if legacy_enabled {
                "local"
            } else {
                "off"
            }
        }
    }
}

pub fn init(cx: &mut App) {
    crate::bridge::init(cx);
    cx.set_global(VsCodeExtensionsEnabled(resolve_extension_source(
        config::get_string(SOURCE_KEY, cx).as_deref(),
        config::load_bool(ENABLED_KEY),
    )));
    cx.set_global(VsCodeCatalog {
        loaded: false,
        extensions: Vec::new(),
    });
    cx.on_action(|_: &DisableKizraVsCodeExtensions, cx| {
        set_enabled(false, cx);
    });
    cx.on_action(|_: &EnableKizraVsCodeExtensions, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|action: &RunVsCodeExtensionCommand, cx| {
        run_extension_command(action.clone(), cx)
    });
    GlobalCommandPaletteInterceptor::set(cx, command_interceptor);
}

/// The VS Code extension source: `"off"`, `"local"`, or `"openvsx"`.
pub fn extension_source(cx: &App) -> &'static str {
    cx.try_global::<VsCodeExtensionsEnabled>()
        .map_or("local", |enabled| enabled.0)
}

pub fn enabled(cx: &App) -> bool {
    extension_source(cx) != "off"
}

pub fn set_enabled(value: bool, cx: &mut App) -> bool {
    // Enabling keeps an existing non-off source; a fresh enable is local-only.
    let mode = if value && extension_source(cx) != "off" {
        extension_source(cx)
    } else if value {
        "local"
    } else {
        "off"
    };
    set_extension_source(mode, cx)
}

/// Sets the extension source (`"off"`, `"local"`, or `"openvsx"`).
///
/// Writes both the string source key and the legacy boolean key (on for any
/// source other than `"off"`) so older builds keep working.
pub fn set_extension_source(source: &str, cx: &mut App) -> bool {
    let source = match source {
        "off" => "off",
        "local" => "local",
        "openvsx" => "openvsx",
        other => {
            log::warn!("kizra-fork: unknown VS Code extension source: {other}");
            return false;
        }
    };
    if !config::set_string_and_bool(SOURCE_KEY, source, ENABLED_KEY, source != "off", cx) {
        log::warn!(
            "kizra-fork: failed to persist {} / {}",
            SOURCE_KEY,
            ENABLED_KEY
        );
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<VsCodeExtensionsEnabled>().0 = source;
    if source == "off" {
        crate::bridge::shutdown_all(cx);
    }
    cx.refresh_windows();
    true
}

pub(crate) fn extension_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(env_roots) = std::env::var_os("KIZRA_VSCODE_EXTENSIONS_DIR") {
        for path in std::env::split_paths(&env_roots) {
            if path.as_os_str().is_empty() {
                continue;
            }
            if path.is_absolute() {
                roots.push(path);
            } else {
                log::warn!(
                    "kizra-fork: ignoring relative VS Code extension root {}",
                    path.display()
                );
            }
        }
    }
    roots.push(paths::extensions_dir().join("vscode"));
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home = PathBuf::from(home);
        roots.extend(
            [
                ".vscode/extensions",
                ".vscode-insiders/extensions",
                ".vscode-server/extensions",
                ".vscode-oss/extensions",
                ".cursor/extensions",
                ".windsurf/extensions",
            ]
            .iter()
            .map(|relative| home.join(relative)),
        );
    }
    roots
}

pub(crate) fn discover_extensions() -> Vec<VsCodeExtension> {
    discover_extensions_from(&extension_roots())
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

fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch as u32,
        0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
    )
}

pub(crate) fn sanitize_label(text: &str, max_chars: usize) -> String {
    text.chars()
        .filter(|ch| {
            !ch.is_control()
                && !is_bidi_control(*ch)
                && !matches!(
                    *ch,
                    '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2028}' | '\u{2029}' | '\u{FEFF}'
                )
        })
        .take(max_chars)
        .collect()
}

fn discover_extensions_from(roots: &[PathBuf]) -> Vec<VsCodeExtension> {
    let mut by_id: BTreeMap<String, VsCodeExtension> = BTreeMap::new();
    let mut scanned = 0usize;
    'roots: for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if scanned >= MAX_EXTENSION_SCAN {
                break 'roots;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let dir = entry.path();
            if !entry
                .file_type()
                .map(|file_type| file_type.is_dir())
                .unwrap_or(false)
            {
                continue;
            }
            scanned += 1;
            let Some(contents) =
                read_bounded_file(&dir.join("package.json"), MAX_PACKAGE_JSON_BYTES)
            else {
                continue;
            };
            let Ok(raw) = serde_json::from_str::<RawPackageJson>(&contents) else {
                continue;
            };
            let Some(package_name) = raw
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty() && name.chars().count() <= MAX_NAME_CHARS)
            else {
                continue;
            };
            let publisher = match raw
                .publisher
                .as_deref()
                .map(str::trim)
                .filter(|publisher| !publisher.is_empty())
            {
                Some(publisher) if publisher.chars().count() <= MAX_NAME_CHARS => Some(publisher),
                Some(_) => continue,
                None => None,
            };
            let id = match publisher {
                Some(publisher) => {
                    format!(
                        "{}.{}",
                        publisher.to_lowercase(),
                        package_name.to_lowercase()
                    )
                }
                None => package_name.to_lowercase(),
            };
            let id = truncate_chars(&id, MAX_NAME_CHARS * 2 + 1);
            let display_name = sanitize_label(
                raw.display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(package_name),
                MAX_NAME_CHARS,
            );
            let nls = load_nls(&dir);
            let commands = parse_commands(raw.contributes.as_ref(), &nls);
            let activation_events = raw
                .activation_events
                .as_deref()
                .map(parse_activation_events)
                .unwrap_or_default();
            let configuration_defaults = parse_configuration_defaults(raw.contributes.as_ref());
            let extension = VsCodeExtension {
                id: id.clone(),
                display_name,
                version: raw.version,
                dir,
                commands,
                activation_events,
                configuration_defaults,
            };
            let replace = match by_id.get(&id) {
                Some(existing) => {
                    version_is_newer(extension.version.as_deref(), existing.version.as_deref())
                }
                None => true,
            };
            if replace {
                by_id.insert(id, extension);
            }
        }
    }
    // BTreeMap yields extensions in id order; truncate after deduplication.
    let mut extensions: Vec<VsCodeExtension> = by_id.into_values().collect();
    extensions.truncate(MAX_EXTENSIONS);
    extensions
}

fn load_nls(dir: &Path) -> HashMap<String, String> {
    let Some(contents) = read_bounded_file(&dir.join("package.nls.json"), MAX_NLS_BYTES) else {
        return HashMap::new();
    };
    let Ok(Value::Object(object)) = serde_json::from_str::<Value>(&contents) else {
        return HashMap::new();
    };
    object
        .into_iter()
        .filter_map(|(key, value)| value.as_str().map(|value| (key, value.to_string())))
        .collect()
}

fn parse_commands(
    contributes: Option<&Value>,
    nls: &HashMap<String, String>,
) -> Vec<VsCodeCommand> {
    let Some(commands) = contributes
        .and_then(|contributes| contributes.get("commands"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut parsed = Vec::new();
    for entry in commands {
        if parsed.len() >= MAX_COMMANDS_PER_EXTENSION {
            break;
        }
        let Some(command_id) = entry.get("command").and_then(Value::as_str) else {
            continue;
        };
        if command_id.is_empty() || command_id.chars().count() > MAX_COMMAND_ID_CHARS {
            continue;
        }
        let title =
            resolve_command_title(entry.get("title").and_then(Value::as_str), command_id, nls);
        let category = entry
            .get("category")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|category| !category.is_empty())
            .map(|category| sanitize_label(category, MAX_NAME_CHARS));
        let title = match category {
            Some(category) => format!("{category}: {title}"),
            None => title,
        };
        let title = sanitize_label(&title, 256);
        let id = command_id.to_string();
        parsed.push(VsCodeCommand {
            id_lower: id.to_lowercase(),
            title_lower: title.to_lowercase(),
            id,
            title,
        });
    }
    parsed
}

fn parse_activation_events(raw_events: &[Value]) -> Vec<String> {
    let mut events = Vec::new();
    for event in raw_events {
        if let Some(event) = event.as_str() {
            let event = event.trim();
            if !event.is_empty() && event.chars().count() <= MAX_COMMAND_ID_CHARS {
                events.push(event.to_string());
            }
        }
        if events.len() >= MAX_COMMANDS_PER_EXTENSION {
            break;
        }
    }
    events
}

/// Extracts `(full key, default)` pairs from `contributes.configuration`
/// (one object or an array of objects), in manifest order.
fn parse_configuration_defaults(contributes: Option<&Value>) -> Vec<(String, Value)> {
    let Some(configuration) = contributes.and_then(|value| value.get("configuration")) else {
        return Vec::new();
    };
    let sections: Vec<&Value> = match configuration {
        Value::Array(sections) => sections.iter().collect(),
        other => vec![other],
    };
    let mut defaults = Vec::new();
    for section in sections {
        let Some(properties) = section.get("properties").and_then(Value::as_object) else {
            continue;
        };
        for (key, definition) in properties {
            if let Some(default) = definition.get("default") {
                defaults.push((key.clone(), default.clone()));
            }
            if defaults.len() >= MAX_COMMANDS_PER_EXTENSION * 4 {
                return defaults;
            }
        }
    }
    defaults
}

fn resolve_command_title(
    title: Option<&str>,
    command_id: &str,
    nls: &HashMap<String, String>,
) -> String {
    let Some(title) = title else {
        return command_id.to_string();
    };
    if let Some(key) = title
        .strip_prefix('%')
        .and_then(|rest| rest.strip_suffix('%'))
    {
        return nls
            .get(key)
            .cloned()
            .unwrap_or_else(|| command_id.to_string());
    }
    title.to_string()
}

fn parse_extension_version(version: &str) -> Option<semver::Version> {
    semver::Version::parse(version.trim().trim_start_matches('v')).ok()
}

fn version_is_newer(candidate: Option<&str>, existing: Option<&str>) -> bool {
    match (
        candidate.and_then(parse_extension_version),
        existing.and_then(parse_extension_version),
    ) {
        (Some(candidate), Some(existing)) => candidate > existing,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// Marks the command catalog stale so the next palette query re-discovers
/// extensions (used after enable/disable/uninstall/install changes).
pub fn invalidate_catalog(cx: &mut App) {
    if cx.try_global::<VsCodeCatalog>().is_some() {
        cx.global_mut::<VsCodeCatalog>().loaded = false;
    }
    // Single convergence point for enable/disable/install/uninstall: live
    // persistent hosts reconcile against the refreshed catalog in a
    // detached task (no-op when no host is running).
    crate::bridge::notify_extensions_changed(cx);
}

pub(crate) fn ensure_catalog_loaded(cx: &mut App) {
    if !cx.global::<VsCodeCatalog>().loaded {
        let mut extensions = discover_extensions();
        let disabled: std::collections::HashSet<String> =
            config::get_string_list(DISABLED_EXTENSIONS_KEY, cx)
                .into_iter()
                .collect();
        if !disabled.is_empty() {
            extensions.retain(|extension| !disabled.contains(&extension.id));
        }
        log::info!(
            "kizra-fork: discovered {} VS Code extensions",
            extensions.len()
        );
        for extension in &extensions {
            log::debug!(
                "kizra-fork: VS Code extension {} ({}) has {} commands",
                extension.id,
                extension.display_name,
                extension.commands.len()
            );
        }
        let catalog = cx.global_mut::<VsCodeCatalog>();
        catalog.extensions = extensions;
        catalog.loaded = true;
    }
}

/// Clones the loaded catalog (empty when the global is not installed or
/// nothing is loaded yet). Callers that need a fresh scan call
/// `ensure_catalog_loaded` first.
pub(crate) fn catalog_extensions(cx: &App) -> Vec<VsCodeExtension> {
    cx.try_global::<VsCodeCatalog>()
        .map(|catalog| catalog.extensions.clone())
        .unwrap_or_default()
}

fn command_interceptor(
    query: &str,
    _workspace: WeakEntity<Workspace>,
    cx: &mut App,
) -> Task<CommandInterceptResult> {
    let query = query.trim();
    if !enabled(cx) || query.is_empty() {
        return Task::ready(CommandInterceptResult::default());
    }
    ensure_catalog_loaded(cx);
    let needle = query.to_lowercase();
    let mut results = Vec::new();
    'matches: for extension in &cx.global::<VsCodeCatalog>().extensions {
        for command in &extension.commands {
            let title_match = command.title_lower.find(&needle);
            if title_match.is_none() && !command.id_lower.contains(&needle) {
                continue;
            }
            let positions = match title_match {
                Some(_) => match_positions(&command.title, &command.title_lower, &needle),
                None => Vec::new(),
            };
            results.push(CommandInterceptItem {
                action: Box::new(RunVsCodeExtensionCommand {
                    extension_id: extension.id.clone(),
                    command_id: command.id.clone(),
                    extension_dir: extension.dir.to_string_lossy().into_owned(),
                    command_title: command.title.clone(),
                }),
                string: format!(
                    "{} ({})",
                    command.title,
                    sanitize_label(&extension.id, MAX_NAME_CHARS * 2 + 1)
                ),
                positions,
            });
            if results.len() >= MAX_MATCHES {
                break 'matches;
            }
        }
    }
    Task::ready(CommandInterceptResult {
        results,
        exclusive: false,
    })
}

fn match_positions(title: &str, title_lower: &str, needle: &str) -> Vec<usize> {
    let Some(byte_start) = title_lower.find(needle) else {
        return Vec::new();
    };
    let byte_end = byte_start + needle.len();
    let mut start = None;
    let mut end = None;
    let mut lower_offset = 0usize;
    for (char_index, ch) in title.chars().enumerate() {
        let lowered_len: usize = ch.to_lowercase().map(char::len_utf8).sum();
        let next_offset = lower_offset + lowered_len;
        if start.is_none() && byte_start >= lower_offset && byte_start < next_offset {
            start = Some(char_index);
        }
        if end.is_none() && byte_end > lower_offset && byte_end <= next_offset {
            end = Some(char_index + 1);
        }
        lower_offset = next_offset;
        if start.is_some() && end.is_some() {
            break;
        }
    }
    let start = start.unwrap_or(0);
    let end = end.unwrap_or(start).max(start);
    (start..end).collect()
}

fn run_extension_command(action: RunVsCodeExtensionCommand, cx: &mut App) {
    if !enabled(cx) {
        return;
    }
    ensure_catalog_loaded(cx);
    let command_title = cx
        .global::<VsCodeCatalog>()
        .extensions
        .iter()
        .find(|extension| {
            extension.id == action.extension_id
                && extension.dir.as_path() == Path::new(&action.extension_dir)
        })
        .and_then(|extension| {
            extension
                .commands
                .iter()
                .find(|command| command.id == action.command_id)
                .map(|command| command.title.clone())
        });
    let Some(command_title) = command_title else {
        log::warn!(
            "kizra-fork: ignoring unknown VS Code extension command {}::{}",
            action.extension_id,
            action.command_id
        );
        return;
    };

    let window = cx.active_window();
    let (workspace_root, active_capture, workspace_entity) = window
        .and_then(|window| {
            window
                .update(cx, |_, window, cx| {
                    let workspace = Workspace::for_window(window, cx)?;
                    let project = workspace.read(cx).project().clone();
                    let workspace_root = project
                        .read(cx)
                        .worktrees(cx)
                        .next()
                        .map(|tree| tree.read(cx).abs_path().to_path_buf());
                    let active_capture = capture_active_editor(&workspace, cx);
                    Some((workspace_root, active_capture, Some(workspace.clone())))
                })
                .ok()
                .flatten()
        })
        .unwrap_or_default();

    let executor = cx.background_executor().clone();
    let extension_dir = action.extension_dir;
    let extension_id = action.extension_id;
    let command_id = action.command_id;
    let active_editor_json = active_capture.as_ref().map(|capture| capture.json.clone());
    cx.spawn(async move |cx| {
        // Persistent host first. Only PreDispatch failures (nothing was
        // written to the host) may fall back to the one-shot runner below,
        // which is only spawned now so a bridge success never runs both.
        // PostDispatch failures surface as an error notification: the
        // command may already have run in the persistent host.
        if let Some(workspace_entity) = &workspace_entity {
            match crate::bridge::execute_command(
                workspace_entity.clone(),
                extension_id.clone(),
                command_id.clone(),
                serde_json::json!([]),
                cx,
            )
            .await
            {
                Ok(value) => {
                    let result = match value {
                        Value::String(text) if !text.trim().is_empty() => Some(text),
                        Value::Null => None,
                        other => Some(other.to_string()),
                    };
                    cx.update(|cx| {
                        show_outcome(
                            cx,
                            window.clone(),
                            command_title.clone(),
                            Ok(HostOutcome {
                                messages: Vec::new(),
                                result,
                                frames: Vec::new(),
                            }),
                        )
                    });
                    return;
                }
                Err(crate::bridge::BridgeExecError::PreDispatch(error)) => log::warn!(
                    "kizra-fork: persistent VS Code extension host unavailable for {command_id}: {error}; falling back to one-shot host"
                ),
                Err(crate::bridge::BridgeExecError::PostDispatch(error)) => {
                    log::warn!(
                        "kizra-fork: persistent VS Code extension host failed after dispatch for {command_id}: {error}; not falling back"
                    );
                    cx.update(|cx| {
                        show_outcome(cx, window.clone(), command_title.clone(), Err(error))
                    });
                    return;
                }
            }
        }
        let task = cx.background_executor().spawn(async move {
            run_host(
                extension_dir,
                command_id,
                workspace_root,
                active_editor_json,
                executor,
            )
            .await
        });
        let outcome = task.await;
        if let Ok(outcome) = &outcome
            && !outcome.frames.is_empty()
        {
            apply_host_frames(window.clone(), active_capture.as_ref(), &outcome.frames, cx).await;
        }
        cx.update(|cx| show_outcome(cx, window, command_title, outcome));
    })
    .detach();
}

/// Maps a Zed language name to the VS Code `languageId` extensions expect.
fn vscode_language_id(zed_name: &str) -> &'static str {
    match zed_name {
        "Plain Text" => "plaintext",
        "Shell Script" => "shellscript",
        "TypeScript" => "typescript",
        "TSX" => "typescriptreact",
        "JavaScript" => "javascript",
        "JSX" => "javascriptreact",
        "Rust" => "rust",
        "Python" => "python",
        "Markdown" => "markdown",
        "JSON" => "json",
        "HTML" => "html",
        "CSS" => "css",
        "SCSS" => "scss",
        "C" => "c",
        "C++" => "cpp",
        "Go" => "go",
        "Java" => "java",
        "Ruby" => "ruby",
        "PHP" => "php",
        "Lua" => "lua",
        "Perl" => "perl",
        "R" => "r",
        "SQL" => "sql",
        "Vue" => "vue",
        "YAML" => "yaml",
        "TOML" => "toml",
        "Diff" => "diff",
        "Dockerfile" => "dockerfile",
        _ => "plaintext",
    }
}

/// Converts a UTF-16 code-unit offset into `text` to a byte offset.
/// Returns `None` when the offset falls inside a surrogate pair or past
/// the end of the text.
fn utf16_offset_to_byte_offset(text: &str, utf16_offset: usize) -> Option<usize> {
    let mut utf16_units_seen = 0usize;
    for (byte_offset, ch) in text.char_indices() {
        if utf16_units_seen == utf16_offset {
            return Some(byte_offset);
        }
        if utf16_units_seen > utf16_offset {
            return None;
        }
        let ch_utf16_len = ch.len_utf16();
        if utf16_offset > utf16_units_seen && utf16_offset < utf16_units_seen + ch_utf16_len {
            return None;
        }
        utf16_units_seen += ch_utf16_len;
    }
    if utf16_units_seen == utf16_offset {
        Some(text.len())
    } else {
        None
    }
}

/// Applies edits whose ranges are UTF-16 code-unit offsets into `text`
/// (VS Code semantics), rejecting the whole batch (returns `None`) when
/// any offset splits a surrogate pair, is out of range, or any ranges
/// overlap / precede the previous edit. Edits must arrive sorted by
/// UTF-16 `start`.
pub(crate) fn apply_edits_to_text(text: &str, edits: &[(usize, usize, String)]) -> Option<String> {
    let mut byte_edits: Vec<(usize, usize, &str)> = Vec::with_capacity(edits.len());
    for (start, end, replacement) in edits {
        let byte_start = utf16_offset_to_byte_offset(text, *start)?;
        let byte_end = utf16_offset_to_byte_offset(text, *end)?;
        byte_edits.push((byte_start, byte_end, replacement));
    }
    let mut previous_end: Option<usize> = None;
    for (start, end, _) in &byte_edits {
        if start > end || *end > text.len() {
            return None;
        }
        if let Some(previous_end) = previous_end
            && *start < previous_end
        {
            return None;
        }
        previous_end = Some(*end);
    }
    let mut result = text.to_string();
    for (start, end, replacement) in byte_edits.iter().rev() {
        result.replace_range(*start..*end, replacement);
    }
    Some(result)
}

/// Captures the active editor (singleton buffer) for the VS Code host:
/// the snapshot JSON handed over via a private temp file, plus the
/// [`ProjectPath`] and buffer version used to bind and gate the host's
/// returned edits. `None` when there is no singleton editor buffer to
/// share (host then runs with no `window.activeTextEditor`).
///
/// Selection `character` values are UTF-16 code units, matching VS Code:
/// editor points are normalized through the text snapshot and converted
/// with `point_to_point_utf16`.
pub(crate) fn capture_active_editor(
    workspace: &Entity<Workspace>,
    cx: &mut App,
) -> Option<ActiveCapture> {
    let editor = workspace.read(cx).active_item(cx)?.act_as::<Editor>(cx)?;
    // `update` (not `read`) so `display_snapshot(&mut App)` can run while the
    // editor borrow is live.
    editor.update(cx, |editor_ref, cx| {
        let Some(buffer_entity) = editor_ref.buffer().read(cx).as_singleton() else {
            log::warn!(
                "kizra-fork: active editor buffer is not a singleton; no active editor for VS Code host"
            );
            return None;
        };
        let buffer = buffer_entity.read(cx);
        let file = buffer.file()?;
        let file_name = file.as_local()?.abs_path(cx);
        let language_snapshot = buffer.snapshot();
        let buffer_text = language_snapshot.text();
        if buffer_text.len() > MAX_ACTIVE_EDITOR_BYTES {
            log::warn!(
                "kizra-fork: active editor {} exceeds {} bytes; not sharing it with VS Code host",
                file_name.display(),
                MAX_ACTIVE_EDITOR_BYTES
            );
            return None;
        }
        let zed_language_name = buffer.language().map(|language| language.name());
        let language_id = match &zed_language_name {
            Some(zed_language_name) => vscode_language_id(zed_language_name.as_ref()),
            None => "plaintext",
        };
        let text_snapshot = &language_snapshot.text;
        // Extract the owned project path while `cx` is still only
        // immutably borrowed (via `buffer`/`file`); `display_snapshot`
        // below needs it mutably.
        let project_path = ProjectPath {
            worktree_id: file.worktree_id(cx),
            path: file.path().clone(),
        };
        let display_snapshot = editor_ref.display_snapshot(cx);
        let mut selections_json = Vec::new();
        let mut first_selection_json = None;
        for selection in editor_ref
            .selections
            .all::<text::Point>(&display_snapshot)
            .into_iter()
            .take(MAX_HOST_SELECTIONS)
        {
            let anchor_offset = text_snapshot.point_to_offset(selection.tail());
            let active_offset = text_snapshot.point_to_offset(selection.head());
            let anchor_point = text_snapshot.offset_to_point(anchor_offset);
            let active_point = text_snapshot.offset_to_point(active_offset);
            let anchor_utf16 = text_snapshot.point_to_point_utf16(anchor_point);
            let active_utf16 = text_snapshot.point_to_point_utf16(active_point);
            let selection_json = serde_json::json!({
                "anchor": { "line": anchor_utf16.row, "character": anchor_utf16.column },
                "active": { "line": active_utf16.row, "character": active_utf16.column },
            });
            if first_selection_json.is_none() {
                first_selection_json = Some(selection_json.clone());
            }
            selections_json.push(selection_json);
        }
        let first_selection_json = first_selection_json?;
        Some(ActiveCapture {
            project_path,
            file_name: file_name.to_string_lossy().into_owned(),
            version: language_snapshot.version().clone(),
            json: serde_json::json!({
                "fileName": file_name.to_string_lossy(),
                "languageId": language_id,
                "text": buffer_text,
                "selection": first_selection_json,
                "selections": selections_json,
            })
            .to_string(),
        })
    })
}

async fn apply_host_frames(
    window: Option<AnyWindowHandle>,
    capture: Option<&ActiveCapture>,
    frames: &[HostEditFrame],
    cx: &mut gpui::AsyncApp,
) {
    let Some(capture) = capture else {
        log::warn!(
            "kizra-fork: VS Code extension sent edit frames but no active editor was captured; ignoring them"
        );
        return;
    };
    let Some(window_handle) = window else {
        log::warn!("kizra-fork: no window to apply VS Code extension edits");
        return;
    };
    let open_task = cx.update(|cx| {
        window_handle
            .update(cx, |_, window, cx| {
                let workspace = Workspace::for_window(window, cx)?;
                let project = workspace.read(cx).project().clone();
                Some(project.update(cx, |project, cx| {
                    project.open_buffer(capture.project_path.clone(), cx)
                }))
            })
            .ok()
            .flatten()
    });
    let Some(open_task) = open_task else {
        log::warn!(
            "kizra-fork: could not resolve VS Code extension edits target {}",
            capture.file_name
        );
        return;
    };
    let buffer = match open_task.await {
        Ok(buffer) => buffer,
        Err(error) => {
            log::warn!(
                "kizra-fork: failed to open buffer for VS Code extension edits to {}: {error}",
                capture.file_name
            );
            return;
        }
    };

    // Version gate: only the first frame is checked against the captured
    // snapshot version. Later frames were computed by the host against
    // the text produced by earlier frames, so they apply sequentially
    // against the evolving buffer text below.
    let mut version_checked = false;
    let mut applied_frames = 0usize;
    for frame in frames {
        match frame.file_name.as_deref() {
            Some(file_name) if file_name == capture.file_name => {}
            Some(file_name) => {
                log::warn!(
                    "kizra-fork: ignoring VS Code extension edits for {file_name}; only the captured active editor {} may be edited",
                    capture.file_name
                );
                continue;
            }
            None => {
                log::warn!("kizra-fork: ignoring VS Code extension edits without fileName");
                continue;
            }
        }
        if frame.edits.len() > MAX_HOST_EDITS {
            log::warn!(
                "kizra-fork: VS Code extension sent {} edits in one frame for {}; rejecting that frame whole",
                frame.edits.len(),
                capture.file_name
            );
            continue;
        }
        if !version_checked {
            version_checked = true;
            let current_version =
                buffer.update(cx, |buffer, _cx| buffer.snapshot().version().clone());
            if current_version != capture.version {
                log::warn!(
                    "kizra-fork: VS Code extension edits rejected for {}; buffer changed since capture",
                    capture.file_name
                );
                return;
            }
        }
        let utf16_edits: Vec<(usize, usize, String)> = frame
            .edits
            .iter()
            .map(|edit| (edit.start, edit.end, edit.text.clone()))
            .collect();
        let applied = buffer.update(cx, |buffer, cx| {
            let current_text = buffer.snapshot().text();
            let Some(new_text) = apply_edits_to_text(&current_text, &utf16_edits) else {
                return false;
            };
            let full_range = 0..current_text.len();
            buffer
                .edit(vec![(full_range, new_text)], None, cx)
                .is_some()
        });
        if applied {
            applied_frames += 1;
        } else {
            log::warn!(
                "kizra-fork: rejected VS Code extension edit frame for {} (invalid UTF-16 ranges)",
                capture.file_name
            );
        }
    }
    if applied_frames > 0 {
        log::info!(
            "kizra-fork: applied {applied_frames} VS Code extension edit frame(s) to {}",
            capture.file_name
        );
    }
}

async fn read_optional_pipe<R: AsyncRead + Unpin>(
    reader: Option<R>,
    limit: usize,
    keep_tail: bool,
) -> std::io::Result<String> {
    if let Some(mut reader) = reader {
        let mut head = Vec::new();
        let mut tail = VecDeque::new();
        let mut chunk = [0u8; 8192];
        loop {
            let bytes_read = reader.read(&mut chunk).await?;
            if bytes_read == 0 {
                break;
            }
            if keep_tail {
                if bytes_read >= limit {
                    tail.clear();
                    tail.extend(&chunk[bytes_read - limit..bytes_read]);
                } else {
                    tail.extend(&chunk[..bytes_read]);
                    let excess = tail.len().saturating_sub(limit);
                    if excess > 0 {
                        tail.drain(..excess);
                    }
                }
            } else if head.len() < limit {
                let remaining = limit - head.len();
                head.extend_from_slice(&chunk[..bytes_read.min(remaining)]);
            }
        }
        let bytes: Vec<u8> = if keep_tail {
            tail.into_iter().collect()
        } else {
            head
        };
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        Ok(String::new())
    }
}

fn sanitized_path() -> Option<std::ffi::OsString> {
    let path = std::env::var_os("PATH")?;
    let directories: Vec<PathBuf> = std::env::split_paths(&path)
        .filter(|directory| !directory.as_os_str().is_empty() && directory.is_absolute())
        .collect();
    if directories.is_empty() {
        None
    } else {
        std::env::join_paths(directories).ok()
    }
}

#[cfg(unix)]
fn signal_host_process_group(pid: u32) -> std::io::Result<()> {
    // SAFETY: kill(2) has no memory-safety preconditions. A negative pid targets the
    // process group created by process_group(0), including grandchildren of Node.
    let result = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// SIGKILLs a host process group created with `process_group(0)` when no
/// `Child` handle is at hand (the persistent bridge owns its child in the
/// reader task). No-op beyond a warning off Unix.
pub(crate) fn kill_host_process_group(pid: u32) {
    #[cfg(unix)]
    match signal_host_process_group(pid) {
        Ok(()) => {}
        Err(error) => {
            log::warn!(
                "kizra-fork: failed to kill VS Code extension host process group {pid}: {error}"
            );
        }
    }
    #[cfg(not(unix))]
    log::warn!(
        "kizra-fork: cannot kill VS Code extension host process group {pid} on this platform"
    );
}

fn kill_host_process(child: &mut smol::process::Child, pid: u32) {
    #[cfg(unix)]
    match signal_host_process_group(pid) {
        Ok(()) => {}
        Err(error) => {
            log::warn!(
                "kizra-fork: failed to kill VS Code extension host process group {pid}: {error}"
            );
            if let Err(kill_error) = child.kill() {
                log::warn!(
                    "kizra-fork: failed to kill VS Code extension host process {pid}: {kill_error}"
                );
            }
        }
    }
    #[cfg(not(unix))]
    if let Err(error) = child.kill() {
        log::warn!("kizra-fork: failed to kill VS Code extension host process {pid}: {error}");
    }
}

pub(crate) struct HostRuntime {
    pub(crate) path: PathBuf,
    pub(crate) kind: &'static str,
}

/// Prefers `bun` (any 1.x) on the sanitized PATH — the host's Bun shim
/// support makes ESM extensions work there — and falls back to Node >= 22.
pub(crate) async fn find_host_runtime() -> Result<HostRuntime, String> {
    if let Some(search_path) = sanitized_path() {
        for directory in std::env::split_paths(&search_path) {
            let candidate = directory.join("bun");
            let is_executable = candidate.is_file() && {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    candidate
                        .metadata()
                        .map(|meta| meta.permissions().mode() & 0o111 != 0)
                        .unwrap_or(false)
                }
                #[cfg(not(unix))]
                {
                    true
                }
            };
            if !is_executable {
                continue;
            }
            let probe = Command::new(&candidate).arg("--version").output().await;
            let accepted = match &probe {
                Ok(output) if output.status.success() => {
                    let version_text = String::from_utf8_lossy(&output.stdout);
                    let version_text = version_text.trim().trim_start_matches('v');
                    let major: u32 = version_text
                        .split('.')
                        .next()
                        .and_then(|part| part.parse().ok())
                        .unwrap_or(0);
                    major == 1
                }
                _ => false,
            };
            if accepted {
                log::info!(
                    "kizra-fork: using Bun {} as VS Code extension host runtime",
                    candidate.display()
                );
                return Ok(HostRuntime {
                    path: candidate,
                    kind: "bun",
                });
            }
            break;
        }
    }
    let node = node_runtime::SystemNode::discover(None, sanitized_path())
        .await
        .map_err(|error| {
            format!(
                "Node.js 22 or newer (or Bun 1.x) is required to run VS Code extensions: {}",
                truncate_chars(&error.to_string(), 240)
            )
        })?;
    log::info!(
        "kizra-fork: using Node {} as VS Code extension host runtime",
        node.path().display()
    );
    Ok(HostRuntime {
        path: node.path().to_path_buf(),
        kind: "node",
    })
}

fn host_script_dir() -> PathBuf {
    paths::data_dir().join("vscode-host")
}

fn ensure_host_script_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(dir)
            .map_err(|error| format!("failed to create {}: {error}", dir.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("failed to create {}: {error}", dir.display()))?;
    }
    Ok(())
}

/// Writes the active-editor snapshot JSON to a private `0600` temp file in
/// the host-script dir (env vars have an OS size cap; files do not).
fn write_active_editor_file(json: &str) -> Option<PathBuf> {
    let dir = host_script_dir();
    if let Err(error) = ensure_host_script_dir(&dir) {
        log::warn!("kizra-fork: {error}; running VS Code host without active editor");
        return None;
    }
    let counter = HOST_SCRIPT_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("active-editor-{counter}.json"));
    let write_result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()
    })();
    match write_result {
        Ok(()) => Some(path),
        Err(error) => {
            log::warn!(
                "kizra-fork: failed to write active editor file {}: {error}; running VS Code host without active editor",
                path.display()
            );
            None
        }
    }
}

fn remove_active_editor_file(path: Option<&Path>) {
    if let Some(path) = path
        && let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!(
            "kizra-fork: failed to remove active editor file {}: {error}",
            path.display()
        );
    }
}

async fn run_host(
    extension_dir: String,
    command_id: String,
    workspace_root: Option<PathBuf>,
    active_editor_json: Option<String>,
    executor: gpui::BackgroundExecutor,
) -> Result<HostOutcome, String> {
    let runtime = find_host_runtime().await?;
    log::info!(
        "kizra-fork: launching VS Code extension host via {} ({})",
        runtime.kind,
        runtime.path.display()
    );
    let script = write_host_script()?;
    let active_editor_file = active_editor_json
        .as_deref()
        .and_then(write_active_editor_file);

    let mut std_command = std::process::Command::new(&runtime.path);
    std_command
        .arg(&script)
        .arg(&extension_dir)
        .env("KIZRA_VSCODE_COMMAND", &command_id)
        .env(
            "KIZRA_VSCODE_WORKSPACE",
            workspace_root.as_deref().unwrap_or(Path::new("")),
        )
        .current_dir(
            workspace_root
                .as_deref()
                .unwrap_or_else(|| Path::new(&extension_dir)),
        );
    if let Some(active_editor_file) = &active_editor_file {
        std_command.env(
            "KIZRA_VSCODE_ACTIVE_EDITOR_FILE",
            active_editor_file.as_os_str(),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        std_command.process_group(0);
    }
    let mut command = Command::from(std_command);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            remove_active_editor_file(active_editor_file.as_deref());
            return Err(format!("failed to spawn VS Code extension host: {error}"));
        }
    };
    let child_pid = child.id();
    let stdout_reader = child.stdout.take();
    let stderr_reader = child.stderr.take();

    // Drain both pipes to completion while awaiting exit so a noisy child never blocks,
    // retaining only a head of stdout and a tail of stderr.
    let wait = async {
        let (status, (stdout, stderr)) = smol::future::zip(
            child.status(),
            smol::future::zip(
                read_optional_pipe(stdout_reader, MAX_STDOUT_BYTES, false),
                read_optional_pipe(stderr_reader, MAX_STDERR_BYTES, true),
            ),
        )
        .await;
        match (status, stdout, stderr) {
            (Ok(status), Ok(stdout), Ok(stderr)) => HostRun::Finished {
                success: status.success(),
                stdout,
                stderr,
            },
            (Err(error), _, _) => HostRun::IoError(error.to_string()),
            (_, Err(error), _) => HostRun::IoError(error.to_string()),
            (_, _, Err(error)) => HostRun::IoError(error.to_string()),
        }
    };

    // Dropping the losing wait future kills the child via kill_on_drop.
    let run = smol::future::or(wait, async {
        executor.timer(HOST_TIMEOUT).await;
        HostRun::TimedOut
    })
    .await;

    let result = match run {
        HostRun::TimedOut => {
            kill_host_process(&mut child, child_pid);
            Err(format!(
                "VS Code extension command \"{command_id}\" timed out after {} seconds",
                HOST_TIMEOUT.as_secs()
            ))
        }
        HostRun::IoError(error) => Err(format!("failed to run VS Code extension host: {error}")),
        HostRun::Finished {
            success,
            stdout,
            stderr,
        } => parse_host_output(success, &stdout, &stderr),
    };
    remove_active_editor_file(active_editor_file.as_deref());
    result
}

pub(crate) fn write_host_script() -> Result<PathBuf, String> {
    let dir = host_script_dir();
    let path = dir.join("host.js");
    let current = {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        match options.open(&path) {
            Ok(file) if file.metadata().is_ok_and(|meta| meta.is_file()) => {
                let mut bytes = Vec::new();
                match file.take(MAX_HOST_SCRIPT_BYTES + 1).read_to_end(&mut bytes) {
                    Ok(_) if bytes.len() as u64 <= MAX_HOST_SCRIPT_BYTES => {
                        match String::from_utf8(bytes) {
                            Ok(contents) => contents,
                            Err(error) => {
                                log::warn!(
                                    "kizra-fork: invalid UTF-8 in {}: {error}",
                                    path.display()
                                );
                                String::new()
                            }
                        }
                    }
                    Ok(_) => {
                        log::warn!(
                            "kizra-fork: {} exceeds {} bytes",
                            path.display(),
                            MAX_HOST_SCRIPT_BYTES
                        );
                        String::new()
                    }
                    Err(error) => {
                        log::warn!("kizra-fork: failed to read {}: {error}", path.display());
                        String::new()
                    }
                }
            }
            Ok(_) => {
                log::warn!("kizra-fork: ignoring non-regular {}", path.display());
                String::new()
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                log::warn!("kizra-fork: failed to open {}: {error}", path.display());
                String::new()
            }
        }
    };
    if current == HOST_SCRIPT {
        return Ok(path);
    }
    ensure_host_script_dir(&dir)?;
    let tmp = dir.join(format!(
        "host.js.{}.{}.tmp",
        std::process::id(),
        HOST_SCRIPT_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(HOST_SCRIPT.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, &path)
    })();
    if let Err(error) = write_result {
        if let Err(cleanup_error) = std::fs::remove_file(&tmp)
            && cleanup_error.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!(
                "kizra-fork: failed to remove {}: {cleanup_error}",
                tmp.display()
            );
        }
        return Err(format!("failed to write {}: {error}", path.display()));
    }
    Ok(path)
}

fn parse_host_output(success: bool, stdout: &str, stderr: &str) -> Result<HostOutcome, String> {
    let mut messages = Vec::new();
    let mut error: Option<String> = None;
    let mut result: Option<String> = None;
    let mut completed = false;
    let mut frames: Vec<HostEditFrame> = Vec::new();
    for line in stdout.lines() {
        let Some(payload) = line.strip_prefix("@@KIZRA@@") else {
            continue;
        };
        let Ok(event) = serde_json::from_str::<HostEvent>(payload) else {
            continue;
        };
        match event.kind.as_str() {
            "message" => {
                if messages.len() < MAX_HOST_MESSAGES {
                    let level = event
                        .level
                        .as_deref()
                        .map(|level| truncate_chars(level, 32))
                        .unwrap_or_else(|| "info".to_string());
                    let message =
                        truncate_chars(&event.message.unwrap_or_default(), MAX_MESSAGE_CHARS);
                    messages.push((level, message));
                }
            }
            "error" => {
                if error.is_none() {
                    let message = event
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|message| !message.is_empty())
                        .unwrap_or("VS Code extension command failed");
                    error = Some(truncate_chars(message, MAX_MESSAGE_CHARS));
                }
            }
            "log" => {
                let message = event.message.unwrap_or_default();
                log::info!(
                    "kizra-fork: VS Code extension: {}",
                    truncate_chars(&message, MAX_MESSAGE_CHARS)
                );
            }
            "done" => {
                completed = true;
                result = event
                    .result
                    .filter(|result| !result.is_empty())
                    .map(|result| truncate_chars(&result, MAX_MESSAGE_CHARS));
            }
            "edits" => {
                if let Some(raw_edits) = event.edits {
                    frames.push(HostEditFrame {
                        file_name: event.file_name.clone(),
                        edits: raw_edits
                            .into_iter()
                            .map(|raw_edit| HostEdit {
                                start: raw_edit.start,
                                end: raw_edit.end,
                                text: raw_edit.text,
                            })
                            .collect(),
                    });
                }
            }
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(error);
    }
    if !success {
        let detail = if stderr.trim().is_empty() {
            "no stderr output".to_string()
        } else {
            truncate_chars(stderr.trim(), MAX_MESSAGE_CHARS)
        };
        return Err(format!(
            "extension host exited with non-zero status\n{detail}"
        ));
    }
    if !completed {
        return Err("extension host exited without completing the command".to_string());
    }
    Ok(HostOutcome {
        messages,
        result,
        frames,
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn show_outcome(
    cx: &mut App,
    window: Option<AnyWindowHandle>,
    command_title: String,
    outcome: Result<HostOutcome, String>,
) {
    let (title, body) = match outcome {
        Err(error) => (
            "VS Code extension".to_string(),
            format!("{command_title}: {error}"),
        ),
        Ok(HostOutcome {
            messages, result, ..
        }) => {
            let mut lines: Vec<String> = messages
                .into_iter()
                .map(|(level, message)| {
                    if level == "info" || level.is_empty() {
                        message
                    } else {
                        format!("[{level}] {message}")
                    }
                })
                .filter(|line| !line.trim().is_empty())
                .collect();
            if lines.is_empty()
                && let Some(result) = result.filter(|result| !result.trim().is_empty())
            {
                lines.push(result);
            }
            if lines.is_empty() {
                return;
            }
            ("VS Code extension".to_string(), lines.join("\n"))
        }
    };
    let body = truncate_chars(&body, MAX_MESSAGE_CHARS);
    let Some(window) = window else {
        log::warn!("kizra-fork: no active window for VS Code extension notification");
        return;
    };
    if let Err(error) = window.update(cx, |_, window, cx| {
        if let Some(workspace) = Workspace::for_window(window, cx) {
            struct VsCodeExtensionNotification;
            workspace.update(cx, |workspace, cx| {
                workspace.show_notification(
                    NotificationId::unique::<VsCodeExtensionNotification>(),
                    cx,
                    |cx| cx.new(|cx| MessageNotification::new(body, cx).with_title(title)),
                );
            });
        }
    }) {
        log::warn!("kizra-fork: failed to show VS Code extension notification: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_extension_source_prefers_valid_stored_source() {
        assert_eq!(resolve_extension_source(Some("off"), true), "off");
        assert_eq!(resolve_extension_source(Some("local"), false), "local");
        assert_eq!(resolve_extension_source(Some("openvsx"), false), "openvsx");
        assert_eq!(resolve_extension_source(Some("bogus"), true), "local");
        assert_eq!(resolve_extension_source(Some("bogus"), false), "off");
        assert_eq!(resolve_extension_source(None, true), "local");
        assert_eq!(resolve_extension_source(None, false), "off");
        assert_eq!(SOURCE_KEY, "vscode_extension_source");
    }

    #[test]
    fn test_parse_commands_ids_titles_and_nls() {
        let nls = HashMap::from([
            ("hello.title".to_string(), "Hello Localized".to_string()),
            ("bad.title".to_string(), "Ignored".to_string()),
        ]);
        let contributes = serde_json::json!({
            "commands": [
                { "command": "demo.hello", "title": "%hello.title%", "category": "Demo" },
                { "command": "demo.missing", "title": "%missing.key%" },
                { "command": "demo.plain", "title": "Plain Title" },
                { "command": "demo.untitled" },
                { "title": "No Command" }
            ]
        });
        let commands = parse_commands(Some(&contributes), &nls);
        assert_eq!(commands.len(), 4);
        assert_eq!(commands[0].id, "demo.hello");
        assert_eq!(commands[0].title, "Demo: Hello Localized");
        assert_eq!(commands[0].title_lower, "demo: hello localized");
        assert_eq!(commands[0].id_lower, "demo.hello");
        assert_eq!(commands[1].id, "demo.missing");
        assert_eq!(commands[1].title, "demo.missing");
        assert_eq!(commands[2].title, "Plain Title");
        assert_eq!(commands[3].title, "demo.untitled");
    }

    #[test]
    fn test_version_is_newer() {
        assert!(version_is_newer(Some("v1.2.0"), Some("1.1.9")));
        assert!(version_is_newer(Some("2.0.0"), Some("invalid")));
        assert!(!version_is_newer(Some("invalid"), Some("1.0.0")));
        assert!(!version_is_newer(Some("1.0.0"), Some("v1.0.0")));
        assert!(!version_is_newer(None, None));
    }

    #[test]
    fn test_match_positions() {
        assert_eq!(
            match_positions("Hello (Demo)", "hello (demo)", "hello"),
            vec![0, 1, 2, 3, 4]
        );
        assert_eq!(
            match_positions("Hello (Demo)", "hello (demo)", "demo"),
            vec![7, 8, 9, 10]
        );
        assert_eq!(match_positions("ééabc", "ééabc", "abc"), vec![2, 3, 4]);
        assert_eq!(
            match_positions("\u{130}x", "i\u{307}x", "i\u{307}"),
            vec![0]
        );
    }

    #[test]
    fn test_truncate_chars_never_splits_bytes() {
        assert_eq!(truncate_chars("hello", 10), "hello");
        assert_eq!(truncate_chars("héllo", 3), "hél");
        assert_eq!(truncate_chars("héllo", 0), "");
    }

    #[test]
    fn test_parse_host_output_messages_and_errors() {
        let stdout = concat!(
            "extension noise\n",
            "@@KIZRA@@{\"type\":\"message\",\"level\":\"info\",\"message\":\"Hello\"}\n",
            "@@KIZRA@@{\"type\":\"message\",\"level\":\"warning\",\"message\":\"Careful\"}\n",
            "@@KIZRA@@{\"type\":\"log\",\"message\":\"ignored\"}\n",
            "@@KIZRA@@{\"type\":\"done\",\"result\":\"ok\"}\n",
        );
        let outcome = parse_host_output(true, stdout, "stderr noise").expect("valid output");
        assert_eq!(outcome.messages.len(), 2);
        assert_eq!(
            outcome.messages[0],
            ("info".to_string(), "Hello".to_string())
        );
        assert_eq!(
            outcome.messages[1],
            ("warning".to_string(), "Careful".to_string())
        );
        assert_eq!(outcome.result.as_deref(), Some("ok"));

        let failed = parse_host_output(false, stdout, "boom\n");
        assert!(failed.unwrap_err().contains("boom"));

        let explicit = parse_host_output(
            false,
            "@@KIZRA@@{\"type\":\"error\",\"message\":\"Explicit failure\"}\n",
            "ignored stderr",
        );
        assert_eq!(explicit.unwrap_err(), "Explicit failure");

        let empty_error =
            parse_host_output(true, "@@KIZRA@@{\"type\":\"error\",\"message\":\"\"}\n", "")
                .unwrap_err();
        assert!(!empty_error.is_empty());
    }

    #[test]
    fn test_parse_host_output_caps_messages() {
        let mut stdout = String::new();
        for index in 0..(MAX_HOST_MESSAGES + 10) {
            stdout.push_str(&format!(
                "@@KIZRA@@{{\"type\":\"message\",\"message\":\"msg{index}\"}}\n"
            ));
        }
        stdout.push_str("@@KIZRA@@{\"type\":\"done\"}\n");
        let outcome = parse_host_output(true, &stdout, "").expect("valid output");
        assert_eq!(outcome.messages.len(), MAX_HOST_MESSAGES);
    }

    #[test]
    fn test_parse_host_output_requires_done_and_accepts_log_frames() {
        let missing_done = parse_host_output(
            true,
            "@@KIZRA@@{\"type\":\"message\",\"message\":\"Hi\"}\n",
            "",
        )
        .unwrap_err();
        assert!(missing_done.contains("without completing"));

        let with_log = parse_host_output(
            true,
            concat!(
                "@@KIZRA@@{\"type\":\"log\",\"message\":\"[Demo] hello\"}\n",
                "@@KIZRA@@{\"type\":\"done\"}\n",
            ),
            "",
        )
        .expect("log frames are valid");
        assert!(with_log.messages.is_empty());
    }

    #[test]
    fn test_raw_package_json_parsing() {
        let raw: RawPackageJson = serde_json::from_str(
            r#"{"name":"Demo","publisher":"Pub","displayName":"My Demo","version":"1.0.0","contributes":{"commands":[]}}"#,
        )
        .expect("valid manifest");
        assert_eq!(raw.name.as_deref(), Some("Demo"));
        assert_eq!(raw.publisher.as_deref(), Some("Pub"));
        assert_eq!(raw.display_name.as_deref(), Some("My Demo"));
        assert!(raw.contributes.is_some());
    }

    #[test]
    fn test_apply_edits_to_text_applies_sorted_edits() {
        let text = "banana\napple\ncherry\n";
        let edits = vec![(0, 19, "apple\nbanana\ncherry".to_string())];
        assert_eq!(
            apply_edits_to_text(text, &edits).as_deref(),
            Some("apple\nbanana\ncherry\n")
        );

        let edits = vec![
            (0, 6, "berry".to_string()),
            (7, 7, "pie ".to_string()),
            (13, 19, "date".to_string()),
        ];
        assert_eq!(
            apply_edits_to_text(text, &edits).as_deref(),
            Some("berry\npie apple\ndate\n")
        );
    }

    #[test]
    fn test_apply_edits_to_text_rejects_invalid_batches() {
        let text = "banana\napple\n";
        // Overlap: second edit starts before the first ends.
        let overlapping = vec![(0, 6, "x".to_string()), (3, 5, "y".to_string())];
        assert_eq!(apply_edits_to_text(text, &overlapping), None);
        // Unsorted: ranges are otherwise disjoint but out of order.
        let unsorted = vec![(7, 12, "x".to_string()), (0, 6, "y".to_string())];
        assert_eq!(apply_edits_to_text(text, &unsorted), None);
        // Out of range.
        let out_of_range = vec![(0, 999, "x".to_string())];
        assert_eq!(apply_edits_to_text(text, &out_of_range), None);
        // Reversed range.
        let reversed = vec![(5, 2, "x".to_string())];
        assert_eq!(apply_edits_to_text(text, &reversed), None);
        // Splits a surrogate pair: '😀' is UTF-16 units 1..3 in "a😀b";
        // unit offset 2 lands between the surrogates.
        let split_surrogate = vec![(2, 3, "x".to_string())];
        assert_eq!(apply_edits_to_text("a😀b", &split_surrogate), None);
    }

    #[test]
    fn test_utf16_offset_to_byte_offset() {
        // ASCII: UTF-16 units and bytes coincide.
        assert_eq!(utf16_offset_to_byte_offset("abc", 0), Some(0));
        assert_eq!(utf16_offset_to_byte_offset("abc", 3), Some(3));
        assert_eq!(utf16_offset_to_byte_offset("abc", 4), None);
        // 'é' is one UTF-16 unit but two bytes.
        assert_eq!(utf16_offset_to_byte_offset("éclair", 0), Some(0));
        assert_eq!(utf16_offset_to_byte_offset("éclair", 1), Some(2));
        assert_eq!(utf16_offset_to_byte_offset("éclair", 6), Some(7));
        // '😀' is two UTF-16 units and four bytes; unit 2 in "a😀b" splits it.
        assert_eq!(utf16_offset_to_byte_offset("a😀b", 1), Some(1));
        assert_eq!(utf16_offset_to_byte_offset("a😀b", 2), None);
        assert_eq!(utf16_offset_to_byte_offset("a😀b", 3), Some(5));
        assert_eq!(utf16_offset_to_byte_offset("a😀b", 4), Some(6));
        assert_eq!(utf16_offset_to_byte_offset("a😀b", 5), None);
        assert_eq!(utf16_offset_to_byte_offset("", 0), Some(0));
        assert_eq!(utf16_offset_to_byte_offset("", 1), None);
    }

    #[test]
    fn test_apply_edits_to_text_utf16_ranges() {
        // Replace 'é' (UTF-16 0..1, bytes 0..2) in "éclair".
        let edits = vec![(0, 1, "e".to_string())];
        assert_eq!(
            apply_edits_to_text("éclair\n", &edits).as_deref(),
            Some("eclair\n")
        );
        // Replace '😀' (UTF-16 0..2, bytes 0..4).
        let edits = vec![(0, 2, "smile".to_string())];
        assert_eq!(
            apply_edits_to_text("😀smile\n", &edits).as_deref(),
            Some("smilesmile\n")
        );
        // Insert before '😀' at UTF-16 offset 1 in "é😀x" (bytes: é 0..2, 😀 2..6).
        let edits = vec![(1, 1, "-".to_string())];
        assert_eq!(
            apply_edits_to_text("é😀x", &edits).as_deref(),
            Some("é-😀x")
        );
        // Out-of-range UTF-16 offset rejects the whole batch.
        let edits = vec![(0, 1, "e".to_string()), (0, 99, "z".to_string())];
        assert_eq!(apply_edits_to_text("éclair", &edits), None);
    }

    #[test]
    fn test_vscode_language_id() {
        assert_eq!(vscode_language_id("Plain Text"), "plaintext");
        assert_eq!(vscode_language_id("Shell Script"), "shellscript");
        assert_eq!(vscode_language_id("TypeScript"), "typescript");
        assert_eq!(vscode_language_id("TSX"), "typescriptreact");
        assert_eq!(vscode_language_id("JavaScript"), "javascript");
        assert_eq!(vscode_language_id("JSX"), "javascriptreact");
        assert_eq!(vscode_language_id("Rust"), "rust");
        assert_eq!(vscode_language_id("C++"), "cpp");
        assert_eq!(vscode_language_id("Dockerfile"), "dockerfile");
        assert_eq!(vscode_language_id("Something Else"), "plaintext");
    }

    #[test]
    fn test_parse_activation_events_filters_non_strings() {
        let events = vec![
            serde_json::json!("*"),
            serde_json::json!("onCommand:demo.run"),
            serde_json::json!(42),
            serde_json::json!(""),
            serde_json::json!(" onLanguage:rust "),
        ];
        assert_eq!(
            parse_activation_events(&events),
            vec!["*", "onCommand:demo.run", "onLanguage:rust"]
        );
    }

    #[test]
    fn test_parse_configuration_defaults_object_and_array() {
        let object = serde_json::json!({
            "contributes": {
                "configuration": {
                    "properties": {
                        "demo.width": { "type": "number", "default": 80 },
                        "demo.label": { "type": "string" },
                        "demo.enabled": { "type": "boolean", "default": true }
                    }
                }
            }
        });
        assert_eq!(
            parse_configuration_defaults(Some(&object)),
            vec![
                ("demo.width".to_string(), serde_json::json!(80)),
                ("demo.enabled".to_string(), serde_json::json!(true)),
            ]
        );

        let array = serde_json::json!({
            "contributes": {
                "configuration": [
                    { "properties": { "a.one": { "default": "x" } } },
                    { "properties": { "a.two": { "default": 2 } } }
                ]
            }
        });
        assert_eq!(
            parse_configuration_defaults(Some(&array)),
            vec![
                ("a.one".to_string(), serde_json::json!("x")),
                ("a.two".to_string(), serde_json::json!(2)),
            ]
        );
        assert!(parse_configuration_defaults(None).is_empty());
        assert!(parse_configuration_defaults(Some(&serde_json::json!({}))).is_empty());
    }

    #[test]
    fn test_parse_host_output_collects_edits_frames() {
        let stdout = concat!(
            "@@KIZRA@@{\"type\":\"edits\",\"fileName\":\"/tmp/ws/a.txt\",\"edits\":[{\"start\":0,\"end\":6,\"text\":\"berry\"}]}\n",
            "@@KIZRA@@{\"type\":\"edits\",\"fileName\":\"/tmp/ws/a.txt\",\"edits\":[{\"start\":7,\"end\":7,\"text\":\"pie \"}]}\n",
            "@@KIZRA@@{\"type\":\"done\"}\n",
        );
        let outcome = parse_host_output(true, stdout, "").expect("valid output");
        assert_eq!(outcome.frames.len(), 2);
        assert_eq!(
            outcome.frames[0].file_name.as_deref(),
            Some("/tmp/ws/a.txt")
        );
        assert_eq!(
            (
                outcome.frames[0].edits[0].start,
                outcome.frames[0].edits[0].end
            ),
            (0, 6)
        );
        assert_eq!(outcome.frames[0].edits[0].text, "berry");
        assert_eq!(outcome.frames[1].edits[0].text, "pie ");
    }

    #[test]
    fn test_discover_extensions_from_temp_dir() {
        static TEST_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "kizra-vscode-discover-{}-{}",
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
        std::fs::create_dir_all(&root).expect("create temp root");
        let older = root.join("pub.demo-1");
        let newer = root.join("pub.demo-2");
        let no_publisher = root.join("solo");
        let broken = root.join("broken");
        for dir in [&older, &newer, &no_publisher, &broken] {
            std::fs::create_dir_all(dir).expect("create extension dir");
        }
        std::fs::write(
            older.join("package.json"),
            r#"{"name":"Demo","publisher":"Pub","version":"1.0.0","contributes":{"commands":[{"command":"demo.old","title":"Old"}]}}"#,
        )
        .expect("write manifest");
        std::fs::write(
            newer.join("package.json"),
            r#"{"name":"Demo","publisher":"Pub","version":"1.2.0","contributes":{"commands":[{"command":"demo.new","title":"%new.title%"}]}}"#,
        )
        .expect("write manifest");
        std::fs::write(
            newer.join("package.nls.json"),
            r#"{"new.title":"New Title"}"#,
        )
        .expect("write nls");
        std::fs::write(
            no_publisher.join("package.json"),
            r#"{"name":"Solo","contributes":{"commands":[{"command":"solo.run","title":"Solo"}]}}"#,
        )
        .expect("write manifest");
        std::fs::write(broken.join("package.json"), "not json").expect("write manifest");

        let extensions = discover_extensions_from(&[root.clone()]);
        assert_eq!(extensions.len(), 2);
        assert_eq!(extensions[0].id, "pub.demo");
        assert_eq!(extensions[0].version.as_deref(), Some("1.2.0"));
        assert_eq!(extensions[0].commands.len(), 1);
        assert_eq!(extensions[0].commands[0].title, "New Title");
        assert_eq!(extensions[1].id, "solo");
    }
}
