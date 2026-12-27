//! Open VSX search overlay for the Kizra Extensions settings page.
//!
//! The settings window is a separate window without a workspace modal
//! layer, so `SettingsWindow` renders this view as an inline overlay and
//! owns its entity; dismissal travels back through `DismissEvent`.

use editor::Editor;
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, ScrollHandle,
    WeakEntity, Window, div, prelude::*, px,
};
use kizra_fork::extensions::{
    OpenVsxExtension, install_openvsx_extension_with, search_openvsx_with_client,
};
use ui::{CommonAnimationExt, prelude::*};

pub struct ExtensionSearchModal {
    editor: Entity<Editor>,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    results: Vec<OpenVsxExtension>,
    status: Option<String>,
    busy: bool,
    /// Kept for symmetry with the owner; completion goes through
    /// `crate::rebuild_extensions_page`, which finds the settings window.
    #[allow(dead_code)]
    _settings_window: WeakEntity<crate::SettingsWindow>,
    _task: Option<gpui::Task<()>>,
    /// Keeps the editor Enter-to-search action registered.
    _editor_subscription: gpui::Subscription,
}

impl EventEmitter<DismissEvent> for ExtensionSearchModal {}

impl Focusable for ExtensionSearchModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ExtensionSearchModal {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        settings_window: WeakEntity<crate::SettingsWindow>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Search Open VSX…", window, cx);
            editor
        });
        editor.focus_handle(cx).focus(window, cx);
        // Enter in a single-line editor dispatches editor::Newline, which
        // the editor consumes; register it to submit the search (same
        // precedent as the diff-review prompt editor in editor::git).
        // The container keydown Enter branch remains as a fallback when
        // the editor is not focused.
        let this_weak = cx.weak_entity();
        let editor_subscription = editor.update(cx, |editor, _cx| {
            editor.register_action(move |_: &editor::actions::Newline, window, cx| {
                if let Some(modal) = this_weak.upgrade() {
                    modal.update(cx, |modal, cx| modal.start_search(window, cx));
                }
            })
        });
        Self {
            editor,
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            results: Vec::new(),
            status: None,
            busy: false,
            _settings_window: settings_window,
            _task: None,
            _editor_subscription: editor_subscription,
        }
    }

    fn start_search(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let query = self.editor.read(cx).text(cx).trim().to_string();
        if query.is_empty() {
            self.status = Some("Type a search term first.".to_string());
            cx.notify();
            return;
        }
        self.busy = true;
        self.status = Some("Searching Open VSX…".to_string());
        self._task = Some(cx.spawn(async move |this, cx| {
            // `AsyncApp` does not deref to `App` (see report round 2), so
            // extract the client synchronously, then await with it.
            let client = cx.update(|app| kizra_fork::extensions::http_client(app));
            let result = search_openvsx_with_client(query, &client).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(results) => {
                        this.status = if results.is_empty() {
                            Some("No extensions found.".to_string())
                        } else {
                            None
                        };
                        this.results = results;
                        this.scroll_handle
                            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
                    }
                    Err(error) => {
                        this.results.clear();
                        this.status = Some(format!("Search failed: {error}"));
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn start_install(&mut self, extension: OpenVsxExtension, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = Some(format!("Installing {}…", extension.id));
        self._task = Some(cx.spawn(async move |this, cx| {
            let (client, source) = cx.update(|app| {
                (
                    kizra_fork::extensions::http_client(app),
                    kizra_fork::vscode::extension_source(app),
                )
            });
            let executor = cx.background_executor().clone();
            match install_openvsx_extension_with(&extension, &client, source, &executor).await {
                Ok(manifest) => {
                    log::info!(
                        "kizra-fork: installed extension {} ({})",
                        manifest.id,
                        manifest.dir.display()
                    );
                    // Rebuilds the Extensions page and closes this overlay.
                    cx.update(|cx| crate::rebuild_extensions_page(cx));
                }
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.busy = false;
                        this.status = Some(format!("Install failed: {error}"));
                        cx.notify();
                    })
                    .ok();
                }
            }
        }));
        cx.notify();
    }
}

impl Render for ExtensionSearchModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut results = v_flex().gap_2();
        for extension in &self.results {
            let description = extension
                .description
                .as_deref()
                .map(|text| text.chars().take(140).collect::<String>());
            let subtitle = format!(
                "{} · v{} · {} downloads{}",
                extension.id,
                extension.version,
                extension.download_count,
                if extension.verified {
                    " · verified"
                } else {
                    ""
                }
            );
            let install_extension = extension.clone();
            results = results.child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(Label::new(format!(
                                "{} {}",
                                extension.display_name, subtitle
                            )))
                            .when_some(description, |this, description| {
                                this.child(
                                    Label::new(description)
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                )
                            }),
                    )
                    .child(
                        Button::new(
                            (
                                gpui::ElementId::from("kizra-extension-install"),
                                gpui::SharedString::from(extension.id.clone()),
                            ),
                            "Install",
                        )
                        .style(ButtonStyle::Outlined)
                        .size(ButtonSize::Medium)
                        .disabled(self.busy)
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                this.start_install(install_extension.clone(), cx);
                            },
                        )),
                    ),
            );
        }

        v_flex()
            .id("kizra-extension-search")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.emit(DismissEvent);
                    }
                    "enter" => this.start_search(window, cx),
                    _ => {}
                }
            }))
            .w(px(620.))
            .max_w_full()
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().colors().border)
            .bg(cx.theme().colors().elevated_surface_background)
            .shadow_lg()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .child(Label::new("Search Open VSX").size(LabelSize::Large))
                    .child(
                        Button::new("kizra-extension-search-close", "Close")
                            .style(ButtonStyle::OutlinedGhost)
                            .size(ButtonSize::Medium)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(DismissEvent);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.editor.clone()))
                    .child(
                        Button::new("kizra-extension-search-run", "Search")
                            .style(ButtonStyle::Filled)
                            .size(ButtonSize::Medium)
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_search(window, cx);
                            })),
                    ),
            )
            .when_some(self.status.clone(), |this, status| {
                this.child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .when(self.busy, |this| {
                            this.child(
                                Icon::new(IconName::LoadCircle)
                                    .size(IconSize::Small)
                                    .color(Color::Muted)
                                    .with_rotate_animation(2),
                            )
                        })
                        .child(
                            Label::new(status)
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                )
            })
            .child(
                div()
                    .id("kizra-extension-results")
                    .max_h(px(340.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .child(results),
            )
    }
}
