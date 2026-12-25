//! Kizra fork behaviour lives here.
//!
//! Upstream files gain only named, budgeted seams that call into this crate.
//! `fork/fork.toml` lists those seams and `script/fork-check` enforces the list
//! in CI, so an upstream sync cannot quietly grow the fork's patch surface.

pub mod about;
pub mod permissions;

pub use about::about_close_button;
pub use permissions::permissions_button;

use gpui::App;

/// The fork's product name. The binary and path names derive from it.
pub const FORK_NAME: &str = "Kizra";

/// Initializes every fork-owned feature.
///
/// Called once from `crates/zed/src/main.rs`. Keep this cheap: a feature
/// registers its own settings and checks its own enable flag where it is used,
/// so a disabled feature costs nothing at startup.
pub fn init(cx: &mut App) {
    permissions::init(cx);
}
