//! Import a Zed installation's user config into Kizra.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use fs::{CopyOptions, Fs};
use futures::StreamExt as _;
use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, Render, TaskExt, WeakEntity,
    Window,
};
use notifications::status_toast::StatusToast;
use ui::{
    Button, ButtonStyle, ChoiceCard, Color, Icon, IconName, IconSize, Label, Modal, ModalFooter,
    ModalHeader, Section, prelude::*,
};
use workspace::{ModalView, Workspace};

use crate::config;

const ENABLED_KEY: &str = "editor_config_import_enabled";
const EXCLUDED_ENTRIES: &[&str] = &[
    ".ds_store",
    ".git",
    "cache",
    "caches",
    "db",
    "extensions",
    "keymap_backup.json",
    "kizra-fork.json",
    "kizra-fork.json.corrupt",
    "log",
    "logs",
    "node_modules",
    "remote_extensions",
    "settings_backup.json",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZedConfigSource {
    Stable,
    Nightly,
}

impl std::fmt::Display for ZedConfigSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stable => formatter.write_str("Zed Stable"),
            Self::Nightly => formatter.write_str("Zed Nightly"),
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum ConfigGroup {
    Settings,
    Keybindings,
    Themes,
    Snippets,
    TasksAndDebug,
    PromptsAndInstructions,
    Other,
}

impl ConfigGroup {
    const ALL: [Self; 7] = [
        Self::Settings,
        Self::Keybindings,
        Self::Themes,
        Self::Snippets,
        Self::TasksAndDebug,
        Self::PromptsAndInstructions,
        Self::Other,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Settings => "Settings and MCP servers",
            Self::Keybindings => "Keybindings",
            Self::Themes => "Themes",
            Self::Snippets => "Snippets",
            Self::TasksAndDebug => "Tasks and debug settings",
            Self::PromptsAndInstructions => "Prompts and agent instructions",
            Self::Other => "Other user config",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Keybindings => "keybindings",
            Self::Themes => "themes",
            Self::Snippets => "snippets",
            Self::TasksAndDebug => "tasks-debug",
            Self::PromptsAndInstructions => "prompts-instructions",
            Self::Other => "other",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Settings => "settings.json and global_settings.json",
            Self::Keybindings => "keymap.json",
            Self::Themes => "themes/",
            Self::Snippets => "snippets/",
            Self::TasksAndDebug => "tasks.json and debug.json",
            Self::PromptsAndInstructions => "AGENTS.md, prompts/, and prompt_overrides/",
            Self::Other => "All other user config files and folders",
        }
    }
}

struct ConfigImportEnabledGlobal(bool);

impl gpui::Global for ConfigImportEnabledGlobal {}

pub fn init(cx: &mut App) {
    cx.set_global(ConfigImportEnabledGlobal(config::load_bool(ENABLED_KEY)));
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {ENABLED_KEY}");
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<ConfigImportEnabledGlobal>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<ConfigImportEnabledGlobal>()
        .is_none_or(|enabled| enabled.0)
}

pub fn source_config_dirs(source: ZedConfigSource) -> Vec<PathBuf> {
    let config_base = if cfg!(target_os = "macos") {
        paths::home_dir().join("Library/Application Support")
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| paths::home_dir().join("AppData/Roaming"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| paths::home_dir().join(".config"))
    };

    let names: &[&str] = match (
        cfg!(target_os = "macos"),
        cfg!(target_os = "windows"),
        source,
    ) {
        (true, _, ZedConfigSource::Stable) | (_, true, ZedConfigSource::Stable) => &["Zed"],
        (true, _, ZedConfigSource::Nightly) | (_, true, ZedConfigSource::Nightly) => {
            &["Zed-Nightly", "Zed Nightly"]
        }
        (_, _, ZedConfigSource::Stable) => &["zed", "Zed"],
        (_, _, ZedConfigSource::Nightly) => &["zed-nightly", "Zed-Nightly"],
    };

    names.iter().map(|name| config_base.join(name)).collect()
}

pub async fn find_source_config_dir(source: ZedConfigSource, fs: &dyn Fs) -> Option<PathBuf> {
    for path in source_config_dirs(source) {
        if fs.is_dir(&path).await {
            match fs.is_symlink(&path).await {
                Ok(false) => return Some(path),
                Ok(true) => {}
                Err(error) => log::warn!(
                    "kizra-fork: could not inspect config path {}: {error}",
                    path.display()
                ),
            }
        }
    }
    None
}

pub fn open_import_modal(
    workspace: &mut Workspace,
    source: ZedConfigSource,
    source_dir: PathBuf,
    fs: Arc<dyn Fs>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let workspace_handle = workspace.weak_handle();
    workspace.toggle_modal(window, cx, move |_, cx| {
        ConfigImportModal::new(workspace_handle, source, source_dir, fs, cx)
    });
}

async fn copy_user_config(
    fs: &dyn Fs,
    source: &Path,
    selected_groups: &HashSet<ConfigGroup>,
) -> anyhow::Result<usize> {
    let destination = paths::config_dir();
    anyhow::ensure!(
        source != destination.as_path(),
        "source and destination config paths match"
    );
    anyhow::ensure!(
        fs.is_dir(source).await,
        "source config directory is missing"
    );
    anyhow::ensure!(
        !fs.is_symlink(source).await?,
        "source config directory is a symlink"
    );
    fs.create_dir(destination).await?;

    let mut copied_files = 0;
    let mut entries = fs.read_dir(source).await?;
    while let Some(entry) = entries.next().await {
        let entry = entry?;
        let Some(name) = entry.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if should_skip_entry(name) || fs.is_symlink(&entry).await? {
            continue;
        }
        if !selected_groups.contains(&config_group(name)) {
            continue;
        }

        let destination_entry = destination.join(name);
        if fs.is_dir(&entry).await {
            copy_config_directory(fs, &entry, &destination_entry, &mut copied_files).await?;
        } else if fs.is_file(&entry).await {
            copy_config_file(fs, &entry, &destination_entry).await?;
            copied_files += 1;
        }
    }

    Ok(copied_files)
}

async fn copy_config_directory(
    fs: &dyn Fs,
    source: &Path,
    destination: &Path,
    copied_files: &mut usize,
) -> anyhow::Result<()> {
    let mut pending = vec![(source.to_path_buf(), destination.to_path_buf())];
    while let Some((source_dir, destination_dir)) = pending.pop() {
        fs.create_dir(&destination_dir).await?;
        let mut entries = fs.read_dir(&source_dir).await?;
        while let Some(entry) = entries.next().await {
            let entry = entry?;
            let Some(name) = entry.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if should_skip_entry(name) || fs.is_symlink(&entry).await? {
                continue;
            }

            let destination_entry = destination_dir.join(name);
            if fs.is_dir(&entry).await {
                pending.push((entry, destination_entry));
            } else if fs.is_file(&entry).await {
                copy_config_file(fs, &entry, &destination_entry).await?;
                *copied_files += 1;
            }
        }
    }
    Ok(())
}

async fn copy_config_file(fs: &dyn Fs, source: &Path, destination: &Path) -> anyhow::Result<()> {
    fs.copy_file(
        source,
        destination,
        CopyOptions {
            overwrite: true,
            ignore_if_exists: false,
        },
    )
    .await?;
    Ok(())
}

fn config_group(name: &str) -> ConfigGroup {
    match name.to_ascii_lowercase().as_str() {
        "settings.json" | "global_settings.json" => ConfigGroup::Settings,
        "keymap.json" => ConfigGroup::Keybindings,
        "themes" => ConfigGroup::Themes,
        "snippets" => ConfigGroup::Snippets,
        "tasks.json" | "debug.json" => ConfigGroup::TasksAndDebug,
        "agents.md" | "prompts" | "prompt_overrides" => ConfigGroup::PromptsAndInstructions,
        _ => ConfigGroup::Other,
    }
}

fn should_skip_entry(name: &str) -> bool {
    EXCLUDED_ENTRIES
        .iter()
        .any(|excluded| name.eq_ignore_ascii_case(excluded))
}

struct ConfigImportModal {
    focus_handle: FocusHandle,
    workspace: WeakEntity<Workspace>,
    source: ZedConfigSource,
    source_dir: PathBuf,
    fs: Arc<dyn Fs>,
    selected_groups: HashSet<ConfigGroup>,
    is_importing: bool,
}

impl ConfigImportModal {
    fn new(
        workspace: WeakEntity<Workspace>,
        source: ZedConfigSource,
        source_dir: PathBuf,
        fs: Arc<dyn Fs>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            workspace,
            source,
            source_dir,
            fs,
            selected_groups: ConfigGroup::ALL.into_iter().collect(),
            is_importing: false,
        }
    }

    fn toggle_group(&mut self, group: ConfigGroup, cx: &mut Context<Self>) {
        if self.is_importing {
            return;
        }
        if !self.selected_groups.remove(&group) {
            self.selected_groups.insert(group);
        }
        cx.notify();
    }

    fn toggle_all(&mut self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_importing {
            return;
        }
        if self.selected_groups.len() == ConfigGroup::ALL.len() {
            self.selected_groups.clear();
        } else {
            self.selected_groups = ConfigGroup::ALL.into_iter().collect();
        }
        cx.notify();
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_importing {
            cx.emit(DismissEvent);
        }
    }

    fn cancel_click(&mut self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_importing {
            cx.emit(DismissEvent);
        }
    }

    fn import_selected(&mut self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_importing || self.selected_groups.is_empty() {
            return;
        }

        self.is_importing = true;
        let fs = self.fs.clone();
        let source_dir = self.source_dir.clone();
        let selected_groups = self.selected_groups.clone();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = copy_user_config(fs.as_ref(), &source_dir, &selected_groups).await;
            this.update(cx, |this, cx| {
                this.is_importing = false;
                match result {
                    Ok(copied_files) => {
                        this.show_toast(
                            format!("Imported {copied_files} config files from {}.", this.source),
                            false,
                            cx,
                        );
                        cx.emit(DismissEvent);
                    }
                    Err(error) => {
                        log::error!(
                            "kizra-fork: failed to import {} config: {error:#}",
                            this.source
                        );
                        this.show_toast(
                            format!(
                                "Could not import {} config. See log for details.",
                                this.source
                            ),
                            true,
                            cx,
                        );
                        cx.notify();
                    }
                }
            })
        })
        .detach_and_log_err(cx);
    }

    fn show_toast(&self, message: String, is_error: bool, cx: &mut Context<Self>) {
        let toast = StatusToast::new(message, cx, |this, _| {
            this.icon(
                Icon::new(if is_error {
                    IconName::Close
                } else {
                    IconName::Check
                })
                .size(IconSize::Small)
                .color(if is_error {
                    Color::Error
                } else {
                    Color::Success
                }),
            )
            .dismiss_button(true)
        });
        if let Err(error) = self
            .workspace
            .update(cx, |workspace, cx| workspace.toggle_status_toast(toast, cx))
        {
            log::warn!("kizra-fork: could not show config import toast: {error}");
        }
    }
}

impl EventEmitter<DismissEvent> for ConfigImportModal {}
impl ModalView for ConfigImportModal {}

impl Focusable for ConfigImportModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ConfigImportModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let all_selected = self.selected_groups.len() == ConfigGroup::ALL.len();
        let select_all = ChoiceCard::checkbox(
            "config-import-all",
            "Select all config groups",
            all_selected,
        )
        .description("Import every eligible user config file and folder")
        .on_click(cx.listener(Self::toggle_all));
        let group_rows = ConfigGroup::ALL.into_iter().map(|group| {
            ChoiceCard::checkbox(
                ("config-import-group", group.id()),
                group.label(),
                self.selected_groups.contains(&group),
            )
            .description(group.description())
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(group, cx)))
        });

        v_flex()
            .id("zed-config-import-modal")
            .w(rems(34.))
            .elevation_3(cx)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .child(
                Modal::new("zed-config-import", None)
                    .header(
                        ModalHeader::new()
                            .headline(format!("Import {} Configuration", self.source))
                            .description(format!(
                                "Choose what to copy from {}. Selected files can replace matching Kizra files when you import.",
                                self.source_dir.display()
                            ))
                            .show_dismiss_button(true),
                    )
                    .section(Section::new().child(
                        v_flex()
                            .gap_1()
                            .child(select_all)
                            .children(group_rows),
                    ))
                    .footer(ModalFooter::new().end_slot(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("config-import-cancel", "Cancel")
                                    .disabled(self.is_importing)
                                    .on_click(cx.listener(Self::cancel_click)),
                            )
                            .child(
                                Button::new("config-import-confirm", "Import selected")
                                    .style(ButtonStyle::Filled)
                                    .disabled(self.is_importing || self.selected_groups.is_empty())
                                    .on_click(cx.listener(Self::import_selected)),
                            ),
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_import_groups_cover_known_config_and_other_files() {
        assert_eq!(config_group("settings.json"), ConfigGroup::Settings);
        assert_eq!(config_group("global_settings.json"), ConfigGroup::Settings);
        assert_eq!(config_group("keymap.json"), ConfigGroup::Keybindings);
        assert_eq!(config_group("themes"), ConfigGroup::Themes);
        assert_eq!(config_group("snippets"), ConfigGroup::Snippets);
        assert_eq!(config_group("tasks.json"), ConfigGroup::TasksAndDebug);
        assert_eq!(
            config_group("AGENTS.md"),
            ConfigGroup::PromptsAndInstructions
        );
        assert_eq!(config_group("custom.json"), ConfigGroup::Other);
    }

    #[test]
    fn stable_and_nightly_config_candidates_are_distinct() {
        let stable = source_config_dirs(ZedConfigSource::Stable);
        let nightly = source_config_dirs(ZedConfigSource::Nightly);

        assert!(!stable.is_empty());
        assert!(!nightly.is_empty());
        assert!(stable.iter().all(|path| !nightly.contains(path)));
    }

    #[test]
    fn config_import_excludes_runtime_and_fork_owned_data() {
        for name in [
            ".git",
            "logs",
            "cache",
            "extensions",
            "settings_backup.json",
            "kizra-fork.json",
        ] {
            assert!(should_skip_entry(name), "{name} should not be imported");
        }
        for name in [
            "settings.json",
            "keymap.json",
            "themes",
            "snippets",
            "AGENTS.md",
        ] {
            assert!(!should_skip_entry(name), "{name} should be importable");
        }
    }
}
