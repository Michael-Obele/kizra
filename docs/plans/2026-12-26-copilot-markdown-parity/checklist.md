---
status: in-progress
date: 2026-12-26
---

# Copilot + VS Code Markdown parity checklist for Kizra

What VS Code Copilot and built-in Markdown have that Kizra does not, and the order to build it.
Every row was checked against this repo on 2026-12-26 (file paths in the research notes).
Style tokens for the preview live in `../2026-12-26-vscode-parity/markdown-reader.md` (M8);
this checklist covers behaviour Copilot and Markdown are missing, not typography.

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

## Rules for every item above

- Fork behaviour lives in `crates/fork`; upstream files get one named seam in `fork/fork.toml`.
- Every new feature ships a persisted default-on toggle in `kizra-fork.json`, a row on the
  root Kizra settings page (`crates/fork/src/settings_page.rs`), and `enabled`/`set_enabled`.
- Off switch reachable in at most two interactions from the feature's surface or the palette.
- No local cargo build; validate with `script/fork-check`, rustfmt parse, CI `fork-tests`.
