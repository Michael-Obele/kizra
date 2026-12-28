# Changelog

All notable changes to Kizra, the unofficial fork of Zed, are documented
here. Format follows [Keep a Changelog](https://keepachangelog.com/).
Upstream Zed changes are not listed; only fork changes appear. The
generated block under [Unreleased] is produced by `script/fork-changelog`
from fork commits since the last upstream merge; edit everything outside
the markers by hand.

## [Unreleased]

### Fork milestones before the v1.33.0 sync

- Renamed the product from Zed-Nightly to Kizra: binary, app ids
  (dev.kizra.Kizra*), artifact names, and product-facing strings.
- Added the `kizra_fork` crate (`crates/fork`) with a single init call and
  a seam manifest at `fork/fork.toml` enforced by `script/fork-check`.
- Shipped permission presets (Ask, AllowAll, Autopilot) with a persisted,
  discoverable off switch; the composer toolbar gained a permissions
  button.
- Defaulted to a higher-contrast dark theme and replaced the logo and app
  icons with the Kizra mark.
- Pointed the updater at this repository's releases, with retry handling
  and newest-release selection by published date.
- Raised the agent skill catalog budget to 200KB, and added an MCP server
  mention fast path.
- Hardened CI: sccache on Cloudflare R2, x86_64-only nightlies, and an
  automated upstream sync workflow.

<!-- fork-changelog:generated:start -->

### Changed

- X86_64-only builds, 200KB skill budget (47a03d7)
- Fix forge findings on the permissions button (92f4d0d)
- Add permissions button to the composer toolbar (5bca7fb)
- Trigger mcp-nightly on push and upstream polls (f1d847a)
- Wire sccache R2 cache into mcp-nightly (e2450ac)
- Apply forge fixes to permission presets (4ce46de)
- Rename product-facing Zed strings to Kizra (7669649)
- Add a persisted off switch for permission presets (8313a47)
- Add About close button and permission presets (58d71e5)
- Replace Zed logo artwork with the Kizra mark (0ccc6de)

### Fixed

- Pick newest release by published_at (805c91f)
- Export permissions button helper (a4bc1c7)
- Borrow permissions tools by str slice (7ed8c19)

<!-- fork-changelog:generated:end -->
