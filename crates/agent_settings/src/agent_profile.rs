use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, bail};
use collections::IndexMap;
use convert_case::{Case, Casing as _};
use fs::Fs;
use gpui::{App, Global, SharedString};
use settings::{
    AgentProfileContent, ContextServerPresetContent, LanguageModelSelection, Settings as _,
    SettingsContent, SettingsStore, update_settings_file,
};
use util::ResultExt as _;

use crate::{AgentProfileId, AgentSettings};

pub mod builtin_profiles {
    use super::AgentProfileId;

    pub const WRITE: &str = "write";
    pub const ASK: &str = "ask";
    pub const MINIMAL: &str = "minimal";

    pub fn is_builtin(profile_id: &AgentProfileId) -> bool {
        profile_id.as_str() == WRITE || profile_id.as_str() == ASK || profile_id.as_str() == MINIMAL
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentProfile {
    id: AgentProfileId,
}

pub type AvailableProfiles = IndexMap<AgentProfileId, SharedString>;

impl AgentProfile {
    pub fn new(id: AgentProfileId) -> Self {
        Self { id }
    }

    pub fn id(&self) -> &AgentProfileId {
        &self.id
    }

    /// Saves a new profile to the settings.
    pub fn create(
        name: String,
        base_profile_id: Option<AgentProfileId>,
        fs: Arc<dyn Fs>,
        cx: &App,
    ) -> AgentProfileId {
        let id = AgentProfileId(name.to_case(Case::Kebab).into());

        let base_profile =
            base_profile_id.and_then(|id| AgentSettings::get_global(cx).profiles.get(&id).cloned());

        // Copy toggles from the base profile so the new profile starts with familiar defaults.
        let tools = base_profile
            .as_ref()
            .map(|profile| profile.tools.clone())
            .unwrap_or_default();
        let enable_all_context_servers = base_profile
            .as_ref()
            .map(|profile| profile.enable_all_context_servers)
            .unwrap_or_default();
        let context_servers = base_profile
            .as_ref()
            .map(|profile| profile.context_servers.clone())
            .unwrap_or_default();
        // Preserve the base profile's model preference when cloning into a new profile.
        let default_model = base_profile
            .as_ref()
            .and_then(|profile| profile.default_model.clone());

        let profile_settings = AgentProfileSettings {
            name: name.into(),
            tools,
            enable_all_context_servers,
            context_servers,
            default_model,
        };

        update_settings_file(fs, cx, {
            let id = id.clone();
            move |settings, _cx| {
                profile_settings.save_to_settings(id, settings).log_err();
            }
        });

        id
    }

    /// Returns a map of AgentProfileIds to their names
    pub fn available_profiles(cx: &App) -> AvailableProfiles {
        let mut profiles = AvailableProfiles::default();
        for (id, profile) in AgentSettings::get_global(cx).profiles.iter() {
            profiles.insert(id.clone(), profile.name.clone());
        }
        // File profiles (VS Code custom agents) follow settings profiles and
        // never shadow them: an id already in settings wins. Sorted by id so
        // the merged order is deterministic regardless of load order. The
        // merged view is display-only; resolution is roots-scoped.
        let merged_file_profiles = merged_file_agent_profiles(cx);
        let mut file_ids: Vec<&AgentProfileId> = merged_file_profiles.keys().collect();
        file_ids.sort_by(|left, right| left.as_str().cmp(right.as_str()));
        for id in file_ids {
            if !profiles.contains_key(id) {
                let name = merged_file_profiles
                    .get(id)
                    .map(|profile| profile.settings.name.clone())
                    .unwrap_or_else(|| SharedString::from(id.as_str()));
                profiles.insert(id.clone(), name);
            }
        }
        profiles
    }

    /// Settings profiles win on id conflict; otherwise the file-profile
    /// registry is consulted. `None` when neither knows the id.
    pub fn resolve_profile(profile_id: &AgentProfileId, cx: &App) -> Option<AgentProfileSettings> {
        if let Some(profile) = AgentSettings::get_global(cx).profiles.get(profile_id) {
            return Some(profile.clone());
        }
        file_agent(profile_id, cx).map(|profile| profile.settings)
    }

    /// Like [`Self::resolve_profile`], but file profiles only resolve from
    /// the registry entry whose roots intersect `roots`.
    pub fn resolve_profile_for_roots(
        profile_id: &AgentProfileId,
        roots: &[std::path::PathBuf],
        cx: &App,
    ) -> Option<AgentProfileSettings> {
        if let Some(profile) = AgentSettings::get_global(cx).profiles.get(profile_id) {
            return Some(profile.clone());
        }
        file_agent_for_roots(profile_id, roots, cx).map(|profile| profile.settings)
    }

    /// The file profile for `profile_id`, if one is registered. Instructions
    /// are only reachable through here, not through [`Self::resolve_profile`].
    pub fn file_agent(profile_id: &AgentProfileId, cx: &App) -> Option<FileAgentProfile> {
        file_agent(profile_id, cx)
    }

    /// The file profile for `profile_id` registered for a project whose
    /// roots intersect `roots`, if any.
    pub fn file_agent_for_roots(
        profile_id: &AgentProfileId,
        roots: &[std::path::PathBuf],
        cx: &App,
    ) -> Option<FileAgentProfile> {
        file_agent_for_roots(profile_id, roots, cx)
    }
}

pub const MAX_AGENT_FILE_BYTES: usize = 100 * 1024;

/// A profile parsed from a VS Code custom-agent file. `settings` carries the
/// tool toggles; `instructions` is the file body (trimmed), with the
/// frontmatter `description` prepended when it is not already in the body.
#[derive(Debug, Clone)]
pub struct FileAgentProfile {
    pub settings: AgentProfileSettings,
    pub instructions: String,
}

/// File profiles loaded for one project, keyed by that project's worktree
/// roots so profiles from one project never resolve in another.
#[derive(Debug, Clone)]
pub struct FileAgentProjectEntry {
    pub roots: Vec<std::path::PathBuf>,
    pub profiles: HashMap<AgentProfileId, FileAgentProfile>,
}

/// Registry of file profiles loaded from trusted worktrees, one entry per
/// project (identified by its worktree roots). Entries replace any existing
/// entry sharing a root on refresh.
#[derive(Debug, Default)]
pub struct FileAgentProfiles {
    projects: Vec<FileAgentProjectEntry>,
}

impl Global for FileAgentProfiles {}

fn ensure_file_agent_registry(cx: &mut App) {
    if cx.try_global::<FileAgentProfiles>().is_none() {
        cx.set_global(FileAgentProfiles::default());
    }
}

fn profiles_to_map(
    profiles: Vec<(AgentProfileId, FileAgentProfile)>,
) -> HashMap<AgentProfileId, FileAgentProfile> {
    let mut by_id = HashMap::new();
    for (id, profile) in profiles {
        by_id.insert(id, profile);
    }
    by_id
}

/// Upserts the registry entry for a project: any existing entry sharing a
/// root with `roots` is replaced by the new `profiles` for those roots.
pub fn set_file_agents_for_roots(
    cx: &mut App,
    roots: Vec<std::path::PathBuf>,
    profiles: Vec<(AgentProfileId, FileAgentProfile)>,
) {
    ensure_file_agent_registry(cx);
    let registry = cx.global_mut::<FileAgentProfiles>();
    registry
        .projects
        .retain(|entry| !entry.roots.iter().any(|root| roots.contains(root)));
    registry.projects.push(FileAgentProjectEntry {
        roots,
        profiles: profiles_to_map(profiles),
    });
}

/// Replaces the whole file-profile registry (legacy root-less entry).
/// Later entries win per id, so accumulating across worktrees in worktree
/// order is deterministic.
pub fn set_file_agents(cx: &mut App, profiles: Vec<(AgentProfileId, FileAgentProfile)>) {
    ensure_file_agent_registry(cx);
    cx.global_mut::<FileAgentProfiles>().projects = vec![FileAgentProjectEntry {
        roots: Vec::new(),
        profiles: profiles_to_map(profiles),
    }];
}

/// Inserts or replaces individual file profiles in the root-less legacy
/// entry, keeping existing entries.
pub fn register_file_agents(cx: &mut App, profiles: Vec<(AgentProfileId, FileAgentProfile)>) {
    ensure_file_agent_registry(cx);
    let registry = cx.global_mut::<FileAgentProfiles>();
    if !registry.projects.iter().any(|entry| entry.roots.is_empty()) {
        registry.projects.push(FileAgentProjectEntry {
            roots: Vec::new(),
            profiles: HashMap::new(),
        });
    }
    let Some(entry) = registry
        .projects
        .iter_mut()
        .find(|entry| entry.roots.is_empty())
    else {
        return;
    };
    for (id, profile) in profiles {
        entry.profiles.insert(id, profile);
    }
}

/// All file profiles merged across projects (later entries win per id).
/// Display-only: resolution must go through the roots-scoped APIs.
fn merged_file_agent_profiles(cx: &App) -> HashMap<AgentProfileId, FileAgentProfile> {
    let mut merged = HashMap::new();
    if let Some(registry) = cx.try_global::<FileAgentProfiles>() {
        for entry in &registry.projects {
            for (id, profile) in &entry.profiles {
                merged.insert(id.clone(), profile.clone());
            }
        }
    }
    merged
}

/// The registered file profile for `profile_id` from any project, if any.
pub fn file_agent(profile_id: &AgentProfileId, cx: &App) -> Option<FileAgentProfile> {
    let registry = cx.try_global::<FileAgentProfiles>()?;
    registry
        .projects
        .iter()
        .rev()
        .find_map(|entry| entry.profiles.get(profile_id).cloned())
}

/// The registered file profile for `profile_id` from the project whose
/// roots intersect `roots`, if any.
pub fn file_agent_for_roots(
    profile_id: &AgentProfileId,
    roots: &[std::path::PathBuf],
    cx: &App,
) -> Option<FileAgentProfile> {
    let registry = cx.try_global::<FileAgentProfiles>()?;
    registry.projects.iter().find_map(|entry| {
        if entry.roots.iter().any(|root| roots.contains(root)) {
            entry.profiles.get(profile_id).cloned()
        } else {
            None
        }
    })
}

/// Tools of the shipped `write` profile, mirroring `assets/settings/default.json`.
/// Used when a file profile lists `*` or omits `tools` entirely; users who
/// customized the built-in `write` profile in settings do not affect this
/// fallback, which is a static mirror of the shipped defaults.
fn write_profile_tools() -> IndexMap<Arc<str>, bool> {
    [
        ("apply_code_action", true),
        ("ask_user", false),
        ("copy_path", true),
        ("create_directory", true),
        ("create_thread", true),
        ("delete_path", true),
        ("diagnostics", true),
        ("edit_file", true),
        ("fetch", true),
        ("find_path", true),
        ("find_references", true),
        ("get_code_actions", true),
        ("go_to_definition", true),
        ("grep", true),
        ("list_agents_and_models", true),
        ("list_directory", true),
        ("move_path", true),
        ("read_file", true),
        ("rename_symbol", true),
        ("search_web", true),
        ("skill", true),
        ("spawn_agent", true),
        ("terminal", true),
        ("write_file", true),
    ]
    .into_iter()
    .map(|(name, enabled)| (Arc::from(name), enabled))
    .collect()
}

/// Maps a VS Code custom-agent tool name to the Zed tool name it corresponds
/// to (verified against `const NAME` in `crates/agent/src/tools/*.rs`).
/// Canonical Zed names pass through. Unmapped names return `None`.
fn map_vscode_tool(name: &str) -> Option<&'static str> {
    Some(match name {
        // Editing / file creation
        "editFiles" | "edit" | "editFile" | "edit_file" => "edit_file",
        "createFile" | "writeFile" | "write_file" => "write_file",
        "createDirectory" | "create_directory" => "create_directory",
        "createDirectoryPath" => "create_directory",
        "readFile" | "read_file" | "read" => "read_file",
        "findFiles" | "find_files" | "find_path" => "find_path",
        "findPath" => "find_path",
        "listDirectory" | "list_directory" => "list_directory",
        "deletePath" | "delete_path" => "delete_path",
        "movePath" | "move_path" => "move_path",
        "copyPath" | "copy_path" => "copy_path",
        // Search
        "search" | "grepSearch" | "grep_search" | "grep" => "grep",
        // VS Code semantic codebase search has no Zed equivalent; grep is
        // the closest available tool.
        "codebase" | "searchCodebase" | "search_codebase" => "grep",
        "findReferences" | "find_references" => "find_references",
        "goToDefinition" | "definitions" | "go_to_definition" => "go_to_definition",
        "renameSymbol" | "rename_symbol" => "rename_symbol",
        "getCodeActions" | "codeActions" | "get_code_actions" => "get_code_actions",
        "applyCodeAction" | "apply_code_action" => "apply_code_action",
        // Terminal / problems / web
        "runCommands" | "runCommand" | "terminalCommand" | "runInTerminal" | "runTerminal"
        | "terminal" => "terminal",
        "problems" | "diagnostics" => "diagnostics",
        "getDiagnostics" => "diagnostics",
        "fetch" | "fetchWebPage" | "webFetch" => "fetch",
        "searchWeb" | "webSearch" | "search_web" => "search_web",
        // Misc pass-throughs of canonical Zed names.
        "ask_user" => "ask_user",
        "skill" => "skill",
        "spawn_agent" | "spawnAgent" => "spawn_agent",
        "create_thread" | "createThread" => "create_thread",
        "list_agents_and_models" | "listAgentsAndModels" => "list_agents_and_models",
        // getTasks/runTask, githubRepo and other VS Code-only tools have no
        // Zed equivalent and are dropped.
        _ => return None,
    })
}

fn strip_quotes(value: &str) -> &str {
    let value = value.trim();
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn parse_tools_value(value: &str, tools: &mut Vec<String>) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        for item in inner.split(',') {
            let item = strip_quotes(item).trim();
            if !item.is_empty() {
                tools.push(item.to_string());
            }
        }
    } else {
        tools.push(strip_quotes(value).to_string());
    }
}

/// Splits leading `---` frontmatter from the body. Returns `(frontmatter,
/// body)`; frontmatter is `None` when absent or unterminated.
fn split_frontmatter(content: &str) -> (Option<&str>, &str) {
    let mut owned_lines = content.split_inclusive('\n');
    let Some(first) = owned_lines.next() else {
        return (None, content);
    };
    if first.trim_end() != "---" {
        return (None, content);
    }
    let fm_start = first.len();
    let mut offset = fm_start;
    for line in owned_lines {
        if line.trim_end() == "---" {
            return (
                Some(&content[fm_start..offset]),
                &content[offset + line.len()..],
            );
        }
        offset += line.len();
    }
    (None, content)
}

fn fallback_stem(fallback_name: &str) -> &str {
    let stem = fallback_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(fallback_name);
    for suffix in [".chatmode.md", ".agent.md", ".chatmode", ".agent", ".md"] {
        if let Some(stripped) = stem.strip_suffix(suffix) {
            return stripped;
        }
    }
    stem
}

/// Parses a VS Code `.agent.md` / `.chatmode.md` file into a profile.
///
/// Frontmatter is optional and parsed leniently (scalar values, flow lists
/// `[a, b]`, and block lists `- item`). The frontmatter `model` field is
/// ignored: VS Code display names do not map to provider/model ids.
/// `handoffs` / `argument-hint` are likewise ignored. Content over
/// [`MAX_AGENT_FILE_BYTES`] or an empty resulting name yields `None`.
pub fn parse_agent_file(
    content: &str,
    fallback_name: &str,
) -> Option<(AgentProfileId, FileAgentProfile)> {
    if content.len() > MAX_AGENT_FILE_BYTES {
        return None;
    }
    let (frontmatter, body) = split_frontmatter(content);
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut tools: Option<Vec<String>> = None;
    let mut current_key: Option<String> = None;
    if let Some(frontmatter) = frontmatter {
        for raw_line in frontmatter.lines() {
            let line = raw_line.trim_end();
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(item) = trimmed.strip_prefix("- ") {
                if current_key.as_deref() == Some("tools") {
                    let item = strip_quotes(item).trim();
                    if !item.is_empty() {
                        tools.get_or_insert_default().push(item.to_string());
                    }
                }
                continue;
            }
            if trimmed == "-" {
                continue;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            current_key = Some(key.clone());
            match key.as_str() {
                "name" => {
                    // Strip a trailing inline comment from an unquoted scalar.
                    let value = if value.starts_with('"') || value.starts_with('\'') {
                        value
                    } else {
                        value.split_once(" #").map_or(value, |(head, _)| head)
                    };
                    let value = strip_quotes(value.trim());
                    if !value.is_empty() {
                        name = Some(value.to_string());
                    }
                }
                "description" => {
                    // A block-scalar indicator (`|` / `>`) means the text
                    // lives on following lines, which we do not read; treat
                    // it as empty rather than as literal description text.
                    let is_block_scalar = matches!(value, "|" | ">" | "|+" | "|-" | ">+" | ">-");
                    let value = strip_quotes(value);
                    if !is_block_scalar && !value.is_empty() {
                        description = Some(value.to_string());
                    }
                }
                "tools" => {
                    let list = tools.get_or_insert_default();
                    parse_tools_value(value, list);
                }
                // `model`, `handoffs`, `argument-hint` and every other key
                // are intentionally ignored.
                _ => {}
            }
        }
    }

    let display_name = name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| fallback_stem(fallback_name).trim().to_string());
    let id_name = display_name.to_case(Case::Kebab);
    if id_name.is_empty() || display_name.trim().is_empty() {
        return None;
    }
    let id = AgentProfileId(id_name.into());

    let body = body.trim();
    let instructions = match description {
        Some(description) if !description.is_empty() && !body.contains(&description) => {
            if body.is_empty() {
                description
            } else {
                format!("{description}\n\n{body}")
            }
        }
        _ => body.to_string(),
    };

    let tool_map = match &tools {
        None => write_profile_tools(),
        Some(list) if list.iter().any(|tool| tool == "*") => write_profile_tools(),
        Some(list) => {
            let mut map: IndexMap<Arc<str>, bool> = IndexMap::default();
            for tool in list {
                if let Some(mapped) = map_vscode_tool(tool) {
                    map.insert(Arc::from(mapped), true);
                }
            }
            map
        }
    };

    Some((
        id.clone(),
        FileAgentProfile {
            settings: AgentProfileSettings {
                name: display_name.into(),
                tools: tool_map,
                enable_all_context_servers: false,
                context_servers: IndexMap::default(),
                // VS Code `model` display names do not map to provider/model
                // ids, so file profiles never pin a model.
                default_model: None,
            },
            instructions,
        },
    ))
}

/// A profile for the Zed Agent that controls its behavior.
#[derive(Debug, Clone)]
pub struct AgentProfileSettings {
    /// The name of the profile.
    pub name: SharedString,
    pub tools: IndexMap<Arc<str>, bool>,
    pub enable_all_context_servers: bool,
    pub context_servers: IndexMap<Arc<str>, ContextServerPreset>,
    /// Default language model to apply when this profile becomes active.
    pub default_model: Option<LanguageModelSelection>,
}

impl AgentProfileSettings {
    pub fn is_tool_enabled(&self, tool_name: &str) -> bool {
        self.tools.get(tool_name) == Some(&true)
    }

    /// Whether the built-in profile with the given id still matches the shipped
    /// default — i.e. the user has neither customized the built-in profile nor
    /// shadowed it with a custom profile of the same id. Custom profile ids are
    /// never considered unmodified defaults.
    pub fn is_unmodified_default(profile_id: &AgentProfileId, cx: &App) -> bool {
        if !builtin_profiles::is_builtin(profile_id) {
            return false;
        }
        let store = cx.global::<SettingsStore>();
        let profile_in = |content: &SettingsContent| {
            content
                .agent
                .as_ref()
                .and_then(|agent| agent.profiles.as_ref())
                .and_then(|profiles| profiles.get(profile_id.as_str()))
                .cloned()
        };
        match (
            profile_in(store.merged_settings()),
            profile_in(store.raw_default_settings()),
        ) {
            (Some(merged), Some(default)) => merged == default,
            _ => false,
        }
    }

    pub fn is_context_server_tool_enabled(&self, server_id: &str, tool_name: &str) -> bool {
        self.context_servers
            .get(server_id)
            .and_then(|preset| preset.tools.get(tool_name).copied())
            .unwrap_or(self.enable_all_context_servers)
    }

    pub fn save_to_settings(
        &self,
        profile_id: AgentProfileId,
        content: &mut SettingsContent,
    ) -> Result<()> {
        let profiles = content
            .agent
            .get_or_insert_default()
            .profiles
            .get_or_insert_default();
        if profiles.contains_key(&profile_id.0) {
            bail!("profile with ID '{profile_id}' already exists");
        }

        profiles.insert(
            profile_id.0,
            AgentProfileContent {
                name: self.name.clone().into(),
                tools: self.tools.clone(),
                enable_all_context_servers: Some(self.enable_all_context_servers),
                context_servers: self
                    .context_servers
                    .clone()
                    .into_iter()
                    .map(|(server_id, preset)| {
                        (
                            server_id,
                            ContextServerPresetContent {
                                tools: preset.tools,
                            },
                        )
                    })
                    .collect(),
                default_model: self.default_model.clone(),
            },
        );

        Ok(())
    }
}

impl From<AgentProfileContent> for AgentProfileSettings {
    fn from(content: AgentProfileContent) -> Self {
        let AgentProfileContent {
            name,
            tools,
            enable_all_context_servers,
            context_servers,
            default_model,
        } = content;

        Self {
            name: name.into(),
            tools,
            enable_all_context_servers: enable_all_context_servers.unwrap_or_default(),
            context_servers: context_servers
                .into_iter()
                .map(|(server_id, preset)| (server_id, preset.into()))
                .collect(),
            default_model,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ContextServerPreset {
    pub tools: IndexMap<Arc<str>, bool>,
}

impl From<settings::ContextServerPresetContent> for ContextServerPreset {
    fn from(content: settings::ContextServerPresetContent) -> Self {
        Self {
            tools: content.tools,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(
        enable_all_context_servers: bool,
        context_servers: IndexMap<Arc<str>, ContextServerPreset>,
    ) -> AgentProfileSettings {
        AgentProfileSettings {
            name: "test".into(),
            tools: IndexMap::default(),
            enable_all_context_servers,
            context_servers,
            default_model: None,
        }
    }

    fn preset(tools: &[(&str, bool)]) -> ContextServerPreset {
        ContextServerPreset {
            tools: tools
                .iter()
                .map(|(name, enabled)| (Arc::from(*name), *enabled))
                .collect(),
        }
    }

    #[test]
    fn explicit_false_disables_tool_when_enable_all_is_true() {
        let mut servers = IndexMap::default();
        servers.insert(Arc::from("server"), preset(&[("disabled_tool", false)]));
        let profile = profile(true, servers);

        assert!(!profile.is_context_server_tool_enabled("server", "disabled_tool"));
        assert!(profile.is_context_server_tool_enabled("server", "other_tool"));
        assert!(profile.is_context_server_tool_enabled("other_server", "any_tool"));
    }

    #[test]
    fn explicit_true_enables_tool_when_enable_all_is_false() {
        let mut servers = IndexMap::default();
        servers.insert(Arc::from("server"), preset(&[("enabled_tool", true)]));
        let profile = profile(false, servers);

        assert!(profile.is_context_server_tool_enabled("server", "enabled_tool"));
        assert!(!profile.is_context_server_tool_enabled("server", "other_tool"));
        assert!(!profile.is_context_server_tool_enabled("other_server", "any_tool"));
    }

    #[gpui::test]
    fn unmodified_default_detection(cx: &mut gpui::App) {
        use gpui::UpdateGlobal as _;

        let store = SettingsStore::test(cx);
        cx.set_global(store);
        project::DisableAiSettings::register(cx);
        AgentSettings::register(cx);

        let write = AgentProfileId(builtin_profiles::WRITE.into());
        let minimal = AgentProfileId(builtin_profiles::MINIMAL.into());
        let custom = AgentProfileId("custom".into());

        // Fresh defaults: the shipped built-in profiles are unmodified.
        assert!(AgentProfileSettings::is_unmodified_default(&write, cx));
        assert!(AgentProfileSettings::is_unmodified_default(&minimal, cx));
        // Custom (non-built-in) ids are never considered unmodified defaults.
        assert!(!AgentProfileSettings::is_unmodified_default(&custom, cx));

        // The user customizes the `write` profile; `minimal` stays untouched.
        SettingsStore::update_global(cx, |store, cx| {
            store
                .set_user_settings(
                    r#"{ "agent": { "profiles": { "write": { "name": "Write", "tools": { "fetch": false } } } } }"#,
                    cx,
                )
                .unwrap();
        });

        assert!(!AgentProfileSettings::is_unmodified_default(&write, cx));
        assert!(AgentProfileSettings::is_unmodified_default(&minimal, cx));
    }

    #[test]
    fn parse_flow_tools_and_frontmatter_name() {
        let content = "---\nname: Code Reviewer\ndescription: Reviews code\ntools: [editFiles, search, fetch]\nmodel: GPT-5 (Copilot)\n---\nBe thorough.\n";
        let (id, profile) = parse_agent_file(content, "ignored").expect("parses");
        assert_eq!(id.as_str(), "code-reviewer");
        assert_eq!(profile.settings.name.as_ref(), "Code Reviewer");
        assert!(profile.settings.is_tool_enabled("edit_file"));
        assert!(profile.settings.is_tool_enabled("grep"));
        assert!(profile.settings.is_tool_enabled("fetch"));
        assert!(!profile.settings.is_tool_enabled("terminal"));
        assert!(profile.settings.default_model.is_none());
        assert_eq!(profile.instructions, "Reviews code\n\nBe thorough.");
    }

    #[test]
    fn parse_block_tools_list() {
        let content = "---\nname: Tester\ntools:\n  - runCommands\n  - problems\n---\nRun tests.\n";
        let (_id, profile) = parse_agent_file(content, "tester").expect("parses");
        assert!(profile.settings.is_tool_enabled("terminal"));
        assert!(profile.settings.is_tool_enabled("diagnostics"));
        assert!(!profile.settings.is_tool_enabled("edit_file"));
    }

    #[test]
    fn parse_without_frontmatter_uses_fallback_and_write_tools() {
        let (id, profile) =
            parse_agent_file("Just do things.\n", "My Agent.agent.md").expect("parses");
        assert_eq!(id.as_str(), "my-agent");
        assert_eq!(profile.instructions, "Just do things.");
        assert_eq!(profile.settings.tools, write_profile_tools());
    }

    #[test]
    fn parse_chatmode_suffix_and_star_tools() {
        let content = "---\ntools: [*]\n---\nBody.\n";
        let (id, profile) = parse_agent_file(content, "Helper Mode.chatmode.md").expect("parses");
        assert_eq!(id.as_str(), "helper-mode");
        assert_eq!(profile.settings.tools, write_profile_tools());
    }

    #[test]
    fn parse_description_not_prepended_when_present_in_body() {
        let content = "---\nname: A\ndescription: Already here\n---\nAlready here and more.\n";
        let (_id, profile) = parse_agent_file(content, "a").expect("parses");
        assert_eq!(profile.instructions, "Already here and more.");
    }

    #[test]
    fn parse_drops_unmapped_tools() {
        let content = "---\nname: A\ntools: [githubRepo, getTasks, editFiles]\n---\nBody.\n";
        let (_id, profile) = parse_agent_file(content, "a").expect("parses");
        assert!(profile.settings.is_tool_enabled("edit_file"));
        assert_eq!(profile.settings.tools.len(), 1);
    }

    #[test]
    fn parse_rejects_oversized_and_empty_name() {
        let big = "x".repeat(MAX_AGENT_FILE_BYTES + 1);
        assert!(parse_agent_file(&big, "big").is_none());
        assert!(parse_agent_file("body", "").is_none());
        assert!(parse_agent_file("body", ".agent.md").is_none());
    }
}
