---
status: implemented (see Status 2026-12-26)
date: 2026-12-26
---

## Status 2026-12-26

Shipped on `main` (each forge-reviewed; compile evidence is the `mcp-nightly` CI run noted in the session ledger):

- Copilot: chat sticky scroll, `/explain` `/fix` `/tests`, `.prompt.md` loader, `.copilotignore` (read_file + grep gates; terminal access documented as not blocked), skills dirs (`.github/skills`, `.copilot/skills`; global `~/.copilot/skills` excluded), VS Code session import as archived stubs (not resumable), custom agents (`.github/agents`, `.github/chatmodes`; model field ignored), `@workspace` / `@terminal`, per-request checkpoints (snapshot per turn, two-click restore). Commits `42971a71f4`, `f0dcfa9f45`.
- Markdown: in-tab preview (`0669117243`), settings surface + two-way scroll sync, preview lock, set-default tab toggle, Setext outline, TOC insert, image fallback, math (lossless mono source, no TeX typesetting), footnote collection, reference-link navigation in the editor, trust-gated remote images, `markdown.styles` CSS subset. Commits `6480ecd3b4`..`33bdd40e91`.

Parked with reasons (not silently dropped):

- Built-in validation diagnostics (`markdown.validate.*`): no local diagnostics publisher exists in Zed (all diagnostics flow through `LspStore`); needs a ~450-600 line plumbing design across project/settings/fork. Evidence in session reports.
- Voice input: provider choice (OS dictation vs API) is an owner decision; no default taken.
- Copilot code review / PR summary and GitHub cloud coding agent: GitHub-API subsystem, wontfix-by-design for the fork (available via ACP external agents).
- Rich WYSIWYG Markdown Editor and print/PDF export: out of scope (VS Code built-in has no print/export either).
- Prompt-file `${selection}` / `${input:...}` variables: not expanded (body sent as-is; typed argument appended by existing skill execution).

# Copilot + VS Code Markdown parity checklist for Kizra

What VS Code Copilot and built-in Markdown have that Kizra does not, and the order to build it.
Every row was checked against this repo on 2026-12-26 (file paths in the research notes).
Style tokens for the preview live in `../2026-12-26-vscode-parity/markdown-reader.md` (M8);
this checklist covers behaviour Copilot and Markdown are missing, not typography.

## Changelog audit 2026-12-26

Swept the GitHub Copilot changelog 2021-2026 (794 entries in 2025-26 alone) plus VS Code release
notes, then diffed against the map above and the shipped set. Most announcements are already
present upstream in Zed (ghost text, Next Edit Suggestions, inline/sidebar chat, approvals,
model picker + reasoning effort, MCP, commit-message generation in the Git panel, subagent
views, dev containers, edit-prediction scopes) or shipped above. GitHub lock-in features
(Copilot CLI, cloud coding agent, Copilot on GitHub.com/PRs/Mobile/JetBrains billing and
model-routing announcements, Spaces, Autofix, Spark) are excluded by policy: they only work
inside GitHub's hosted ecosystem.

Portable gaps still worth building, smallest first:

| Feature | Kizra today | Build sketch |
| --- | --- | --- |
| `!command` direct-run in composer | Absent (no `!` handling in message editor) | Local slash-style command: `!git status` runs in terminal tool without a model turn |
| `/alt-text` builtin prompt | Absent (only `/explain` `/fix` `/tests`) | One more template in the C2 builtin set for image alt text |
| AI co-author trailer toggle | Commit modal has signoff, no AI co-author trailer setting | Settings bool + trailer appended in commit modal flow |
| Checkpoint restore file-change summary | Generic toast only | List changed/deleted/created files in restore toast (data already computed in C9) |
| Fork thread from a message/checkpoint | Absent (new-thread only) | Clone thread entries up to the chosen message into a new native thread |
| Merge-conflict resolution action | No dedicated action (agent can edit manually) | Code action / slash prompt seeded with conflicted file context |
| Agent hooks (pre/post tool events) | Absent (no hook execution in agent.rs) | `.github/hooks/*.json` config + script runner at tool-call seams, approval-gated like terminal |
| Nested instructions (`AGENTS.md` in subfolders) | Root rules file per worktree only (`prompt_store`) | Walk file's directory chain collecting nested rules files into project context |
| MCP sampling | Explicitly `sampling: None` (`context_server/protocol.rs`) | Route sampling requests to the utility/compaction model with approval |
| Send Later / scheduled prompts | Absent | Persist scheduled thread prompts, dispatch at time via existing thread machinery |
| Screenshot attachment | Paste-image exists; no OS capture | Platform screenshot (Linux: grim/specctl fallback) attached as image mention |
| Custom-agent handoffs | Parsed files ignore `handoffs` (C7) | After a turn, offer the handoff target agent/profile in thread UI |
| Prediction snooze | Per-language scopes exist; no timed pause | `edit_predictions_snoozed_until` setting + palette toggle |

Already parked above and unchanged by the audit: voice (provider fork), validation
diagnostics (no local publisher plumbing), prompt-file `${...}` variables, global
`~/.copilot/skills`.

## Copilot in VS Code vs Kizra

Present today, no work: ghost-text completions + Next Edit Suggestions + tab-jump/partial accept
(`crates/copilot`, `crates/edit_prediction`); inline chat (Ctrl+Enter) + sidebar Agent Panel;
tool approvals incl. the fork Ask/Allow All/Autopilot presets (`crates/fork/src/permissions.rs`);
model picker + reasoning effort + BYOK providers incl. `copilot_chat`; MCP servers
(`crates/context_server`).

| Feature | Kizra today | Build |
| --- | --- | --- |
| Sticky message = chat sticky scroll (`chat.stickyScroll.enabled`): current prompt pins to top while you scroll a long reply | Absent in chat; generic helper `crates/ui/src/components/sticky_items.rs` exists unused | Wire `sticky_items` into `crates/agent_ui/src/conversation_view/thread_view.rs`; fork toggle `chat_sticky_scroll_enabled` default on in the Kizra settings page |
| Builtin slash prompts `/explain` `/fix` `/tests` | Slash infra + `/compact` exist (`crates/agent/src/agent.rs`); no builtin prompts | Prompt-backed entries beside `/compact`, reusing inline-assist templates |
| `.prompt.md` files (`.github/prompts/*.prompt.md`) | Absent; loader covers instructions + `.agents/skills` only | Scan `.github/prompts/` in `crates/agent_skills` or `crates/prompt_store`; render as slash commands |
| Custom agents/modes `.github/agents/*.agent.md`, `*.chatmode.md` | Native profiles (write/ask/minimal) + ACP agent modes; no file loading | Parse frontmatter into `AgentProfile` (`crates/agent_settings/src/agent_profile.rs`) |
| `.copilotignore` | `private_files` + `disable_ai` exist; no `.copilotignore` | Parse beside `private_files` (`crates/worktree/src/worktree_settings.rs`); gate agent reads + edit predictions |
| VS Code chat session import | ACP/Zed thread import exists (`crates/agent_ui/src/thread_import.rs`) | New source reading VS Code `chatSessions` storage |
| Skills dir parity `.github/skills/`, `.copilot/skills/` | Only `.agents/skills` scanned | Widen discovery in `crates/agent_skills`, trusted-workspace gated |
| `@workspace` / `@terminal` participants | `@file/@symbol/@selection/@thread/@mcp…` via `MentionUri`; no workspace/terminal participant | New mention types (`crates/agent_ui/src/completion_provider.rs`, `crates/acp_thread/src/mention.rs`) |
| Per-request checkpoints (restore workspace + chat to a turn) | Action-log undo + git archive checkpoints exist; no per-turn restore | Snapshot per turn (`crates/project/src/git_store.rs` checkpoints), restore action in thread view. Largest item; last |
| Voice input in composer | Absent | Needs provider choice first (OS dictation vs API); park until chosen |
| Copilot code review / PR summary; GitHub cloud coding agent | Absent | GitHub-API subsystem; out of fork scope unless via ACP external agent. Record as wontfix-by-design |

Order: sticky scroll → slash prompts → `.prompt.md` → custom agents → `.copilotignore` →
VS Code import → skills dirs → `@workspace/@terminal` → checkpoints.

## VS Code Markdown vs Kizra

Present today, no work: Open Preview to the Side (Ctrl+K V), editor→preview scroll sync,
Mermaid with zoom, code copy button, task-checkbox write-back to source, GitHub alerts,
heading anchors, preview zoom, front-matter table. Preview style parity shipped in M1
(`crates/fork/src/markdown_preview.rs`).

| Feature | Kizra today | Build |
| --- | --- | --- |
| Preview in the same tab (no new tab), toolbar eye button + Ctrl+Shift+V + tab menu | Manual Open Preview adds a tab; only auto-preview (`open_markdown_files_in_preview`) swaps a clean editor tab | **Tranche 1, this change:** fork toggle `markdown_in_tab_preview_enabled` (default on, Kizra settings page row "Markdown In-Tab Preview"); `open_preview_in_pane` replaces a clean editor item in place, dirty editors keep the new-tab behaviour, "Show Source" returns. Off = today's behaviour |
| Editor switcher dropdown + "Set Default for *.md" + Reopen Editor With | Absent; default exists only as `open_markdown_files_in_preview` | Tab-menu entries (Text/Preview) + settings association in `crates/editor/src/items.rs`; after tranche 1 |
| Preview lock (keep preview on one file) | Internal Default/Follow modes only | `locked` state + action, persisted with existing preview `mode` column |
| Preview→editor scroll sync; `markEditorsSelection`; `doubleClickToSwitchToEditor`; `openMarkdownLinks` | Click-only back-sync; selection marker always on; fixed off; links hard-coded in-preview | Settings surface in `crates/markdown_preview/src/markdown_preview_settings.rs` (today 2 fields) |
| `breaks`, `linkify`, `typographer`, `frontMatter: hide` | Fixed behaviours | Parser options in `crates/markdown/src/parser.rs` behind the same settings |
| KaTeX math `$…$` | Explicitly excluded in parser | Enable math in parser, render via Mermaid-style pipeline (`crates/markdown/src/mermaid.rs` pattern) |
| Footnotes collected at bottom, superscript refs | Definitions render in place | Collect/reorder in `crates/markdown/src/markdown.rs` footnote pass |
| Images `max-height`, "Image not found: <path>", `<video>` | Partial | `crates/markdown/src/markdown.rs` image fallback + html video handling |
| Setext headings in outline/breadcrumbs; TOC insert command | Outline is ATX-only (`crates/grammars/src/markdown/outline.scm`) | Grammar query + editor action in `crates/editor/src/markdown_actions.rs` |
| Reference-link Go to Definition (`[x][y]`) | No markdown LSP/nav | Provider from parser `link_definition_spans` wired to `crates/editor/src/hover_links.rs` |
| Built-in validation diagnostics (`markdown.validate.*`) | Absent (external linters only) | Diagnostics publisher over one parse; spellcheck stays external, documented |
| `markdown.styles` custom CSS | Absent (M8 plan §4.2-4.3 already specs limits) | Loader attached at the `apply_style` seam, trusted workspaces only |
| Trust-gated remote images | Remote images fetch unconditionally; preview never consults workspace trust | Gate in `resolve_preview_image`/link handling via `TrustedWorktrees` (`crates/workspace/src/security_modal.rs`) |
| `markdown.preview.*` import from VS Code settings | Import drops preview settings (`crates/settings/src/vscode_import.rs:215`) | Map font/width + new booleans during import |
| Rich WYSIWYG Markdown Editor; print/PDF export | Absent; VS Code built-in has no print/export either | Out of scope unless explicitly requested |

Order: tranche 1 in-tab (now) → sync/settings surface + preview lock → math/footnotes/
outline/reference-nav/diagnostics → custom CSS + trust gating.

## Shipped status (2026-12-27)

- Persistent VS Code extension host (M3 tranche 1) shipped: per-workspace bridge
  (`crates/fork/src/bridge.rs`) behind the palette entry point, one-shot fallback
  only on pre-dispatch failure, enable/disable propagation to running hosts.
  Commits `95f000a73d`..`34636513b1`; CI `mcp-nightly` run `52097725936` green.
- Local compile gate: `script/check-local` (scoped `cargo check`, `-j2`, disk
  guard, pinned-toolchain probe, sccache best-effort). Verified end-to-end on
  pinned 1.100.0 after toolchain repair; release bundle still builds only in CI.
- **VS Code extension support is Beta** (marked in UI 2026-12-27) and the store is
  **isolated**: only installs under Kizra's managed root (Open VSX / `.vsix`) are
  listed and run; VS Code's own `~/.vscode/extensions` is never pulled in. The
  `KIZRA_VSCODE_EXTENSIONS_DIR` env override remains for deliberate dev pointing.

## VS Code extension host roadmap: hybrid (Path C)

Decision (2026-12-27): instead of growing the hand-written shim (`vscode_host.js`)
forever, adopt upstream's extension host with our own MainThread services — the
RSCode model, scoped to Zed's workbench. Rejected: full workbench port (too large)
and shim-forever (every unimplemented API is a silent stub: all `register*Provider`
calls are `noopDisposable`, diagnostics/status-bar are inert, webview panels throw).

Tranches, in order:

1. **Isolation + Beta** (in flight): managed-root-only discovery, interactive rows,
   Beta marks on both Extensions surfaces.
2. **Protocol spike**: bundle upstream extHost JS (VS Code 1.151 checkout, patches
   under `fork/exthost-patches/`) on Bun; implement upstream PersistentProtocol
   framing + rpc proxy ids in `crates/fork/src/bridge.rs` behind the existing
   palette entry point; unsupported services return loud errors, not no-ops.
   Done when: fixture + Tyriar still pass through the real protocol.
3. **MainThread services, one per tranche** (each forge-reviewed + live-tested):
   commands → documents/editors sync → configuration (registry + layers) →
   files (`workspace.fs`) → storage/memento → messages/quick-pick/input →
   diagnostics publisher (design parked in M3c report) → providers
   (completion/hover/definition/…) → status bar/output → tree views → webviews.
   Gate: upstream `vscode-api-tests` subsets runnable per service.
4. **Contribution rendering**: extension menus/keybindings/themes/icons mapped to
   Zed equivalents where a surface exists; everything else stays explicitly
   unsupported (Beta copy says so).

Non-goals: Microsoft Marketplace (terms), VS Code workbench UI port, syncing with
a real VS Code install's extension folder.

## Rules for every item above

- Fork behaviour lives in `crates/fork`; upstream files get one named seam in `fork/fork.toml`.
- Every new feature ships a persisted default-on toggle in `kizra-fork.json`, a row on the
  root Kizra settings page (`crates/fork/src/settings_page.rs`), and `enabled`/`set_enabled`.
- Off switch reachable in at most two interactions from the feature's surface or the palette.
- Validate before pushing with `script/check-local` (scoped check of fork-touched
  crates) plus `script/fork-check` and rustfmt parse; CI `mcp-nightly` remains the
  release/link verifier. No local release bundle builds.
