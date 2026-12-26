//! Fork-owned `@workspace` and `@terminal` chat participants.

use gpui::{App, Global};

use crate::config;

gpui::actions!(
    kizra_chat_participants,
    [
        /// Turn off the @workspace and @terminal chat mentions.
        DisableKizraChatParticipants,
        /// Turn on the @workspace and @terminal chat mentions.
        EnableKizraChatParticipants,
    ]
);

const ENABLED_KEY: &str = "chat_participants_enabled";

struct ChatParticipantsEnabled(bool);

impl Global for ChatParticipantsEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(ChatParticipantsEnabled(config::load_bool(ENABLED_KEY)));
    cx.on_action(|_: &EnableKizraChatParticipants, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraChatParticipants, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<ChatParticipantsEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<ChatParticipantsEnabled>()
        .is_none_or(|participants| participants.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chat_participants_key() {
        assert_eq!(ENABLED_KEY, "chat_participants_enabled");
    }
}
