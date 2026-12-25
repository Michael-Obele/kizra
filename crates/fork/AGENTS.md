# kizra_fork rules

- `kizra_fork::init` may register actions and settings observers; keep it cheap so disabled features cost nothing at startup.
- A new upstream touch needs a seam entry in `fork/fork.toml` and a `max_lines` budget from `git diff <merge-base>..HEAD`, in the same commit.
- Every user-facing fork feature has a setting to turn it off.
- No local cargo build; CI is the compiler. Parse-check changed Rust files with `rustup run stable rustfmt --edition 2024 --emit stdout <file>`, and run `./script/fork-check`.
