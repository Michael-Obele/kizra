//! Split new-thread button for the Agent panel.

use gpui::{AnyView, App, ClickEvent, Entity, Global, Window};
use ui::prelude::*;
use ui::{ContextMenu, PopoverMenu, PopoverMenuHandle, SplitButton, SplitButtonStyle, Tooltip};

use crate::config;

const SPLIT_ENABLED_KEY: &str = "new_thread_split_button_enabled";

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

pub fn init(cx: &mut App) {
    cx.set_global(SplitEnabled(config::load_bool(SPLIT_ENABLED_KEY)));
    cx.on_action(|_: &EnableNewThreadSplitButton, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableNewThreadSplitButton, cx| {
        set_enabled(false, cx);
    });
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<SplitEnabled>()
        .is_none_or(|split| split.0)
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(SPLIT_ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", SPLIT_ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<SplitEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn split_new_thread_button(
    primary_on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    menu_builder: impl Fn(&mut Window, &mut App) -> Option<Entity<ContextMenu>> + 'static,
    menu_handle: PopoverMenuHandle<ContextMenu>,
    menu_tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
) -> AnyElement {
    let primary = IconButton::new("new_thread_agent_btn", IconName::Plus)
        .icon_size(IconSize::Small)
        .aria_label("New Kizra Agent")
        .tooltip(Tooltip::text("New Kizra Agent"))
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
