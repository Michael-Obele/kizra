# kizra_fork rules

- `kizra_fork::init` may register actions and settings observers; keep it cheap so disabled features cost nothing at startup.
- A new upstream touch needs a seam entry in `fork/fork.toml` and a `max_lines` budget from `git diff <merge-base>..HEAD`, in the same commit.
- Every user-facing fork feature has a setting to turn it off.
- Every new Kizra addition must be registered in the Kizra settings page (`crates/fork/src/settings_page.rs`) with a persisted default-on, fail-closed toggle in `kizra-fork.json` and exposed via `<module>::enabled(cx)` / `<module>::set_enabled(bool, cx)`; a feature missing from that list fails review.
- Every Kizra addition must also be discoverable from its natural surface (the upstream settings page or panel it belongs to), not only the Kizra page; a feature reachable from just one place fails review.
- No local cargo build; CI is the compiler. Parse-check changed Rust files with `rustup run stable rustfmt --edition 2024 --emit stdout <file>`, and run `./script/fork-check`.
