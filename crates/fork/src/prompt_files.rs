//! Fork-owned VS Code prompt files (`.github/prompts/*.prompt.md`) as slash commands.

use gpui::{App, Global};

use crate::config;

gpui::actions!(
    kizra_prompt_files,
    [
        /// Turn off loading .github/prompts/*.prompt.md files as slash commands.
        DisableKizraChatPromptFiles,
        /// Turn on loading .github/prompts/*.prompt.md files as slash commands.
        EnableKizraChatPromptFiles,
    ]
);

const ENABLED_KEY: &str = "chat_prompt_files_enabled";

struct ChatPromptFilesEnabled(bool);

impl Global for ChatPromptFilesEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(ChatPromptFilesEnabled(config::load_bool(ENABLED_KEY)));
    cx.on_action(|_: &EnableKizraChatPromptFiles, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraChatPromptFiles, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<ChatPromptFilesEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<ChatPromptFilesEnabled>()
        .is_none_or(|enabled| enabled.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chat_prompt_files_key() {
        assert_eq!(ENABLED_KEY, "chat_prompt_files_enabled");
    }
}
