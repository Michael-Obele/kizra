//! Fork-owned "Fork from here" action on a finished chat turn.
//!
//! The thread view renders the button (behind this toggle) in the per-turn
//! controls and dispatches [`ForkChatFromHere`] with a transcript of the
//! conversation up to that turn; the agent panel opens a new thread with
//! the same agent and that transcript as its initial prompt. There is no
//! live-session fork: the new thread's history arrives as context text,
//! so continuing it works for native and external agents alike.

use gpui::{Action, App, Global};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::config;

gpui::actions!(
    kizra_chat_fork,
    [
        /// Turn off the "Fork from here" button on finished chat turns.
        DisableKizraChatForkFromHere,
        /// Turn on the "Fork from here" button on finished chat turns.
        EnableKizraChatForkFromHere,
    ]
);

/// Opens a new thread with the same agent, seeded with a transcript of the
/// conversation up to the turn this was dispatched from.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = kizra_chat_fork)]
#[serde(deny_unknown_fields)]
pub struct ForkChatFromHere {
    /// Agent id of the source thread, reopened in the forked thread.
    pub agent_id: String,
    /// Source thread title, used to name the forked thread.
    pub title: Option<String>,
    /// Transcript of the source conversation up to the fork point.
    pub transcript: String,
}

const ENABLED_KEY: &str = "chat_fork_from_here_enabled";

struct ChatForkFromHereEnabled(bool);

impl Global for ChatForkFromHereEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(ChatForkFromHereEnabled(config::load_bool(ENABLED_KEY)));
    cx.on_action(|_: &EnableKizraChatForkFromHere, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraChatForkFromHere, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<ChatForkFromHereEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<ChatForkFromHereEnabled>()
        .is_none_or(|fork| fork.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chat_fork_from_here_key() {
        assert_eq!(ENABLED_KEY, "chat_fork_from_here_enabled");
        assert_ne!(ENABLED_KEY, "chat_sticky_scroll_enabled");
        assert_ne!(ENABLED_KEY, "chat_checkpoints_enabled");
    }
}
