//! Fork-owned VS Code/Copilot project skills directories (`.github/skills`, `.copilot/skills`).

use gpui::{App, Global};

use crate::config;

gpui::actions!(
    kizra_skills_dirs,
    [
        /// Turn off loading skills from .github/skills and .copilot/skills in trusted workspaces.
        DisableKizraChatSkillsDirs,
        /// Turn on loading skills from .github/skills and .copilot/skills in trusted workspaces.
        EnableKizraChatSkillsDirs,
    ]
);

const ENABLED_KEY: &str = "chat_skills_dirs_enabled";

struct SkillsDirsEnabled(bool);

impl Global for SkillsDirsEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(SkillsDirsEnabled(config::load_bool(ENABLED_KEY)));
    cx.on_action(|_: &EnableKizraChatSkillsDirs, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraChatSkillsDirs, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<SkillsDirsEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<SkillsDirsEnabled>()
        .is_none_or(|enabled| enabled.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chat_skills_dirs_key() {
        assert_eq!(ENABLED_KEY, "chat_skills_dirs_enabled");
    }
}
