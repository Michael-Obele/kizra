//! Per-request workspace checkpoints for native chat turns.
//!
//! Before a native turn executes, the agent seam snapshots every git
//! repository in the project via the archive-checkpoint plumbing and records
//! the staged/unstaged commit SHAs here, keyed by (session id, client user
//! message id). The thread view offers "Restore checkpoint" on a user message
//! that has one: it restores each repository from those SHAs and truncates
//! the chat after that message.
//!
//! Repository ids are stored as the raw `u64` behind `RepositoryId`
//! (`RepositoryId::to_proto`), not the `project` type, so this crate does not
//! gain a `project` dependency for one integer. Each checkpoint also stores
//! the repository's working-directory path; restore resolves the repository
//! by that path (an id alone could collide with a different repository in
//! another project) and falls back to the id only when no path was recorded.

use std::collections::HashMap;
use std::sync::Mutex;

use gpui::{App, Global};

use crate::config;

gpui::actions!(
    kizra_checkpoints,
    [
        /// Turn off snapshotting workspace files before each chat turn.
        DisableKizraChatCheckpoints,
        /// Turn on snapshotting workspace files before each chat turn.
        EnableKizraChatCheckpoints,
    ]
);

const ENABLED_KEY: &str = "chat_checkpoints_enabled";

/// One repository's pre-turn state: the two detached archive commits created
/// from the staged index and the unstaged working tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoCheckpoint {
    pub repository_id: u64,
    /// Absolute working-directory path of the repository at snapshot time.
    pub workdir: String,
    pub staged_sha: String,
    pub unstaged_sha: String,
}

/// In-memory `(session id, client message id) -> per-repository checkpoints`.
/// Checkpoints are deliberately not persisted: the archive commits survive in
/// the repository, but which turn they belong to is session-local state.
#[derive(Default)]
struct CheckpointRegistry {
    enabled: bool,
    checkpoints: HashMap<(String, String), Vec<RepoCheckpoint>>,
}

impl CheckpointRegistry {
    fn record(&mut self, session_id: &str, message_id: &str, checkpoints: Vec<RepoCheckpoint>) {
        self.checkpoints.insert(
            (session_id.to_string(), message_id.to_string()),
            checkpoints,
        );
    }

    fn checkpoint_for(&self, session_id: &str, message_id: &str) -> Option<&Vec<RepoCheckpoint>> {
        self.checkpoints
            .get(&(session_id.to_string(), message_id.to_string()))
    }

    fn clear_session(&mut self, session_id: &str) {
        self.checkpoints
            .retain(|(session, _), _| session != session_id);
    }

    fn remove_session_messages(&mut self, session_id: &str, message_ids: &[String]) {
        for message_id in message_ids {
            self.checkpoints
                .remove(&(session_id.to_string(), message_id.clone()));
        }
    }
}

/// GPUI globals are handed out as `&`, so the registry sits behind a mutex to
/// let `record`/`checkpoint_for` take a plain `&App`. All access is on the
/// foreground thread in practice; the lock is uncontended.
struct CheckpointRegistryGlobal(Mutex<CheckpointRegistry>);

impl Global for CheckpointRegistryGlobal {}

fn lock_registry(
    registry: &Mutex<CheckpointRegistry>,
) -> std::sync::MutexGuard<'_, CheckpointRegistry> {
    match registry.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(CheckpointRegistryGlobal(Mutex::new(CheckpointRegistry {
        enabled: config::load_bool(ENABLED_KEY),
        checkpoints: HashMap::default(),
    })));
    cx.on_action(|_: &EnableKizraChatCheckpoints, cx| {
        set_enabled(true, cx);
    });
    cx.on_action(|_: &DisableKizraChatCheckpoints, cx| {
        set_enabled(false, cx);
    });
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> bool {
    if !config::save_bool(ENABLED_KEY, enabled) {
        log::warn!("kizra-fork: failed to persist {}", ENABLED_KEY);
        config::notify_save_error(cx);
        return false;
    }
    ensure_global(cx);
    let global = cx.global_mut::<CheckpointRegistryGlobal>();
    let mut registry = lock_registry(&global.0);
    registry.enabled = enabled;
    if !enabled {
        registry.checkpoints.clear();
    }
    drop(registry);
    cx.refresh_windows();
    true
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<CheckpointRegistryGlobal>()
        .is_none_or(|global| lock_registry(&global.0).enabled)
}

fn ensure_global(cx: &mut App) {
    if cx.try_global::<CheckpointRegistryGlobal>().is_none() {
        cx.set_global(CheckpointRegistryGlobal(Mutex::new(CheckpointRegistry {
            enabled: config::load_bool(ENABLED_KEY),
            checkpoints: HashMap::default(),
        })));
    }
}

/// Records the pre-turn checkpoint for one user message, replacing any
/// previous snapshot for the same message. No-ops while disabled, so a
/// caller that raced the toggle off cannot resurrect snapshots.
pub fn record(cx: &App, session_id: &str, message_id: &str, checkpoints: Vec<RepoCheckpoint>) {
    let Some(global) = cx.try_global::<CheckpointRegistryGlobal>() else {
        return;
    };
    let mut registry = lock_registry(&global.0);
    if !registry.enabled {
        return;
    }
    registry.record(session_id, message_id, checkpoints);
}

pub fn checkpoint_for(cx: &App, session_id: &str, message_id: &str) -> Option<Vec<RepoCheckpoint>> {
    let global = cx.try_global::<CheckpointRegistryGlobal>()?;
    lock_registry(&global.0)
        .checkpoint_for(session_id, message_id)
        .cloned()
}

/// Drops every checkpoint recorded for a session (used when a native session
/// is released, so the registry does not grow without bound).
pub fn clear_session(cx: &App, session_id: &str) {
    let Some(global) = cx.try_global::<CheckpointRegistryGlobal>() else {
        return;
    };
    lock_registry(&global.0).clear_session(session_id);
}

/// Drops only the given messages' checkpoints for a session (used after a
/// restore truncates the chat: the restored message and earlier ones keep
/// their snapshots, later ones are gone with their entries).
pub fn remove_session_messages(cx: &App, session_id: &str, message_ids: &[String]) {
    let Some(global) = cx.try_global::<CheckpointRegistryGlobal>() else {
        return;
    };
    lock_registry(&global.0).remove_session_messages(session_id, message_ids);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint(repository_id: u64) -> RepoCheckpoint {
        RepoCheckpoint {
            repository_id,
            workdir: format!("/work/repo-{repository_id}"),
            staged_sha: format!("staged-{repository_id}"),
            unstaged_sha: format!("unstaged-{repository_id}"),
        }
    }

    #[test]
    fn test_enabled_key() {
        assert_eq!(ENABLED_KEY, "chat_checkpoints_enabled");
        assert_ne!(ENABLED_KEY, "chat_sticky_scroll_enabled");
    }

    #[test]
    fn test_record_get_and_clear_session() {
        let mut registry = CheckpointRegistry::default();
        registry.record("session-a", "message-1", vec![checkpoint(1), checkpoint(2)]);
        registry.record("session-a", "message-2", vec![checkpoint(3)]);
        registry.record("session-b", "message-1", vec![checkpoint(4)]);

        assert_eq!(
            registry.checkpoint_for("session-a", "message-1"),
            Some(&vec![checkpoint(1), checkpoint(2)])
        );
        assert_eq!(
            registry.checkpoint_for("session-a", "message-2"),
            Some(&vec![checkpoint(3)])
        );
        assert_eq!(
            registry.checkpoint_for("session-b", "message-1"),
            Some(&vec![checkpoint(4)])
        );
        assert!(registry.checkpoint_for("session-b", "message-2").is_none());
        assert!(registry.checkpoint_for("session-c", "message-1").is_none());

        registry.clear_session("session-a");
        assert!(registry.checkpoint_for("session-a", "message-1").is_none());
        assert!(registry.checkpoint_for("session-a", "message-2").is_none());
        assert_eq!(
            registry.checkpoint_for("session-b", "message-1"),
            Some(&vec![checkpoint(4)])
        );
    }

    #[test]
    fn test_record_replaces_previous_snapshot_for_same_message() {
        let mut registry = CheckpointRegistry::default();
        registry.record("session-a", "message-1", vec![checkpoint(1)]);
        registry.record("session-a", "message-1", vec![checkpoint(2)]);
        assert_eq!(
            registry.checkpoint_for("session-a", "message-1"),
            Some(&vec![checkpoint(2)])
        );
    }

    #[test]
    fn test_remove_session_messages_only_removes_listed() {
        let mut registry = CheckpointRegistry::default();
        registry.record("session-a", "message-1", vec![checkpoint(1)]);
        registry.record("session-a", "message-2", vec![checkpoint(2)]);
        registry.record("session-a", "message-3", vec![checkpoint(3)]);
        registry.record("session-b", "message-2", vec![checkpoint(4)]);

        registry.remove_session_messages(
            "session-a",
            &["message-2".to_string(), "message-3".to_string()],
        );

        assert_eq!(
            registry.checkpoint_for("session-a", "message-1"),
            Some(&vec![checkpoint(1)])
        );
        assert!(registry.checkpoint_for("session-a", "message-2").is_none());
        assert!(registry.checkpoint_for("session-a", "message-3").is_none());
        assert_eq!(
            registry.checkpoint_for("session-b", "message-2"),
            Some(&vec![checkpoint(4)])
        );
    }
}
