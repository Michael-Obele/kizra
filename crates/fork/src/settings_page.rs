//! Registry of Kizra additions shown in the Settings window.

use gpui::App;

use crate::{
    chat_participants, chat_sticky, checkpoints, copilotignore, custom_agents, extensions, fonts,
    markdown_preview, markdown_preview_css, new_thread_button, permissions, prompt_files,
    skills_dirs, slash_prompts, vscode, vscode_import,
};

/// One selectable option in a segmented settings row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsOption {
    pub id: &'static str,
    pub label: &'static str,
    /// Display-only options (e.g. the derived permissions `Custom` state)
    /// render disabled and non-clickable; programmatic `set_option` calls
    /// for them keep their defined semantics.
    pub disabled: bool,
}

pub struct SettingsRow {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub enabled: bool,
    pub options: &'static [SettingsOption],
    pub selected: &'static str,
}

impl SettingsRow {
    pub fn button_text(&self) -> &'static str {
        if self.enabled { "Disable" } else { "Enable" }
    }
}

struct Feature {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    is_enabled: fn(&App) -> bool,
    set_enabled: fn(bool, &mut App) -> bool,
    options: &'static [SettingsOption],
    current: fn(&App) -> &'static str,
    set_option: fn(&str, &mut App) -> bool,
}

const OFF_ON_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "off",
        label: "Off",
        disabled: false,
    },
    SettingsOption {
        id: "on",
        label: "On",
        disabled: false,
    },
];

const PERMISSION_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "off",
        label: "Off",
        disabled: false,
    },
    SettingsOption {
        id: "ask",
        label: "Ask",
        disabled: false,
    },
    SettingsOption {
        id: "allow-all",
        label: "Allow all",
        disabled: false,
    },
    SettingsOption {
        id: "autopilot",
        label: "Autopilot",
        disabled: false,
    },
    SettingsOption {
        id: "custom",
        label: "Custom",
        disabled: true,
    },
];

const MARKDOWN_PARITY_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "off",
        label: "Off",
        disabled: false,
    },
    SettingsOption {
        id: "vscode",
        label: "VS Code",
        disabled: false,
    },
];

const MARKDOWN_CSS_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "off",
        label: "Off",
        disabled: false,
    },
    SettingsOption {
        id: "trusted",
        label: "Trusted workspaces",
        disabled: false,
    },
];

const MARKDOWN_IN_TAB_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "off",
        label: "New tab",
        disabled: false,
    },
    SettingsOption {
        id: "replace",
        label: "Replace clean tab",
        disabled: false,
    },
    SettingsOption {
        id: "side",
        label: "Split pane",
        disabled: false,
    },
];

const MARKDOWN_SOURCE_BUTTON_SIDE_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "left",
        label: "Left",
        disabled: false,
    },
    SettingsOption {
        id: "right",
        label: "Right",
        disabled: false,
    },
];

const VSCODE_EXTENSION_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "off",
        label: "Off",
        disabled: false,
    },
    SettingsOption {
        id: "local",
        label: "Local only",
        disabled: false,
    },
    SettingsOption {
        id: "openvsx",
        label: "Local + Open VSX",
        disabled: false,
    },
];

macro_rules! binary_option_fns {
    ($current:ident, $set:ident, $module:ident) => {
        fn $current(cx: &App) -> &'static str {
            if $module::enabled(cx) { "on" } else { "off" }
        }
        fn $set(option_id: &str, cx: &mut App) -> bool {
            match option_id {
                "on" => $module::set_enabled(true, cx),
                "off" => $module::set_enabled(false, cx),
                _ => false,
            }
        }
    };
}

binary_option_fns!(new_thread_current, new_thread_set_option, new_thread_button);
binary_option_fns!(chat_sticky_current, chat_sticky_set_option, chat_sticky);
binary_option_fns!(
    slash_prompts_current,
    slash_prompts_set_option,
    slash_prompts
);
binary_option_fns!(prompt_files_current, prompt_files_set_option, prompt_files);
binary_option_fns!(
    copilotignore_current,
    copilotignore_set_option,
    copilotignore
);
binary_option_fns!(skills_dirs_current, skills_dirs_set_option, skills_dirs);
binary_option_fns!(
    vscode_import_current,
    vscode_import_set_option,
    vscode_import
);
binary_option_fns!(
    custom_agents_current,
    custom_agents_set_option,
    custom_agents
);
binary_option_fns!(
    chat_participants_current,
    chat_participants_set_option,
    chat_participants
);
binary_option_fns!(checkpoints_current, checkpoints_set_option, checkpoints);
binary_option_fns!(fonts_current, fonts_set_option, fonts);

fn permissions_current(cx: &App) -> &'static str {
    permissions::option_id_for_preset(
        permissions::presets_enabled(cx),
        permissions::current_preset_for(cx),
    )
}

fn permissions_set_option(option_id: &str, cx: &mut App) -> bool {
    // Enabling must land before applying the preset: applying while disabled
    // is a no-op by design.
    match option_id {
        "off" => permissions::set_enabled(false, cx),
        // Custom means "presets on, user's own rules untouched": enable only.
        "custom" => permissions::set_enabled(true, cx),
        "ask" | "allow-all" | "autopilot" => {
            if !permissions::set_enabled(true, cx) {
                return false;
            }
            let Some(preset) = permissions::preset_for_option_id(option_id) else {
                log::warn!("kizra-fork: unknown permission preset option: {option_id}");
                return false;
            };
            permissions::apply_preset(preset, cx);
            true
        }
        _ => false,
    }
}

fn markdown_parity_current(cx: &App) -> &'static str {
    if markdown_preview::enabled(cx) {
        "vscode"
    } else {
        "off"
    }
}

fn markdown_parity_set_option(option_id: &str, cx: &mut App) -> bool {
    match option_id {
        "vscode" => markdown_preview::set_enabled(true, cx),
        "off" => markdown_preview::set_enabled(false, cx),
        _ => false,
    }
}

fn markdown_css_current(cx: &App) -> &'static str {
    if markdown_preview_css::enabled(cx) {
        "trusted"
    } else {
        "off"
    }
}

fn markdown_css_set_option(option_id: &str, cx: &mut App) -> bool {
    match option_id {
        "trusted" => markdown_preview_css::set_enabled(true, cx),
        "off" => markdown_preview_css::set_enabled(false, cx),
        _ => false,
    }
}

// The bool arms only satisfy `Feature`; they map to the default right side
// (enabled) and the left side (disabled). The segmented options are the
// real control.
fn markdown_source_button_side_enabled(cx: &App) -> bool {
    markdown_preview::source_button_side(cx) == "right"
}

fn markdown_source_button_side_set_enabled(enabled: bool, cx: &mut App) -> bool {
    markdown_preview::set_source_button_side(if enabled { "right" } else { "left" }, cx)
}

// File nesting lives in the general settings surface
// (`project_panel.file_nesting` in settings.json), not kizra-fork.json;
// this row mirrors that toggle on the Kizra page.
fn file_nesting_enabled(cx: &App) -> bool {
    settings::SettingsStore::global(cx)
        .merged_settings()
        .project_panel
        .as_ref()
        .and_then(|project_panel| project_panel.file_nesting.as_ref())
        .and_then(|file_nesting| file_nesting.enabled)
        .unwrap_or(true)
}

fn file_nesting_set_enabled(enabled: bool, cx: &mut App) -> bool {
    settings::SettingsStore::global(cx).update_settings_file(
        <dyn fs::Fs>::global(cx),
        move |content, _| {
            content
                .project_panel
                .get_or_insert_default()
                .file_nesting
                .get_or_insert_default()
                .enabled = Some(enabled);
        },
    );
    true
}

fn file_nesting_current(cx: &App) -> &'static str {
    if file_nesting_enabled(cx) { "on" } else { "off" }
}

fn file_nesting_set_option(option_id: &str, cx: &mut App) -> bool {
    match option_id {
        "on" => file_nesting_set_enabled(true, cx),
        "off" => file_nesting_set_enabled(false, cx),
        _ => false,
    }
}

const CHAT_CONTENT_WIDTH_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "centered",
        label: "Centered",
        disabled: false,
    },
    SettingsOption {
        id: "full",
        label: "Full width",
        disabled: false,
    },
];

const MARKDOWN_PREVIEW_WIDTH_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "limited",
        label: "Limited",
        disabled: false,
    },
    SettingsOption {
        id: "full",
        label: "Full width",
        disabled: false,
    },
];

// Chat and markdown-preview widths live on the upstream Agent and Markdown
// Preview settings pages (`agent.limit_content_width` /
// `markdown_preview.limit_content_width` in settings.json), not
// kizra-fork.json; these rows mirror those toggles on the Kizra page.
// The bool arms map centered/limited to enabled and full width to disabled.
fn chat_content_width_option(limit_content_width: Option<bool>) -> &'static str {
    if limit_content_width.unwrap_or(true) {
        "centered"
    } else {
        "full"
    }
}

fn chat_content_width_enabled(cx: &App) -> bool {
    chat_content_width_current(cx) == "centered"
}

fn chat_content_width_set_enabled(enabled: bool, cx: &mut App) -> bool {
    settings::SettingsStore::global(cx).update_settings_file(
        <dyn fs::Fs>::global(cx),
        move |content, _| {
            content
                .agent
                .get_or_insert_default()
                .limit_content_width = Some(enabled);
        },
    );
    true
}

fn chat_content_width_current(cx: &App) -> &'static str {
    chat_content_width_option(
        settings::SettingsStore::global(cx)
            .merged_settings()
            .agent
            .as_ref()
            .and_then(|agent| agent.limit_content_width),
    )
}

fn chat_content_width_set_option(option_id: &str, cx: &mut App) -> bool {
    match option_id {
        "centered" => chat_content_width_set_enabled(true, cx),
        "full" => chat_content_width_set_enabled(false, cx),
        _ => false,
    }
}

fn markdown_preview_width_option(limit_content_width: Option<bool>) -> &'static str {
    if limit_content_width.unwrap_or(true) {
        "limited"
    } else {
        "full"
    }
}

fn markdown_preview_width_enabled(cx: &App) -> bool {
    markdown_preview_width_current(cx) == "limited"
}

fn markdown_preview_width_set_enabled(enabled: bool, cx: &mut App) -> bool {
    settings::SettingsStore::global(cx).update_settings_file(
        <dyn fs::Fs>::global(cx),
        move |content, _| {
            content
                .markdown_preview
                .get_or_insert_default()
                .limit_content_width = Some(enabled);
        },
    );
    true
}

fn markdown_preview_width_current(cx: &App) -> &'static str {
    markdown_preview_width_option(
        settings::SettingsStore::global(cx)
            .merged_settings()
            .markdown_preview
            .as_ref()
            .and_then(|markdown_preview| markdown_preview.limit_content_width),
    )
}

fn markdown_preview_width_set_option(option_id: &str, cx: &mut App) -> bool {
    match option_id {
        "limited" => markdown_preview_width_set_enabled(true, cx),
        "full" => markdown_preview_width_set_enabled(false, cx),
        _ => false,
    }
}

const FEATURES: [Feature; 20] = [
    Feature {
        id: "permissions_presets_enabled",
        title: "Permission Presets",
        description: "One-click Ask, Allow All and Autopilot permission presets.",
        is_enabled: permissions::enabled,
        set_enabled: permissions::set_enabled,
        options: PERMISSION_OPTIONS,
        current: permissions_current,
        set_option: permissions_set_option,
    },
    Feature {
        id: "markdown_preview_parity_enabled",
        title: "Markdown Preview Parity",
        description: "Uses VS Code 1.151.1 typography and preview spacing.",
        is_enabled: markdown_preview::enabled,
        set_enabled: markdown_preview::set_enabled,
        options: MARKDOWN_PARITY_OPTIONS,
        current: markdown_parity_current,
        set_option: markdown_parity_set_option,
    },
    Feature {
        id: "markdown_custom_css_enabled",
        title: "Markdown Custom CSS",
        description: "Applies markdown.styles CSS from .vscode/settings.json in trusted workspaces.",
        is_enabled: markdown_preview_css::enabled,
        set_enabled: markdown_preview_css::set_enabled,
        options: MARKDOWN_CSS_OPTIONS,
        current: markdown_css_current,
        set_option: markdown_css_set_option,
    },
    Feature {
        id: "markdown_in_tab_preview_enabled",
        title: "Markdown In-Tab Preview",
        description: "Open Preview replaces the clean editor tab, splits beside it, or opens a new tab; Show Source returns.",
        is_enabled: markdown_preview::in_tab_enabled,
        set_enabled: markdown_preview::set_in_tab_enabled,
        options: MARKDOWN_IN_TAB_OPTIONS,
        current: markdown_preview::in_tab_mode,
        set_option: markdown_preview::set_in_tab_mode,
    },
    Feature {
        id: "markdown_source_button_side",
        title: "Markdown Source Button Side",
        description: "Which side of the pane toolbar the reopen-as-source button sits on in a markdown preview.",
        is_enabled: markdown_source_button_side_enabled,
        set_enabled: markdown_source_button_side_set_enabled,
        options: MARKDOWN_SOURCE_BUTTON_SIDE_OPTIONS,
        current: markdown_preview::source_button_side,
        set_option: markdown_preview::set_source_button_side,
    },
    Feature {
        id: "vscode_extensions_enabled",
        title: "VS Code Extension Host",
        description: "Run VS Code extensions with Node.js 22 or newer.",
        is_enabled: vscode::enabled,
        set_enabled: vscode::set_enabled,
        options: VSCODE_EXTENSION_OPTIONS,
        current: vscode::extension_source,
        set_option: vscode::set_extension_source,
    },
    Feature {
        id: "new_thread_split_button_enabled",
        title: "New Thread Split Button",
        description: "Plus starts a new Kizra Agent thread; chevron opens the agent menu.",
        is_enabled: new_thread_button::enabled,
        set_enabled: new_thread_button::set_enabled,
        options: OFF_ON_OPTIONS,
        current: new_thread_current,
        set_option: new_thread_set_option,
    },
    Feature {
        id: "chat_sticky_scroll_enabled",
        title: "Chat Sticky Scroll",
        description: "Pins the current prompt at the top of the chat transcript while you scroll.",
        is_enabled: chat_sticky::enabled,
        set_enabled: chat_sticky::set_enabled,
        options: OFF_ON_OPTIONS,
        current: chat_sticky_current,
        set_option: chat_sticky_set_option,
    },
    Feature {
        id: "chat_slash_prompts_enabled",
        title: "Builtin Slash Prompts",
        description: "Adds /explain, /fix and /tests slash commands that expand into prompts.",
        is_enabled: slash_prompts::enabled,
        set_enabled: slash_prompts::set_enabled,
        options: OFF_ON_OPTIONS,
        current: slash_prompts_current,
        set_option: slash_prompts_set_option,
    },
    Feature {
        id: "chat_prompt_files_enabled",
        title: "Prompt Files",
        description: "Loads .github/prompts/*.prompt.md files as slash commands in trusted workspaces.",
        is_enabled: prompt_files::enabled,
        set_enabled: prompt_files::set_enabled,
        options: OFF_ON_OPTIONS,
        current: prompt_files_current,
        set_option: prompt_files_set_option,
    },
    Feature {
        id: "chat_copilotignore_enabled",
        title: "Copilot Ignore",
        description: "Respects .copilotignore in trusted workspaces: blocks agent reads of matching files (terminal access is not blocked).",
        is_enabled: copilotignore::enabled,
        set_enabled: copilotignore::set_enabled,
        options: OFF_ON_OPTIONS,
        current: copilotignore_current,
        set_option: copilotignore_set_option,
    },
    Feature {
        id: "chat_skills_dirs_enabled",
        title: "Skills Directory Parity",
        description: "Also loads skills from .github/skills and .copilot/skills in trusted workspaces.",
        is_enabled: skills_dirs::enabled,
        set_enabled: skills_dirs::set_enabled,
        options: OFF_ON_OPTIONS,
        current: skills_dirs_current,
        set_option: skills_dirs_set_option,
    },
    Feature {
        id: "chat_vscode_import_enabled",
        title: "VS Code Session Import",
        description: "Imports VS Code Copilot chat sessions as archived threads.",
        is_enabled: vscode_import::enabled,
        set_enabled: vscode_import::set_enabled,
        options: OFF_ON_OPTIONS,
        current: vscode_import_current,
        set_option: vscode_import_set_option,
    },
    Feature {
        id: "chat_custom_agents_enabled",
        title: "Custom Agents",
        description: "Loads .github/agents and .github/chatmodes files as chat profiles in trusted workspaces.",
        is_enabled: custom_agents::enabled,
        set_enabled: custom_agents::set_enabled,
        options: OFF_ON_OPTIONS,
        current: custom_agents_current,
        set_option: custom_agents_set_option,
    },
    Feature {
        id: "chat_participants_enabled",
        title: "Chat Participants",
        description: "Adds @workspace and @terminal mentions to chat.",
        is_enabled: chat_participants::enabled,
        set_enabled: chat_participants::set_enabled,
        options: OFF_ON_OPTIONS,
        current: chat_participants_current,
        set_option: chat_participants_set_option,
    },
    Feature {
        id: "chat_checkpoints_enabled",
        title: "Per-Request Checkpoints",
        description: "Snapshots workspace files before each chat turn so a turn can be restored.",
        is_enabled: checkpoints::enabled,
        set_enabled: checkpoints::set_enabled,
        options: OFF_ON_OPTIONS,
        current: checkpoints_current,
        set_option: checkpoints_set_option,
    },
    Feature {
        id: "file_nesting_enabled",
        title: "File Nesting",
        description: "Groups related files under a parent file in the project panel (e.g. .env.example under .env).",
        is_enabled: file_nesting_enabled,
        set_enabled: file_nesting_set_enabled,
        options: OFF_ON_OPTIONS,
        current: file_nesting_current,
        set_option: file_nesting_set_option,
    },
    Feature {
        id: "chat_content_width",
        title: "Chat Content Width",
        description: "Center chat content at a maximum width, or stretch it full width. The exact width is set on the Agent settings page.",
        is_enabled: chat_content_width_enabled,
        set_enabled: chat_content_width_set_enabled,
        options: CHAT_CONTENT_WIDTH_OPTIONS,
        current: chat_content_width_current,
        set_option: chat_content_width_set_option,
    },
    Feature {
        id: "markdown_preview_width",
        title: "Markdown Preview Width",
        description: "Limit markdown preview content to a maximum width, or stretch it full width. The exact width is set on the Markdown Preview settings page.",
        is_enabled: markdown_preview_width_enabled,
        set_enabled: markdown_preview_width_set_enabled,
        options: MARKDOWN_PREVIEW_WIDTH_OPTIONS,
        current: markdown_preview_width_current,
        set_option: markdown_preview_width_set_option,
    },
    Feature {
        id: "fonts_enabled",
        title: "Imported Fonts",
        description: "Import .ttf, .otf and .ttc files on this page; they appear in every font picker. A removed font stays loaded until restart. Imported fonts stay loaded until restart when turned off.",
        is_enabled: fonts::enabled,
        set_enabled: fonts::set_enabled,
        options: OFF_ON_OPTIONS,
        current: fonts_current,
        set_option: fonts_set_option,
    },
];

/// One installed VS Code extension as shown on the Extensions settings page.
///
/// Extension ids are runtime data (not `&'static str` like feature rows), so
/// the settings UI keeps its own owned row type for these.
#[derive(Clone, Debug)]
pub struct ExtensionRowData {
    pub name: String,
    pub id: String,
    pub version: Option<String>,
    pub managed: bool,
    pub enabled: bool,
    pub description: String,
}

/// Lists installed VS Code extensions for the Extensions settings page.
pub fn extension_rows(cx: &App) -> Vec<ExtensionRowData> {
    extensions::installed_extensions(cx)
        .into_iter()
        .map(|extension| ExtensionRowData {
            description: extension.dir.to_string_lossy().into_owned(),
            name: extension.display_name,
            id: extension.id,
            version: extension.version,
            managed: extension.managed,
            enabled: extension.enabled,
        })
        .collect()
}

/// Enables or disables one installed extension.
pub fn set_extension_enabled(id: &str, enabled_value: bool, cx: &mut App) -> bool {
    extensions::set_enabled(id, enabled_value, cx)
}

/// Uninstalls a Kizra-managed extension (refuses external ones).
pub fn uninstall_extension(id: &str, cx: &mut App) -> Result<(), String> {
    extensions::uninstall(id, cx).map(|_| ())
}

pub fn rows(cx: &App) -> Vec<SettingsRow> {
    FEATURES
        .iter()
        .map(|feature| SettingsRow {
            id: feature.id,
            title: feature.title,
            description: feature.description,
            enabled: (feature.is_enabled)(cx),
            options: feature.options,
            selected: (feature.current)(cx),
        })
        .collect()
}

fn feature(id: &str) -> Option<&'static Feature> {
    FEATURES.iter().find(|feature| feature.id == id)
}

pub fn toggle(id: &str, cx: &mut App) -> bool {
    let Some(feature) = feature(id) else {
        log::warn!("kizra-fork: unknown Kizra setting id: {id}");
        return false;
    };
    (feature.set_enabled)(!(feature.is_enabled)(cx), cx)
}

/// Selects `option_id` for the Kizra setting `id`.
///
/// Unknown setting ids and option ids not offered by that setting are
/// rejected with a warning and `false`.
pub fn set_option(id: &str, option_id: &str, cx: &mut App) -> bool {
    let Some(feature) = feature(id) else {
        log::warn!("kizra-fork: unknown Kizra setting id: {id}");
        return false;
    };
    if !feature.options.iter().any(|option| option.id == option_id) {
        log::warn!("kizra-fork: unknown option {option_id} for Kizra setting {id}");
        return false;
    }
    // Re-selecting the current option is a no-op: no config or settings-file
    // rewrites. This also covers presets Custom, whose current and selected
    // ids now match exactly.
    if (feature.current)(cx) == option_id {
        return true;
    }
    (feature.set_option)(option_id, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_features_have_expected_unique_ids() {
        let mut ids: Vec<&str> = FEATURES.iter().map(|feature| feature.id).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            [
                "chat_checkpoints_enabled",
                "chat_content_width",
                "chat_copilotignore_enabled",
                "chat_custom_agents_enabled",
                "chat_participants_enabled",
                "chat_prompt_files_enabled",
                "chat_skills_dirs_enabled",
                "chat_slash_prompts_enabled",
                "chat_sticky_scroll_enabled",
                "chat_vscode_import_enabled",
                "file_nesting_enabled",
                "fonts_enabled",
                "markdown_custom_css_enabled",
                "markdown_in_tab_preview_enabled",
                "markdown_preview_parity_enabled",
                "markdown_preview_width",
                "markdown_source_button_side",
                "new_thread_split_button_enabled",
                "permissions_presets_enabled",
                "vscode_extensions_enabled",
            ]
        );
        let total = FEATURES.len();
        assert_eq!(
            FEATURES
                .iter()
                .map(|feature| feature.id)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            total
        );
    }

    #[test]
    fn test_features_have_unique_titles_and_descriptions() {
        let total = FEATURES.len();
        assert_eq!(
            FEATURES
                .iter()
                .map(|feature| feature.title)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            total
        );
        assert!(
            FEATURES
                .iter()
                .all(|feature| !feature.description.is_empty())
        );
        for feature in &FEATURES {
            assert_eq!(
                FEATURES
                    .iter()
                    .filter(|candidate| candidate.title == feature.title)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn test_feature_lookup_uses_ids_not_titles() {
        assert!(feature("permissions_presets_enabled").is_some());
        assert!(feature("markdown_preview_parity_enabled").is_some());
        assert!(feature("markdown_custom_css_enabled").is_some());
        assert!(feature("markdown_in_tab_preview_enabled").is_some());
        assert!(feature("markdown_source_button_side").is_some());
        assert!(feature("vscode_extensions_enabled").is_some());
        assert!(feature("new_thread_split_button_enabled").is_some());
        assert!(feature("chat_sticky_scroll_enabled").is_some());
        assert!(feature("chat_slash_prompts_enabled").is_some());
        assert!(feature("chat_prompt_files_enabled").is_some());
        assert!(feature("chat_copilotignore_enabled").is_some());
        assert!(feature("chat_skills_dirs_enabled").is_some());
        assert!(feature("chat_vscode_import_enabled").is_some());
        assert!(feature("chat_custom_agents_enabled").is_some());
        assert!(feature("chat_participants_enabled").is_some());
        assert!(feature("chat_checkpoints_enabled").is_some());
        assert!(feature("fonts_enabled").is_some());
        assert!(feature("file_nesting_enabled").is_some());
        assert!(feature("chat_content_width").is_some());
        assert!(feature("markdown_preview_width").is_some());
        assert_eq!(FEATURES.len(), 20);
        assert!(feature("Permission Presets").is_none());
        assert!(feature("").is_none());
    }

    #[test]
    fn test_button_text_reflects_enabled_state() {
        for enabled in [true, false] {
            let row = SettingsRow {
                id: "feature",
                title: "Feature",
                description: "Description",
                enabled,
                options: OFF_ON_OPTIONS,
                selected: if enabled { "on" } else { "off" },
            };
            assert_eq!(
                row.button_text(),
                if enabled { "Disable" } else { "Enable" }
            );
        }
    }

    fn option_ids(feature: &Feature) -> Vec<(&'static str, &'static str)> {
        feature
            .options
            .iter()
            .map(|option| (option.id, option.label))
            .collect()
    }

    #[test]
    fn test_multi_option_rows_have_expected_options() {
        assert_eq!(
            option_ids(feature("permissions_presets_enabled").expect("feature")),
            [
                ("off", "Off"),
                ("ask", "Ask"),
                ("allow-all", "Allow all"),
                ("autopilot", "Autopilot"),
                ("custom", "Custom"),
            ]
        );
        assert_eq!(
            option_ids(feature("markdown_preview_parity_enabled").expect("feature")),
            [("off", "Off"), ("vscode", "VS Code")]
        );
        assert_eq!(
            option_ids(feature("markdown_custom_css_enabled").expect("feature")),
            [("off", "Off"), ("trusted", "Trusted workspaces")]
        );
        assert_eq!(
            option_ids(feature("markdown_in_tab_preview_enabled").expect("feature")),
            [
                ("off", "New tab"),
                ("replace", "Replace clean tab"),
                ("side", "Split pane"),
            ]
        );
        assert_eq!(
            option_ids(feature("markdown_source_button_side").expect("feature")),
            [("left", "Left"), ("right", "Right")]
        );
        assert_eq!(
            option_ids(feature("vscode_extensions_enabled").expect("feature")),
            [
                ("off", "Off"),
                ("local", "Local only"),
                ("openvsx", "Local + Open VSX"),
            ]
        );
        assert_eq!(
            option_ids(feature("chat_content_width").expect("feature")),
            [("centered", "Centered"), ("full", "Full width")]
        );
        assert_eq!(
            option_ids(feature("markdown_preview_width").expect("feature")),
            [("limited", "Limited"), ("full", "Full width")]
        );
    }

    #[test]
    fn test_content_width_rows_resolve_from_effective_limit() {
        // `current` feeds these mappings the effective (merged) value, so
        // the `Some` arms are the default.json values: agent
        // `limit_content_width: true`, markdown_preview `false`.
        assert_eq!(chat_content_width_option(Some(true)), "centered");
        assert_eq!(chat_content_width_option(Some(false)), "full");
        assert_eq!(chat_content_width_option(None), "centered");
        assert_eq!(markdown_preview_width_option(Some(false)), "full");
        assert_eq!(markdown_preview_width_option(Some(true)), "limited");
        assert_eq!(markdown_preview_width_option(None), "limited");
    }

    #[test]
    fn test_binary_rows_offer_off_on_options() {
        for id in [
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
            "file_nesting_enabled",
            "fonts_enabled",
        ] {
            let feature = feature(id).expect("binary feature");
            assert_eq!(
                option_ids(feature),
                [("off", "Off"), ("on", "On")],
                "{id}"
            );
        }
    }

    #[test]
    fn test_every_feature_offers_unique_nonempty_options() {
        for feature in &FEATURES {
            assert!(!feature.options.is_empty(), "{}", feature.id);
            let mut ids: Vec<&str> = feature.options.iter().map(|option| option.id).collect();
            let total = ids.len();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), total, "{}", feature.id);
            // The source-button-side row has no off state; Left leads. The
            // width rows lead with their limited/centered state.
            let expected_first = match feature.id {
                "markdown_source_button_side" => "left",
                "chat_content_width" => "centered",
                "markdown_preview_width" => "limited",
                _ => "off",
            };
            assert_eq!(feature.options[0].id, expected_first, "{}", feature.id);
        }
    }
}
