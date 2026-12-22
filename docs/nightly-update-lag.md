# Why the MCP nightly lagged, and how to keep it current

Checked on 2026-12-07.

## Where the two builds stood

| Build | Version | Published |
| --- | --- | --- |
| Fork nightly (`Michael-Obele/zed`) | `v1.27.0+nightly.65e323aa…` | 2026-11-06 |
| Official Zed stable (`zed-industries/zed`) | `v1.31.0` | 2026-12-02 |

The fork was four stable releases behind. Upstream shipped `v1.28.1`
(2026-11-11), `v1.29.1`/`v1.29.2`/`v1.29.3` (2026-11-18 to 2026-11-20),
`v1.30.2` (2026-11-25) and `v1.31.0` (2026-12-02) in that gap.

## What happened

1. **The last build was 2026-11-06**, from `v1.27.0` (commit `65e323aa`).
2. **The scheduled runs from 2026-11-07 to 2026-11-11 did nothing.** The
   `mcp-nightly` runs on those days finished in about two minutes: `main` was
   already at `v1.27.0` and `prepare` found the release tag for that commit, so
   `should_build` was false. They were healthy no-ops.
3. **`v1.28.1` landed upstream on 2026-11-11 at 19:08 UTC.** The last
   `mcp-nightly` run was at 15:06 that day, and the last scheduled run of any
   workflow in the fork was at 22:22. Nothing ran `mcp-nightly` after that, so
   `v1.28.1` was never picked up.
4. **GitHub disabled Actions for this fork.** No workflow in the fork has run
   since 2026-11-11, and every attempt to start one on 2026-12-07 fails with
   `HTTP 422: Actions has been disabled for this repository`, including
   `workflow_dispatch` of `mcp-nightly`, `Sync upstream` and the new watchdog,
   and the push of the `v1.31.0` merge. The REST API still reports
   `{"enabled":true,"allowed_actions":"all"}` and every workflow as `active`,
   and re-applying that setting changes nothing. This is a separate
   GitHub-controlled flag on forked repositories, used to stop inherited
   schedules from burning compute; it is not exposed or clearable through the
   API. The only known recovery is the Actions tab in the web UI ("I understand
   my workflows, go ahead and enable them") or Settings → Actions → General.
5. **Even if the schedule had fired, the automatic sync would have failed on
   its own.** A test merge of `v1.31.0` into `main` (`65e323aa`) conflicted on
   four files:
   - `.rules` (upstream renamed it to `AGENTS.md` in #66716; the fork still
     modified `.rules`)
   - `crates/zed/Cargo.toml`
   - `crates/zed/RELEASE_CHANNEL`
   - `script/bundle-linux`

   `mcp-nightly`'s `sync` job auto-resolves only `RELEASE_CHANNEL`, so it
   would have aborted before pushing or building.

Two failures compounded each other: Actions stopped, and the merge path had
drifted far enough that it could no longer complete unattended.

## What was changed to fix it

- Merged `v1.31.0` into `main` and resolved the four conflicts with the policy
  in `docs/fork-sync.md`:
  - `RELEASE_CHANNEL` stays `nightly`.
  - `crates/zed/Cargo.toml` takes upstream (`version = "1.31.0"`) and re-applies
    `default-run = "kizra"` and `[[bin]] name = "kizra"`.
  - `script/bundle-linux` takes upstream and re-applies the `kizra` build
    flag and binary paths, keeping upstream's `remote-server` rename.
  - `.rules` is deleted in favour of upstream's `AGENTS.md`.
- Fixed the first build failure after the merge: upstream moved
  `http_client::github` into the new `github_releases` crate, but the fork's
  `auto_update.rs` still referenced the old path (a semantic conflict the text
  merge could not see). `crates/auto_update` now depends on `github_releases`
  and uses `github_releases::{GithubRelease, GithubReleaseAsset,
  latest_github_release}`.
- Verified every marker the `prepare` job guards before pushing:
  `MentionUri::ContextServer`, the fork URLs in `auto_update.rs` and
  `install.sh`, the "unofficial" wording, `RELEASE_CHANNEL=nightly`,
  `APP_NAME = "Kizra"`, the two `crates/zed/Cargo.toml` entries, and the
  two `script/bundle-linux` patterns.

## How it is prevented from silently lagging again

- **Re-enable the fork's Actions.** The fork-level switch is off, and no API
  call can clear it. Open <https://github.com/Michael-Obele/zed/actions> and
  click "I understand my workflows, go ahead and enable them", or set
  Settings → Actions → General to "Allow all actions and reusable workflows".
- **`.github/workflows/nightly-watchdog.yml`** runs every three hours. It
  compares the base version of the newest fork release with
  `zed-industries/zed`'s latest stable tag. When the nightly is behind, it
  dispatches `mcp-nightly` (unless a run is already queued or running) and
  keeps an issue titled "Nightly build is behind upstream stable" open until a
  release based on the new tag exists. It closes the issue itself after that.
  It only helps while GitHub allows workflows to run at all.
- **Watch from outside GitHub too.** The fork-level switch and paused
  schedules both stop every in-repo watchdog at once. From a cron, a laptop or
  a Cloudflare Worker, run `gh workflow run mcp-nightly --repo
  Michael-Obele/zed` whenever the newest release is older than the latest
  upstream stable tag, and alert if it fails. That is the only check that
  survives a repository-wide Actions disablement.
- **Merge small and often.** The four conflicts existed because four releases
  were merged at once. Daily syncs conflict less and are easier to resolve.
- **A clean text merge is not a compiling merge.** The first `v1.31.0` build
  failed on `http_client::github`, a module upstream had moved to
  `github_releases`. Compile the merge (at least the crates the fork touches)
  before declaring the sync done.
- **Check the freshness, not just the workflow state.** This failure left every
  workflow green and `active`; only the release date exposed it.

## Pipeline cleanup

- `mcp-nightly` no longer runs on `push` to `main`. A push run built only
  `x86_64`, published nothing, and held the `mcp-nightly` concurrency slot in
  front of the run that does publish. Nightlies are now produced only by the
  schedule, the watchdog dispatch, or a manual dispatch.
- The 18 upstream-only workflows whose jobs are all guarded by
  `github.repository_owner == 'zed-industries'` (release, release_nightly,
  after_release, bump_*, deploy_*, extension_*, publish_extension_cli,
  nix_build, run_tests, danger, compliance_check) are disabled on the fork
  through the Actions API. They were no-ops here and will be re-disabled rather
  than deleted, so upstream syncs do not hit modify/delete conflicts.

## Recovery

The merge is on `main` as `aca9a06e72`. The build dispatch is blocked until
Actions is re-enabled for the fork; after that, run `mcp-nightly` with
`skip-sync` (the sync target is already merged) to build `v1.31.0` for
`x86_64` and `aarch64` and publish a new prerelease.
