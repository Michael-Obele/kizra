//! Fork-owned VS Code-parity sticky chat prompt while scrolling.

use gpui::{App, Global};

use crate::config;

gpui::actions!(
    kizra_chat_sticky,
    [
        /// Turn off pinning the current chat prompt at the top of the transcript while scrolling.
        DisableKizraChatStickyScroll,
        /// Turn on pinning the current chat prompt at the top of the transcript while scrolling.
        EnableKizraChatStickyScroll,
    ]
);

const ENABLED_KEY: &str = "chat_sticky_scroll_enabled";

struct ChatStickyScrollEnabled(bool);

impl Global for ChatStickyScrollEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(ChatStickyScrollEnabled(config::load_bool(ENABLED_KEY)));
    cx.on_action(|_: &EnableKizraChatStickyScroll, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraChatStickyScroll, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<ChatStickyScrollEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<ChatStickyScrollEnabled>()
        .is_none_or(|sticky| sticky.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chat_sticky_scroll_key() {
        assert_eq!(ENABLED_KEY, "chat_sticky_scroll_enabled");
    }
}
