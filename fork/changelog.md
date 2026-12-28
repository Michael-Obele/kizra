# Changelog and website

Fork changes are recorded in the repo-root `CHANGELOG.md`, and the website
in `website/` renders it.

## How the changelog stays current

- `script/fork-changelog` regenerates the marked block under `## [Unreleased]`
  from git history: non-merge commits since the last upstream-sync merge that
  touch files in the fork diff (merge-base with `upstream/main` .. HEAD).
- Upstream bot commits, `vX.Y.x stable/preview` markers, and upstream
  cherry-picks (subjects carrying `(#NNNN)` PR refs) are excluded, so
  upstream noise never becomes a Kizra release note.
- Anything in `CHANGELOG.md` outside the markers is curated by hand and is
  preserved across regenerations. Add milestones there when a change ships.
- Categorisation follows the commit subject: `feat` -> Added, `fix`/`perf`
  -> Fixed, everything else -> Changed. The trailer shows the short hash so
  an entry can always be traced to its commit.
- CI (`.github/workflows/website.yml`) runs `script/fork-changelog --check`
  on pushes touching the changelog paths and fails if it is stale.

Release versions are not invented here: Kizra versions follow the upstream
Zed version plus the nightly SHA, so there is deliberately no
release-please-style semver machinery.

## Website placement (why syncs are safe)

`website/` is a standalone SvelteKit project (adapter-static, prerendered).
It is **not** a Cargo workspace member and there is **no root
`package.json`**, so upstream merges cannot conflict with it: upstream has
neither the folder nor those files. The site reads `../../CHANGELOG.md` at
build time, so one push updates code, changelog, and site together, and
the GitHub Pages workflow rebuilds only when `website/**` or
`CHANGELOG.md` changes.

Do not promote `website/` into the Cargo workspace or a bun-workspaces
root: both would edit upstream-owned `Cargo.toml`/`Cargo.lock` (budgeted
seams in `fork/fork.toml`) on every sync for no benefit — the site shares
no code with the editor.
