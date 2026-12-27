//! App-wide zoom: a persisted rem-base multiplier over the UI font size.
//!
//! GPUI has no window scale transform for `px()` layout (`Window::zoom_window`
//! toggles maximization and `set_scale_factor` is test-only), so zoom drives
//! the upstream `UiFontSize` override instead: `setup_ui_font` copies
//! `ui_font_size(cx)` into each window's rem size, and rem-based UI (which is
//! most of Zed) scales with it. The override is an `App` global, so one level
//! applies to every window, present and future. Absolute `px()` elements do
//! not scale. A SettingsStore observer re-applies the level after upstream
//! clears the override on a `ui_font_size` settings change (see
//! `reconcile_after_settings_change`). Residual: an upstream Reset action
//! clears the override without a settings change, so the visual zoom stays
//! cleared until the next settings change or restart (the persisted level
//! then re-applies), and the persisted-bake heuristic there can misread a
//! hand-set `ui_font_size` that coincides with the zoomed value.

use gpui::{App, Global, px};
use settings::{Settings as _, SettingsStore};
use theme_settings::{ThemeSettings, adjust_ui_font_size, clamp_font_size, reset_ui_font_size};

use crate::config;

gpui::actions!(
    kizra_zoom,
    [
        /// Zoom the whole UI in by one step (10%).
        ZoomIn,
        /// Zoom the whole UI out by one step (10%).
        ZoomOut,
        /// Reset the whole-UI zoom level to 100%.
        ResetZoom,
    ]
);

const ENABLED_KEY: &str = "app_zoom_enabled";
const LEVEL_KEY: &str = "app_zoom_level";

pub(crate) const MIN_ZOOM_LEVEL: f64 = 0.5;
pub(crate) const MAX_ZOOM_LEVEL: f64 = 2.0;
pub(crate) const DEFAULT_ZOOM_LEVEL: f64 = 1.0;
const ZOOM_STEP: f64 = 0.1;

struct AppZoomEnabled(bool);

impl Global for AppZoomEnabled {}

struct AppZoomLevel {
    level: f64,
    /// Last raw `ui_font_size` setting this process observed; compared
    /// against on SettingsStore changes to detect override clears and
    /// persisted zoomed values (see `zoom_reconcile_action`).
    last_raw_ui_font_size: f32,
}

impl Global for AppZoomLevel {}

fn raw_ui_font_size(cx: &App) -> f32 {
    ThemeSettings::get_global(cx)
        .ui_font_size_settings()
        .as_f32()
}

fn set_last_raw_ui_font_size(cx: &mut App, raw: f32) {
    if cx.has_global::<AppZoomLevel>() {
        cx.global_mut::<AppZoomLevel>().last_raw_ui_font_size = raw;
    }
}

fn sanitize_zoom_level(level: f64) -> f64 {
    if !level.is_finite() {
        return DEFAULT_ZOOM_LEVEL;
    }
    let snapped = (level / ZOOM_STEP).round() * ZOOM_STEP;
    snapped.clamp(MIN_ZOOM_LEVEL, MAX_ZOOM_LEVEL)
}

pub fn init(cx: &mut App) {
    cx.set_global(AppZoomEnabled(config::load_bool(ENABLED_KEY)));
    let level = sanitize_zoom_level(config::get_f64(LEVEL_KEY, cx).unwrap_or(DEFAULT_ZOOM_LEVEL));
    cx.set_global(AppZoomLevel {
        level,
        last_raw_ui_font_size: raw_ui_font_size(cx),
    });
    cx.on_action(|_: &ZoomIn, cx| {
        zoom_by(ZOOM_STEP, cx);
    });
    cx.on_action(|_: &ZoomOut, cx| {
        zoom_by(-ZOOM_STEP, cx);
    });
    cx.on_action(|_: &ResetZoom, cx| {
        if enabled(cx) && zoom_level(cx) != DEFAULT_ZOOM_LEVEL {
            set_zoom_level(DEFAULT_ZOOM_LEVEL, cx);
        }
    });
    apply_level(level, cx);
    // Upstream's theme_settings observer clears the shared UiFontSize
    // override whenever the raw `ui_font_size` setting changes; re-apply
    // our level afterwards. Registered after theme_settings::init, so gpui
    // runs that observer first on a settings change.
    cx.observe_global::<SettingsStore>(|cx| {
        reconcile_after_settings_change(cx);
    })
    .detach();
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<AppZoomEnabled>()
        .is_none_or(|global| global.0)
}

pub fn set_enabled(enabled_value: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled_value) {
        log::warn!("kizra-fork: failed to persist {ENABLED_KEY}");
        config::notify_save_error(cx);
        return false;
    }
    cx.set_global(AppZoomEnabled(enabled_value));
    apply_level(zoom_level(cx), cx);
    true
}

/// The persisted zoom level, snapped to the step grid and clamped to range.
/// Absent, wrong-typed, or corrupt-file values read back as 1.0; a finite
/// out-of-range value clamps to the nearest bound instead.
pub fn zoom_level(cx: &App) -> f64 {
    cx.try_global::<AppZoomLevel>()
        .map(|global| global.level)
        .unwrap_or(DEFAULT_ZOOM_LEVEL)
}

pub fn set_zoom_level(level: f64, cx: &mut App) -> bool {
    let level = sanitize_zoom_level(level);
    if !config::set_f64(LEVEL_KEY, level, cx) {
        log::warn!("kizra-fork: failed to persist {LEVEL_KEY}");
        config::notify_save_error(cx);
        return false;
    }
    let last_raw_ui_font_size = raw_ui_font_size(cx);
    cx.set_global(AppZoomLevel {
        level,
        last_raw_ui_font_size,
    });
    apply_level(level, cx);
    true
}

fn zoom_by(delta: f64, cx: &mut App) {
    if !enabled(cx) {
        return;
    }
    let current_level = zoom_level(cx);
    let new_level = sanitize_zoom_level(current_level + delta);
    // At a bound a step changes nothing; skip the config write and refresh.
    if new_level != current_level {
        set_zoom_level(new_level, cx);
    }
}

fn apply_level(level: f64, cx: &mut App) {
    set_last_raw_ui_font_size(cx, raw_ui_font_size(cx));
    if !enabled(cx) || level == DEFAULT_ZOOM_LEVEL {
        reset_ui_font_size(cx);
        return;
    }
    let base_font_size = ThemeSettings::get_global(cx).ui_font_size_settings();
    let effective = clamp_font_size(px(base_font_size.as_f32() * level as f32));
    adjust_ui_font_size(cx, |_| effective);
}

/// Re-reads the fork config after a corrupt-config repair rewrote it and
/// syncs the zoom globals to what is on disk (repair drops the level key
/// and forces toggles off). Read-only and write-free: safe to call from
/// config write paths without recursing into another repair.
pub fn sync_after_config_repair(cx: &mut App) {
    let enabled_value = config::load_bool(ENABLED_KEY);
    let level =
        sanitize_zoom_level(config::get_f64(LEVEL_KEY, cx).unwrap_or(DEFAULT_ZOOM_LEVEL));
    cx.set_global(AppZoomEnabled(enabled_value));
    cx.set_global(AppZoomLevel {
        level,
        last_raw_ui_font_size: raw_ui_font_size(cx),
    });
    apply_level(level, cx);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ZoomReconcileAction {
    /// Override already equals raw × level.
    AlreadyApplied,
    /// Override was cleared (current == raw) after the raw setting changed: re-apply.
    Reapply,
    /// The setting itself now holds the zoomed value (see below): zoom is baked in.
    AdoptPersistedBake,
    /// Nothing to do (level 1.0, disabled, or an unrelated override is in place).
    Unchanged,
}

fn approx_equal(left: f32, right: f32) -> bool {
    (left - right).abs() <= 0.02
}

/// Classifies a SettingsStore change for zoom reconciliation.
///
/// Upstream's observer clears the shared override when the raw setting
/// changes, so afterwards `current == raw`. A persisted upstream
/// IncreaseUiFontSize writes the *effective* (zoomed) size into the setting
/// instead — `last_raw × level`, plus the handler's +1px — which looks
/// identical to a cleared override on an unchanged setting. When the new
/// raw matches that baked value we adopt it (level resets to 1.0) rather
/// than compounding; a user who hand-set `ui_font_size` to exactly that
/// value while zoomed is misread the same way (accepted ambiguity).
fn zoom_reconcile_action(level: f64, raw: f32, current: f32, last_raw: f32) -> ZoomReconcileAction {
    if level == DEFAULT_ZOOM_LEVEL {
        return ZoomReconcileAction::Unchanged;
    }
    let zoomed_raw = raw * level as f32;
    if approx_equal(current, zoomed_raw) {
        return ZoomReconcileAction::AlreadyApplied;
    }
    if approx_equal(current, raw) && !approx_equal(raw, last_raw) {
        let baked_raw = last_raw * level as f32;
        if approx_equal(raw, baked_raw) || approx_equal(raw, baked_raw + 1.0) {
            return ZoomReconcileAction::AdoptPersistedBake;
        }
        return ZoomReconcileAction::Reapply;
    }
    ZoomReconcileAction::Unchanged
}

fn reconcile_after_settings_change(cx: &mut App) {
    let raw = raw_ui_font_size(cx);
    if !enabled(cx) {
        set_last_raw_ui_font_size(cx, raw);
        return;
    }
    let level = zoom_level(cx);
    let last_raw = cx
        .try_global::<AppZoomLevel>()
        .map(|global| global.last_raw_ui_font_size)
        .unwrap_or(raw);
    let current = ThemeSettings::get_global(cx).ui_font_size(cx).as_f32();
    match zoom_reconcile_action(level, raw, current, last_raw) {
        ZoomReconcileAction::AlreadyApplied | ZoomReconcileAction::Unchanged => {
            set_last_raw_ui_font_size(cx, raw);
        }
        ZoomReconcileAction::Reapply => {
            apply_level(level, cx);
        }
        ZoomReconcileAction::AdoptPersistedBake => {
            // The zoomed size is now the setting itself; keep the visual
            // result by dropping the level instead of multiplying again.
            set_zoom_level(DEFAULT_ZOOM_LEVEL, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_zoom_level_clamps_snaps_and_defaults() {
        assert_eq!(sanitize_zoom_level(1.0), 1.0);
        assert_eq!(sanitize_zoom_level(1.04), 1.0);
        assert_eq!(sanitize_zoom_level(1.06), 1.1);
        assert_eq!(sanitize_zoom_level(0.5), 0.5);
        assert_eq!(sanitize_zoom_level(0.1), 0.5);
        assert_eq!(sanitize_zoom_level(2.0), 2.0);
        assert_eq!(sanitize_zoom_level(3.7), 2.0);
        assert_eq!(sanitize_zoom_level(f64::NAN), 1.0);
        assert_eq!(sanitize_zoom_level(f64::INFINITY), 1.0);
        assert_eq!(sanitize_zoom_level(f64::NEG_INFINITY), 1.0);
    }

    #[test]
    fn test_zoom_reconcile_action() {
        use ZoomReconcileAction::*;
        // Level 1.0 never reconciles.
        assert_eq!(zoom_reconcile_action(1.0, 16.0, 16.0, 14.0), Unchanged);
        // Override still applied on the (possibly new) raw size.
        assert_eq!(zoom_reconcile_action(1.5, 16.0, 24.0, 14.0), AlreadyApplied);
        // Raw changed and upstream cleared the override: re-apply.
        assert_eq!(zoom_reconcile_action(1.5, 16.0, 16.0, 14.0), Reapply);
        // Persisted bake: raw became last_raw * level (21), or that +1px.
        assert_eq!(zoom_reconcile_action(1.5, 21.0, 21.0, 14.0), AdoptPersistedBake);
        assert_eq!(zoom_reconcile_action(1.5, 22.0, 22.0, 14.0), AdoptPersistedBake);
        // Raw unchanged (e.g. an unrelated setting fired the observer).
        assert_eq!(zoom_reconcile_action(1.5, 14.0, 14.0, 14.0), Unchanged);
        // Some other override is in place (e.g. upstream non-persisted +1).
        assert_eq!(zoom_reconcile_action(1.5, 14.0, 22.0, 14.0), Unchanged);
    }

    #[test]
    fn test_zoom_keys() {
        assert_eq!(ENABLED_KEY, "app_zoom_enabled");
        assert_eq!(LEVEL_KEY, "app_zoom_level");
    }
}
