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
//!
//! Zoom scope (`zoom_scope`, default `surface`) decides what the zoom keys
//! scale: the whole app via the level above (`global`, the original
//! behaviour), or only the focused surface (`surface`): the upstream
//! buffer actions for an editor or the agent panel, the persisted
//! `project_panel_font_size` / `terminal.font_size` settings for those
//! panels, and the global level for anything else.

use fs::Fs;
use gpui::{App, Global, KeyContext, KeystrokeEvent, ReadGlobal as _, Window, px};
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
const SCOPE_KEY: &str = "zoom_scope";

/// Whether zoom keys scale the whole app or only the focused surface.
///
/// `Surface` is the default: absent, wrong-typed, and corrupt-file values
/// all read back as `Surface`, so a repair that drops the key fails closed
/// to per-surface zoom rather than silently switching scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZoomScope {
    #[default]
    Surface,
    Global,
}

impl ZoomScope {
    fn from_persisted(value: Option<&str>) -> Self {
        match value {
            Some("global") => Self::Global,
            _ => Self::Surface,
        }
    }

    pub fn option_id(self) -> &'static str {
        match self {
            Self::Surface => "surface",
            Self::Global => "global",
        }
    }
}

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

struct ZoomScopeGlobal(ZoomScope);

impl Global for ZoomScopeGlobal {}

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
    cx.set_global(ZoomScopeGlobal(ZoomScope::from_persisted(
        config::get_string(SCOPE_KEY, cx).as_deref(),
    )));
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
    // Surface scope is resolved here, before keymap dispatch, because the
    // App-level zoom handlers above receive no Window or focus context.
    // Bound contextual keymap entries cannot do this: context-free bindings
    // score at the deepest depth, so a contextual Editor/AgentPanel binding
    // would lose to the upstream buffer-zoom and fork global bindings, and
    // programmatic `bind_keys` are wiped whenever the user keymap reloads.
    cx.intercept_keystrokes(|event, window, cx| {
        intercept_surface_zoom(event, window, cx);
    })
    .detach();
}

pub fn scope(cx: &App) -> ZoomScope {
    cx.try_global::<ZoomScopeGlobal>()
        .map(|global| global.0)
        .unwrap_or_default()
}

pub fn set_scope(scope: ZoomScope, cx: &mut App) -> bool {
    if !config::set_string(SCOPE_KEY, scope.option_id(), cx) {
        log::warn!("kizra-fork: failed to persist {SCOPE_KEY}");
        config::notify_save_error(cx);
        return false;
    }
    cx.set_global(ZoomScopeGlobal(scope));
    true
}

pub fn set_scope_option(option_id: &str, cx: &mut App) -> bool {
    match ZoomScope::from_persisted(Some(option_id)) {
        // `from_persisted` maps anything but "global" to Surface; reject
        // unknown ids instead of silently flipping scope.
        ZoomScope::Surface if option_id == "surface" => set_scope(ZoomScope::Surface, cx),
        ZoomScope::Global => set_scope(ZoomScope::Global, cx),
        ZoomScope::Surface => {
            log::warn!("kizra-fork: unknown zoom scope option: {option_id}");
            false
        }
    }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomDirection {
    In,
    Out,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomSurface {
    Editor,
    AgentPanel,
    ProjectPanel,
    Terminal,
}

/// Classifies a keystroke as a zoom key. Exactly one primary modifier
/// (Ctrl, or Cmd/platform) must be held; Shift is allowed because `+` and
/// `_` are shifted keys on common layouts and upstream also binds
/// Ctrl-Shift-= to buffer zoom.
fn surface_zoom_direction(
    key: &str,
    control: bool,
    platform: bool,
    alt: bool,
    function: bool,
) -> Option<ZoomDirection> {
    if alt || function || control == platform {
        return None;
    }
    match key {
        "=" | "+" => Some(ZoomDirection::In),
        "-" | "_" => Some(ZoomDirection::Out),
        "0" => Some(ZoomDirection::Reset),
        _ => None,
    }
}

/// Picks the surface to zoom from the focused element's context stack.
/// AgentPanel wins over Editor/Terminal because its editors and embedded
/// terminal live inside the panel, and upstream's AgentPanel handler makes
/// that call: it zooms the agent fonts, or propagates (for a visible
/// terminal) to the workspace buffer handler.
fn surface_for_contexts(context_stack: &[KeyContext]) -> Option<ZoomSurface> {
    const PRIORITY: [(&str, ZoomSurface); 4] = [
        ("AgentPanel", ZoomSurface::AgentPanel),
        ("ProjectPanel", ZoomSurface::ProjectPanel),
        ("Terminal", ZoomSurface::Terminal),
        ("Editor", ZoomSurface::Editor),
    ];
    PRIORITY
        .iter()
        .find(|(name, _)| context_stack.iter().any(|context| context.contains(name)))
        .map(|(_, surface)| *surface)
}

fn intercept_surface_zoom(event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    if !enabled(cx) || scope(cx) != ZoomScope::Surface {
        return;
    }
    let modifiers = event.keystroke.modifiers;
    let Some(direction) = surface_zoom_direction(
        &event.keystroke.key,
        modifiers.control,
        modifiers.platform,
        modifiers.alt,
        modifiers.function,
    ) else {
        return;
    };
    let Some(surface) = surface_for_contexts(&event.context_stack) else {
        // No recognised surface (title bar, welcome, ...): fall through to
        // the context-free fork binding, which zooms the whole app.
        return;
    };
    cx.stop_propagation();
    match surface {
        // Reuse the upstream buffer-zoom actions rather than duplicating
        // their handlers: the editor reaches the workspace App handler,
        // the agent panel intercepts them on its own element (and
        // propagates to the workspace when a terminal is visible there).
        ZoomSurface::Editor | ZoomSurface::AgentPanel => {
            let action: Box<dyn gpui::Action> = match direction {
                ZoomDirection::In => {
                    Box::new(zed_actions::IncreaseBufferFontSize { persist: false })
                }
                ZoomDirection::Out => {
                    Box::new(zed_actions::DecreaseBufferFontSize { persist: false })
                }
                ZoomDirection::Reset => {
                    Box::new(zed_actions::ResetBufferFontSize { persist: false })
                }
            };
            window.dispatch_action(action, cx);
        }
        ZoomSurface::ProjectPanel => {
            adjust_panel_font_size(PanelFontSizeTarget::ProjectPanel, panel_step(direction), cx)
        }
        ZoomSurface::Terminal => {
            adjust_panel_font_size(PanelFontSizeTarget::Terminal, panel_step(direction), cx)
        }
    }
}

fn panel_step(direction: ZoomDirection) -> Option<f32> {
    match direction {
        ZoomDirection::In => Some(1.0),
        ZoomDirection::Out => Some(-1.0),
        ZoomDirection::Reset => None,
    }
}

#[derive(Clone, Copy)]
enum PanelFontSizeTarget {
    ProjectPanel,
    Terminal,
}

/// Steps a persisted per-panel font size in the general settings file.
/// The base is read from ThemeSettings inside the write closure (the
/// merged runtime value) rather than precomputed here, so back-to-back
/// steps the settings store serialises still accumulate from the latest
/// applied value instead of every step re-reading the pre-write value.
fn adjust_panel_font_size(target: PanelFontSizeTarget, delta: Option<f32>, cx: &mut App) {
    let completion = SettingsStore::global(cx).update_settings_file_with_completion(
        <dyn Fs>::global(cx),
        move |settings, settings_cx| {
            let theme_settings = ThemeSettings::get_global(settings_cx);
            let base_font_size = match target {
                PanelFontSizeTarget::ProjectPanel => theme_settings
                    .project_panel_font_size_settings()
                    .unwrap_or_else(|| theme_settings.ui_font_size_settings()),
                PanelFontSizeTarget::Terminal => SettingsStore::global(settings_cx)
                    .merged_settings()
                    .terminal
                    .as_ref()
                    .and_then(|terminal| terminal.font_size)
                    .map(|font_size| px(font_size.0))
                    .unwrap_or_else(|| theme_settings.buffer_font_size_settings()),
            };
            let new_font_size = delta.map(|step| {
                settings::FontSize::from(
                    clamp_font_size(px(base_font_size.as_f32() + step)).as_f32(),
                )
            });
            match target {
                PanelFontSizeTarget::ProjectPanel => {
                    settings.theme.project_panel_font_size = new_font_size;
                }
                PanelFontSizeTarget::Terminal => {
                    settings.terminal.get_or_insert_default().font_size = new_font_size;
                }
            }
        },
    );
    // The settings-file write lands asynchronously; surface failures instead
    // of dropping the completion receiver (mirrors permission presets).
    cx.spawn(async move |async_cx| match completion.await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            log::warn!("kizra-fork: failed to save panel font size: {error}");
            async_cx.update(|cx| config::notify_save_error(cx));
        }
        Err(_) => log::warn!("kizra-fork: panel font size write was cancelled"),
    })
    .detach();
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
    let level = sanitize_zoom_level(config::get_f64(LEVEL_KEY, cx).unwrap_or(DEFAULT_ZOOM_LEVEL));
    let scope = ZoomScope::from_persisted(config::get_string(SCOPE_KEY, cx).as_deref());
    cx.set_global(AppZoomEnabled(enabled_value));
    cx.set_global(ZoomScopeGlobal(scope));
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
        assert_eq!(
            zoom_reconcile_action(1.5, 21.0, 21.0, 14.0),
            AdoptPersistedBake
        );
        assert_eq!(
            zoom_reconcile_action(1.5, 22.0, 22.0, 14.0),
            AdoptPersistedBake
        );
        // Raw unchanged (e.g. an unrelated setting fired the observer).
        assert_eq!(zoom_reconcile_action(1.5, 14.0, 14.0, 14.0), Unchanged);
        // Some other override is in place (e.g. upstream non-persisted +1).
        assert_eq!(zoom_reconcile_action(1.5, 14.0, 22.0, 14.0), Unchanged);
    }

    #[test]
    fn test_zoom_keys() {
        assert_eq!(ENABLED_KEY, "app_zoom_enabled");
        assert_eq!(LEVEL_KEY, "app_zoom_level");
        assert_eq!(SCOPE_KEY, "zoom_scope");
    }

    #[test]
    fn test_zoom_scope_defaults_to_surface() {
        assert_eq!(ZoomScope::from_persisted(None), ZoomScope::Surface);
        assert_eq!(
            ZoomScope::from_persisted(Some("surface")),
            ZoomScope::Surface
        );
        assert_eq!(ZoomScope::from_persisted(Some("global")), ZoomScope::Global);
        assert_eq!(ZoomScope::from_persisted(Some("bogus")), ZoomScope::Surface);
        assert_eq!(ZoomScope::Surface.option_id(), "surface");
        assert_eq!(ZoomScope::Global.option_id(), "global");
        assert_eq!(ZoomScope::default(), ZoomScope::Surface);
    }

    #[test]
    fn test_surface_zoom_direction() {
        assert_eq!(
            surface_zoom_direction("=", true, false, false, false),
            Some(ZoomDirection::In)
        );
        assert_eq!(
            surface_zoom_direction("+", false, true, false, false),
            Some(ZoomDirection::In)
        );
        assert_eq!(
            surface_zoom_direction("-", true, false, false, false),
            Some(ZoomDirection::Out)
        );
        assert_eq!(
            surface_zoom_direction("0", true, false, false, false),
            Some(ZoomDirection::Reset)
        );
        // No primary modifier, both primaries, or Alt/Fn held: not a zoom key.
        assert_eq!(
            surface_zoom_direction("=", false, false, false, false),
            None
        );
        assert_eq!(surface_zoom_direction("=", true, true, false, false), None);
        assert_eq!(surface_zoom_direction("=", true, false, true, false), None);
        assert_eq!(surface_zoom_direction("=", true, false, false, true), None);
        assert_eq!(surface_zoom_direction("a", true, false, false, false), None);
    }

    #[test]
    fn test_surface_for_contexts_priority() {
        let context = |name: &str| KeyContext::parse(name).expect("valid context");
        assert_eq!(
            surface_for_contexts(&[context("Editor")]),
            Some(ZoomSurface::Editor)
        );
        // An editor inside the agent panel zooms the agent surface.
        assert_eq!(
            surface_for_contexts(&[context("Editor"), context("AgentPanel")]),
            Some(ZoomSurface::AgentPanel)
        );
        assert_eq!(
            surface_for_contexts(&[context("ProjectPanel")]),
            Some(ZoomSurface::ProjectPanel)
        );
        assert_eq!(
            surface_for_contexts(&[context("Terminal")]),
            Some(ZoomSurface::Terminal)
        );
        assert_eq!(surface_for_contexts(&[context("Welcome")]), None);
        assert_eq!(surface_for_contexts(&[]), None);
    }

    #[test]
    fn test_panel_step() {
        assert_eq!(panel_step(ZoomDirection::In), Some(1.0));
        assert_eq!(panel_step(ZoomDirection::Out), Some(-1.0));
        assert_eq!(panel_step(ZoomDirection::Reset), None);
    }
}
