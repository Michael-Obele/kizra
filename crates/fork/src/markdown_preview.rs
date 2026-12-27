//! Fork-owned VS Code-parity markdown preview style.

use gpui::{App, EdgesRefinement, Global, Length, point, px, relative, rems};
use markdown::MarkdownStyle;
use ui::prelude::{AbsoluteLength, DefiniteLength};

use crate::config;

gpui::actions!(
    kizra_markdown,
    [
        /// Turn off the fork-owned VS Code-parity markdown preview style.
        DisableKizraMarkdownPreviewStyle,
        /// Turn on the fork-owned VS Code-parity markdown preview style.
        EnableKizraMarkdownPreviewStyle,
        /// Turn off replacing the editor tab with the markdown preview.
        DisableKizraMarkdownInTabPreview,
        /// Turn on replacing the editor tab with the markdown preview.
        EnableKizraMarkdownInTabPreview,
    ]
);

const PARITY_ENABLED_KEY: &str = "markdown_preview_parity_enabled";
const IN_TAB_ENABLED_KEY: &str = "markdown_in_tab_preview_enabled";
const IN_TAB_MODE_KEY: &str = "markdown_in_tab_mode";
const SOURCE_BUTTON_SIDE_KEY: &str = "markdown_source_button_side";

struct MarkdownPreviewParityEnabled(bool);

impl Global for MarkdownPreviewParityEnabled {}

struct MarkdownInTabPreviewEnabled(&'static str);

impl Global for MarkdownInTabPreviewEnabled {}

struct MarkdownSourceButtonSide(&'static str);

impl Global for MarkdownSourceButtonSide {}

/// Resolves the in-tab preview mode from the stored string and legacy bool.
///
/// A valid stored mode wins; anything else (absent, wrong-typed, or an
/// unknown string) derives from the legacy boolean key so existing configs
/// keep their behaviour.
fn resolve_in_tab_mode(stored: Option<&str>, legacy_enabled: bool) -> &'static str {
    match stored {
        Some("off") => "off",
        Some("replace") => "replace",
        Some("side") => "side",
        _ => {
            if legacy_enabled {
                "replace"
            } else {
                "off"
            }
        }
    }
}

/// Resolves the reopen-as-source button side from the stored string.
///
/// Only `"left"` moves the button; anything else (absent, wrong-typed, or
/// unknown) keeps the default right side, so corrupt repair fails closed
/// to the visible default.
fn resolve_source_button_side(stored: Option<&str>) -> &'static str {
    match stored {
        Some("left") => "left",
        Some("right") => "right",
        _ => "right",
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(MarkdownPreviewParityEnabled(config::load_bool(
        PARITY_ENABLED_KEY,
    )));
    cx.set_global(MarkdownInTabPreviewEnabled(resolve_in_tab_mode(
        config::get_string(IN_TAB_MODE_KEY, cx).as_deref(),
        config::load_bool(IN_TAB_ENABLED_KEY),
    )));
    cx.set_global(MarkdownSourceButtonSide(resolve_source_button_side(
        config::get_string(SOURCE_BUTTON_SIDE_KEY, cx).as_deref(),
    )));
    cx.on_action(|_: &EnableKizraMarkdownPreviewStyle, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraMarkdownPreviewStyle, cx| {
        set_enabled(false, cx);
    });
    cx.on_action(|_: &EnableKizraMarkdownInTabPreview, cx| {
        set_in_tab_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraMarkdownInTabPreview, cx| {
        set_in_tab_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(PARITY_ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", PARITY_ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<MarkdownPreviewParityEnabled>().0 = enabled;
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<MarkdownPreviewParityEnabled>()
        .is_none_or(|parity| parity.0)
}

pub fn set_in_tab_enabled(enabled: bool, cx: &mut App) -> bool {
    set_in_tab_mode(if enabled { "replace" } else { "off" }, cx)
}

/// Sets the in-tab preview mode (`"off"`, `"replace"`, or `"side"`).
///
/// Writes both the string mode key and the legacy boolean key (on for any
/// mode other than `"off"`) so older builds and the action toggles keep
/// working.
pub fn set_in_tab_mode(mode: &str, cx: &mut App) -> bool {
    let mode = match mode {
        "off" => "off",
        "replace" => "replace",
        "side" => "side",
        other => {
            log::warn!("kizra-fork: unknown markdown in-tab mode: {other}");
            return false;
        }
    };
    let enabled = mode != "off";
    if !config::set_string_and_bool(IN_TAB_MODE_KEY, mode, IN_TAB_ENABLED_KEY, enabled, cx) {
        log::warn!(
            "kizra-fork: failed to persist {} / {}",
            IN_TAB_MODE_KEY,
            IN_TAB_ENABLED_KEY
        );
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<MarkdownInTabPreviewEnabled>().0 = mode;
    cx.refresh_windows();
    true
}

/// The current in-tab preview mode: `"off"`, `"replace"`, or `"side"`.
pub fn in_tab_mode(cx: &App) -> &'static str {
    cx.try_global::<MarkdownInTabPreviewEnabled>()
        .map_or("replace", |in_tab| in_tab.0)
}

pub fn in_tab_enabled(cx: &App) -> bool {
    in_tab_mode(cx) != "off"
}

/// The side (`"left"` or `"right"`) the in-tab preview's reopen-as-source
/// button sits on. The editor-pane preview (Eye) button always stays right.
pub fn source_button_side(cx: &App) -> &'static str {
    cx.try_global::<MarkdownSourceButtonSide>()
        .map_or("right", |side| side.0)
}

/// Sets the reopen-as-source button side (`"left"` or `"right"`).
pub fn set_source_button_side(side: &str, cx: &mut App) -> bool {
    let side = match side {
        "left" => "left",
        "right" => "right",
        other => {
            log::warn!("kizra-fork: unknown markdown source button side: {other}");
            return false;
        }
    };
    if !config::set_string(SOURCE_BUTTON_SIDE_KEY, side, cx) {
        log::warn!("kizra-fork: failed to persist {}", SOURCE_BUTTON_SIDE_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<MarkdownSourceButtonSide>().0 = side;
    cx.refresh_windows();
    true
}

pub fn apply_style(mut style: MarkdownStyle, cx: &App) -> MarkdownStyle {
    if enabled(cx) {
        apply_vscode_preview_defaults(&mut style);
    }
    style
}

fn apply_vscode_preview_defaults(style: &mut MarkdownStyle) {
    style.base_text_style.line_height = relative(1.6);
    style.paragraph_line_height = relative(1.6);
    style.paragraph_spacing = px(16.);
    style.list_spacing = px(10.);
    style.table_cell_padding = point(px(10.), px(5.));
    style.inline_code.font_size = Some(rems(1.0).into());

    style.heading.margin.top = Some(Length::Definite(px(24.).into()));
    style.heading.margin.bottom = Some(Length::Definite(px(16.).into()));

    let heading_levels = style
        .heading_level_styles
        .get_or_insert_with(Default::default);
    let heading_sizes = [
        (rems(2.0), &mut heading_levels.h1),
        (rems(1.5), &mut heading_levels.h2),
        (rems(1.25), &mut heading_levels.h3),
        (rems(1.0), &mut heading_levels.h4),
        (rems(0.875), &mut heading_levels.h5),
        (rems(0.85), &mut heading_levels.h6),
    ];
    for (font_size, level) in heading_sizes {
        let level = level.get_or_insert_with(Default::default);
        level.font_size = Some(font_size.into());
        level.line_height = Some(relative(1.25));
    }

    let code_block_padding = AbsoluteLength::Pixels(px(16.));
    style.code_block.padding = EdgesRefinement {
        top: Some(DefiniteLength::Absolute(code_block_padding)),
        left: Some(DefiniteLength::Absolute(code_block_padding)),
        right: Some(DefiniteLength::Absolute(code_block_padding)),
        bottom: Some(DefiniteLength::Absolute(code_block_padding)),
    };
    let corner_radius = AbsoluteLength::Pixels(px(3.));
    style.code_block.corner_radii.top_left = Some(corner_radius);
    style.code_block.corner_radii.top_right = Some(corner_radius);
    style.code_block.corner_radii.bottom_left = Some(corner_radius);
    style.code_block.corner_radii.bottom_right = Some(corner_radius);

    // The preview view already adds 16px around its scroll content; 16 + 10
    // matches VS Code's 26px horizontal padding.
    let container_padding = DefiniteLength::Absolute(AbsoluteLength::Pixels(px(10.)));
    style.container_style.padding.left = Some(container_padding);
    style.container_style.padding.right = Some(container_padding);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{FontWeight, TextStyleRefinement};
    use markdown::HeadingLevelStyles;

    #[test]
    fn test_resolve_in_tab_mode_prefers_valid_stored_mode() {
        assert_eq!(resolve_in_tab_mode(Some("off"), true), "off");
        assert_eq!(resolve_in_tab_mode(Some("replace"), false), "replace");
        assert_eq!(resolve_in_tab_mode(Some("side"), false), "side");
        assert_eq!(resolve_in_tab_mode(Some("bogus"), true), "replace");
        assert_eq!(resolve_in_tab_mode(Some("bogus"), false), "off");
        assert_eq!(resolve_in_tab_mode(None, true), "replace");
        assert_eq!(resolve_in_tab_mode(None, false), "off");
        assert_eq!(IN_TAB_MODE_KEY, "markdown_in_tab_mode");
    }

    #[test]
    fn test_resolve_source_button_side_defaults_to_right() {
        assert_eq!(resolve_source_button_side(Some("left")), "left");
        assert_eq!(resolve_source_button_side(Some("right")), "right");
        assert_eq!(resolve_source_button_side(Some("bogus")), "right");
        assert_eq!(resolve_source_button_side(None), "right");
        assert_eq!(SOURCE_BUTTON_SIDE_KEY, "markdown_source_button_side");
    }

    #[test]
    fn test_markdown_preview_toggle_keys_are_distinct() {
        assert_eq!(PARITY_ENABLED_KEY, "markdown_preview_parity_enabled");
        assert_eq!(IN_TAB_ENABLED_KEY, "markdown_in_tab_preview_enabled");
        assert_ne!(PARITY_ENABLED_KEY, IN_TAB_ENABLED_KEY);
    }

    #[test]
    fn test_vscode_preview_defaults_and_preserved_weights() {
        let mut style = MarkdownStyle::default();
        style.heading_level_styles = Some(HeadingLevelStyles {
            h1: Some(TextStyleRefinement {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            }),
            h2: Some(TextStyleRefinement::default()),
            h3: Some(TextStyleRefinement::default()),
            h4: Some(TextStyleRefinement::default()),
            h5: Some(TextStyleRefinement::default()),
            h6: Some(TextStyleRefinement {
                font_weight: Some(FontWeight::MEDIUM),
                ..Default::default()
            }),
        });

        apply_vscode_preview_defaults(&mut style);

        assert_eq!(style.base_text_style.line_height, relative(1.6));
        assert_eq!(style.paragraph_line_height, relative(1.6));
        assert_eq!(style.paragraph_spacing, px(16.));
        assert_eq!(style.list_spacing, px(10.));
        assert_eq!(style.table_cell_padding, point(px(10.), px(5.)));
        assert_eq!(style.inline_code.font_size, Some(rems(1.0).into()));
        assert_eq!(
            style.heading.margin.top,
            Some(Length::Definite(px(24.).into()))
        );
        assert_eq!(
            style.heading.margin.bottom,
            Some(Length::Definite(px(16.).into()))
        );

        let levels = style.heading_level_styles.as_ref();
        assert!(levels.is_some());
        if let Some(levels) = levels {
            let expected = [
                (&levels.h1, rems(2.0), Some(FontWeight::BOLD)),
                (&levels.h2, rems(1.5), None),
                (&levels.h3, rems(1.25), None),
                (&levels.h4, rems(1.0), None),
                (&levels.h5, rems(0.875), None),
                (&levels.h6, rems(0.85), Some(FontWeight::MEDIUM)),
            ];
            for (level, font_size, font_weight) in expected {
                let level = level.as_ref();
                assert!(level.is_some());
                if let Some(level) = level {
                    assert_eq!(level.font_size, Some(font_size.into()));
                    assert_eq!(level.line_height, Some(relative(1.25)));
                    assert_eq!(level.font_weight, font_weight);
                }
            }
        }

        let padding = DefiniteLength::Absolute(AbsoluteLength::Pixels(px(16.)));
        assert_eq!(style.code_block.padding.top, Some(padding));
        assert_eq!(style.code_block.padding.left, Some(padding));
        assert_eq!(style.code_block.padding.right, Some(padding));
        assert_eq!(style.code_block.padding.bottom, Some(padding));
        let corner_radius = Some(AbsoluteLength::Pixels(px(3.)));
        assert_eq!(style.code_block.corner_radii.top_left, corner_radius);
        assert_eq!(style.code_block.corner_radii.top_right, corner_radius);
        assert_eq!(style.code_block.corner_radii.bottom_left, corner_radius);
        assert_eq!(style.code_block.corner_radii.bottom_right, corner_radius);

        let container_padding = Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(10.))));
        assert_eq!(style.container_style.padding.left, container_padding);
        assert_eq!(style.container_style.padding.right, container_padding);
        assert_eq!(style.container_style.padding.top, None);
        assert_eq!(style.container_style.padding.bottom, None);
    }

    #[test]
    fn test_vscode_preview_defaults_creates_missing_heading_level_styles() {
        let mut style = MarkdownStyle::default();
        assert!(style.heading_level_styles.is_none());

        apply_vscode_preview_defaults(&mut style);

        let levels = style.heading_level_styles.as_ref();
        assert!(levels.is_some());
        if let Some(levels) = levels {
            for level in [
                &levels.h1, &levels.h2, &levels.h3, &levels.h4, &levels.h5, &levels.h6,
            ] {
                let level = level.as_ref();
                assert!(level.is_some());
                if let Some(level) = level {
                    assert_eq!(level.line_height, Some(relative(1.25)));
                    assert!(level.font_size.is_some());
                }
            }
        }
    }
}
