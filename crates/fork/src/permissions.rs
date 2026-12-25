//! Permission presets built on upstream tool permission settings.

use agent_settings::AgentSettings;
use fs::Fs;
use gpui::{Action, App, ReadGlobal};
use settings::{Settings, SettingsStore, ToolPermissionMode};
use ui::{ContextMenu, PopoverMenu, Tooltip, prelude::*};

const FORK_CONFIG_FILE: &str = "kizra-fork.json";
const PRESETS_ENABLED_KEY: &str = "permissions_presets_enabled";

const AUTOPILOT_EDIT_TOOLS: [&str; 5] = [
    "edit_file",
    "write_file",
    "copy_path",
    "move_path",
    "create_directory",
];

gpui::actions!(
    kizra_permissions,
    [
        /// Ask before every unmatched tool call (pattern rules still apply).
        AskPermissions,
        /// Allow all tool calls without confirmation.
        AllowAllPermissions,
        /// Allow file edits automatically; deletions and terminal commands still prompt.
        AutopilotPermissions,
        /// Turn off Kizra permission presets.
        DisablePermissionPresets,
        /// Turn on Kizra permission presets.
        EnablePermissionPresets,
    ]
);

/// A one-click tool permission preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionPreset {
    Ask,
    AllowAll,
    Autopilot,
    /// Settings do not match any one-click preset (e.g. an explicit Deny).
    Custom,
}

struct PresetsEnabled(bool);

impl gpui::Global for PresetsEnabled {}

impl PermissionPreset {
    /// Global default applied when no per-tool or pattern rule matches.
    pub fn global_default(self) -> ToolPermissionMode {
        match self {
            Self::Ask | Self::Autopilot | Self::Custom => ToolPermissionMode::Confirm,
            Self::AllowAll => ToolPermissionMode::Allow,
        }
    }

    /// Per-tool default overrides for this preset.
    pub fn tool_modes(self) -> Vec<(&'static str, ToolPermissionMode)> {
        match self {
            Self::Ask | Self::AllowAll | Self::Custom => Vec::new(),
            Self::Autopilot => AUTOPILOT_EDIT_TOOLS
                .iter()
                .map(|tool| (*tool, ToolPermissionMode::Allow))
                .collect(),
        }
    }
}

/// Derives the active preset from compiled tool permission settings.
pub fn current_preset(
    global: ToolPermissionMode,
    owned_allows: usize,
    owned_total: usize,
) -> PermissionPreset {
    if global == ToolPermissionMode::Deny {
        return PermissionPreset::Custom;
    }
    if global == ToolPermissionMode::Allow {
        return PermissionPreset::AllowAll;
    }
    if owned_total > 0 && owned_allows == owned_total {
        return PermissionPreset::Autopilot;
    }
    PermissionPreset::Ask
}

/// Short label for the active preset in the composer toolbar.
pub fn preset_label(preset: PermissionPreset) -> &'static str {
    match preset {
        PermissionPreset::Ask => "Default permissions",
        PermissionPreset::AllowAll => "Allow all",
        PermissionPreset::Autopilot => "Autopilot",
        PermissionPreset::Custom => "Custom permissions",
    }
}

/// Returns the default to write for `tool_id`, or `None` to clear it.
fn resolve_tool_default(
    preset: PermissionPreset,
    tool_id: &str,
    current: Option<ToolPermissionMode>,
) -> Option<ToolPermissionMode> {
    let owned = AUTOPILOT_EDIT_TOOLS.contains(&tool_id);
    match (preset, owned) {
        // Ask undoes preset-set values but never an explicit Deny.
        (PermissionPreset::Ask, true) => match current {
            Some(ToolPermissionMode::Deny) => current,
            _ => None,
        },
        (PermissionPreset::Autopilot, true) => {
            // An explicit Deny stays a Deny; every other tool gets Allow.
            if current == Some(ToolPermissionMode::Deny) {
                current
            } else {
                Some(ToolPermissionMode::Allow)
            }
        }
        _ => current,
    }
}

/// Whether Kizra permission presets are enabled.
pub fn presets_enabled(cx: &App) -> bool {
    cx.global::<PresetsEnabled>().0
}

/// Writes a preset through the settings store, mirroring the permissions UI.
pub fn apply_preset(preset: PermissionPreset, cx: &mut App) {
    // Disabled presets are a no-op; handlers stay registered so re-enabling is
    // one command palette action away.
    if !presets_enabled(cx) {
        return;
    }

    let global_default = preset.global_default();

    SettingsStore::global(cx).update_settings_file(<dyn Fs>::global(cx), move |settings, _| {
        let agent = settings.agent.get_or_insert_default();
        {
            let permissions = agent.tool_permissions.get_or_insert_default();
            // An explicit global Deny is only replaced by the preset whose
            // whole point is allowing everything; Ask/Autopilot keep it.
            let keep_deny = preset != PermissionPreset::AllowAll
                && permissions.default == Some(ToolPermissionMode::Deny);
            if !keep_deny {
                permissions.default = Some(global_default);
            }
        }
        for tool_id in AUTOPILOT_EDIT_TOOLS {
            let current = agent
                .tool_permissions
                .as_ref()
                .and_then(|permissions| permissions.tools.get(tool_id))
                .and_then(|rules| rules.default);
            match resolve_tool_default(preset, tool_id, current) {
                Some(mode) => agent.set_tool_default_permission(tool_id, mode),
                None => {
                    if let Some(rules) = agent
                        .tool_permissions
                        .as_mut()
                        .and_then(|permissions| permissions.tools.get_mut(tool_id))
                    {
                        rules.default = None;
                    }
                }
            }
        }
    });
}

/// Renders the composer toolbar button showing the active permission preset.
pub fn permissions_button(cx: &App) -> impl IntoElement {
    let permissions = &AgentSettings::get_global(cx).tool_permissions;
    let owned_allows = AUTOPILOT_EDIT_TOOLS
        .iter()
        .filter(|tool| {
            permissions.tools.get(**tool).and_then(|rules| rules.default)
                == Some(ToolPermissionMode::Allow)
        })
        .count();
    let enabled = presets_enabled(cx);
    let preset = current_preset(
        permissions.default,
        owned_allows,
        AUTOPILOT_EDIT_TOOLS.len(),
    );
    let label = if enabled {
        preset_label(preset)
    } else {
        "Presets off"
    };
    // Shield matches the permissions affordance other editors use here.
    let icon = IconName::Shield;
    let trigger = Button::new("kizra-permissions-button", label)
        .start_icon(Icon::new(icon).size(IconSize::Small))
        .end_icon(Icon::new(IconName::ChevronDown).size(IconSize::Small))
        .size(ButtonSize::Compact)
        .style(ButtonStyle::Subtle)
        .label_size(LabelSize::Small)
        .aria_label(format!("Permissions: {label}"));

    PopoverMenu::new("kizra-permissions-menu")
        .trigger_with_tooltip(trigger, Tooltip::text("Permissions"))
        .anchor(gpui::Anchor::BottomRight)
        .offset(gpui::point(px(0.), px(-2.)))
        .menu(move |window, cx| {
            Some(ContextMenu::build(window, cx, |menu, _, _| {
                let mut menu = menu.toggleable_entry_disabled_when(
                    "Default permissions",
                    enabled && preset == PermissionPreset::Ask,
                    !enabled,
                    IconPosition::End,
                    Some(Box::new(AskPermissions)),
                    |window, cx| window.dispatch_action(AskPermissions.boxed_clone(), cx),
                );
                menu = menu.toggleable_entry_disabled_when(
                    "Allow all",
                    enabled && preset == PermissionPreset::AllowAll,
                    !enabled,
                    IconPosition::End,
                    Some(Box::new(AllowAllPermissions)),
                    |window, cx| window.dispatch_action(AllowAllPermissions.boxed_clone(), cx),
                );
                menu = menu.toggleable_entry_disabled_when(
                    "Autopilot (Preview)",
                    enabled && preset == PermissionPreset::Autopilot,
                    !enabled,
                    IconPosition::End,
                    Some(Box::new(AutopilotPermissions)),
                    |window, cx| window.dispatch_action(AutopilotPermissions.boxed_clone(), cx),
                );
                menu = menu.separator();
                let menu = if enabled {
                    menu.entry(
                        "Disable permission presets",
                        Some(Box::new(DisablePermissionPresets)),
                        |window, cx| {
                            window.dispatch_action(DisablePermissionPresets.boxed_clone(), cx)
                        },
                    )
                } else {
                    menu.entry(
                        "Enable permission presets",
                        Some(Box::new(EnablePermissionPresets)),
                        |window, cx| {
                            window.dispatch_action(EnablePermissionPresets.boxed_clone(), cx)
                        },
                    )
                };
                menu.entry("Tool permissions settings…", None, |window, cx| {
                    window.dispatch_action(
                        Box::new(zed_actions::OpenSettingsAt {
                            path: "agent.tool_permissions".to_string(),
                            target: None,
                        }),
                        cx,
                    );
                })
            }))
        })
}

fn config_file_path() -> std::path::PathBuf {
    paths::config_dir().join(FORK_CONFIG_FILE)
}

fn merge_presets_enabled(existing: &str, enabled: bool) -> Option<String> {
    let mut object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(existing).ok()?;
    object.insert(
        PRESETS_ENABLED_KEY.to_string(),
        serde_json::Value::Bool(enabled),
    );
    serde_json::to_string_pretty(&object).ok()
}

fn parse_presets_enabled(contents: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(contents) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: {error}");
            return false;
        }
    };
    let object = match value.as_object() {
        Some(object) => object,
        None => {
            log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: expected a JSON object");
            return false;
        }
    };
    match object.get(PRESETS_ENABLED_KEY) {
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

fn load_presets_enabled() -> bool {
    let path = config_file_path();
    match std::fs::read_to_string(&path) {
        Ok(contents) => parse_presets_enabled(&contents),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => {
            log::warn!("kizra-fork: failed to read {}: {error}", path.display());
            false
        }
    }
}

fn save_presets_enabled(enabled: bool) -> bool {
    let path = config_file_path();
    if let Err(error) = std::fs::create_dir_all(paths::config_dir()) {
        log::warn!("kizra-fork: failed to create config dir: {error}");
        return false;
    }
    let existing = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "{}".to_string(),
        Err(error) => {
            log::warn!("kizra-fork: failed to read {}: {error}", path.display());
            return false;
        }
    };
    let contents = match merge_presets_enabled(&existing, enabled) {
        Some(contents) => contents,
        None => {
            log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}, replacing it");
            match merge_presets_enabled("{}", enabled) {
                Some(contents) => contents,
                None => return false,
            }
        }
    };
    // Rename over the target so a crash mid-write cannot leave a truncated config.
    let tmp_path = path.with_file_name(format!("{FORK_CONFIG_FILE}.tmp"));
    if let Err(error) = std::fs::write(&tmp_path, contents) {
        log::warn!(
            "kizra-fork: failed to write {}: {error}",
            tmp_path.display()
        );
        return false;
    }
    if let Err(error) = std::fs::rename(&tmp_path, &path) {
        log::warn!(
            "kizra-fork: failed to rename {} to {}: {error}",
            tmp_path.display(),
            path.display()
        );
        return false;
    }
    true
}

fn set_presets_enabled(enabled: bool, cx: &mut App) {
    if save_presets_enabled(enabled) {
        cx.global_mut::<PresetsEnabled>().0 = enabled;
        cx.refresh_windows();
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(PresetsEnabled(load_presets_enabled()));
    cx.on_action(|_: &AskPermissions, cx| apply_preset(PermissionPreset::Ask, cx));
    cx.on_action(|_: &AllowAllPermissions, cx| apply_preset(PermissionPreset::AllowAll, cx));
    cx.on_action(|_: &AutopilotPermissions, cx| apply_preset(PermissionPreset::Autopilot, cx));
    cx.on_action(|_: &DisablePermissionPresets, cx| set_presets_enabled(false, cx));
    cx.on_action(|_: &EnablePermissionPresets, cx| set_presets_enabled(true, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_current_preset_global_allow_wins() {
        let total = AUTOPILOT_EDIT_TOOLS.len();
        assert_eq!(
            current_preset(ToolPermissionMode::Allow, 0, total),
            PermissionPreset::AllowAll
        );
        assert_eq!(
            current_preset(ToolPermissionMode::Allow, total, total),
            PermissionPreset::AllowAll
        );
    }

    #[test]
    fn test_current_preset_global_deny_is_custom() {
        let total = AUTOPILOT_EDIT_TOOLS.len();
        assert_eq!(
            current_preset(ToolPermissionMode::Deny, total, total),
            PermissionPreset::Custom
        );
        assert_eq!(
            current_preset(ToolPermissionMode::Deny, 0, total),
            PermissionPreset::Custom
        );
    }
    fn test_current_preset_all_owned_allows_is_autopilot() {
        let total = AUTOPILOT_EDIT_TOOLS.len();
        assert_eq!(
            current_preset(ToolPermissionMode::Confirm, total, total),
            PermissionPreset::Autopilot
        );
    }

    #[test]
    fn test_current_preset_partial_or_zero_owned_is_ask() {
        let total = AUTOPILOT_EDIT_TOOLS.len();
        assert_eq!(
            current_preset(ToolPermissionMode::Confirm, total - 1, total),
            PermissionPreset::Ask
        );
        assert_eq!(
            current_preset(ToolPermissionMode::Confirm, 0, 0),
            PermissionPreset::Ask
        );
    }

    #[test]
    fn test_preset_label_strings() {
        assert_eq!(preset_label(PermissionPreset::Ask), "Default permissions");
        assert_eq!(preset_label(PermissionPreset::AllowAll), "Allow all");
        assert_eq!(preset_label(PermissionPreset::Autopilot), "Autopilot");
    }

    #[test]
    fn test_ask_preset_restores_confirm_default() {
        assert_eq!(
            PermissionPreset::Ask.global_default(),
            ToolPermissionMode::Confirm
        );
        assert!(PermissionPreset::Ask.tool_modes().is_empty());
    }

    #[test]
    fn test_allow_all_preset_allows_globally() {
        assert_eq!(
            PermissionPreset::AllowAll.global_default(),
            ToolPermissionMode::Allow
        );
        assert!(PermissionPreset::AllowAll.tool_modes().is_empty());
    }

    #[test]
    fn test_autopilot_allows_file_edits_and_keeps_deletions_and_terminal_confirm() {
        assert_eq!(
            PermissionPreset::Autopilot.global_default(),
            ToolPermissionMode::Confirm
        );
        let modes = PermissionPreset::Autopilot.tool_modes();
        assert_eq!(modes.len(), AUTOPILOT_EDIT_TOOLS.len());
        for tool in AUTOPILOT_EDIT_TOOLS {
            assert!(
                modes.contains(&(tool, ToolPermissionMode::Allow)),
                "{tool} should be allowed by Autopilot"
            );
        }
        for tool in ["delete_path", "terminal"] {
            assert!(
                !modes.iter().any(|(id, _)| *id == tool),
                "{tool} must inherit the global Confirm default"
            );
        }
    }

    #[test]
    fn test_deny_on_untouched_tool_is_preserved_by_all_presets() {
        for preset in [
            PermissionPreset::Ask,
            PermissionPreset::AllowAll,
            PermissionPreset::Autopilot,
        ] {
            assert_eq!(
                resolve_tool_default(preset, "terminal", Some(ToolPermissionMode::Deny)),
                Some(ToolPermissionMode::Deny)
            );
        }
    }

    #[test]
    fn test_ask_clears_owned_tools_only() {
        for tool in AUTOPILOT_EDIT_TOOLS {
            assert_eq!(
                resolve_tool_default(PermissionPreset::Ask, tool, Some(ToolPermissionMode::Allow)),
                None
            );
            assert_eq!(
                resolve_tool_default(PermissionPreset::Ask, tool, Some(ToolPermissionMode::Deny)),
                Some(ToolPermissionMode::Deny),
                "Ask must not clear an explicit Deny on {tool}"
            );
        }
        for current in [
            None,
            Some(ToolPermissionMode::Allow),
            Some(ToolPermissionMode::Confirm),
            Some(ToolPermissionMode::Deny),
        ] {
            assert_eq!(
                resolve_tool_default(PermissionPreset::Ask, "terminal", current),
                current
            );
        }
    }

    #[test]
    fn test_autopilot_preserves_explicit_deny_on_owned_tool() {
        for tool in AUTOPILOT_EDIT_TOOLS {
            assert_eq!(
                resolve_tool_default(
                    PermissionPreset::Autopilot,
                    tool,
                    Some(ToolPermissionMode::Deny)
                ),
                Some(ToolPermissionMode::Deny)
            );
            for current in [
                None,
                Some(ToolPermissionMode::Allow),
                Some(ToolPermissionMode::Confirm),
            ] {
                assert_eq!(
                    resolve_tool_default(PermissionPreset::Autopilot, tool, current),
                    Some(ToolPermissionMode::Allow)
                );
            }
        }
    }

    #[test]
    fn test_allow_all_leaves_per_tool_defaults_untouched() {
        for tool in AUTOPILOT_EDIT_TOOLS
            .iter()
            .copied()
            .chain(std::iter::once("terminal"))
        {
            for current in [
                None,
                Some(ToolPermissionMode::Allow),
                Some(ToolPermissionMode::Confirm),
                Some(ToolPermissionMode::Deny),
            ] {
                assert_eq!(
                    resolve_tool_default(PermissionPreset::AllowAll, tool, current),
                    current
                );
            }
        }
    }

    #[test]
    fn test_merge_presets_enabled_preserves_other_keys() {
        let merged = merge_presets_enabled(
            r#"{"other": 42, "permissions_presets_enabled": true}"#,
            false,
        )
        .expect("valid JSON merges");
        let value: serde_json::Value = serde_json::from_str(&merged).expect("merged JSON");
        assert_eq!(value["other"], 42);
        assert_eq!(value[PRESETS_ENABLED_KEY], false);
        assert!(merge_presets_enabled("not json", false).is_none());
    }

    #[test]
    fn test_presets_enabled_defaults_on_for_missing_key_and_fails_closed_on_invalid_json() {
        assert!(parse_presets_enabled("{}"));
        assert!(!parse_presets_enabled("not json"));
        assert!(!parse_presets_enabled("[]"));
        assert!(!parse_presets_enabled(
            r#"{"permissions_presets_enabled": "false"}"#
        ));
        for enabled in [true, false] {
            let contents = merge_presets_enabled("{}", enabled).expect("valid JSON");
            assert_eq!(parse_presets_enabled(&contents), enabled);
        }
    }
}
