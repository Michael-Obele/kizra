//! Registry of Kizra additions shown in the Settings window.

use std::path::PathBuf;

use gpui::{App, ReadGlobal as _};

use crate::{
    chat_fork, chat_participants, chat_sticky, checkpoints, config_import, copilotignore,
    custom_agents, extensions, fonts,
    git_publish, markdown_preview, markdown_preview_css, new_thread_button, permissions,
    prompt_files, skills_dirs, slash_prompts, vscode, vscode_import, zoom,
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
    /// Exact-match current option for rows whose `current` is approximate
    /// (nearest preset). `Some` rows no-op a re-selection only on an exact
    /// value match; `None` rows keep the `current()` guard.
    exact_current: Option<fn(&App) -> Option<&'static str>>,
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
binary_option_fns!(chat_fork_current, chat_fork_set_option, chat_fork);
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
    config_import_current,
    config_import_set_option,
    config_import
);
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
binary_option_fns!(git_publish_current, git_publish_set_option, git_publish);
binary_option_fns!(app_zoom_current, app_zoom_set_option, zoom);

const ZOOM_SCOPE_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "surface",
        label: "Surface",
        disabled: false,
    },
    SettingsOption {
        id: "global",
        label: "Global",
        disabled: false,
    },
];

// The bool arms only satisfy `Feature`; they map surface to enabled and
// global to disabled. The segmented options are the real control.
fn zoom_scope_enabled(cx: &App) -> bool {
    zoom::scope(cx) == zoom::ZoomScope::Surface
}

fn zoom_scope_set_enabled(enabled: bool, cx: &mut App) -> bool {
    zoom::set_scope(
        if enabled {
            zoom::ZoomScope::Surface
        } else {
            zoom::ZoomScope::Global
        },
        cx,
    )
}

fn zoom_scope_current(cx: &App) -> &'static str {
    zoom::scope(cx).option_id()
}

fn zoom_scope_set_option(option_id: &str, cx: &mut App) -> bool {
    zoom::set_scope_option(option_id, cx)
}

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
    if file_nesting_enabled(cx) {
        "on"
    } else {
        "off"
    }
}

fn file_nesting_set_option(option_id: &str, cx: &mut App) -> bool {
    match option_id {
        "on" => file_nesting_set_enabled(true, cx),
        "off" => file_nesting_set_enabled(false, cx),
        _ => false,
    }
}

// The git panel tree view lives in the general settings surface
// (`git_panel.tree_view` in settings.json), not kizra-fork.json;
// this row mirrors that toggle on the Kizra page.
const GIT_PANEL_VIEW_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "tree",
        label: "Tree",
        disabled: false,
    },
    SettingsOption {
        id: "list",
        label: "List",
        disabled: false,
    },
];

fn git_panel_tree_view_enabled(cx: &App) -> bool {
    settings::SettingsStore::global(cx)
        .merged_settings()
        .git_panel
        .as_ref()
        .and_then(|git_panel| git_panel.tree_view)
        .unwrap_or(true)
}

fn git_panel_tree_view_set_enabled(enabled: bool, cx: &mut App) -> bool {
    settings::SettingsStore::global(cx).update_settings_file(
        <dyn fs::Fs>::global(cx),
        move |content, _| {
            content.git_panel.get_or_insert_default().tree_view = Some(enabled);
        },
    );
    true
}

fn git_panel_tree_view_current(cx: &App) -> &'static str {
    if git_panel_tree_view_enabled(cx) {
        "tree"
    } else {
        "list"
    }
}

fn git_panel_tree_view_set_option(option_id: &str, cx: &mut App) -> bool {
    match option_id {
        "tree" => git_panel_tree_view_set_enabled(true, cx),
        "list" => git_panel_tree_view_set_enabled(false, cx),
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
            content.agent.get_or_insert_default().limit_content_width = Some(enabled);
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

const PANEL_FONT_SIZE_OPTIONS: &[SettingsOption] = &[
    SettingsOption {
        id: "small12",
        label: "Small (12)",
        disabled: false,
    },
    SettingsOption {
        id: "default14",
        label: "Default (14)",
        disabled: false,
    },
    SettingsOption {
        id: "large16",
        label: "Large (16)",
        disabled: false,
    },
    SettingsOption {
        id: "xl18",
        label: "Extra large (18)",
        disabled: false,
    },
];

fn panel_font_size_preset_value(option_id: &str) -> Option<f32> {
    match option_id {
        "small12" => Some(12.0),
        "default14" => Some(14.0),
        "large16" => Some(16.0),
        "xl18" => Some(18.0),
        _ => None,
    }
}

fn nearest_panel_font_size_option(value: f32) -> &'static str {
    const PRESETS: [(&str, f32); 4] = [
        ("small12", 12.0),
        ("default14", 14.0),
        ("large16", 16.0),
        ("xl18", 18.0),
    ];
    PRESETS
        .iter()
        .min_by(|left, right| {
            (left.1 - value)
                .abs()
                .partial_cmp(&(right.1 - value).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|preset| preset.0)
        .unwrap_or("default14")
}

fn effective_panel_font_size(panel_font_size: Option<settings::FontSize>, cx: &App) -> f32 {
    let theme = &settings::SettingsStore::global(cx).merged_settings().theme;
    panel_font_size
        .or(theme.ui_font_size)
        .map(|size| size.0)
        .unwrap_or(14.0)
}

// The bool arms only satisfy `Feature`; they map above-small to enabled and
// the smallest preset to disabled. The segmented options are the real
// control. Panel sizes live in the general settings file (`project_panel_
// font_size` / `title_bar_font_size` top-level keys), not kizra-fork.json;
// these rows mirror them on the Kizra page, following the file-nesting row.
fn project_panel_font_size_current(cx: &App) -> &'static str {
    let panel_font_size = settings::SettingsStore::global(cx)
        .merged_settings()
        .theme
        .project_panel_font_size;
    nearest_panel_font_size_option(effective_panel_font_size(panel_font_size, cx))
}

fn project_panel_font_size_enabled(cx: &App) -> bool {
    project_panel_font_size_current(cx) != "small12"
}

fn project_panel_font_size_set_enabled(enabled: bool, cx: &mut App) -> bool {
    project_panel_font_size_set_option(if enabled { "default14" } else { "small12" }, cx)
}

fn project_panel_font_size_set_option(option_id: &str, cx: &mut App) -> bool {
    let Some(value) = panel_font_size_preset_value(option_id) else {
        return false;
    };
    settings::SettingsStore::global(cx).update_settings_file(
        <dyn fs::Fs>::global(cx),
        move |content, _| {
            content.theme.project_panel_font_size = Some(settings::FontSize::from(value));
        },
    );
    true
}

fn title_bar_font_size_current(cx: &App) -> &'static str {
    let title_bar_font_size = settings::SettingsStore::global(cx)
        .merged_settings()
        .theme
        .title_bar_font_size;
    nearest_panel_font_size_option(effective_panel_font_size(title_bar_font_size, cx))
}

fn title_bar_font_size_enabled(cx: &App) -> bool {
    title_bar_font_size_current(cx) != "small12"
}

fn title_bar_font_size_set_enabled(enabled: bool, cx: &mut App) -> bool {
    title_bar_font_size_set_option(if enabled { "default14" } else { "small12" }, cx)
}

fn panel_font_size_exact_option(value: f32) -> Option<&'static str> {
    const PRESETS: [(&str, f32); 4] = [
        ("small12", 12.0),
        ("default14", 14.0),
        ("large16", 16.0),
        ("xl18", 18.0),
    ];
    PRESETS
        .iter()
        .find(|preset| (value - preset.1).abs() <= 0.01)
        .map(|preset| preset.0)
}

fn project_panel_font_size_exact(cx: &App) -> Option<&'static str> {
    let panel_font_size = settings::SettingsStore::global(cx)
        .merged_settings()
        .theme
        .project_panel_font_size;
    panel_font_size_exact_option(effective_panel_font_size(panel_font_size, cx))
}

fn title_bar_font_size_exact(cx: &App) -> Option<&'static str> {
    let title_bar_font_size = settings::SettingsStore::global(cx)
        .merged_settings()
        .theme
        .title_bar_font_size;
    panel_font_size_exact_option(effective_panel_font_size(title_bar_font_size, cx))
}

fn title_bar_font_size_set_option(option_id: &str, cx: &mut App) -> bool {
    let Some(value) = panel_font_size_preset_value(option_id) else {
        return false;
    };
    settings::SettingsStore::global(cx).update_settings_file(
        <dyn fs::Fs>::global(cx),
        move |content, _| {
            content.theme.title_bar_font_size = Some(settings::FontSize::from(value));
        },
    );
    true
}

const FEATURES: [Feature; 28] = [
    Feature {
        id: "permissions_presets_enabled",
        title: "Permission Presets",
        description: "One-click Ask, Allow All and Autopilot permission presets.",
        is_enabled: permissions::enabled,
        set_enabled: permissions::set_enabled,
        options: PERMISSION_OPTIONS,
        current: permissions_current,
        set_option: permissions_set_option,
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
    },
    Feature {
        id: "vscode_extensions_enabled",
        title: "VS Code Extension Host",
        description: "Run VS Code extensions with Node.js 22 or newer. (beta)",
        is_enabled: vscode::enabled,
        set_enabled: vscode::set_enabled,
        options: VSCODE_EXTENSION_OPTIONS,
        current: vscode::extension_source,
        set_option: vscode::set_extension_source,
        exact_current: None,
    },
    Feature {
        id: "new_thread_split_button_enabled",
        title: "New Thread Split Button",
        description: "The + button starts a new thread — Kizra Agent by default, or your chosen default from the dropdown / New Thread Button row; chevron opens the agent menu.",
        is_enabled: new_thread_button::enabled,
        set_enabled: new_thread_button::set_enabled,
        options: OFF_ON_OPTIONS,
        current: new_thread_current,
        set_option: new_thread_set_option,
        exact_current: None,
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
        exact_current: None,
    },
    Feature {
        id: "chat_fork_from_here_enabled",
        title: "Chat Fork From Here",
        description: "Shows a Fork button on each finished chat turn; it opens a new thread with the same agent and the conversation up to that turn as context.",
        is_enabled: chat_fork::enabled,
        set_enabled: chat_fork::set_enabled,
        options: OFF_ON_OPTIONS,
        current: chat_fork_current,
        set_option: chat_fork_set_option,
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
    },
    Feature {
        id: "editor_config_import_enabled",
        title: "Editor Config Import",
        description: "Allows importing user configuration from Zed and Zed Nightly during onboarding.",
        is_enabled: config_import::enabled,
        set_enabled: config_import::set_enabled,
        options: OFF_ON_OPTIONS,
        current: config_import_current,
        set_option: config_import_set_option,
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
    },
    Feature {
        id: "git_panel_tree_view",
        title: "Git Panel View",
        description: "Show git changes as a folder tree (like VS Code Source Control) instead of a flat file list.",
        is_enabled: git_panel_tree_view_enabled,
        set_enabled: git_panel_tree_view_set_enabled,
        options: GIT_PANEL_VIEW_OPTIONS,
        current: git_panel_tree_view_current,
        set_option: git_panel_tree_view_set_option,
        exact_current: None,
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
        exact_current: None,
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
        exact_current: None,
    },
    Feature {
        id: "app_zoom_enabled",
        title: "App Zoom",
        description: "Zoom with Ctrl/Cmd +/−; the level is remembered between restarts. Off restores Zed's built-in zoom unchanged.",
        is_enabled: zoom::enabled,
        set_enabled: zoom::set_enabled,
        options: OFF_ON_OPTIONS,
        current: app_zoom_current,
        set_option: app_zoom_set_option,
        exact_current: None,
    },
    Feature {
        id: "zoom_scope",
        title: "Zoom Scope",
        description: "Surface zooms only the focused panel (editor, AI panel, project panel, terminal; Welcome/Onboarding scale the UI font); panels without their own zoom use Zed's built-in buffer zoom. Global zooms the whole app.",
        is_enabled: zoom_scope_enabled,
        set_enabled: zoom_scope_set_enabled,
        options: ZOOM_SCOPE_OPTIONS,
        current: zoom_scope_current,
        set_option: zoom_scope_set_option,
        exact_current: None,
    },
    Feature {
        id: "project_panel_font_size",
        title: "Project Panel Font Size",
        description: "Font size for entries in the project panel. The exact size is set on the Appearance settings page.",
        is_enabled: project_panel_font_size_enabled,
        set_enabled: project_panel_font_size_set_enabled,
        options: PANEL_FONT_SIZE_OPTIONS,
        current: project_panel_font_size_current,
        set_option: project_panel_font_size_set_option,
        exact_current: Some(project_panel_font_size_exact),
    },
    Feature {
        id: "title_bar_font_size",
        title: "Title Bar Font Size",
        description: "Font size for the project name, worktree and branch in the title bar. The exact size is set on the Appearance settings page.",
        is_enabled: title_bar_font_size_enabled,
        set_enabled: title_bar_font_size_set_enabled,
        options: PANEL_FONT_SIZE_OPTIONS,
        current: title_bar_font_size_current,
        set_option: title_bar_font_size_set_option,
        exact_current: Some(title_bar_font_size_exact),
    },
    Feature {
        id: "git_publish_enabled",
        title: "Git Publish",
        description: "Publish a new repository that has no remote yet: create it on GitHub with gh, or add any remote by URL, then push. Turn off to restore the plain push error.",
        is_enabled: git_publish::enabled,
        set_enabled: git_publish::set_enabled,
        options: OFF_ON_OPTIONS,
        current: git_publish_current,
        set_option: git_publish_set_option,
        exact_current: None,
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
        exact_current: None,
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
    pub dir: PathBuf,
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
            dir: extension.dir,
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

pub const NEW_THREAD_DEFAULT_AGENT_ROW_ID: &str = "new_thread_default_agent";

/// One selectable option in a settings row whose options are runtime data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicSettingsOption {
    pub id: String,
    pub label: String,
    pub disabled: bool,
}

/// A settings row whose options are runtime data, so it cannot live in the
/// static `FEATURES` registry; the settings UI appends it like the
/// extension rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicSettingsRow {
    pub id: String,
    pub title: &'static str,
    pub description: &'static str,
    pub options: Vec<DynamicSettingsOption>,
    pub selected: String,
}

pub fn new_thread_default_agent_row(cx: &App) -> DynamicSettingsRow {
    let external_agents = available_external_agents(cx);
    let available_external_ids: Vec<String> = external_agents
        .iter()
        .map(|(agent_id, _display_name)| agent_id.as_ref().to_string())
        .collect();
    let selected_kind = new_thread_button::resolve(
        &new_thread_button::default_kind(cx),
        &available_external_ids,
    );
    DynamicSettingsRow {
        id: NEW_THREAD_DEFAULT_AGENT_ROW_ID.to_string(),
        title: "New Thread Button",
        description: "What the + button in the agent panel creates. Choosing an agent in the + dropdown updates this too.",
        options: new_thread_default_agent_options(&external_agents),
        selected: new_thread_button::kind_option_id(&selected_kind),
    }
}

pub fn set_new_thread_default_agent_option(option_id: &str, cx: &mut App) -> bool {
    let Some(kind) = new_thread_button::kind_from_option_id(option_id) else {
        log::warn!("kizra-fork: unknown new-thread default agent option: {option_id}");
        return false;
    };
    new_thread_button::set_default_kind(&kind, cx)
}

fn new_thread_default_agent_options(
    external_agents: &[(project::agent_server_store::AgentId, String)],
) -> Vec<DynamicSettingsOption> {
    let mut options = vec![
        DynamicSettingsOption {
            id: new_thread_button::kind_option_id(&new_thread_button::NewThreadKind::KizraAgent),
            label: "Kizra Agent".to_string(),
            disabled: false,
        },
        DynamicSettingsOption {
            id: new_thread_button::kind_option_id(&new_thread_button::NewThreadKind::Terminal),
            label: "Terminal".to_string(),
            disabled: false,
        },
    ];
    options.extend(
        external_agents
            .iter()
            .map(|(agent_id, display_name)| DynamicSettingsOption {
                id: new_thread_button::kind_option_id(
                    &new_thread_button::NewThreadKind::External(agent_id.clone()),
                ),
                label: display_name.clone(),
                disabled: false,
            }),
    );
    options
}

fn all_agent_server_stores(
    cx: &App,
) -> Vec<gpui::Entity<project::agent_server_store::AgentServerStore>> {
    let mut stores = Vec::new();
    for window_handle in cx.windows() {
        let Some(multi_workspace) = window_handle.downcast::<workspace::MultiWorkspace>() else {
            continue;
        };
        let Ok(multi_workspace) = multi_workspace.read(cx) else {
            continue;
        };
        let workspace = multi_workspace.workspace().clone();
        stores.push(
            workspace
                .read(cx)
                .project()
                .read(cx)
                .agent_server_store()
                .clone(),
        );
    }
    stores
}

fn available_external_agents(cx: &App) -> Vec<(project::agent_server_store::AgentId, String)> {
    let registry_store = project::AgentRegistryStore::try_global(cx);
    let registry_store_ref = registry_store.as_ref().map(|store| store.read(cx));
    let mut seen_agent_ids: Vec<project::agent_server_store::AgentId> = Vec::new();
    let mut agents: Vec<(project::agent_server_store::AgentId, String)> = Vec::new();
    for agent_server_store in all_agent_server_stores(cx) {
        let store = agent_server_store.read(cx);
        for agent_id in store.external_agents() {
            if seen_agent_ids.contains(agent_id) {
                continue;
            }
            seen_agent_ids.push(agent_id.clone());
            let display_name = store
                .agent_display_name(agent_id)
                .or_else(|| {
                    registry_store_ref
                        .as_ref()
                        .and_then(|registry| registry.agent(agent_id))
                        .map(|agent| agent.name().clone())
                })
                .unwrap_or_else(|| agent_id.0.clone());
            agents.push((agent_id.clone(), display_name.to_string()));
        }
    }
    agents.sort_by(|left, right| left.1.to_lowercase().cmp(&right.1.to_lowercase()));
    agents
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
    // ids now match exactly. Rows with an exact-current fn (nearest-preset
    // panel sizes) no-op only on an exact value match, so selecting the
    // preset nearest to a non-preset value still writes that preset.
    let current = (feature.current)(cx);
    let exact = match feature.exact_current {
        Some(exact_current) => Some(exact_current(cx)),
        None => None,
    };
    if should_noop(current, exact, option_id) {
        return true;
    }
    (feature.set_option)(option_id, cx)
}

/// Whether re-selecting `option_id` is a no-op. `exact` is the row's
/// exact-match current option wrapped twice: `None` = the row has no exact
/// fn (fall back to `current`), `Some(None)` = exact fn ran but the value
/// is not exactly any preset, `Some(Some(id))` = exact preset `id`.
fn should_noop(current: &str, exact: Option<Option<&'static str>>, option_id: &str) -> bool {
    match exact {
        Some(Some(exact_id)) => exact_id == option_id,
        Some(None) => false,
        None => current == option_id,
    }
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
                "app_zoom_enabled",
                "chat_checkpoints_enabled",
                "chat_content_width",
                "chat_copilotignore_enabled",
                "chat_custom_agents_enabled",
                "chat_fork_from_here_enabled",
                "chat_participants_enabled",
                "chat_prompt_files_enabled",
                "chat_skills_dirs_enabled",
                "chat_slash_prompts_enabled",
                "chat_sticky_scroll_enabled",
                "chat_vscode_import_enabled",
                "file_nesting_enabled",
                "fonts_enabled",
                "git_panel_tree_view",
                "git_publish_enabled",
                "markdown_custom_css_enabled",
                "markdown_in_tab_preview_enabled",
                "markdown_preview_parity_enabled",
                "markdown_preview_width",
                "markdown_source_button_side",
                "new_thread_split_button_enabled",
                "permissions_presets_enabled",
                "project_panel_font_size",
                "title_bar_font_size",
                "vscode_extensions_enabled",
                "zoom_scope",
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
        assert!(feature("chat_fork_from_here_enabled").is_some());
        assert!(feature("chat_slash_prompts_enabled").is_some());
        assert!(feature("chat_prompt_files_enabled").is_some());
        assert!(feature("chat_copilotignore_enabled").is_some());
        assert!(feature("chat_skills_dirs_enabled").is_some());
        assert!(feature("chat_vscode_import_enabled").is_some());
        assert!(feature("editor_config_import_enabled").is_some());
        assert!(feature("chat_custom_agents_enabled").is_some());
        assert!(feature("chat_participants_enabled").is_some());
        assert!(feature("chat_checkpoints_enabled").is_some());
        assert!(feature("fonts_enabled").is_some());
        assert!(feature("git_publish_enabled").is_some());
        assert!(feature("file_nesting_enabled").is_some());
        assert!(feature("git_panel_tree_view").is_some());
        assert!(feature("chat_content_width").is_some());
        assert!(feature("markdown_preview_width").is_some());
        assert!(feature("app_zoom_enabled").is_some());
        assert!(feature("project_panel_font_size").is_some());
        assert!(feature("title_bar_font_size").is_some());
        assert!(feature("zoom_scope").is_some());
        assert_eq!(FEATURES.len(), 28);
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
        assert_eq!(
            option_ids(feature("git_panel_tree_view").expect("feature")),
            [("tree", "Tree"), ("list", "List")]
        );
        assert_eq!(
            option_ids(feature("zoom_scope").expect("feature")),
            [("surface", "Surface"), ("global", "Global")]
        );
        for id in ["project_panel_font_size", "title_bar_font_size"] {
            assert_eq!(
                option_ids(feature(id).expect("feature")),
                [
                    ("small12", "Small (12)"),
                    ("default14", "Default (14)"),
                    ("large16", "Large (16)"),
                    ("xl18", "Extra large (18)"),
                ],
                "{id}"
            );
        }
    }

    #[test]
    fn test_nearest_panel_font_size_option() {
        assert_eq!(nearest_panel_font_size_option(12.0), "small12");
        assert_eq!(nearest_panel_font_size_option(13.0), "small12");
        assert_eq!(nearest_panel_font_size_option(13.4), "default14");
        assert_eq!(nearest_panel_font_size_option(14.0), "default14");
        assert_eq!(nearest_panel_font_size_option(15.0), "default14");
        assert_eq!(nearest_panel_font_size_option(16.0), "large16");
        assert_eq!(nearest_panel_font_size_option(17.0), "large16");
        assert_eq!(nearest_panel_font_size_option(18.0), "xl18");
        assert_eq!(nearest_panel_font_size_option(30.0), "xl18");
        assert_eq!(nearest_panel_font_size_option(6.0), "small12");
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
    fn test_should_noop_guard() {
        // Rows without an exact fn: nearest/current decides.
        assert!(should_noop("on", None, "on"));
        assert!(!should_noop("on", None, "off"));
        // Exact fn, exact preset value: only that preset no-ops.
        assert!(should_noop(
            "default14",
            Some(Some("default14")),
            "default14"
        ));
        assert!(!should_noop(
            "default14",
            Some(Some("default14")),
            "large16"
        ));
        // Exact fn, non-preset value (15 -> nearest default14): selecting
        // the nearest preset must still write, not no-op.
        assert!(!should_noop("default14", Some(None), "default14"));
        assert!(!should_noop("default14", Some(None), "large16"));
        // Exact preset lookup itself.
        assert_eq!(panel_font_size_exact_option(14.0), Some("default14"));
        assert_eq!(panel_font_size_exact_option(14.005), Some("default14"));
        assert_eq!(panel_font_size_exact_option(15.0), None);
        assert_eq!(panel_font_size_exact_option(18.0), Some("xl18"));
    }

    #[test]
    fn test_binary_rows_offer_off_on_options() {
        for id in [
            "new_thread_split_button_enabled",
            "chat_sticky_scroll_enabled",
            "chat_fork_from_here_enabled",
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
            "git_publish_enabled",
            "app_zoom_enabled",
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
    fn test_new_thread_default_agent_row_is_dynamic_and_registered() {
        assert_eq!(NEW_THREAD_DEFAULT_AGENT_ROW_ID, "new_thread_default_agent");
        assert!(feature(NEW_THREAD_DEFAULT_AGENT_ROW_ID).is_none());
        let options = new_thread_default_agent_options(&[(
            project::agent_server_store::AgentId::new("acme-agent"),
            "Acme".to_string(),
        )]);
        assert_eq!(
            options
                .iter()
                .map(|option| (option.id.as_str(), option.label.as_str()))
                .collect::<Vec<_>>(),
            [
                ("kizra", "Kizra Agent"),
                ("terminal", "Terminal"),
                ("external:acme-agent", "Acme"),
            ]
        );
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
                "git_panel_tree_view" => "tree",
                "markdown_source_button_side" => "left",
                "chat_content_width" => "centered",
                "markdown_preview_width" => "limited",
                "project_panel_font_size" | "title_bar_font_size" => "small12",
                "zoom_scope" => "surface",
                _ => "off",
            };
            assert_eq!(feature.options[0].id, expected_first, "{}", feature.id);
        }
    }
}
