//! Registry of Kizra additions shown in the Settings window.

use gpui::App;

use crate::{markdown_preview, new_thread_button, permissions, vscode};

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

const FEATURES: [Feature; 5] = [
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
        assert!(feature("markdown_in_tab_preview_enabled").is_some());
        assert!(feature("vscode_extensions_enabled").is_some());
        assert!(feature("new_thread_split_button_enabled").is_some());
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
