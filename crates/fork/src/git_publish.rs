//! Publish flow for repositories with no remote yet (VS Code-style).
//!
//! When the git panel's Push action finds no remote, this module's modal
//! offers two ways forward: create the repository on GitHub with the `gh`
//! CLI and push, or add any remote by URL and push with upstream.
//!
//! Trust note: subprocesses run as argv arrays (never a shell) in the
//! repository directory, but they still inherit that repository's git
//! config, exactly like running git in a terminal — hooks (including
//! pre-push) and credential helpers configured in the repo may run. Only
//! user-supplied names, owners, URLs and branches are validated before
//! any process runs; repository config itself is trusted local state.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use editor::Editor;
use gpui::{
    Action as _, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Global,
    Subscription, Task, WeakEntity, Window, div, prelude::*,
};
use ui::prelude::*;
use workspace::{
    ModalView, Workspace,
    notifications::{NotificationId, simple_message_notification::MessageNotification},
};

use crate::config;

const ENABLED_KEY: &str = "git_publish_enabled";
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(120);
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_URL_LEN: usize = 2048;
const MAX_BRANCH_LEN: usize = 255;
const MAX_DESCRIPTION_LEN: usize = 1000;

struct GitPublishEnabled(bool);

impl Global for GitPublishEnabled {}

pub fn init(cx: &mut App) {
    cx.set_global(GitPublishEnabled(config::load_bool(ENABLED_KEY)));
}

pub fn enabled(cx: &App) -> bool {
    // Fail closed when init never ran: this module gates subprocess
    // execution, so a missing global must not silently enable it.
    cx.try_global::<GitPublishEnabled>()
        .is_some_and(|global| global.0)
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {ENABLED_KEY}");
        config::notify_save_error(cx);
        return false;
    }
    cx.set_global(GitPublishEnabled(enabled));
    cx.refresh_windows();
    true
}

/// Opens the publish modal on `workspace` for the repository at `workdir`.
pub fn open_publish_modal(
    workspace: WeakEntity<Workspace>,
    workdir: PathBuf,
    branch_name: String,
    window: &mut Window,
    cx: &mut App,
) {
    let result = workspace.update(cx, |workspace, cx| {
        workspace.toggle_modal(window, cx, |window, cx| {
            GitPublishModal::new(workdir.clone(), branch_name.clone(), window, cx)
        });
    });
    if let Err(error) = result {
        log::warn!("kizra-fork: failed to open git publish modal: {error}");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublishMode {
    Github,
    RemoteUrl,
}

struct GitPublishNotification;

pub struct GitPublishModal {
    workdir: PathBuf,
    branch_name: String,
    mode: PublishMode,
    private_repo: bool,
    name_editor: Entity<Editor>,
    owner_editor: Entity<Editor>,
    description_editor: Entity<Editor>,
    url_editor: Entity<Editor>,
    known_owner: Option<String>,
    error: Option<String>,
    busy: bool,
    _task: Option<Task<()>>,
    _owner_task: Option<Task<()>>,
    _editor_subscriptions: Vec<Subscription>,
}

impl EventEmitter<DismissEvent> for GitPublishModal {}

impl ModalView for GitPublishModal {
    fn on_before_dismiss(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> workspace::DismissDecision {
        // Window close bypasses modal dismissal; a busy publish abandoned
        // that way is dropped with its window/task, not completed.
        if self.busy {
            workspace::DismissDecision::Dismiss(false)
        } else {
            workspace::DismissDecision::Dismiss(true)
        }
    }
}

impl Focusable for GitPublishModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            PublishMode::Github => self.name_editor.focus_handle(cx),
            PublishMode::RemoteUrl => self.url_editor.focus_handle(cx),
        }
    }
}

fn make_editor(
    window: &mut Window,
    cx: &mut Context<GitPublishModal>,
    placeholder: &str,
    initial: &str,
) -> Entity<Editor> {
    cx.new(|cx| {
        let mut editor = Editor::single_line(window, cx);
        editor.set_placeholder_text(placeholder, window, cx);
        if !initial.is_empty() {
            editor.set_text(initial, window, cx);
        }
        editor
    })
}

fn suggested_remote_url(owner: &str, raw_name: &str) -> Option<String> {
    let name = sanitize_repo_name(raw_name);
    if is_valid_owner(owner) && is_valid_repo_name(&name) {
        Some(format!("git@github.com:{owner}/{name}.git"))
    } else {
        None
    }
}

impl GitPublishModal {
    fn new(
        workdir: PathBuf,
        branch_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let suggested_name = workdir
            .file_name()
            .map(|name| sanitize_repo_name(&name.to_string_lossy()))
            .unwrap_or_else(|| "repository".to_string());
        let name_editor = make_editor(window, cx, "Repository name", &suggested_name);
        let owner_editor = make_editor(window, cx, "GitHub owner", "");
        let description_editor = make_editor(window, cx, "Description (optional)", "");
        let url_editor = make_editor(window, cx, "git@github.com:owner/repository.git", "");

        // Enter in a single-line editor dispatches editor::Newline, which
        // the editor consumes; register it to submit (same precedent as
        // the extension search overlay in settings_ui).
        let this_weak = cx.weak_entity();
        let mut editor_subscriptions = Vec::new();
        for editor in [
            &name_editor,
            &owner_editor,
            &description_editor,
            &url_editor,
        ] {
            let weak_for_editor = this_weak.clone();
            editor_subscriptions.push(editor.update(cx, |editor, _cx| {
                editor.register_action(move |_: &editor::actions::Newline, window, cx| {
                    if let Some(modal) = weak_for_editor.upgrade() {
                        modal.update(cx, |modal, cx| modal.submit(window, cx));
                    }
                })
            }));
        }

        name_editor.focus_handle(cx).focus(window, cx);

        let mut modal = Self {
            workdir,
            branch_name,
            mode: PublishMode::Github,
            private_repo: true,
            name_editor,
            owner_editor,
            description_editor,
            url_editor,
            known_owner: None,
            error: None,
            busy: false,
            _task: None,
            _owner_task: None,
            _editor_subscriptions: editor_subscriptions,
        };

        // Prefill the owner (and, in URL mode, the suggested remote URL)
        // from `gh` when it is available and signed in.
        modal._owner_task = Some(cx.spawn(async move |this, cx| {
            let owner = cx.background_spawn(async { probe_gh_owner() }).await;
            this.update_in(cx, |this, window, cx| {
                if let Some(owner) = owner {
                    this.known_owner = Some(owner.clone());
                    if this.owner_editor.read(cx).text(cx).trim().is_empty() {
                        this.owner_editor
                            .update(cx, |editor, cx| editor.set_text(owner.clone(), window, cx));
                    }
                    if this.mode == PublishMode::RemoteUrl
                        && this.url_editor.read(cx).text(cx).trim().is_empty()
                    {
                        let name = this.name_editor.read(cx).text(cx);
                        if let Some(suggestion) = suggested_remote_url(&owner, &name) {
                            this.url_editor
                                .update(cx, |editor, cx| editor.set_text(suggestion, window, cx));
                        }
                    }
                    cx.notify();
                }
            })
            .ok();
        }));

        modal
    }

    fn editor_text(&self, editor: &Entity<Editor>, cx: &App) -> String {
        editor.read(cx).text(cx).trim().to_string()
    }

    fn set_mode(&mut self, mode: PublishMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.mode == mode {
            return;
        }
        self.mode = mode;
        self.error = None;
        match mode {
            PublishMode::Github => {
                self.name_editor.focus_handle(cx).focus(window, cx);
            }
            PublishMode::RemoteUrl => {
                if self.url_editor.read(cx).text(cx).trim().is_empty()
                    && let Some(owner) = self.known_owner.clone()
                {
                    let name = self.name_editor.read(cx).text(cx);
                    if let Some(suggestion) = suggested_remote_url(&owner, &name) {
                        self.url_editor
                            .update(cx, |editor, cx| editor.set_text(suggestion, window, cx));
                    }
                }
                self.url_editor.focus_handle(cx).focus(window, cx);
            }
        }
        cx.notify();
    }

    fn request_cancel(&mut self, cx: &mut Context<Self>) {
        if !self.busy {
            cx.emit(DismissEvent);
        }
    }

    fn cancel(&mut self, _: &menu::Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        self.request_cancel(cx);
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        cx.emit(DismissEvent);
        window.dispatch_action(
            zed_actions::OpenSettingsPage {
                page: "Kizra".to_string(),
                target: None,
            }
            .boxed_clone(),
            cx,
        );
    }

    fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }

        let workdir = self.workdir.clone();
        let branch_name = self.branch_name.clone();
        let resolve_workdir = workdir.clone();
        let resolve_branch = branch_name.clone();
        let mode = self.mode;
        let operation: Box<dyn FnOnce(String) -> anyhow::Result<String> + Send> = match mode {
            PublishMode::Github => {
                let name = self.editor_text(&self.name_editor, cx);
                let owner = self.editor_text(&self.owner_editor, cx);
                let description_raw = self.editor_text(&self.description_editor, cx);
                if !is_valid_repo_name(&name) {
                    self.error = Some(
                        "Repository name must be 1-100 characters of letters, digits, \
                         '.' '_' '-', starting with a letter or digit."
                            .to_string(),
                    );
                    cx.notify();
                    return;
                }
                if !is_valid_owner(&owner) {
                    self.error = Some(
                        "Enter a valid GitHub owner: up to 39 characters of letters, \
                         digits and hyphens, not starting or ending with a hyphen."
                            .to_string(),
                    );
                    cx.notify();
                    return;
                }
                let description: String = description_raw
                    .chars()
                    .filter(|character| !character.is_control())
                    .collect();
                let description = description.trim().to_string();
                if description.chars().count() > MAX_DESCRIPTION_LEN {
                    self.error = Some(format!(
                        "Description is too long (max {MAX_DESCRIPTION_LEN} characters)."
                    ));
                    cx.notify();
                    return;
                }
                let is_private = self.private_repo;
                let description = (!description.is_empty()).then_some(description);
                let success_message = format!("Published {owner}/{name}");
                Box::new(move |branch| {
                    publish_github(
                        &workdir,
                        &owner,
                        &name,
                        is_private,
                        description.as_deref(),
                        &branch,
                    )?;
                    anyhow::Ok(success_message)
                })
            }
            PublishMode::RemoteUrl => {
                let url = self.editor_text(&self.url_editor, cx);
                if !is_safe_remote_url(&url) {
                    self.error = Some(
                        "Enter a valid remote URL, e.g. git@github.com:owner/repository.git, \
                         an https:// or ssh:// URL, or a local path."
                            .to_string(),
                    );
                    cx.notify();
                    return;
                }
                if !is_valid_branch_name(&branch_name) {
                    self.error = Some("The current branch name is not safe to push.".to_string());
                    cx.notify();
                    return;
                }
                Box::new(move |branch| {
                    add_remote_and_push(&workdir, &url, &branch)?;
                    anyhow::Ok("Pushed to origin".to_string())
                })
            }
        };

        self.error = None;
        self.busy = true;
        cx.notify();

        // The workspace is reached through the window on completion.
        // Resolve the branch first and store it back so the header
        // shows the branch actually being published.
        self._task = Some(cx.spawn(async move |this, cx| {
            let resolved = {
                let workdir = resolve_workdir;
                let branch_name = resolve_branch;
                cx.background_spawn(async move { resolve_current_branch(&workdir, &branch_name) })
                    .await
            };
            this.update(cx, |this, cx| {
                this.branch_name = resolved.clone();
                cx.notify();
            })
            .ok();
            let result = cx
                .background_spawn(async move { operation(resolved) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(message) => {
                        if let Some(workspace) = Workspace::for_window(window, cx) {
                            workspace.update(cx, |workspace, cx| {
                                workspace.show_notification(
                                    NotificationId::unique::<GitPublishNotification>(),
                                    cx,
                                    |cx| {
                                        cx.new(|cx| {
                                            MessageNotification::new(message.clone(), cx)
                                                .with_title("Kizra")
                                        })
                                    },
                                );
                            });
                        }
                        cx.emit(DismissEvent);
                    }
                    Err(error) => {
                        log::warn!(
                            "kizra-fork: git publish failed: {}",
                            scrub_credentials(&error.to_string())
                        );
                        this.error = Some(scrub_credentials(&error.to_string()));
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    fn field(
        &self,
        id: &'static str,
        label: &str,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme_colors = cx.theme().colors();
        v_flex()
            .gap_1()
            .child(Label::new(label.to_string()).size(LabelSize::Small))
            .child(
                div()
                    .id(id)
                    .track_focus(&editor.focus_handle(cx))
                    .h_8()
                    .min_w_0()
                    .py_1()
                    .px_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme_colors.border)
                    .bg(theme_colors.editor_background)
                    .child(editor.clone()),
            )
    }

    fn segmented_button(&self, id: &'static str, label: &str, selected: bool) -> Button {
        Button::new(id, label)
            .style(if selected {
                ButtonStyle::Filled
            } else {
                ButtonStyle::Outlined
            })
            .size(ButtonSize::Medium)
            .disabled(self.busy)
    }
}

impl Render for GitPublishModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode_buttons = h_flex()
            .gap_2()
            .child(
                self.segmented_button(
                    "git-publish-mode-github",
                    "GitHub",
                    self.mode == PublishMode::Github,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_mode(PublishMode::Github, window, cx);
                })),
            )
            .child(
                self.segmented_button(
                    "git-publish-mode-url",
                    "Remote URL",
                    self.mode == PublishMode::RemoteUrl,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_mode(PublishMode::RemoteUrl, window, cx);
                })),
            );

        let mut body = v_flex().gap_3().child(mode_buttons);

        match self.mode {
            PublishMode::Github => {
                body = body
                    .child(self.field(
                        "git-publish-name-field",
                        "Repository name",
                        &self.name_editor,
                        cx,
                    ))
                    .child(self.field("git-publish-owner-field", "Owner", &self.owner_editor, cx))
                    .child(
                        v_flex()
                            .gap_1()
                            .child(Label::new("Visibility").size(LabelSize::Small))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        self.segmented_button(
                                            "git-publish-private",
                                            "Private",
                                            self.private_repo,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if !this.busy {
                                                    this.private_repo = true;
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                                    .child(
                                        self.segmented_button(
                                            "git-publish-public",
                                            "Public",
                                            !self.private_repo,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if !this.busy {
                                                    this.private_repo = false;
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(self.field(
                        "git-publish-description-field",
                        "Description (optional)",
                        &self.description_editor,
                        cx,
                    ));
            }
            PublishMode::RemoteUrl => {
                body = body
                    .child(self.field("git-publish-url-field", "Remote URL", &self.url_editor, cx))
                    .child(
                        Label::new("Added as remote \"origin\" and pushed with upstream.")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    );
            }
        }

        if let Some(error) = self.error.clone() {
            body = body.child(Label::new(error).size(LabelSize::Small).color(Color::Error));
        }

        body = body.child(
            h_flex()
                .gap_4()
                .justify_end()
                .child(
                    Button::new("git-publish-cancel", "Cancel")
                        .style(ButtonStyle::OutlinedGhost)
                        .size(ButtonSize::Medium)
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_cancel(cx);
                        })),
                )
                .child(
                    Button::new(
                        "git-publish-submit",
                        if self.busy {
                            "Publishing…"
                        } else {
                            "Publish"
                        },
                    )
                    .style(ButtonStyle::Filled)
                    .size(ButtonSize::Medium)
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit(window, cx);
                    })),
                ),
        );

        v_flex()
            .id("git-publish-modal")
            .key_context("GitPublish")
            .track_focus(&self.focus_handle(cx))
            .on_action(cx.listener(Self::cancel))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _window, cx| {
                // Escape only: Enter activates the focused control, and
                // in editors it submits via the Newline registration.
                if event.keystroke.key == "escape" {
                    this.request_cancel(cx);
                }
            }))
            .w(px(480.))
            .max_w_full()
            .p_4()
            .gap_3()
            .elevation_3(cx)
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().colors().border)
            .bg(cx.theme().colors().elevated_surface_background)
            .child(
                v_flex().gap_1()
                    .child(Label::new("Publish Repository").size(LabelSize::Large))
                    .child(
                        Label::new(format!(
                            "This repository has no remote yet. Publishing \"{}\" creates one and pushes it.",
                            self.branch_name
                        ))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    ),
            )
            .child(body)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Label::new("Tip: turn this off anytime.")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        Button::new("git-publish-open-settings", "Turn off in Kizra settings")
                            .style(ButtonStyle::OutlinedGhost)
                            .size(ButtonSize::Compact)
                            .label_size(LabelSize::Small)
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_settings(window, cx);
                            })),
                    ),
            )
    }
}

/// Whether `name` matches `^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$` and is not
/// `.` or `..`.
pub fn is_valid_repo_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 100 || name == "." || name == ".." {
        return false;
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
}

/// Whether `owner` matches `^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38}[A-Za-z0-9])?$`.
pub fn is_valid_owner(owner: &str) -> bool {
    if owner.is_empty() || owner.len() > 39 || owner.contains("--") {
        return false;
    }
    let mut chars = owner.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    let bytes = owner.as_bytes();
    if bytes.len() > 1 && !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    owner
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '-')
}

/// Mirror of `git check-ref-format` essentials, plus the refspec guards
/// (leading `+`/`-`/`.`/`/`) that keep a branch safe as push argv.
pub fn is_valid_branch_name(branch: &str) -> bool {
    if branch.is_empty() || branch.len() > MAX_BRANCH_LEN {
        return false;
    }
    if branch.starts_with(['+', '-', '.', '/']) {
        return false;
    }
    if branch.ends_with(['.', '/'])
        || branch.contains("..")
        || branch.contains("//")
        || branch.contains("@{")
    {
        return false;
    }
    if branch
        .split('/')
        .any(|component| component.starts_with('.') || component.ends_with(".lock"))
    {
        return false;
    }
    !branch.chars().any(|character| {
        character.is_control()
            || matches!(character, ' ' | ':' | '*' | '?' | '[' | '\\' | '~' | '^')
    })
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.starts_with('-') {
        return false;
    }
    if let Some(inner) = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        // Bracketed IPv6 literal.
        return !inner.is_empty()
            && inner
                .chars()
                .all(|character| character.is_ascii_hexdigit() || matches!(character, ':' | '.'));
    }
    host.chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '-'))
}

struct SplitAuthority<'a> {
    userinfo: Option<&'a str>,
    host: &'a str,
    port: Option<&'a str>,
}

/// Splits `authority` at the last `@` (userinfo) and the host/port colon.
fn split_authority(authority: &str) -> Option<SplitAuthority<'_>> {
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(at) => (Some(&authority[..at]), &authority[at + 1..]),
        None => (None, authority),
    };
    if hostport.starts_with('[') {
        let close = hostport.find(']')?;
        let host = &hostport[..close + 1];
        let rest = &hostport[close + 1..];
        let port = if rest.is_empty() {
            None
        } else {
            Some(rest.strip_prefix(':')?)
        };
        return Some(SplitAuthority {
            userinfo,
            host,
            port,
        });
    }
    let (host, port) = match hostport.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (hostport, None),
    };
    Some(SplitAuthority {
        userinfo,
        host,
        port,
    })
}

/// Case-insensitive substring check for a percent-encoded byte (`%3a`).
fn contains_percent_encoded(text: &str, code: &str) -> bool {
    text.to_ascii_lowercase().contains(code)
}

fn is_valid_port(port: Option<&str>) -> bool {
    port.is_none_or(|port| {
        !port.is_empty()
            && port.chars().all(|character| character.is_ascii_digit())
            && port.parse::<u16>().is_ok()
    })
}

fn is_windows_path(url: &str) -> bool {
    let bytes = url.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    drive || (url.starts_with("\\\\") && url.len() > 2)
}

/// Whether `url` is a remote URL shape that is safe to pass as a single
/// argv entry to `git remote add` / `git push`: scp-like (`user@host:path`),
/// an `https://`, `http://`, `ssh://` or `file://` URL with a validated
/// authority, or a local path (including Windows drive/UNC paths).
/// Leading `-` (option injection), whitespace/control characters, helper
/// forms (`ext::…`), and credentials in http(s) userinfo are rejected.
pub fn is_safe_remote_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > MAX_URL_LEN
        || url.starts_with('-')
        || url
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return false;
    }

    if is_windows_path(url) {
        return true;
    }

    if let Some(scheme_end) = url.find("://") {
        let scheme = url[..scheme_end].to_ascii_lowercase();
        let rest = &url[scheme_end + 3..];
        let (authority, _) = match rest.split_once('/') {
            Some((authority, path)) => (authority, path),
            None => (rest, ""),
        };
        if authority.contains('\\') || authority.contains('#') {
            return false;
        }
        if scheme == "file" {
            if rest.is_empty() {
                return false;
            }
            if authority.is_empty() {
                return true;
            }
            // fall through to authority checks below
        } else if !matches!(scheme.as_str(), "https" | "http" | "ssh") {
            return false;
        }
        let Some(split) = split_authority(authority) else {
            return false;
        };
        if scheme != "file" && split.host.is_empty() {
            return false;
        }
        if let Some(userinfo) = split.userinfo
            && (userinfo.is_empty()
                || userinfo.starts_with('-')
                || userinfo.contains(':')
                || contains_percent_encoded(userinfo, "%3a")
                || contains_percent_encoded(userinfo, "%40"))
        {
            return false;
        }
        return is_valid_host(split.host) && is_valid_port(split.port);
    }

    // Reject transport helper forms (`ext::sh -c …`, `fd::17`, …): a `::`
    // before the first `/` in a non-URL string.
    let head_end = url.find('/').unwrap_or(url.len());
    if url[..head_end].contains("::") {
        return false;
    }

    // Scp-like syntax: user@host:path
    if url.contains('@') {
        let Some((user, rest)) = url.rsplit_once('@') else {
            return false;
        };
        if user.is_empty()
            || user.starts_with('-')
            || !user.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
            })
        {
            return false;
        }
        let Some((host, path)) = rest.split_once(':') else {
            return false;
        };
        return is_valid_host(host) && !path.is_empty();
    }

    // Local paths: absolute (POSIX or Windows, handled above), or
    // explicitly relative.
    url.starts_with('/') || url.starts_with("./") || url.starts_with("../")
}

/// Strips userinfo from a URL for log lines, keeping scheme, host and path.
/// The userinfo ends at the last `@` in the authority.
pub fn redacted(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let after_scheme = &url[scheme_end + 3..];
    let authority_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let Some(at) = authority.rfind('@') else {
        return url.to_string();
    };
    format!("{}***@{}", &url[..scheme_end + 3], &after_scheme[at + 1..])
}

const TOKEN_PREFIXES: [&str; 6] = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"];

fn is_token_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | '-')
}

/// Byte index where the password part of `userinfo` starts, splitting
/// on `:` or the percent-encoded `%3A` separator.
fn userinfo_password_start(userinfo: &str) -> Option<usize> {
    let bytes = userinfo.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b':' {
            return Some(index);
        }
        if index + 2 < bytes.len()
            && bytes[index] == b'%'
            && bytes[index + 1] == b'3'
            && (bytes[index + 2] == b'A' || bytes[index + 2] == b'a')
        {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// Scrubs credentials from subprocess output before it reaches logs or
/// the modal: passwords in URL userinfo (keeping `user:***`) and common
/// token shapes. Regex-free manual scan.
pub fn scrub_credentials(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    // URL passwords: scheme://userinfo@host — last `@` in the authority.
    while let Some(scheme_end) = rest.find("://") {
        result.push_str(&rest[..scheme_end + 3]);
        rest = &rest[scheme_end + 3..];
        let authority_end = rest
            .find(|character: char| {
                character == '/'
                    || character.is_whitespace()
                    || matches!(character, '"' | '\'' | '<' | '>')
            })
            .unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        match authority.rfind('@') {
            Some(at) => {
                let userinfo = &authority[..at];
                match userinfo_password_start(userinfo) {
                    Some(start) => {
                        result.push_str(&userinfo[..start]);
                        result.push_str(":***");
                    }
                    None => result.push_str(userinfo),
                }
                result.push('@');
                result.push_str(&authority[at + 1..]);
            }
            None => result.push_str(authority),
        }
        rest = &rest[authority_end..];
        if rest.is_empty() {
            break;
        }
    }
    result.push_str(rest);

    // Token-shaped strings.
    let mut scrubbed = String::with_capacity(result.len());
    let mut remaining: &str = &result;
    loop {
        let mut earliest: Option<(usize, usize)> = None;
        for prefix in TOKEN_PREFIXES {
            if let Some(index) = remaining.find(prefix) {
                let candidate = (index, prefix.len());
                if earliest.is_none_or(|current| candidate.0 < current.0) {
                    earliest = Some(candidate);
                }
            }
        }
        let Some((index, prefix_len)) = earliest else {
            scrubbed.push_str(remaining);
            break;
        };
        scrubbed.push_str(&remaining[..index]);
        let after_prefix = &remaining[index + prefix_len..];
        let token_len = after_prefix
            .chars()
            .take_while(|character| is_token_char(*character))
            .map(char::len_utf8)
            .sum::<usize>();
        if token_len > 0 {
            scrubbed.push_str("***");
            remaining = &after_prefix[token_len..];
        } else {
            scrubbed.push_str(&remaining[index..index + prefix_len]);
            remaining = after_prefix;
        }
    }
    scrubbed
}

/// Sanitizes a folder name into a repository name candidate.
pub fn sanitize_repo_name(raw: &str) -> String {
    let mapped: String = raw
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                character
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = mapped.trim_matches(['.', '_', '-']);
    let capped: String = trimmed.chars().take(100).collect();
    let capped = capped.trim_end_matches(['.', '_', '-']);
    if capped.is_empty() {
        "repository".to_string()
    } else {
        capped.to_string()
    }
}

/// Builds the `gh repo create` argv for publishing the repository in the
/// current directory. `--source .` names the existing local repository
/// (per `gh repo create --help`); `--push` pushes its commits.
pub fn build_gh_create_args(
    owner: &str,
    name: &str,
    is_private: bool,
    description: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "repo".to_string(),
        "create".to_string(),
        format!("{owner}/{name}"),
        "--source".to_string(),
        ".".to_string(),
        "--remote".to_string(),
        "origin".to_string(),
        "--push".to_string(),
        if is_private {
            "--private".to_string()
        } else {
            "--public".to_string()
        },
    ];
    if let Some(description) = description
        && !description.trim().is_empty()
    {
        args.push(format!("--description={}", description.trim()));
    }
    args
}

#[derive(Debug, PartialEq, Eq)]
struct RemoteKey {
    userinfo: Option<String>,
    host: Option<String>,
    path: String,
}

fn normalize_remote_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    trimmed.trim_end_matches('/').to_string()
}

/// Canonical key for comparing remote URLs across forms. Host is
/// lowercased with a default port stripped; the path loses trailing
/// slashes and one `.git` suffix.
fn normalize_remote_url(url: &str) -> Option<RemoteKey> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    if is_windows_path(url)
        || url.starts_with('/')
        || url.starts_with("./")
        || url.starts_with("../")
    {
        return Some(RemoteKey {
            userinfo: None,
            host: None,
            path: url.trim_end_matches(['/', '\\']).to_string(),
        });
    }
    if let Some(scheme_end) = url.find("://") {
        let scheme = url[..scheme_end].to_ascii_lowercase();
        let rest = &url[scheme_end + 3..];
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, path),
            None => (rest, ""),
        };
        let split = split_authority(authority)?;
        let default_port = match scheme.as_str() {
            "https" => Some(443),
            "http" => Some(80),
            "ssh" => Some(22),
            _ => None,
        };
        let port_suffix = match split.port {
            Some(port) => match port.parse::<u16>() {
                Ok(value) if Some(value) != default_port => format!(":{value}"),
                Ok(_) => String::new(),
                Err(_) => return None,
            },
            None => String::new(),
        };
        return Some(RemoteKey {
            userinfo: split.userinfo.map(str::to_string),
            host: Some(format!(
                "{}{}",
                split.host.to_ascii_lowercase(),
                port_suffix
            )),
            path: normalize_remote_path(path),
        });
    }
    // Scp-like: user@host:path
    let (user, rest) = url.rsplit_once('@')?;
    let (host, path) = rest.split_once(':')?;
    Some(RemoteKey {
        userinfo: Some(user.to_string()),
        host: Some(host.to_ascii_lowercase()),
        path: normalize_remote_path(path),
    })
}

/// Whether two remote URLs denote the same place across forms
/// (`git@host:owner/repo.git` vs `https://host/owner/repo`). GitHub
/// paths compare case-insensitively; other paths compare exactly.
pub fn remote_urls_equal(left: &str, right: &str) -> bool {
    let (Some(left_key), Some(right_key)) =
        (normalize_remote_url(left), normalize_remote_url(right))
    else {
        return false;
    };
    match (&left_key.host, &right_key.host) {
        (Some(left_host), Some(right_host)) => {
            left_host == right_host
                && (left_key.path == right_key.path
                    || (left_host == "github.com"
                        && left_key.path.eq_ignore_ascii_case(&right_key.path)))
        }
        (None, None) => left_key.path == right_key.path,
        _ => false,
    }
}

/// Strict variant of [`remote_urls_equal`] that also requires identical
/// userinfo. Used for the named-remote fallback re-verification, where
/// the push target identity must not drift between check and push.
pub fn remote_urls_equal_strict(left: &str, right: &str) -> bool {
    let (Some(left_key), Some(right_key)) =
        (normalize_remote_url(left), normalize_remote_url(right))
    else {
        return false;
    };
    left_key.userinfo == right_key.userinfo && remote_urls_equal(left, right)
}

/// Whether `url` points at `github.com/{owner}/{name}` in any form.
pub fn github_remote_matches(url: &str, owner: &str, name: &str) -> bool {
    let Some(key) = normalize_remote_url(url) else {
        return false;
    };
    key.host.as_deref() == Some("github.com")
        && key.path.eq_ignore_ascii_case(&format!("{owner}/{name}"))
}

fn stderr_tail(output: &std::process::Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    if text.trim().is_empty() {
        text = String::from_utf8_lossy(&output.stdout).into_owned();
    }
    let scrubbed = scrub_credentials(text.trim());
    let tail: String = scrubbed
        .chars()
        .rev()
        .take(500)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    tail.trim().to_string()
}

const GIT_ENV_TO_REMOVE: [&str; 9] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_NAMESPACE",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

const MAX_DRAINED_BYTES: usize = 1024 * 1024;

/// Reads a pipe to EOF, keeping at most [`MAX_DRAINED_BYTES`] and
/// discarding the rest so a verbose child never blocks on a full pipe.
fn drain_pipe<R: std::io::Read>(mut pipe: R) -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                if buffer.len() < MAX_DRAINED_BYTES {
                    let take = (MAX_DRAINED_BYTES - buffer.len()).min(count);
                    buffer.extend_from_slice(&chunk[..take]);
                }
            }
        }
    }
    buffer
}

/// Runs a subprocess with a scrubbed git environment, captured output,
/// and a wall-clock timeout (child is killed on expiry). `git`
/// invocations get `-c core.fsmonitor=false` prepended (argv, not config
/// files) so a repo-configured fsmonitor daemon is never started by the
/// probe/remote commands.
fn run_command_timed(
    program: &str,
    args: &[String],
    workdir: Option<&Path>,
    timeout: Duration,
) -> anyhow::Result<std::process::Output> {
    let mut full_args: Vec<String> = Vec::new();
    if program == "git" {
        full_args.push("-c".to_string());
        full_args.push("core.fsmonitor=false".to_string());
    }
    full_args.extend(args.iter().cloned());

    let mut command = Command::new(program);
    command
        .args(&full_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0");
    for key in GIT_ENV_TO_REMOVE {
        command.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        let key_name = key.to_string_lossy();
        // Windows env names are case-insensitive; match lowercased there.
        let is_config_env = if cfg!(windows) {
            let lower = key_name.to_ascii_lowercase();
            lower.starts_with("git_config_key_") || lower.starts_with("git_config_value_")
        } else {
            key_name.starts_with("GIT_CONFIG_KEY_") || key_name.starts_with("GIT_CONFIG_VALUE_")
        };
        if is_config_env {
            command.env_remove(key);
        }
    }
    if let Some(workdir) = workdir {
        command.current_dir(workdir);
    }

    let mut child = command
        .spawn()
        .map_err(|error| anyhow::Error::new(error).context(format!("failed to run {program}")))?;

    // Drain both pipes on threads so a chatty child cannot deadlock on a
    // full pipe while we poll for exit.
    let (tx, rx) = mpsc::channel::<(bool, Vec<u8>)>();
    let stdout_pipe = child.stdout.take();
    let stdout_tx = tx.clone();
    std::thread::spawn(move || {
        let buffer = stdout_pipe.map(drain_pipe).unwrap_or_default();
        let _ = stdout_tx.send((true, buffer));
    });
    let stderr_pipe = child.stderr.take();
    std::thread::spawn(move || {
        let buffer = stderr_pipe.map(drain_pipe).unwrap_or_default();
        let _ = tx.send((false, buffer));
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    if let Err(error) = child.kill() {
                        log::warn!("kizra-fork: failed to kill timed-out {program}: {error}");
                    }
                    let _ = child.wait();
                    anyhow::bail!("{program} timed out after {}s", timeout.as_secs());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                anyhow::bail!("failed to wait for {program}: {error}");
            }
        }
    };

    // Bounded grace: a grandchild inheriting the pipes (e.g. a hook)
    // can outlive the child and hold them open; after the grace we
    // detach the drain threads instead of blocking forever.
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    for _ in 0..2 {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok((true, buffer)) => stdout = buffer,
            Ok((false, buffer)) => stderr = buffer,
            Err(_) => break,
        }
    }

    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn run_command(
    program: &str,
    args: &[String],
    workdir: &Path,
) -> anyhow::Result<std::process::Output> {
    run_command_timed(program, args, Some(workdir), PUBLISH_TIMEOUT)
}

fn check_output(
    program: &str,
    output: &std::process::Output,
    failure_prefix: &str,
) -> anyhow::Result<()> {
    if output.status.success() {
        Ok(())
    } else {
        let tail = stderr_tail(output);
        if tail.is_empty() {
            anyhow::bail!("{failure_prefix} ({program} exited with {})", output.status)
        } else {
            anyhow::bail!("{failure_prefix}: {tail}")
        }
    }
}

/// The current `origin` URL from repo config, when one is configured.
fn origin_url(workdir: &Path) -> anyhow::Result<Option<String>> {
    let remote_output = run_command("git", &["remote".to_string()], workdir)?;
    check_output("git", &remote_output, "git remote failed")?;
    let remotes = String::from_utf8_lossy(&remote_output.stdout);
    if !remotes.lines().any(|line| line.trim() == "origin") {
        return Ok(None);
    }
    let url_output = run_command(
        "git",
        &[
            "remote".to_string(),
            "get-url".to_string(),
            "origin".to_string(),
        ],
        workdir,
    )?;
    check_output("git", &url_output, "git remote get-url failed")?;
    Ok(Some(
        String::from_utf8_lossy(&url_output.stdout)
            .trim()
            .to_string(),
    ))
}

fn refusal_for_existing_origin(existing: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "origin already points to {} — refusing to rewrite it; fix with git remote set-url in a terminal",
        redacted(existing)
    )
}

/// Pushes `branch` by explicit URL argv, then points the branch upstream
/// at `origin`. Pushing by URL (not the `origin` name) keeps a config
/// change between the origin check and the push from redirecting the
/// push; the named-remote fallback re-verifies origin first.
fn push_upstream_by_url(workdir: &Path, url: &str, branch: &str) -> anyhow::Result<()> {
    let push_output = run_command(
        "git",
        &[
            "push".to_string(),
            "-u".to_string(),
            url.to_string(),
            branch.to_string(),
        ],
        workdir,
    )?;
    check_output("git", &push_output, "git push failed")?;

    let upstream_arg = format!("--set-upstream-to=origin/{branch}");
    let set_output = run_command(
        "git",
        &["branch".to_string(), upstream_arg, branch.to_string()],
        workdir,
    )?;
    if set_output.status.success() {
        return Ok(());
    }

    // No remote-tracking ref yet (direct-URL pushes do not create one):
    // re-verify origin still points at the validated URL (strictly,
    // including userinfo), then set upstream through the named remote.
    // Residual: a config change in the window between this re-check and
    // the named push can still redirect that push.
    match origin_url(workdir)? {
        Some(existing) if remote_urls_equal_strict(&existing, url) => {
            let fallback = run_command(
                "git",
                &[
                    "push".to_string(),
                    "-u".to_string(),
                    "origin".to_string(),
                    branch.to_string(),
                ],
                workdir,
            )?;
            check_output("git", &fallback, "git push failed")
        }
        other => anyhow::bail!(
            "pushed to {} but could not set upstream, and origin now points to {}; fix with git remote set-url in a terminal",
            redacted(url),
            other
                .as_deref()
                .map(redacted)
                .unwrap_or_else(|| "<none>".to_string())
        ),
    }
}

/// Re-resolves the checked-out branch at submit time; falls back to the
/// branch captured when the modal opened.
fn resolve_current_branch(workdir: &Path, captured: &str) -> String {
    let args = vec![
        "symbolic-ref".to_string(),
        "--short".to_string(),
        "HEAD".to_string(),
    ];
    let Ok(output) = run_command_timed("git", &args, Some(workdir), PROBE_TIMEOUT) else {
        return captured.to_string();
    };
    if !output.status.success() {
        return captured.to_string();
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if is_valid_branch_name(&branch) {
        branch
    } else {
        captured.to_string()
    }
}

/// Creates the repository on GitHub with `gh` and pushes the current
/// repository to it. When a previous attempt already created the remote
/// (half-state retry), skips creation and only pushes.
pub fn publish_github(
    workdir: &Path,
    owner: &str,
    name: &str,
    is_private: bool,
    description: Option<&str>,
    branch: &str,
) -> anyhow::Result<()> {
    if !is_valid_repo_name(name) {
        anyhow::bail!("invalid repository name: {name}");
    }
    if !is_valid_owner(owner) {
        anyhow::bail!("invalid GitHub owner: {owner}");
    }
    if !is_valid_branch_name(branch) {
        anyhow::bail!("invalid branch name");
    }
    let cleaned_description: Option<String> = description.map(|text| {
        text.chars()
            .filter(|character| !character.is_control())
            .collect()
    });
    if let Some(text) = cleaned_description.as_deref()
        && text.trim().chars().count() > MAX_DESCRIPTION_LEN
    {
        anyhow::bail!("description is too long (max {MAX_DESCRIPTION_LEN} characters)");
    }
    let description = cleaned_description.as_deref();

    if let Some(existing) = origin_url(workdir)? {
        if github_remote_matches(&existing, owner, name) {
            if !is_safe_remote_url(&existing) {
                return Err(refusal_for_existing_origin(&existing));
            }
            push_upstream_by_url(workdir, &existing, branch)?;
            log::info!("kizra-fork: pushed {branch} to existing {owner}/{name}");
            return Ok(());
        }
        return Err(refusal_for_existing_origin(&existing));
    }

    let args = build_gh_create_args(owner, name, is_private, description);
    let output = match run_command("gh", &args, workdir) {
        Ok(output) => output,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io_error| io_error.kind() == std::io::ErrorKind::NotFound) =>
        {
            anyhow::bail!("gh CLI not found — use Remote URL mode or install gh.");
        }
        Err(error) => return Err(error),
    };
    if !output.status.success() {
        let tail = stderr_tail(&output);
        if tail.to_ascii_lowercase().contains("already exists") {
            // Half-state: a previous attempt created the GitHub repo.
            // Record origin (if gh did not), then push by URL.
            let url = format!("git@github.com:{owner}/{name}.git");
            if !is_safe_remote_url(&url) {
                anyhow::bail!("gh repo create failed: {tail}");
            }
            match origin_url(workdir)? {
                Some(existing) => {
                    if !remote_urls_equal(&existing, &url) {
                        return Err(refusal_for_existing_origin(&existing));
                    }
                }
                None => {
                    let add_output = run_command(
                        "git",
                        &[
                            "remote".to_string(),
                            "add".to_string(),
                            "origin".to_string(),
                            url.clone(),
                        ],
                        workdir,
                    )?;
                    check_output("git", &add_output, "git remote add failed")?;
                }
            }
            push_upstream_by_url(workdir, &url, branch).map_err(|error| {
                anyhow::anyhow!(
                    "gh repo create reported the repository already exists, but pushing to it failed: {error}"
                )
            })?;
            log::info!(
                "kizra-fork: pushed {branch} to existing {owner}/{name} (already-exists retry)"
            );
            return Ok(());
        }
        check_output("gh", &output, "gh repo create failed")?;
    }
    log::info!("kizra-fork: published {owner}/{name} via gh");
    Ok(())
}

/// Adds `origin` (when missing) pointing at `url`, then pushes `branch`
/// with upstream. Refuses to rewrite an existing `origin`.
pub fn add_remote_and_push(workdir: &Path, url: &str, branch: &str) -> anyhow::Result<()> {
    if !is_safe_remote_url(url) {
        anyhow::bail!("invalid remote URL: {}", redacted(url));
    }
    if !is_valid_branch_name(branch) {
        anyhow::bail!("invalid branch name");
    }

    match origin_url(workdir)? {
        Some(existing) => {
            if !remote_urls_equal(&existing, url) {
                return Err(refusal_for_existing_origin(&existing));
            }
        }
        None => {
            let add_output = run_command(
                "git",
                &[
                    "remote".to_string(),
                    "add".to_string(),
                    "origin".to_string(),
                    url.to_string(),
                ],
                workdir,
            )?;
            check_output("git", &add_output, "git remote add failed")?;
        }
    }

    push_upstream_by_url(workdir, url, branch)?;
    log::info!("kizra-fork: pushed {branch} to origin ({})", redacted(url));
    Ok(())
}

/// Probes the signed-in `gh` user login, when `gh` is available.
pub fn probe_gh_owner() -> Option<String> {
    let args = vec![
        "api".to_string(),
        "user".to_string(),
        "--jq".to_string(),
        ".login".to_string(),
    ];
    let output = run_command_timed("gh", &args, None, PROBE_TIMEOUT).ok()?;
    if !output.status.success() {
        return None;
    }
    let login = String::from_utf8_lossy(&output.stdout).trim().to_string();
    is_valid_owner(&login).then_some(login)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_enabled_key_is_registered() {
        assert_eq!(ENABLED_KEY, "git_publish_enabled");
        assert!(crate::config::KNOWN_TOGGLE_KEYS.contains(&ENABLED_KEY));
    }

    #[test]
    fn test_build_gh_create_args_private_without_description() {
        assert_eq!(
            build_gh_create_args("octocat", "my-repo", true, None),
            [
                "repo",
                "create",
                "octocat/my-repo",
                "--source",
                ".",
                "--remote",
                "origin",
                "--push",
                "--private",
            ]
        );
    }

    #[test]
    fn test_build_gh_create_args_public_with_description() {
        assert_eq!(
            build_gh_create_args("octocat", "my-repo", false, Some("My description")),
            [
                "repo",
                "create",
                "octocat/my-repo",
                "--source",
                ".",
                "--remote",
                "origin",
                "--push",
                "--public",
                "--description=My description",
            ]
        );
        // Blank descriptions are omitted.
        assert!(
            !build_gh_create_args("octocat", "r", true, Some("  "))
                .iter()
                .any(|arg| arg.starts_with("--description"))
        );
    }

    #[test]
    fn test_repo_name_validation() {
        for valid in ["a", "my-repo", "my_repo.v2", "A1", &"a".repeat(100)] {
            assert!(is_valid_repo_name(valid), "{valid}");
        }
        for invalid in [
            "",
            ".",
            "..",
            "-repo",
            "_repo",
            ".repo",
            "my repo",
            "a/b",
            "a\\b",
            &"a".repeat(101),
        ] {
            assert!(!is_valid_repo_name(invalid), "{invalid}");
        }
    }

    #[test]
    fn test_owner_validation() {
        for valid in ["a", "octocat", "my-org", "a-b-c", &"a".repeat(39)] {
            assert!(is_valid_owner(valid), "{valid}");
        }
        for invalid in [
            "",
            "-octocat",
            "octocat-",
            "a--b",
            "my org",
            "a/b",
            &"a".repeat(40),
        ] {
            assert!(!is_valid_owner(invalid), "{invalid}");
        }
    }

    #[test]
    fn test_branch_validation() {
        for valid in [
            "main",
            "feat/foo",
            "feat/foo-bar_1.2",
            "feat/a+b",
            &"a".repeat(255),
        ] {
            assert!(is_valid_branch_name(valid), "{valid}");
        }
        for invalid in [
            "",
            "+foo",
            "-foo",
            ".foo",
            "/foo",
            "foo.",
            "foo/",
            "a..b",
            "a//b",
            "a:b",
            "a b",
            "foo.lock",
            "feat/foo.lock",
            "foo/.bar",
            "a@{1}",
            "a*b",
            "a?b",
            "a[b",
            "a\\b",
            "a~b",
            "a^b",
            &"a".repeat(256),
        ] {
            assert!(!is_valid_branch_name(invalid), "{invalid}");
        }
    }

    #[test]
    fn test_safe_remote_url() {
        for valid in [
            "git@github.com:owner/repo.git",
            "https://github.com/owner/repo.git",
            "https://token@github.com/owner/repo.git",
            "http://localhost:8080/repo.git",
            "ssh://git@github.com/owner/repo.git",
            "ssh://git@[::1]/repo.git",
            "file:///tmp/bare.git",
            "/tmp/bare.git",
            "./bare.git",
            "../bare.git",
            "C:\\repos\\bare.git",
            "C:/repos/bare.git",
            "\\\\server\\share\\bare.git",
        ] {
            assert!(is_safe_remote_url(valid), "{valid}");
        }
        for invalid in [
            "",
            "-upload-pack=touch /tmp/pwned",
            "--mirror",
            "ext::sh -c id",
            "ext::foo",
            "fd::17",
            "git@github.com:owner/repo.git ",
            "git@github.com: owner/repo.git",
            "git@-evil.example:repo.git",
            "ssh://git@-evil.example/repo.git",
            "ssh://-git@github.com/repo.git",
            "https://user:secret@github.com/owner/repo.git",
            "https://user%3Asecret@github.com/owner/repo.git",
            "https://user%40name@github.com/owner/repo.git",
            "https://github.com\\owner/repo.git",
            "https://github.com#frag/owner/repo.git",
            "https://github.com/owner/repo.git\nfoo",
            "ftp://example.com/repo.git",
            "owner/repo",
            "@host:path",
            "user@host:",
            "user@:path",
        ] {
            assert!(!is_safe_remote_url(invalid), "{invalid:?}");
        }
        let overlong = format!("/{}", "a".repeat(2048));
        assert!(!is_safe_remote_url(&overlong));
    }

    #[test]
    fn test_remote_url_normalization() {
        // Same GitHub repo across forms (scheme, port, .git, case, slash).
        assert!(remote_urls_equal(
            "git@github.com:Owner/Repo.git",
            "https://github.com/owner/repo"
        ));
        assert!(remote_urls_equal(
            "ssh://git@github.com:22/owner/repo.git/",
            "https://github.com:443/owner/repo"
        ));
        assert!(remote_urls_equal(
            "https://GITHUB.COM/owner/repo.git",
            "git@github.com:owner/repo"
        ));
        assert!(!remote_urls_equal(
            "git@github.com:owner/repo.git",
            "https://github.com/owner/other"
        ));
        assert!(!remote_urls_equal(
            "git@github.com:owner/repo.git",
            "https://example.com/owner/repo"
        ));
        // Local paths compare exactly (modulo trailing slash).
        assert!(remote_urls_equal("/tmp/bare.git", "/tmp/bare.git/"));
        assert!(!remote_urls_equal("/tmp/bare.git", "/tmp/other.git"));

        assert!(github_remote_matches(
            "git@github.com:OctoCat/My-Repo.git",
            "octocat",
            "my-repo"
        ));
        assert!(github_remote_matches(
            "https://github.com/octocat/my-repo/",
            "octocat",
            "my-repo"
        ));
        assert!(!github_remote_matches(
            "git@gitlab.com:octocat/my-repo.git",
            "octocat",
            "my-repo"
        ));

        // Strict equality additionally requires identical userinfo.
        assert!(remote_urls_equal_strict(
            "alice@github.com:owner/repo.git",
            "https://alice@github.com/owner/repo"
        ));
        assert!(!remote_urls_equal_strict(
            "alice@github.com:owner/repo.git",
            "https://bob@github.com/owner/repo"
        ));
        assert!(!remote_urls_equal_strict(
            "git@github.com:owner/repo.git",
            "https://alice@github.com/owner/repo"
        ));
    }

    #[test]
    fn test_redacted_strips_userinfo() {
        assert_eq!(
            redacted("https://user:secret@github.com/owner/repo.git"),
            "https://***@github.com/owner/repo.git"
        );
        // Last `@` in the authority wins.
        assert_eq!(
            redacted("https://a:b@c@github.com/owner/repo.git"),
            "https://***@github.com/owner/repo.git"
        );
        assert_eq!(
            redacted("git@github.com:owner/repo.git"),
            "git@github.com:owner/repo.git"
        );
        assert_eq!(redacted("/tmp/bare.git"), "/tmp/bare.git");
    }

    #[test]
    fn test_scrub_credentials() {
        let scrubbed = scrub_credentials(
            "fatal: https://user:secret@github.com/owner/repo.git failed; token ghp_abcDEF123 end",
        );
        assert!(
            scrubbed.contains("https://user:***@github.com/owner/repo.git"),
            "{scrubbed}"
        );
        assert!(!scrubbed.contains("secret"), "{scrubbed}");
        assert!(!scrubbed.contains("ghp_abcDEF123"), "{scrubbed}");
        // ssh userinfo without a password is not a credential.
        assert!(
            scrub_credentials("ssh://git@github.com/owner/repo.git")
                .contains("ssh://git@github.com")
        );
        // Two tokens in one string (regression: token-pass loop must
        // advance through `remaining`, not restart from the beginning).
        let scrubbed = scrub_credentials("héllo ghp_AAA ghp_BBB fin");
        assert!(scrubbed.contains("héllo"), "{scrubbed}");
        assert!(scrubbed.contains("fin"), "{scrubbed}");
        assert!(!scrubbed.contains("ghp_AAA"), "{scrubbed}");
        assert!(!scrubbed.contains("ghp_BBB"), "{scrubbed}");
        // Percent-encoded password separator is scrubbed too.
        let scrubbed = scrub_credentials("https://user%3Asecret@github.com/owner/repo.git");
        assert!(
            scrubbed.contains("https://user:***@github.com/owner/repo.git"),
            "{scrubbed}"
        );
        assert!(!scrubbed.contains("secret"), "{scrubbed}");
    }

    #[test]
    fn test_sanitize_repo_name() {
        assert_eq!(sanitize_repo_name("My Project!"), "My-Project");
        assert_eq!(sanitize_repo_name("already-good_1.2"), "already-good_1.2");
        assert_eq!(sanitize_repo_name("!!!"), "repository");
        assert_eq!(sanitize_repo_name("..hidden.."), "hidden");
    }

    fn run_ok(program: &str, args: &[&str], cwd: &Path) {
        let output = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("test command spawns");
        assert!(
            output.status.success(),
            "{program} {args:?} failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn run_stdout(program: &str, args: &[&str], cwd: &Path) -> String {
        let output = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("test command spawns");
        assert!(output.status.success(), "{program} {args:?} failed");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Exclusive-create retry loop for a fresh test root under temp_dir;
    /// never creates the final component with create_dir_all.
    fn create_test_root() -> PathBuf {
        let parent = std::env::temp_dir();
        let canonical_parent = parent.canonicalize().expect("temp parent canonicalizes");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        for attempt in 0..100u32 {
            let root = parent.join(format!(
                "kizra-git-publish-test-{}-{nanos}-{attempt}",
                std::process::id()
            ));
            match std::fs::create_dir(&root) {
                Ok(()) => {
                    let canonical_root = root.canonicalize().expect("test root canonicalizes");
                    assert_eq!(
                        canonical_root.parent(),
                        Some(canonical_parent.as_path()),
                        "test root must be a direct child of temp_dir"
                    );
                    return root;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("failed to create test root {}: {error}", root.display()),
            }
        }
        panic!("no free test root under {}", parent.display());
    }

    #[test]
    fn test_add_remote_and_push_to_local_bare_repo() {
        let root = create_test_root();
        let work = root.join("work");
        let bare = root.join("bare.git");
        let other_bare = root.join("other.git");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            std::fs::create_dir(&work).expect("work dir creates");
            run_ok("git", &["init"], &work);
            std::fs::write(work.join("README.md"), "hello\n").expect("file writes");
            run_ok("git", &["add", "README.md"], &work);
            run_ok(
                "git",
                &[
                    "-c",
                    "user.email=test@example.com",
                    "-c",
                    "user.name=Test",
                    "commit",
                    "-m",
                    "initial",
                ],
                &work,
            );
            let branch = run_stdout("git", &["rev-parse", "--abbrev-ref", "HEAD"], &work);

            run_ok(
                "git",
                &["init", "--bare", bare.to_str().expect("utf8 bare path")],
                &root,
            );
            run_ok(
                "git",
                &[
                    "init",
                    "--bare",
                    other_bare.to_str().expect("utf8 other path"),
                ],
                &root,
            );

            let bare_url = bare.to_str().expect("utf8 bare path");
            add_remote_and_push(&work, bare_url, &branch).expect("publish to bare repo succeeds");

            // The bare repo received the commit.
            let received = run_stdout(
                "git",
                &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
                &bare,
            );
            assert!(!received.is_empty());

            // Upstream is configured for the branch.
            assert_eq!(
                run_stdout(
                    "git",
                    &["config", "--get", &format!("branch.{branch}.remote")],
                    &work
                ),
                "origin"
            );
            assert_eq!(
                run_stdout("git", &["remote", "get-url", "origin"], &work),
                bare_url
            );

            // A second publish to a different URL refuses to rewrite origin.
            let error =
                add_remote_and_push(&work, other_bare.to_str().expect("utf8 path"), &branch)
                    .expect_err("mismatched origin must fail");
            assert!(error.to_string().contains("already points to"), "{error}");
            assert!(error.to_string().contains("git remote set-url"), "{error}");

            // Resolved branch matches what symbolic-ref reports.
            assert_eq!(resolve_current_branch(&work, "stale"), branch);
        }));
        if let Err(cleanup_error) = std::fs::remove_dir_all(&root) {
            eprintln!("failed to clean up {}: {cleanup_error}", root.display());
        }
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }
}
