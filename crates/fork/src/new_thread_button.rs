//! Split new-thread button for the Agent panel.

use gpui::{AnyView, App, ClickEvent, Entity, Global, Window};
use project::agent_server_store::AgentId;
use ui::prelude::*;
use ui::{ContextMenu, PopoverMenu, PopoverMenuHandle, SplitButton, SplitButtonStyle, Tooltip};

use crate::config;

const SPLIT_ENABLED_KEY: &str = "new_thread_split_button_enabled";
const DEFAULT_KIND_KEY: &str = "new_thread_default_agent";
const KIZRA_AGENT_OPTION_ID: &str = "kizra";
const TERMINAL_OPTION_ID: &str = "terminal";
const EXTERNAL_OPTION_PREFIX: &str = "external:";

gpui::actions!(
    kizra_new_thread,
    [
        /// Turn on the split new-thread button.
        EnableNewThreadSplitButton,
        /// Turn off the split new-thread button.
        DisableNewThreadSplitButton,
    ]
);

struct SplitEnabled(bool);

impl Global for SplitEnabled {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NewThreadKind {
    #[default]
    KizraAgent,
    Terminal,
    External(AgentId),
}

struct DefaultKind(NewThreadKind);

impl Global for DefaultKind {}

pub fn kind_option_id(kind: &NewThreadKind) -> String {
    match kind {
        NewThreadKind::KizraAgent => KIZRA_AGENT_OPTION_ID.to_string(),
        NewThreadKind::Terminal => TERMINAL_OPTION_ID.to_string(),
        NewThreadKind::External(agent_id) => format!("{EXTERNAL_OPTION_PREFIX}{agent_id}"),
    }
}

pub fn kind_from_option_id(option_id: &str) -> Option<NewThreadKind> {
    match option_id {
        KIZRA_AGENT_OPTION_ID => Some(NewThreadKind::KizraAgent),
        TERMINAL_OPTION_ID => Some(NewThreadKind::Terminal),
        _ => option_id
            .strip_prefix(EXTERNAL_OPTION_PREFIX)
            .filter(|agent_id| !agent_id.is_empty())
            .map(|agent_id| NewThreadKind::External(AgentId::new(agent_id.to_string()))),
    }
}

pub fn resolve(kind: &NewThreadKind, available_external_ids: &[String]) -> NewThreadKind {
    match kind {
        NewThreadKind::External(agent_id)
            if !available_external_ids
                .iter()
                .any(|available_id| available_id == agent_id.as_ref()) =>
        {
            NewThreadKind::KizraAgent
        }
        other => other.clone(),
    }
}

pub fn effective_primary_kind(
    kind: &NewThreadKind,
    available_external_ids: &[String],
    terminal_supported: bool,
    is_via_collab: bool,
) -> NewThreadKind {
    let resolved = resolve(kind, available_external_ids);
    match resolved {
        NewThreadKind::Terminal if is_via_collab || !terminal_supported => {
            NewThreadKind::KizraAgent
        }
        NewThreadKind::External(_) if is_via_collab => NewThreadKind::KizraAgent,
        other => other,
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(SplitEnabled(config::load_bool(SPLIT_ENABLED_KEY)));
    cx.set_global(DefaultKind(
        config::get_string(DEFAULT_KIND_KEY, cx)
            .as_deref()
            .and_then(kind_from_option_id)
            .unwrap_or_default(),
    ));
    cx.on_action(|_: &EnableNewThreadSplitButton, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableNewThreadSplitButton, cx| {
        set_enabled(false, cx);
    });
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<SplitEnabled>().is_none_or(|split| split.0)
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    let saved = config::save_bool(SPLIT_ENABLED_KEY, enabled);
    // A corrupt-config repair inside save_bool drops the default-kind key
    // on disk; save_bool has no App handle to sync globals, so re-read
    // disk here (success or failure) to keep the global from going stale.
    // sync_after_config_repair only reads and sets the global; it never
    // saves, so this cannot recurse into another repair.
    sync_after_config_repair(cx);
    if !saved {
        log::warn!("kizra-fork: failed to persist {}", SPLIT_ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<SplitEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn default_kind(cx: &App) -> NewThreadKind {
    cx.try_global::<DefaultKind>()
        .map(|default_kind| default_kind.0.clone())
        .unwrap_or_default()
}

pub fn set_default_kind(kind: &NewThreadKind, cx: &mut App) -> bool {
    if !config::set_string(DEFAULT_KIND_KEY, &kind_option_id(kind), cx) {
        log::warn!("kizra-fork: failed to persist {DEFAULT_KIND_KEY}");
        config::notify_save_error(cx);
        return false;
    }
    cx.set_global(DefaultKind(kind.clone()));
    true
}

pub fn sync_after_config_repair(cx: &mut App) {
    cx.set_global(DefaultKind(
        config::get_string(DEFAULT_KIND_KEY, cx)
            .as_deref()
            .and_then(kind_from_option_id)
            .unwrap_or_default(),
    ));
}

pub fn split_new_thread_button(
    primary_label: gpui::SharedString,
    primary_on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    menu_builder: impl Fn(&mut Window, &mut App) -> Option<Entity<ContextMenu>> + 'static,
    menu_handle: PopoverMenuHandle<ContextMenu>,
    menu_tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
) -> AnyElement {
    let primary_tooltip_text = if primary_label.is_empty() {
        "New Thread".to_string()
    } else {
        format!("New {primary_label}")
    };
    let primary = IconButton::new("new_thread_agent_btn", IconName::Plus)
        .icon_size(IconSize::Small)
        .aria_label(primary_tooltip_text.clone())
        .tooltip(Tooltip::text(primary_tooltip_text))
        .on_click(primary_on_click);
    let chevron = IconButton::new("new_thread_menu_btn", IconName::ChevronDown)
        .icon_size(IconSize::Small)
        .aria_label("More new thread options");
    let menu = PopoverMenu::new("new_thread_menu")
        .trigger_with_tooltip(chevron, menu_tooltip)
        .anchor(gpui::Anchor::TopRight)
        .with_handle(menu_handle)
        .menu(move |window, cx| menu_builder(window, cx))
        .into_any_element();
    SplitButton::new(primary, menu)
        .style(SplitButtonStyle::Transparent)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_kind_option_id_round_trips() {
        for kind in [
            NewThreadKind::KizraAgent,
            NewThreadKind::Terminal,
            NewThreadKind::External(AgentId::new("acme-agent")),
            NewThreadKind::External(AgentId::new("acme:agent")),
        ] {
            assert_eq!(kind_from_option_id(&kind_option_id(&kind)), Some(kind));
        }
        assert_eq!(DEFAULT_KIND_KEY, "new_thread_default_agent");
        assert_eq!(
            kind_option_id(&NewThreadKind::External(AgentId::new("acme-agent"))),
            "external:acme-agent"
        );
    }

    #[test]
    fn test_kind_from_option_id_rejects_corrupt_values() {
        for option_id in ["", "unknown", "external:", "KIZRA", " external:acme-agent"] {
            assert_eq!(kind_from_option_id(option_id), None, "{option_id}");
        }
    }

    #[test]
    fn test_primary_terminal_kind_never_forces_an_app_close() {
        assert_eq!(
            effective_primary_kind(&NewThreadKind::Terminal, &[], true, false),
            NewThreadKind::Terminal
        );
        assert_eq!(
            effective_primary_kind(&NewThreadKind::Terminal, &[], false, false),
            NewThreadKind::KizraAgent
        );
        assert_eq!(
            effective_primary_kind(&NewThreadKind::Terminal, &[], true, true),
            NewThreadKind::KizraAgent
        );
    }

    #[test]
    fn test_resolve_falls_back_when_external_agent_is_unavailable() {
        let available_external_ids = vec!["acme-agent".to_string()];
        assert_eq!(
            resolve(&NewThreadKind::KizraAgent, &available_external_ids),
            NewThreadKind::KizraAgent
        );
        assert_eq!(
            resolve(&NewThreadKind::Terminal, &available_external_ids),
            NewThreadKind::Terminal
        );
        assert_eq!(
            resolve(
                &NewThreadKind::External(AgentId::new("acme-agent")),
                &available_external_ids,
            ),
            NewThreadKind::External(AgentId::new("acme-agent"))
        );
        assert_eq!(
            resolve(
                &NewThreadKind::External(AgentId::new("missing-agent")),
                &available_external_ids,
            ),
            NewThreadKind::KizraAgent
        );
        assert_eq!(
            resolve(&NewThreadKind::External(AgentId::new("acme-agent")), &[],),
            NewThreadKind::KizraAgent
        );
    }
}
