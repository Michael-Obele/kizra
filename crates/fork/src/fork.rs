//! Kizra fork behaviour lives here.
//!
//! Upstream files gain only named, budgeted seams that call into this crate.
//! `fork/fork.toml` lists those seams and `script/fork-check` enforces the list
//! in CI, so an upstream sync cannot quietly grow the fork's patch surface.

pub mod about;
pub mod bridge;
pub mod chat_fork;
pub mod chat_participants;
pub mod chat_sticky;
pub mod checkpoints;
pub mod config;
pub mod config_import;
pub mod copilotignore;
pub mod custom_agents;
pub mod extensions;
pub mod fonts;
pub mod git_publish;
pub mod markdown_preview;
pub mod markdown_preview_css;
pub mod new_thread_button;
pub mod permissions;
pub mod prompt_files;
pub mod settings_page;
pub mod skills_dirs;
pub mod slash_prompts;
pub mod vscode;
pub mod vscode_import;
pub mod zoom;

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
    git_publish::init(cx);
    markdown_preview::init(cx);
    markdown_preview_css::init(cx);
    permissions::init(cx);
    vscode::init(cx);
    new_thread_button::init(cx);
    chat_sticky::init(cx);
    chat_fork::init(cx);
    checkpoints::init(cx);
    chat_participants::init(cx);
    slash_prompts::init(cx);
    prompt_files::init(cx);
    copilotignore::init(cx);
    skills_dirs::init(cx);
    vscode_import::init(cx);
    config_import::init(cx);
    custom_agents::init(cx);
    fonts::init(cx);
    zoom::init(cx);
}
