//! Registry of Kizra additions shown in the Settings window.

use gpui::App;

use crate::{
    chat_participants, chat_sticky, checkpoints, copilotignore, custom_agents, markdown_preview,
    markdown_preview_css, new_thread_button, permissions, prompt_files, skills_dirs, slash_prompts,
    vscode, vscode_import,
};

pub struct SettingsRow {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub enabled: bool,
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
}

const FEATURES: [Feature; 15] = [
    Feature {
        id: "permissions_presets_enabled",
        title: "Permission Presets",
        description: "One-click Ask, Allow All and Autopilot permission presets.",
        is_enabled: permissions::enabled,
        set_enabled: permissions::set_enabled,
    },
    Feature {
        id: "markdown_preview_parity_enabled",
        title: "Markdown Preview Parity",
        description: "Uses VS Code 1.151.1 typography and preview spacing.",
        is_enabled: markdown_preview::enabled,
        set_enabled: markdown_preview::set_enabled,
    },
    Feature {
        id: "markdown_custom_css_enabled",
        title: "Markdown Custom CSS",
        description: "Applies markdown.styles CSS from .vscode/settings.json in trusted workspaces.",
        is_enabled: markdown_preview_css::enabled,
        set_enabled: markdown_preview_css::set_enabled,
    },
    Feature {
        id: "markdown_in_tab_preview_enabled",
        title: "Markdown In-Tab Preview",
        description: "Open Preview replaces the editor tab instead of opening a new tab; Show Source returns.",
        is_enabled: markdown_preview::in_tab_enabled,
        set_enabled: markdown_preview::set_in_tab_enabled,
    },
    Feature {
        id: "vscode_extensions_enabled",
        title: "VS Code Extension Host",
        description: "Run VS Code extensions with Node.js 22 or newer.",
        is_enabled: vscode::enabled,
        set_enabled: vscode::set_enabled,
    },
    Feature {
        id: "new_thread_split_button_enabled",
        title: "New Thread Split Button",
        description: "Plus starts a new Kizra Agent thread; chevron opens the agent menu.",
        is_enabled: new_thread_button::enabled,
        set_enabled: new_thread_button::set_enabled,
    },
    Feature {
        id: "chat_sticky_scroll_enabled",
        title: "Chat Sticky Scroll",
        description: "Pins the current prompt at the top of the chat transcript while you scroll.",
        is_enabled: chat_sticky::enabled,
        set_enabled: chat_sticky::set_enabled,
    },
    Feature {
        id: "chat_slash_prompts_enabled",
        title: "Builtin Slash Prompts",
        description: "Adds /explain, /fix and /tests slash commands that expand into prompts.",
        is_enabled: slash_prompts::enabled,
        set_enabled: slash_prompts::set_enabled,
    },
    Feature {
        id: "chat_prompt_files_enabled",
        title: "Prompt Files",
        description: "Loads .github/prompts/*.prompt.md files as slash commands in trusted workspaces.",
        is_enabled: prompt_files::enabled,
        set_enabled: prompt_files::set_enabled,
    },
    Feature {
        id: "chat_copilotignore_enabled",
        title: "Copilot Ignore",
        description: "Respects .copilotignore in trusted workspaces: blocks agent reads of matching files (terminal access is not blocked).",
        is_enabled: copilotignore::enabled,
        set_enabled: copilotignore::set_enabled,
    },
    Feature {
        id: "chat_skills_dirs_enabled",
        title: "Skills Directory Parity",
        description: "Also loads skills from .github/skills and .copilot/skills in trusted workspaces.",
        is_enabled: skills_dirs::enabled,
        set_enabled: skills_dirs::set_enabled,
    },
    Feature {
        id: "chat_vscode_import_enabled",
        title: "VS Code Session Import",
        description: "Imports VS Code Copilot chat sessions as archived threads.",
        is_enabled: vscode_import::enabled,
        set_enabled: vscode_import::set_enabled,
    },
    Feature {
        id: "chat_custom_agents_enabled",
        title: "Custom Agents",
        description: "Loads .github/agents and .github/chatmodes files as chat profiles in trusted workspaces.",
        is_enabled: custom_agents::enabled,
        set_enabled: custom_agents::set_enabled,
    },
    Feature {
        id: "chat_participants_enabled",
        title: "Chat Participants",
        description: "Adds @workspace and @terminal mentions to chat.",
        is_enabled: chat_participants::enabled,
        set_enabled: chat_participants::set_enabled,
    },
    Feature {
        id: "chat_checkpoints_enabled",
        title: "Per-Request Checkpoints",
        description: "Snapshots workspace files before each chat turn so a turn can be restored.",
        is_enabled: checkpoints::enabled,
        set_enabled: checkpoints::set_enabled,
    },
];

pub fn rows(cx: &App) -> Vec<SettingsRow> {
    FEATURES
        .iter()
        .map(|feature| SettingsRow {
            id: feature.id,
            title: feature.title,
            description: feature.description,
            enabled: (feature.is_enabled)(cx),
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
                "chat_copilotignore_enabled",
                "chat_custom_agents_enabled",
                "chat_participants_enabled",
                "chat_prompt_files_enabled",
                "chat_skills_dirs_enabled",
                "chat_slash_prompts_enabled",
                "chat_sticky_scroll_enabled",
                "chat_vscode_import_enabled",
                "markdown_custom_css_enabled",
                "markdown_in_tab_preview_enabled",
                "markdown_preview_parity_enabled",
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
        assert_eq!(FEATURES.len(), 15);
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
            };
            assert_eq!(
                row.button_text(),
                if enabled { "Disable" } else { "Enable" }
            );
        }
    }
}
