//! About window controls owned by the fork.

use ui::{Tooltip, prelude::*};

/// Close button for the About window.
pub fn about_close_button() -> IconButton {
    IconButton::new("close_about", IconName::Close)
        .icon_size(IconSize::Small)
        .aria_label("Close")
        .tooltip(Tooltip::text("Close"))
        .on_click(|_, window, _cx| {
            window.remove_window();
        })
}
