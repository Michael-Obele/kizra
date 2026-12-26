//! Fork-owned builtin slash prompts (`/explain`, `/fix`, `/tests`) in chat.

use gpui::{App, Global};

use crate::config;

gpui::actions!(
    kizra_chat_slash,
    [
        /// Turn off the builtin /explain, /fix and /tests chat slash prompts.
        DisableKizraChatSlashPrompts,
        /// Turn on the builtin /explain, /fix and /tests chat slash prompts.
        EnableKizraChatSlashPrompts,
    ]
);

const ENABLED_KEY: &str = "chat_slash_prompts_enabled";

struct ChatSlashPromptsEnabled(bool);

impl Global for ChatSlashPromptsEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(ChatSlashPromptsEnabled(config::load_bool(ENABLED_KEY)));
    cx.on_action(|_: &EnableKizraChatSlashPrompts, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraChatSlashPrompts, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<ChatSlashPromptsEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<ChatSlashPromptsEnabled>()
        .is_none_or(|enabled| enabled.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chat_slash_prompts_key() {
        assert_eq!(ENABLED_KEY, "chat_slash_prompts_enabled");
    }
}
