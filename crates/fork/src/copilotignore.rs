//! Fork-owned `.copilotignore` support: blocks agent reads of files
//! matching a trusted worktree's `.copilotignore` patterns (terminal
//! access is not blocked).
//!
//! Patterns are gitignore-style glob lines parsed into a
//! [`PathMatcher`], which has no negation support, so `!`-prefixed
//! lines are ignored here rather than treated as un-ignore rules.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{App, Global};
use util::paths::{PathMatcher, PathStyle};
use util::rel_path::RelPath;

use crate::config;

gpui::actions!(
    kizra_copilotignore,
    [
        /// Turn off respecting .copilotignore files in trusted workspaces.
        DisableKizraCopilotignore,
        /// Turn on respecting .copilotignore files in trusted workspaces.
        EnableKizraCopilotignore,
    ]
);

const ENABLED_KEY: &str = "chat_copilotignore_enabled";
const MAX_IGNORE_FILE_BYTES: u64 = 100 * 1024;

struct ChatCopilotIgnoreEnabled(bool);

impl Global for ChatCopilotIgnoreEnabled {}

struct CopilotIgnoreRegistry(HashMap<PathBuf, PathMatcher>);

impl Global for CopilotIgnoreRegistry {}

pub fn init(cx: &mut App) {
    cx.set_global(ChatCopilotIgnoreEnabled(config::load_bool(ENABLED_KEY)));
    cx.set_global(CopilotIgnoreRegistry(HashMap::new()));
    cx.on_action(|_: &EnableKizraCopilotignore, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraCopilotignore, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    cx.global_mut::<ChatCopilotIgnoreEnabled>().0 = enabled;
    if !enabled && cx.try_global::<CopilotIgnoreRegistry>().is_some() {
        cx.global_mut::<CopilotIgnoreRegistry>().0.clear();
    }
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<ChatCopilotIgnoreEnabled>()
        .is_none_or(|enabled| enabled.0)
}

/// Whether a `.copilotignore` file of this size should be loaded.
pub fn is_within_size_cap(len: u64) -> bool {
    len <= MAX_IGNORE_FILE_BYTES
}

/// Parses `.copilotignore` content into glob patterns.
///
/// Blank lines and `#` comments are skipped. `!` negation lines are
/// skipped because [`PathMatcher`] has no negation semantics. A
/// leading `/` is stripped: gitignore treats it as an anchor to the
/// ignore file's directory, but `PathMatcher` globs have no such
/// anchor syntax, so `/foo` is kept as plain `foo`.
pub fn parse_patterns(content: &str) -> Vec<String> {
    content
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                return None;
            }
            let pattern = trimmed.strip_prefix('/').unwrap_or(trimmed);
            if pattern.is_empty() {
                None
            } else {
                Some(pattern.to_string())
            }
        })
        .collect()
}

/// The registry keys for a worktree root: the lexical root plus its
/// canonicalized form (when different). Candidates arrive in both forms
/// (lexical absolute paths from read_file/grep/mention_set, canonical
/// paths from symlink resolution), so both prefixes must be registered
/// for the longest-prefix match to fire either way.
fn root_forms(root: &Path) -> Vec<PathBuf> {
    let mut forms = vec![root.to_path_buf()];
    if let Ok(canonical) = std::fs::canonicalize(root)
        && !forms.contains(&canonical)
    {
        forms.push(canonical);
    }
    forms
}

/// Registers (or replaces) the ignore patterns for a worktree root, under
/// both its lexical and canonicalized forms (see [`root_forms`]).
pub fn register_worktree(cx: &mut App, root: PathBuf, patterns: Vec<String>) {
    let matcher = PathMatcher::new_lenient(&patterns, PathStyle::local(), |error| {
        log::warn!("kizra-fork: invalid .copilotignore pattern: {error}");
    });
    if cx.try_global::<CopilotIgnoreRegistry>().is_none() {
        cx.set_global(CopilotIgnoreRegistry(HashMap::new()));
    }
    let registry = &mut cx.global_mut::<CopilotIgnoreRegistry>().0;
    for form in root_forms(&root) {
        registry.insert(form, matcher.clone());
    }
}

/// Removes any registered patterns for a worktree root, under both its
/// lexical form and its canonicalized form.
pub fn unregister_worktree(cx: &mut App, root: &Path) {
    if cx.try_global::<CopilotIgnoreRegistry>().is_some() {
        let registry = &mut cx.global_mut::<CopilotIgnoreRegistry>().0;
        for form in root_forms(root) {
            registry.remove(&form);
        }
    }
}

/// Whether `abs_path` is ignored by the longest-prefix registered
/// worktree root. A missing registry means patterns simply have not
/// loaded yet, so the path is not ignored.
pub fn is_ignored(cx: &App, abs_path: &Path) -> bool {
    if !enabled(cx) {
        return false;
    }
    let Some(registry) = cx.try_global::<CopilotIgnoreRegistry>() else {
        return false;
    };
    is_match_in(&registry.0, abs_path)
}

fn is_match_in(rules: &HashMap<PathBuf, PathMatcher>, abs_path: &Path) -> bool {
    let mut best: Option<(&PathBuf, &PathMatcher)> = None;
    for (root, matcher) in rules {
        if abs_path.starts_with(root)
            && best.is_none_or(|(best_root, _)| {
                root.components().count() > best_root.components().count()
            })
        {
            best = Some((root, matcher));
        }
    }
    let Some((root, matcher)) = best else {
        return false;
    };
    let Ok(relative) = abs_path.strip_prefix(root) else {
        return false;
    };
    if relative.as_os_str().is_empty() {
        return false;
    }
    let Ok(relative_path) = RelPath::new(relative, PathStyle::local()) else {
        return false;
    };
    relative_path
        .ancestors()
        .any(|ancestor| matcher.is_match(ancestor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matcher(patterns: &[&str]) -> PathMatcher {
        PathMatcher::new_lenient(patterns.iter().copied(), PathStyle::local(), |error| {
            panic!("unexpected pattern error: {error}");
        })
    }

    #[test]
    fn test_copilotignore_key() {
        assert_eq!(ENABLED_KEY, "chat_copilotignore_enabled");
    }

    #[test]
    fn test_parse_patterns_skips_comments_blanks_and_negation() {
        let content = "# comment\n\n  \n*.secret\n!keep.secret\n  # indented comment\n";
        assert_eq!(parse_patterns(content), ["*.secret"]);
    }

    #[test]
    fn test_parse_patterns_strips_leading_slash_and_trims() {
        let content = "/foo.txt  \n\tbar/baz.rs\r\n/\n";
        assert_eq!(parse_patterns(content), ["foo.txt", "bar/baz.rs"]);
    }

    #[test]
    fn test_is_match_in_matches_file_and_ancestor_dir() {
        let rules = HashMap::from([(PathBuf::from("/repo"), matcher(&["secret.txt", "secrets"]))]);
        assert!(is_match_in(&rules, Path::new("/repo/secret.txt")));
        assert!(is_match_in(&rules, Path::new("/repo/secrets/key.pem")));
        assert!(!is_match_in(&rules, Path::new("/repo/other.txt")));
        assert!(!is_match_in(&rules, Path::new("/outside/secret.txt")));
        assert!(!is_match_in(&rules, Path::new("/repo")));
    }

    #[test]
    fn test_is_match_in_longest_root_wins() {
        let rules = HashMap::from([
            (PathBuf::from("/repo"), matcher(&["sub"])),
            (PathBuf::from("/repo/sub"), matcher(&[])),
        ]);
        assert!(!is_match_in(&rules, Path::new("/repo/sub/file.txt")));
        assert!(!is_match_in(&rules, Path::new("/repo/subfile.txt")));
    }

    #[cfg(unix)]
    #[test]
    fn test_root_forms_include_lexical_and_canonical() {
        let base = std::env::temp_dir().join(format!(
            "kizra-copilotignore-roots-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let real = base.join("real");
        std::fs::create_dir_all(&real).expect("create temp worktree");
        let link = base.join("link");
        std::os::unix::fs::symlink(&real, &link).expect("create symlink worktree");

        let forms = root_forms(&link);
        let canonical = std::fs::canonicalize(&link).expect("canonicalize link");
        assert!(forms.contains(&link), "lexical form kept: {forms:?}");
        assert!(forms.contains(&canonical), "canonical form kept: {forms:?}");

        // Rules registered under both forms match candidates in either form.
        let rules: HashMap<PathBuf, PathMatcher> = forms
            .iter()
            .cloned()
            .map(|root| (root, matcher(&["secret.txt"])))
            .collect();
        assert!(is_match_in(&rules, &link.join("secret.txt")));
        assert!(is_match_in(&rules, &canonical.join("secret.txt")));
        assert!(!is_match_in(&rules, &link.join("other.txt")));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_size_cap() {
        assert!(is_within_size_cap(0));
        assert!(is_within_size_cap(MAX_IGNORE_FILE_BYTES));
        assert!(!is_within_size_cap(MAX_IGNORE_FILE_BYTES + 1));
    }
}
