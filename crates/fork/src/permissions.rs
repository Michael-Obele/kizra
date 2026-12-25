//! Permission presets built on upstream tool permission settings.

use fs::Fs;
use gpui::{App, ReadGlobal};
use settings::{SettingsStore, ToolPermissionMode};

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
    ]
);

/// A one-click tool permission preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionPreset {
    Ask,
    AllowAll,
    Autopilot,
}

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

/// Writes a preset through the settings store, mirroring the permissions UI.
pub fn apply_preset(preset: PermissionPreset, cx: &mut App) {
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

pub fn init(cx: &mut App) {
    cx.on_action(|_: &AskPermissions, cx| apply_preset(PermissionPreset::Ask, cx));
    cx.on_action(|_: &AllowAllPermissions, cx| apply_preset(PermissionPreset::AllowAll, cx));
    cx.on_action(|_: &AutopilotPermissions, cx| apply_preset(PermissionPreset::Autopilot, cx));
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
}
