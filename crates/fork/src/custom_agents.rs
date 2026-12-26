//! Fork-owned VS Code custom agents (`.github/agents/*.agent.md` and
//! `.github/chatmodes/*.chatmode.md`) loaded as chat profiles.

use gpui::{App, Global};

use crate::config;

gpui::actions!(
    kizra_custom_agents,
    [
        /// Turn off loading .github/agents and .github/chatmodes files as chat profiles.
        DisableKizraChatCustomAgents,
        /// Turn on loading .github/agents and .github/chatmodes files as chat profiles.
        EnableKizraChatCustomAgents,
    ]
);

const ENABLED_KEY: &str = "chat_custom_agents_enabled";

struct ChatCustomAgentsEnabled(bool);

impl Global for ChatCustomAgentsEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(ChatCustomAgentsEnabled(config::load_bool(ENABLED_KEY)));
    cx.on_action(|_: &EnableKizraChatCustomAgents, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraChatCustomAgents, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<ChatCustomAgentsEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<ChatCustomAgentsEnabled>()
        .is_none_or(|enabled| enabled.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chat_custom_agents_key() {
        assert_eq!(ENABLED_KEY, "chat_custom_agents_enabled");
    }
}
