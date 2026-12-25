//! Permission presets built on upstream tool permission settings.

use fs::Fs;
use gpui::App;
use settings::{SettingsStore, ToolPermissionMode};

const FORK_CONFIG_FILE: &str = "kizra-fork.json";
const PRESETS_ENABLED_KEY: &str = "permissions_presets_enabled";

const FILE_OPERATION_TOOLS: [&str; 6] = [
    "edit_file",
    "write_file",
    "delete_path",
    "copy_path",
    "move_path",
    "create_directory",
];

gpui::actions!(
    kizra_permissions,
    [
        /// Ask before every unmatched tool call (upstream default permissions).
        AskPermissions,
        /// Allow all tool calls without confirmation.
        AllowAllPermissions,
        /// Allow file edits automatically; keep terminal commands on confirm.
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
}

struct PresetsEnabled(bool);

impl gpui::Global for PresetsEnabled {}

impl PermissionPreset {
    /// Global default applied when no per-tool or pattern rule matches.
    pub fn global_default(self) -> ToolPermissionMode {
        match self {
            Self::Ask | Self::Autopilot => ToolPermissionMode::Confirm,
            Self::AllowAll => ToolPermissionMode::Allow,
        }
    }

    /// Per-tool default overrides for this preset.
    pub fn tool_modes(self) -> Vec<(&'static str, ToolPermissionMode)> {
        match self {
            Self::Ask | Self::AllowAll => Vec::new(),
            Self::Autopilot => FILE_OPERATION_TOOLS
                .iter()
                .map(|tool| (*tool, ToolPermissionMode::Allow))
                .collect(),
        }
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

    let tool_modes = preset.tool_modes();
    let global_default = preset.global_default();

    SettingsStore::global(cx).update_settings_file(<dyn Fs>::global(cx), move |settings, _| {
        let agent = settings.agent.get_or_insert_default();
        let permissions = agent.tool_permissions.get_or_insert_default();
        permissions.default = Some(global_default);
        // Presets replace earlier per-tool defaults so stale modes cannot leak
        // across presets; regex pattern rules stay untouched.
        for rules in permissions.tools.values_mut() {
            rules.default = None;
        }
        for (tool_id, mode) in tool_modes {
            agent.set_tool_default_permission(tool_id, mode);
        }
    });
}

fn config_file_path() -> std::path::PathBuf {
    paths::config_dir().join(FORK_CONFIG_FILE)
}

fn serialize_presets_enabled(enabled: bool) -> String {
    format!(r#"{{"{PRESETS_ENABLED_KEY}": {enabled}}}"#)
}

fn parse_presets_enabled(contents: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(contents) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("kizra-fork: invalid {FORK_CONFIG_FILE}: {error}");
            return true;
        }
    };
    match value
        .get(PRESETS_ENABLED_KEY)
        .and_then(serde_json::Value::as_bool)
    {
        Some(enabled) => enabled,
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
            true
        }
    }
}

fn save_presets_enabled(enabled: bool) {
    let path = config_file_path();
    if let Err(error) = std::fs::create_dir_all(paths::config_dir()) {
        log::warn!("kizra-fork: failed to create config dir: {error}");
        return;
    }
    if let Err(error) = std::fs::write(&path, serialize_presets_enabled(enabled)) {
        log::warn!("kizra-fork: failed to write {}: {error}", path.display());
    }
}

fn set_presets_enabled(enabled: bool, cx: &mut App) {
    save_presets_enabled(enabled);
    cx.global_mut::<PresetsEnabled>().0 = enabled;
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
    fn test_ask_preset_restores_upstream_defaults() {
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
    fn test_autopilot_allows_file_operations_and_keeps_terminal_confirm() {
        assert_eq!(
            PermissionPreset::Autopilot.global_default(),
            ToolPermissionMode::Confirm
        );
        let modes = PermissionPreset::Autopilot.tool_modes();
        assert_eq!(modes.len(), FILE_OPERATION_TOOLS.len());
        for tool in FILE_OPERATION_TOOLS {
            assert!(
                modes.contains(&(tool, ToolPermissionMode::Allow)),
                "{tool} should be allowed by Autopilot"
            );
        }
        assert!(
            !modes.iter().any(|(tool, _)| *tool == "terminal"),
            "terminal must inherit the global Confirm default"
        );
    }

    #[test]
    fn test_presets_enabled_flag_round_trip() {
        assert_eq!(
            serialize_presets_enabled(true),
            r#"{"permissions_presets_enabled": true}"#
        );
        for enabled in [true, false] {
            assert_eq!(
                parse_presets_enabled(&serialize_presets_enabled(enabled)),
                enabled
            );
        }
    }

    #[test]
    fn test_presets_enabled_defaults_on_for_missing_key_or_invalid_json() {
        assert!(parse_presets_enabled("{}"));
        assert!(parse_presets_enabled("not json"));
        assert!(parse_presets_enabled(
            r#"{"permissions_presets_enabled": "false"}"#
        ));
    }
}
