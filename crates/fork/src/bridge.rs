//! Persistent VS Code extension host bridge (M3 tranche 1).
//!
//! One host process per workspace, spawned through the same runtime and
//! script-file machinery as the one-shot runner in `crate::vscode`. The
//! process speaks JSON-RPC 2.0 inside the existing `@@KIZRA@@` frames on
//! stdout (host to Rust) and stdin lines (Rust to host). The one-shot
//! runner stays as the fallback: `crate::vscode` tries this bridge first
//! and only spawns a one-shot host when `execute_command` fails.
//!
//! Tranche 1 covers the `extension/activate`, `extension/deactivate`,
//! `command/execute`, `extensions/register`, `config/changed` and
//! `document/didOpen` (plus didChange/didSave/didClose) methods, and the
//! host-to-Rust `window/showMessage` and `workspace/applyEdit` requests.
//! Workspace fs writes are enforced and performed inside the JS host.
//! Hosts are shut down on workspace release (`observe_release`), on
//! `shutdown_all`, and poisoned (process-group kill) after a dispatched
//! request times out or crashes, so a late fallback can never double-run
//! a command the bridge may already have executed.

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, AsyncApp, Entity, Global, Subscription, WeakEntity};
use serde_json::{Map as JsonMap, Value};
use settings::SettingsStore;
use smol::io::{AsyncReadExt as _, AsyncWriteExt as _};
use smol::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use workspace::Workspace;
use workspace::notifications::{NotificationId, simple_message_notification::MessageNotification};

const FRAME_PREFIX: &str = "@@KIZRA@@";
const MAX_FRAME_BYTES: usize = 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const DEACTIVATE_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
const RESTART_CAP: Duration = Duration::from_secs(60);
const MAX_STDERR_RING_BYTES: usize = 64 * 1024;
const MAX_APPLY_EDITS: usize = 100;
const MAX_CONFIG_DEFAULTS_ENV_BYTES: usize = 60_000;
const MAX_HANDLER_TASKS: usize = 4;

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

struct ExtensionHostNotification;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BridgeState {
    Stopped,
    Starting,
    Ready,
    Crashed,
}

#[derive(Clone, Debug)]
struct RpcError {
    code: i64,
    message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for RpcError {}

type RpcResult = Result<Value, RpcError>;

/// Failure stage of a bridge command execution. `PreDispatch` means the
/// request frame was never successfully written to the host, so running
/// the one-shot host as a fallback cannot double-execute the command.
/// `PostDispatch` means the frame was written (or the host crashed after
/// dispatch) and the caller must surface the error instead of falling back.
#[derive(Debug)]
pub(crate) enum BridgeExecError {
    PreDispatch(String),
    PostDispatch(String),
}

impl BridgeExecError {
    fn pre(message: impl Into<String>) -> Self {
        Self::PreDispatch(message.into())
    }

    fn post(message: impl Into<String>) -> Self {
        Self::PostDispatch(message.into())
    }

    pub(crate) fn message(&self) -> &str {
        match self {
            Self::PreDispatch(message) | Self::PostDispatch(message) => message,
        }
    }
}

impl std::fmt::Display for BridgeExecError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message())
    }
}

/// How a framed write to the host stdin ended. `Partial` means some bytes
/// reached the pipe but the frame is incomplete: JS `readline` will never
/// parse it (no newline), yet dispatch is tagged conservatively because
/// the remainder may still land; a write that errors before any byte is
/// written is `Failed` and definitely not dispatched.
#[derive(Clone, Debug)]
enum WriteOutcome {
    Written,
    Partial,
    Failed(RpcError),
    TimedOut(RpcError),
}

impl WriteOutcome {
    /// Whether the frame may have reached (or partially reached) the host.
    fn dispatched(&self) -> bool {
        matches!(self, Self::Written | Self::Partial | Self::TimedOut(_))
    }

    fn error_or_timeout(self) -> RpcError {
        match self {
            Self::Failed(error) | Self::TimedOut(error) => error,
            Self::Written | Self::Partial => RpcError {
                code: -32603,
                message: "VS Code extension host frame was written".to_string(),
            },
        }
    }
}

/// Tagged outcome of one JSON-RPC request to the host. The distinction
/// between `ReplyErr` (host answered with an error — alive, do not
/// poison) and `Timeout`/`Closed` (host may be wedged or dead — poison)
/// drives `execute_command`'s kill decision; all dispatched variants are
/// `PostDispatch` for the caller's no-fallback rule.
#[derive(Clone, Debug)]
enum RequestFailure {
    /// Host replied with a JSON-RPC error response. Host is alive.
    ReplyErr(RpcError),
    /// No reply within the timeout. Frame was dispatched; poison.
    Timeout(RpcError),
    /// Reply channel closed (host died/exited while pending). Poison.
    Closed(RpcError),
    /// Frame write failed before completion. `dispatched` is true when
    /// partial bytes may have landed (conservative).
    WriteFailed { error: RpcError, dispatched: bool },
    /// Request never attempted (host not ready/starting wait failed).
    NotSent(RpcError),
}

impl RequestFailure {
    fn error(&self) -> &RpcError {
        match self {
            Self::ReplyErr(error)
            | Self::Timeout(error)
            | Self::Closed(error)
            | Self::NotSent(error) => error,
            Self::WriteFailed { error, .. } => error,
        }
    }

    fn dispatched(&self) -> bool {
        match self {
            Self::ReplyErr(_) | Self::Timeout(_) | Self::Closed(_) => true,
            Self::WriteFailed { dispatched, .. } => *dispatched,
            Self::NotSent(_) => false,
        }
    }

    /// Whether the host must be poisoned (killed) for this failure.
    /// Error replies prove the host is alive and are never poisoned.
    fn poison(&self) -> bool {
        matches!(self, Self::Timeout(_) | Self::Closed(_))
    }
}

#[derive(Clone)]
struct ExtensionInfo {
    id: String,
    dir: String,
    commands: Vec<String>,
    activation_events: Vec<String>,
}

struct BridgeInner {
    state: BridgeState,
    stopping: bool,
    crash_recorded: bool,
    generation: u64,
    pid: Option<u32>,
    sync_in_progress: bool,
    sync_pending: bool,
    sync_generation: u64,
    pending: HashMap<u64, smol::channel::Sender<RpcResult>>,
    next_id: u64,
    writer: Option<Arc<smol::lock::Mutex<ChildStdin>>>,
    ready_waiters: Vec<(u64, smol::channel::Sender<()>)>,
    next_waiter_id: u64,
    extensions: Vec<ExtensionInfo>,
    registered_ids: Vec<String>,
    last_sent_config: HashMap<String, Value>,
    last_didopen: Option<(String, String)>,
    didopen_version: u64,
    handler_inflight: usize,
    subscriptions: Vec<Subscription>,
}

impl Default for BridgeInner {
    fn default() -> Self {
        Self {
            state: BridgeState::Stopped,
            stopping: false,
            crash_recorded: false,
            generation: 0,
            pid: None,
            sync_in_progress: false,
            sync_pending: false,
            sync_generation: 0,
            pending: HashMap::new(),
            next_id: 1,
            writer: None,
            ready_waiters: Vec::new(),
            next_waiter_id: 1,
            extensions: Vec::new(),
            registered_ids: Vec::new(),
            last_sent_config: HashMap::new(),
            last_didopen: None,
            didopen_version: 0,
            handler_inflight: 0,
            subscriptions: Vec::new(),
        }
    }
}

/// Shared host handle. Callers clone the surrounding `Arc<BridgeHandle>`
/// to hand a host to detached tasks (extension sync, shutdown grace).
struct BridgeHandle {
    key: u64,
    workspace: WeakEntity<Workspace>,
    inner: Mutex<BridgeInner>,
    stderr_ring: Arc<Mutex<VecDeque<u8>>>,
    exited: AtomicBool,
}

#[derive(Clone, Default)]
struct PersistentHosts {
    hosts: Arc<Mutex<HashMap<u64, Arc<BridgeHandle>>>>,
    crashes: Arc<Mutex<HashMap<u64, Instant>>>,
}

impl Global for PersistentHosts {}

fn lock_inner<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn hosts_global(cx: &mut App) -> PersistentHosts {
    if cx.try_global::<PersistentHosts>().is_none() {
        cx.set_global(PersistentHosts::default());
    }
    cx.global::<PersistentHosts>().clone()
}

pub(crate) fn init(cx: &mut App) {
    hosts_global(cx);
}

/// Stops one host (workspace released or shutting down): ready waiters and
/// pending requests fail, the stdin writer is dropped (the JS host
/// deactivates all extensions on EOF), and a grace task SIGKILLs the
/// process group if the child has not exited within [`SHUTDOWN_GRACE`].
fn initiate_shutdown(handle: &Arc<BridgeHandle>, cx: &mut App) {
    let (pending, waiters) = {
        let mut inner = lock_inner(&handle.inner);
        inner.stopping = true;
        inner.state = state_after_eof(inner.state, true);
        // Dropping the last writer Arc closes the child's stdin.
        drop(inner.writer.take());
        let waiters = std::mem::take(&mut inner.ready_waiters);
        let pending = std::mem::take(&mut inner.pending);
        (pending, waiters)
    };
    for (_, waiter) in &waiters {
        if let Err(error) = waiter.try_send(()) {
            log::debug!("kizra-fork: VS Code host ready waiter was gone: {error:?}");
        }
    }
    drop(waiters);
    let shutdown_error = RpcError {
        code: -32603,
        message: "extension host is shutting down".to_string(),
    };
    for (_, sender) in pending {
        if let Err(error) = sender.try_send(Err(shutdown_error.clone())) {
            log::debug!("kizra-fork: dropping VS Code host response during shutdown: {error:?}");
        }
    }
    let grace_handle = handle.clone();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(SHUTDOWN_GRACE).await;
        if !grace_handle.exited.load(Ordering::SeqCst)
            && let Some(pid) = lock_inner(&grace_handle.inner).pid
        {
            log::warn!(
                "kizra-fork: killing VS Code extension host process group {pid} after shutdown grace"
            );
            crate::vscode::kill_host_process_group(pid);
        }
    })
    .detach();
}

/// Removes the host for `key` from the map first (dropping locks before any
/// kill), then shuts it down — but only when the map still holds the
/// generation this call was registered for (a newer host for the same
/// workspace must never be shut down by a stale release observer).
/// Called from the workspace release observer.
pub(crate) fn shutdown_workspace(key: u64, generation: u64, cx: &mut App) {
    let Some(hosts) = cx.try_global::<PersistentHosts>().cloned() else {
        return;
    };
    let handle = {
        let mut map = lock_inner(&hosts.hosts);
        match map.get(&key) {
            Some(current) if lock_inner(&current.inner).generation == generation => {
                map.remove(&key)
            }
            _ => None,
        }
    };
    if let Some(handle) = handle {
        initiate_shutdown(&handle, cx);
    }
}

/// Stops every persistent host; see [`initiate_shutdown`].
pub(crate) fn shutdown_all(cx: &mut App) {
    let Some(hosts) = cx.try_global::<PersistentHosts>().cloned() else {
        return;
    };
    let handles: Vec<Arc<BridgeHandle>> = {
        let mut map = lock_inner(&hosts.hosts);
        map.drain().map(|(_, handle)| handle).collect()
    };
    for handle in handles {
        initiate_shutdown(&handle, cx);
    }
}

fn record_crash(hosts: &PersistentHosts, key: u64) {
    let now = Instant::now();
    let mut crashes = lock_inner(&hosts.crashes);
    crashes.retain(|_, crashed_at| {
        now.checked_duration_since(*crashed_at)
            .map_or(true, |elapsed| elapsed < RESTART_CAP)
    });
    crashes.insert(key, now);
}

fn prune_crashes(hosts: &PersistentHosts) {
    let now = Instant::now();
    lock_inner(&hosts.crashes).retain(|_, crashed_at| {
        now.checked_duration_since(*crashed_at)
            .map_or(true, |elapsed| elapsed < RESTART_CAP)
    });
}

fn remove_host_if_generation(hosts: &PersistentHosts, key: u64, generation: u64) {
    let mut map = lock_inner(&hosts.hosts);
    if map
        .get(&key)
        .is_some_and(|handle| lock_inner(&handle.inner).generation == generation)
    {
        map.remove(&key);
    }
}

fn state_after_eof(previous: BridgeState, stopping: bool) -> BridgeState {
    if stopping {
        BridgeState::Stopped
    } else {
        match previous {
            BridgeState::Stopped => BridgeState::Stopped,
            _ => BridgeState::Crashed,
        }
    }
}

fn restart_allowed(last_crash: Option<Instant>, now: Instant) -> bool {
    last_crash
        .and_then(|crashed_at| now.checked_duration_since(crashed_at))
        .map_or(true, |elapsed| elapsed >= RESTART_CAP)
}

fn encode_frame(value: &Value) -> String {
    format!("{FRAME_PREFIX}{value}\n")
}

fn encode_request_frame(id: u64, method: &str, params: &Value) -> String {
    encode_frame(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    }))
}

fn encode_notification_frame(method: &str, params: &Value) -> String {
    encode_frame(&serde_json::json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    }))
}

fn encode_response_frame(id: u64, result: &Value) -> String {
    encode_frame(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    }))
}

fn encode_error_frame(id: u64, error: &RpcError) -> String {
    encode_frame(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": error.code, "message": error.message },
    }))
}

fn parse_frame_line(line: &str) -> Option<Value> {
    let payload = line.strip_prefix(FRAME_PREFIX)?.trim_start();
    serde_json::from_str(payload).ok()
}

enum FrameKind {
    Ready,
    Response {
        id: u64,
        result: RpcResult,
    },
    Request {
        id: Option<u64>,
        method: String,
        params: Value,
    },
    LegacyLog(String),
    LegacyMessage {
        level: String,
        message: String,
    },
    Ignored,
}

fn classify_frame(value: &Value) -> FrameKind {
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let method = value.get("method").and_then(Value::as_str);
    if kind == "ready" || method == Some("ready") {
        return FrameKind::Ready;
    }
    if let Some(method) = method {
        return FrameKind::Request {
            id: value.get("id").and_then(Value::as_u64),
            method: method.to_string(),
            params: value.get("params").cloned().unwrap_or(Value::Null),
        };
    }
    if let Some(id) = value.get("id").and_then(Value::as_u64) {
        if let Some(error) = value.get("error") {
            let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32603);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("extension host request failed")
                .to_string();
            return FrameKind::Response {
                id,
                result: Err(RpcError { code, message }),
            };
        }
        return FrameKind::Response {
            id,
            result: Ok(value.get("result").cloned().unwrap_or(Value::Null)),
        };
    }
    match kind {
        "log" => FrameKind::LegacyLog(
            value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        "message" => FrameKind::LegacyMessage {
            level: value
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("info")
                .to_string(),
            message: value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        },
        _ => FrameKind::Ignored,
    }
}

impl BridgeHandle {
    fn new(key: u64, workspace: WeakEntity<Workspace>, extensions: Vec<ExtensionInfo>) -> Self {
        let registered_ids = extensions
            .iter()
            .map(|extension| extension.id.to_lowercase())
            .collect();
        Self {
            key,
            workspace,
            inner: Mutex::new(BridgeInner {
                extensions,
                registered_ids,
                ..BridgeInner::default()
            }),
            stderr_ring: Arc::new(Mutex::new(VecDeque::new())),
            exited: AtomicBool::new(false),
        }
    }

    fn is_alive(&self) -> bool {
        let inner = lock_inner(&self.inner);
        matches!(inner.state, BridgeState::Starting | BridgeState::Ready) && !inner.stopping
    }

    fn extensions_snapshot(&self) -> Vec<ExtensionInfo> {
        lock_inner(&self.inner).extensions.clone()
    }

    fn extension_dir(&self, extension_id: &str) -> Option<String> {
        lock_inner(&self.inner)
            .extensions
            .iter()
            .find(|extension| extension.id.eq_ignore_ascii_case(extension_id))
            .map(|extension| extension.dir.clone())
    }

    /// Marks the host crashed: fails pending requests and ready waiters,
    /// records the crash instant (restart cap), removes this generation
    /// from the map, and SIGKILLs the process group so no late JS work
    /// (e.g. `applyEdit`) can land after the caller has moved on.
    fn crash_handle(&self, cx: &AsyncApp, reason: &str) {
        let (pid, already_recorded) = {
            let mut inner = lock_inner(&self.inner);
            let already_recorded = inner.crash_recorded;
            if !inner.stopping {
                inner.state = BridgeState::Crashed;
                inner.crash_recorded = true;
            }
            (inner.pid, already_recorded)
        };
        self.notify_ready_waiters();
        fail_all_pending(
            self,
            &RpcError {
                code: -32603,
                message: reason.to_string(),
            },
        );
        if let Some(pid) = pid {
            crate::vscode::kill_host_process_group(pid);
        }
        if !already_recorded {
            let key = self.key;
            let generation = lock_inner(&self.inner).generation;
            cx.update(|cx| {
                let hosts = hosts_global(cx);
                record_crash(&hosts, key);
                remove_host_if_generation(&hosts, key, generation);
            });
        }
    }

    fn notify_ready_waiters(&self) {
        let waiters = std::mem::take(&mut lock_inner(&self.inner).ready_waiters);
        for (_, waiter) in waiters {
            if let Err(error) = waiter.try_send(()) {
                log::debug!("kizra-fork: VS Code host ready waiter was gone: {error:?}");
            }
        }
    }

    async fn wait_ready(&self, timeout: Duration, cx: &AsyncApp) -> Result<(), RpcError> {
        let executor = cx.background_executor().clone();
        loop {
            let (waiter_id, receiver) = {
                let mut inner = lock_inner(&self.inner);
                match inner.state {
                    BridgeState::Ready if !inner.stopping => return Ok(()),
                    BridgeState::Crashed | BridgeState::Stopped => {
                        return Err(RpcError {
                            code: -32603,
                            message: "VS Code extension host is not running".to_string(),
                        });
                    }
                    BridgeState::Starting => {}
                    BridgeState::Ready => {
                        return Err(RpcError {
                            code: -32603,
                            message: "VS Code extension host is shutting down".to_string(),
                        });
                    }
                }
                let waiter_id = inner.next_waiter_id;
                inner.next_waiter_id += 1;
                let (sender, receiver) = smol::channel::bounded(1);
                inner.ready_waiters.push((waiter_id, sender));
                (waiter_id, receiver)
            };
            enum Race {
                Notified,
                TimedOut,
            }
            let timer_executor = executor.clone();
            let outcome = smol::future::or(
                async move {
                    if let Err(error) = receiver.recv().await {
                        log::debug!("kizra-fork: VS Code host ready channel closed: {error}");
                    }
                    Race::Notified
                },
                async move {
                    timer_executor.timer(timeout).await;
                    Race::TimedOut
                },
            )
            .await;
            if matches!(outcome, Race::TimedOut) {
                // A host that never becomes ready is crashed, not merely
                // slow: drop our waiter, kill it, and record the crash so
                // the restart cap applies to the next ensure.
                lock_inner(&self.inner)
                    .ready_waiters
                    .retain(|(id, _)| *id != waiter_id);
                let message = format!(
                    "timed out waiting for VS Code extension host to become ready after {} seconds",
                    timeout.as_secs()
                );
                self.crash_handle(cx, &message);
                return Err(RpcError {
                    code: -32003,
                    message,
                });
            }
        }
    }

    /// Writes one frame with a single `write()` call (plus one retry of
    /// the remainder). A completed write is flushed best-effort: the raw
    /// pipe has no userspace buffer, so flush failure after a full write
    /// does not un-dispatch the frame. Errors before any byte lands are
    /// `Failed` (not dispatched); short writes are `Partial`.
    async fn write_frame(&self, frame: &str, cx: &AsyncApp) -> WriteOutcome {
        let writer = {
            let inner = lock_inner(&self.inner);
            match &inner.writer {
                Some(writer) => writer.clone(),
                None => {
                    return WriteOutcome::Failed(RpcError {
                        code: -32603,
                        message: "VS Code extension host is not running".to_string(),
                    });
                }
            }
        };
        let executor = cx.background_executor().clone();
        let frame_bytes = frame.as_bytes().to_vec();
        enum Race {
            Done(WriteOutcome),
            TimedOut,
        }
        let outcome = smol::future::or(
            async move {
                let mut guard = writer.lock().await;
                let mut written = 0usize;
                let mut outcome = WriteOutcome::Written;
                // At most two write() calls: the frame, plus one retry of
                // any remainder after a short write.
                for _attempt in 0..2 {
                    if written >= frame_bytes.len() {
                        break;
                    }
                    match guard.write(&frame_bytes[written..]).await {
                        Ok(0) => {
                            outcome = if written > 0 {
                                WriteOutcome::Partial
                            } else {
                                WriteOutcome::Failed(RpcError {
                                    code: -32603,
                                    message:
                                        "failed to write to VS Code extension host: wrote 0 bytes"
                                            .to_string(),
                                })
                            };
                            break;
                        }
                        Ok(count) => {
                            written += count;
                            if written >= frame_bytes.len() {
                                outcome = WriteOutcome::Written;
                                break;
                            }
                            outcome = WriteOutcome::Partial;
                        }
                        Err(error) => {
                            outcome = if written > 0 {
                                WriteOutcome::Partial
                            } else {
                                WriteOutcome::Failed(RpcError {
                                    code: -32603,
                                    message: format!(
                                        "failed to write to VS Code extension host: {error}"
                                    ),
                                })
                            };
                            break;
                        }
                    }
                }
                if matches!(outcome, WriteOutcome::Written)
                    && let Err(error) = guard.flush().await
                {
                    log::debug!(
                        "kizra-fork: flush after full VS Code host frame write failed (frame already dispatched): {error}"
                    );
                }
                Race::Done(outcome)
            },
            async move {
                executor.timer(WRITE_TIMEOUT).await;
                Race::TimedOut
            },
        )
        .await;
        match outcome {
            Race::Done(outcome) => outcome,
            Race::TimedOut => {
                let message = format!(
                    "timed out writing to VS Code extension host after {} seconds",
                    WRITE_TIMEOUT.as_secs()
                );
                self.crash_handle(cx, &message);
                WriteOutcome::TimedOut(RpcError {
                    code: -32003,
                    message,
                })
            }
        }
    }

    /// Fire-and-forget frames (replies to host requests): `Written` and
    /// `Partial` both count as sent; only failures surface as errors.
    async fn write_frame_best_effort(&self, frame: &str, cx: &AsyncApp) -> Result<(), RpcError> {
        match self.write_frame(frame, cx).await {
            WriteOutcome::Written | WriteOutcome::Partial => Ok(()),
            other => Err(other.error_or_timeout()),
        }
    }

    async fn notify(&self, method: &str, params: Value, cx: &AsyncApp) -> Result<(), RpcError> {
        self.wait_ready(REQUEST_TIMEOUT, cx).await?;
        match self
            .write_frame(&encode_notification_frame(method, &params), cx)
            .await
        {
            WriteOutcome::Written | WriteOutcome::Partial => Ok(()),
            timed_out @ WriteOutcome::TimedOut(_) => Err(timed_out.error_or_timeout()),
            failed @ WriteOutcome::Failed(_) => Err(failed.error_or_timeout()),
        }
    }

    /// Sends `document/didOpen` for the captured active editor unless the
    /// same (file, content) was already sent for this host.
    async fn send_current_document(&self, cx: &AsyncApp) {
        let Some((mut params, dedupe_key)) = current_document_params(self, cx) else {
            return;
        };
        let version = {
            let mut inner = lock_inner(&self.inner);
            if inner.last_didopen.as_ref() == Some(&dedupe_key) {
                return;
            }
            inner.didopen_version += 1;
            inner.last_didopen = Some(dedupe_key);
            inner.didopen_version
        };
        if let Some(object) = params.as_object_mut() {
            object.insert("version".to_string(), serde_json::json!(version));
        }
        if let Err(error) = self.notify("document/didOpen", params, cx).await {
            log::warn!("kizra-fork: failed to mirror active document to VS Code host: {error}");
        }
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cx: &AsyncApp,
    ) -> Result<Value, RpcError> {
        self.request_tagged(method, params, timeout, cx)
            .await
            .map_err(|failure| failure.error().clone())
    }

    /// Like `request`, but returns the tagged `RequestFailure` outcome,
    /// which drives `execute_command`'s poison and fallback decisions:
    /// error replies mean the host is alive (never poisoned), while
    /// timeouts and closed channels poison it.
    async fn request_tagged(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cx: &AsyncApp,
    ) -> Result<Value, RequestFailure> {
        self.wait_ready(timeout, cx)
            .await
            .map_err(RequestFailure::NotSent)?;
        let (id, receiver) = {
            let mut inner = lock_inner(&self.inner);
            if inner.stopping || !matches!(inner.state, BridgeState::Ready) {
                return Err(RequestFailure::NotSent(RpcError {
                    code: -32603,
                    message: "VS Code extension host is not ready".to_string(),
                }));
            }
            let id = inner.next_id;
            inner.next_id += 1;
            let (sender, receiver) = smol::channel::bounded(1);
            inner.pending.insert(id, sender);
            (id, receiver)
        };
        match self
            .write_frame(&encode_request_frame(id, method, &params), cx)
            .await
        {
            WriteOutcome::Written | WriteOutcome::Partial => {}
            WriteOutcome::Failed(error) => {
                lock_inner(&self.inner).pending.remove(&id);
                return Err(RequestFailure::WriteFailed {
                    error,
                    dispatched: false,
                });
            }
            WriteOutcome::TimedOut(error) => {
                // write_frame already crashed the handle on timeout.
                lock_inner(&self.inner).pending.remove(&id);
                return Err(RequestFailure::Timeout(error));
            }
        }
        let executor = cx.background_executor().clone();
        enum Race {
            Done(Result<RpcResult, String>),
            TimedOut,
        }
        let outcome =
            smol::future::or(
                async move {
                    Race::Done(receiver.recv().await.map_err(|_| {
                        "VS Code extension host closed the request channel".to_string()
                    }))
                },
                async move {
                    executor.timer(timeout).await;
                    Race::TimedOut
                },
            )
            .await;
        match outcome {
            Race::Done(Ok(Ok(value))) => Ok(value),
            Race::Done(Ok(Err(error))) => Err(RequestFailure::ReplyErr(error)),
            Race::Done(Err(message)) => Err(RequestFailure::Closed(RpcError {
                code: -32603,
                message,
            })),
            Race::TimedOut => {
                lock_inner(&self.inner).pending.remove(&id);
                Err(RequestFailure::Timeout(RpcError {
                    code: -32003,
                    message: format!(
                        "VS Code extension host request {method} timed out after {} seconds",
                        timeout.as_secs()
                    ),
                }))
            }
        }
    }

    async fn run_startup_activations(&self, cx: &AsyncApp) {
        let extensions = self.extensions_snapshot();
        let register_params = serde_json::json!({
            "extensions": extensions
                .iter()
                .map(|extension| {
                    serde_json::json!({
                        "id": extension.id,
                        "dir": extension.dir,
                        "commands": extension.commands,
                        "activationEvents": extension.activation_events,
                    })
                })
                .collect::<Vec<_>>(),
        });
        if let Err(error) = self
            .notify("extensions/register", register_params, cx)
            .await
        {
            log::warn!("kizra-fork: failed to register extensions with VS Code host: {error}");
            return;
        }
        // Mirror the active document before startup activations so an
        // extension reading window.activeTextEditor in activate() sees it.
        self.send_current_document(cx).await;
        for extension in &extensions {
            let event = if extension.activation_events.iter().any(|event| event == "*") {
                Some("*")
            } else if extension
                .activation_events
                .iter()
                .any(|event| event == "onStartupFinished")
            {
                Some("onStartupFinished")
            } else {
                None
            };
            let Some(event) = event else {
                continue;
            };
            match self
                .request(
                    "extension/activate",
                    serde_json::json!({
                        "id": extension.id,
                        "extension_dir": extension.dir,
                        "event": event,
                    }),
                    REQUEST_TIMEOUT,
                    cx,
                )
                .await
            {
                Ok(_) => {}
                Err(error) => log::warn!(
                    "kizra-fork: startup activation of VS Code extension {} failed: {error}",
                    extension.id
                ),
            }
        }
    }
}

fn complete_pending(handle: &BridgeHandle, id: u64, result: RpcResult) {
    let sender = lock_inner(&handle.inner).pending.remove(&id);
    match sender {
        Some(sender) => {
            if let Err(error) = sender.try_send(result) {
                log::debug!("kizra-fork: VS Code host response {id} had no waiter: {error:?}");
            }
        }
        None => log::debug!("kizra-fork: ignoring VS Code host response with unknown id {id}"),
    }
}

fn fail_all_pending(handle: &BridgeHandle, error: &RpcError) {
    let pending = std::mem::take(&mut lock_inner(&handle.inner).pending);
    for (_, sender) in pending {
        if let Err(send_error) = sender.try_send(Err(error.clone())) {
            log::debug!(
                "kizra-fork: dropping VS Code host pending request during failure: {send_error:?}"
            );
        }
    }
}

fn try_acquire_handler_slot(handle: &BridgeHandle) -> bool {
    let mut inner = lock_inner(&handle.inner);
    if inner.handler_inflight >= MAX_HANDLER_TASKS {
        return false;
    }
    inner.handler_inflight += 1;
    true
}

fn release_handler_slot(handle: &BridgeHandle) {
    let mut inner = lock_inner(&handle.inner);
    inner.handler_inflight = inner.handler_inflight.saturating_sub(1);
}

fn catalog_extension_infos(catalog: &[crate::vscode::VsCodeExtension]) -> Vec<ExtensionInfo> {
    catalog
        .iter()
        .map(|extension| ExtensionInfo {
            id: extension.id.clone(),
            dir: extension.dir.to_string_lossy().into_owned(),
            commands: extension
                .commands
                .iter()
                .map(|command| command.id.clone())
                .collect(),
            activation_events: extension.activation_events.clone(),
        })
        .collect()
}

fn merged_catalog_defaults(catalog: &[crate::vscode::VsCodeExtension]) -> HashMap<String, Value> {
    let mut merged = HashMap::new();
    for extension in catalog {
        for (config_key, value) in &extension.configuration_defaults {
            merged.insert(config_key.clone(), value.clone());
        }
    }
    merged
}

/// Keys whose current value differs from what the host was last sent.
/// Removed keys are not representable as JSON values here and are left to
/// the JS cache (catalog defaults only shrink when an extension leaves,
/// which the register/deactivate sync already covers).
fn config_value_diff(
    last_sent: &HashMap<String, Value>,
    current: &HashMap<String, Value>,
) -> HashMap<String, Value> {
    current
        .iter()
        .filter(|(key, value)| last_sent.get(*key) != Some(*value))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Best-effort config propagation: recompute the merged catalog defaults
/// and notify the host only about keys that actually changed. User
/// settings.json overrides for arbitrary VS Code keys have no clean raw
/// source (`SettingsStore` exposes typed `SettingsContent`, which drops
/// unknown keys), so those are deferred — see the M3 test report.
fn on_settings_changed(handle: Arc<BridgeHandle>, cx: &mut App) {
    if !handle.is_alive() {
        return;
    }
    crate::vscode::ensure_catalog_loaded(cx);
    let catalog = crate::vscode::catalog_extensions(cx);
    let current = merged_catalog_defaults(&catalog);
    let diff = {
        let mut inner = lock_inner(&handle.inner);
        let diff = config_value_diff(&inner.last_sent_config, &current);
        inner.last_sent_config = current;
        diff
    };
    if diff.is_empty() {
        return;
    }
    cx.spawn(async move |cx| {
        if let Err(error) = handle
            .notify("config/changed", serde_json::json!({ "values": diff }), cx)
            .await
        {
            log::warn!("kizra-fork: failed to send config/changed to VS Code host: {error}");
        }
    })
    .detach();
}

/// Reconciles one live host with the current catalog: deactivates removed
/// extensions, registers + startup-activates added ones, and refreshes the
/// handle snapshot. Failures are logged; the snapshot still advances so a
/// permanently failing extension does not retry on every invalidation.
/// `sync_generation` guards the snapshot write: a stale run must never
/// overwrite the snapshot of a newer coalesced run.
async fn sync_handle_extensions(handle: &Arc<BridgeHandle>, cx: &AsyncApp, sync_generation: u64) {
    if !handle.is_alive() {
        return;
    }
    let new_extensions = cx.update(|cx| {
        crate::vscode::ensure_catalog_loaded(cx);
        catalog_extension_infos(&crate::vscode::catalog_extensions(cx))
    });
    let new_ids: Vec<String> = new_extensions
        .iter()
        .map(|extension| extension.id.to_lowercase())
        .collect();
    let old_ids = lock_inner(&handle.inner).registered_ids.clone();

    for removed_id in old_ids.iter().filter(|id| !new_ids.contains(id)) {
        match handle
            .request(
                "extension/deactivate",
                serde_json::json!({ "id": removed_id }),
                DEACTIVATE_TIMEOUT,
                cx,
            )
            .await
        {
            Ok(_) => {}
            Err(error) => log::warn!(
                "kizra-fork: failed to deactivate removed VS Code extension {removed_id}: {error}"
            ),
        }
    }

    let added: Vec<&ExtensionInfo> = new_extensions
        .iter()
        .filter(|extension| !old_ids.contains(&extension.id.to_lowercase()))
        .collect();
    if !added.is_empty() {
        let register_params = serde_json::json!({
            "extensions": added
                .iter()
                .map(|extension| {
                    serde_json::json!({
                        "id": extension.id,
                        "dir": extension.dir,
                        "commands": extension.commands,
                        "activationEvents": extension.activation_events,
                    })
                })
                .collect::<Vec<_>>(),
        });
        if let Err(error) = handle
            .notify("extensions/register", register_params, cx)
            .await
        {
            log::warn!(
                "kizra-fork: failed to register added extensions with VS Code host: {error}"
            );
        }
        for extension in &added {
            let declares_startup = extension
                .activation_events
                .iter()
                .any(|event| event == "*" || event == "onStartupFinished");
            if !declares_startup {
                continue;
            }
            match handle
                .request(
                    "extension/activate",
                    serde_json::json!({
                        "id": extension.id,
                        "extension_dir": extension.dir,
                        "event": "onStartupFinished",
                    }),
                    REQUEST_TIMEOUT,
                    cx,
                )
                .await
            {
                Ok(_) => {}
                Err(error) => log::warn!(
                    "kizra-fork: startup activation of added VS Code extension {} failed: {error}",
                    extension.id
                ),
            }
        }
    }

    let mut inner = lock_inner(&handle.inner);
    if inner.sync_generation == sync_generation {
        inner.registered_ids = new_ids;
        inner.extensions = new_extensions;
    } else {
        log::debug!(
            "kizra-fork: skipping stale VS Code extension sync snapshot advance (generation {sync_generation} superseded by {})",
            inner.sync_generation
        );
    }
}

/// Coalescing kick: marks a sync pending and spawns the drain loop only
/// when none is running for this handle, so bursts of catalog
/// invalidations collapse into at most one extra pass.
fn kick_sync(handle: &Arc<BridgeHandle>, cx: &mut App) {
    let spawn_needed = {
        let mut inner = lock_inner(&handle.inner);
        inner.sync_pending = true;
        if inner.sync_in_progress {
            false
        } else {
            inner.sync_in_progress = true;
            true
        }
    };
    if spawn_needed {
        let loop_handle = handle.clone();
        cx.spawn(async move |cx| {
            sync_loop(&loop_handle, cx).await;
        })
        .detach();
    }
}

async fn sync_loop(handle: &Arc<BridgeHandle>, cx: &AsyncApp) {
    loop {
        let generation = {
            let mut inner = lock_inner(&handle.inner);
            inner.sync_generation += 1;
            inner.sync_pending = false;
            inner.sync_generation
        };
        sync_handle_extensions(handle, cx, generation).await;
        let mut inner = lock_inner(&handle.inner);
        if inner.sync_pending {
            continue;
        }
        inner.sync_in_progress = false;
        break;
    }
}

/// Spawns (or coalesces into) a reconciliation task for every live host.
/// Called from `vscode::invalidate_catalog`, the single convergence point
/// for enable/disable/uninstall/install changes. Cheap no-op when no host
/// is running (the common case) so disabled hosts cost nothing.
pub fn notify_extensions_changed(cx: &mut App) {
    let Some(hosts) = cx.try_global::<PersistentHosts>().cloned() else {
        return;
    };
    let handles: Vec<Arc<BridgeHandle>> = {
        let map = lock_inner(&hosts.hosts);
        if map.is_empty() {
            return;
        }
        map.values().cloned().collect()
    };
    for handle in handles {
        kick_sync(&handle, cx);
    }
}

/// Best-effort immediate deactivation for one extension id on every live
/// host, spawned detached: used by uninstall before the directory is
/// removed (the module is already loaded in JS, so removal proceeding in
/// parallel is safe; `notify_extensions_changed` later reconciles).
pub(crate) fn deactivate_extension_now(extension_id: &str, cx: &mut App) {
    let Some(hosts) = cx.try_global::<PersistentHosts>().cloned() else {
        return;
    };
    let extension_id = extension_id.to_lowercase();
    let handles: Vec<Arc<BridgeHandle>> = lock_inner(&hosts.hosts).values().cloned().collect();
    for handle in handles {
        let deactivate_id = extension_id.clone();
        cx.spawn(async move |cx| {
            if let Err(error) = handle
                .request(
                    "extension/deactivate",
                    serde_json::json!({ "id": deactivate_id }),
                    DEACTIVATE_TIMEOUT,
                    cx,
                )
                .await
            {
                log::warn!("kizra-fork: best-effort deactivate of {deactivate_id} failed: {error}");
            }
        })
        .detach();
    }
}

fn show_host_notification(
    workspace: &WeakEntity<Workspace>,
    title: &str,
    body: String,
    cx: &mut AsyncApp,
) {
    let title = title.to_string();
    if let Err(error) = workspace.update(cx, |workspace, cx| {
        workspace.show_notification(
            NotificationId::unique::<ExtensionHostNotification>(),
            cx,
            |cx| cx.new(|cx| MessageNotification::new(body, cx).with_title(title)),
        );
    }) {
        log::warn!("kizra-fork: failed to show VS Code extension host notification: {error}");
    }
}

/// Dedupe key over file + text + language + serialized selections, so a
/// cursor-only move (same text, new selection) still resends `didOpen`.
fn didopen_dedupe_key(
    file_name: &str,
    text: &str,
    language_id: &str,
    selections_json: &str,
) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    language_id.hash(&mut hasher);
    selections_json.hash(&mut hasher);
    format!("{file_name}:{}", hasher.finish())
}

/// Builds `document/didOpen` params (JS derives the `Uri` from `fileName`)
/// plus the dedupe key used to skip resends of identical documents.
fn current_document_params(
    handle: &BridgeHandle,
    cx: &AsyncApp,
) -> Option<(Value, (String, String))> {
    let capture = cx.update(|cx| {
        let workspace = handle.workspace.upgrade()?;
        crate::vscode::capture_active_editor(&workspace, cx)
    })?;
    let parsed: Value = serde_json::from_str(&capture.json).ok()?;
    let text = parsed.get("text")?.clone();
    let text_for_key = text.as_str().unwrap_or_default().to_string();
    let language_id = parsed
        .get("languageId")
        .and_then(Value::as_str)
        .unwrap_or("plaintext")
        .to_string();
    let selections = parsed
        .get("selections")
        .cloned()
        .unwrap_or_else(|| serde_json::json!([]));
    let selections_for_key = if selections.as_array().is_some_and(|list| !list.is_empty()) {
        serde_json::to_string(&selections).unwrap_or_default()
    } else {
        parsed
            .get("selection")
            .map(|selection| serde_json::to_string(selection).unwrap_or_default())
            .unwrap_or_default()
    };
    let dedupe_key = (
        capture.file_name.clone(),
        didopen_dedupe_key(
            &capture.file_name,
            &text_for_key,
            &language_id,
            &selections_for_key,
        ),
    );
    let params = serde_json::json!({
        "fileName": capture.file_name,
        "text": text,
        "languageId": language_id,
        "selections": selections,
        "selection": parsed.get("selection").cloned().unwrap_or(Value::Null),
    });
    Some((params, dedupe_key))
}

/// Executes a VS Code extension command in the persistent host for
/// `workspace`, mirroring the active document first and activating the
/// owning extension before dispatch. The typed error drives the caller's
/// fallback decision: only `PreDispatch` failures may fall back to the
/// one-shot runner. Post-dispatch failures never fall back; among them,
/// only timeouts/closed channels poison (kill) the host — a JSON-RPC
/// error reply proves the host is alive, so the extension's failure is
/// surfaced with the host left running for the next command.
pub async fn execute_command(
    workspace: Entity<Workspace>,
    extension_id: String,
    command_id: String,
    args: Value,
    cx: &AsyncApp,
) -> Result<Value, BridgeExecError> {
    let handle = ensure_host(&workspace, cx).await?;
    handle.send_current_document(cx).await;
    if let Some(dir) = handle.extension_dir(&extension_id) {
        if let Err(failure) = handle
            .request_tagged(
                "extension/activate",
                serde_json::json!({
                    "id": extension_id,
                    "extension_dir": dir,
                    "event": format!("onCommand:{command_id}"),
                }),
                REQUEST_TIMEOUT,
                cx,
            )
            .await
        {
            if failure.poison() {
                let error = failure.error().clone();
                log::warn!(
                    "kizra-fork: VS Code extension activation for {command_id} failed after dispatch: {error}; poisoning host"
                );
                handle.crash_handle(cx, &error.message);
                return Err(BridgeExecError::post(error.message));
            }
            if failure.dispatched() {
                // Error reply: activation threw in a live host. The JS
                // record for this extension stays inactive/failed; the
                // host itself remains usable for other extensions.
                let error = failure.error().clone();
                log::warn!(
                    "kizra-fork: VS Code extension activation for {command_id} failed: {error}"
                );
                return Err(BridgeExecError::post(error.message));
            }
            return Err(BridgeExecError::pre(failure.error().message.clone()));
        }
    }
    match handle
        .request_tagged(
            "command/execute",
            serde_json::json!({ "id": command_id, "args": args }),
            REQUEST_TIMEOUT,
            cx,
        )
        .await
    {
        Ok(value) => Ok(value),
        Err(failure) if !failure.dispatched() => {
            Err(BridgeExecError::pre(failure.error().message.clone()))
        }
        Err(failure) if failure.poison() => {
            let error = failure.error().clone();
            log::warn!(
                "kizra-fork: VS Code extension command {command_id} failed after dispatch: {error}; poisoning host"
            );
            handle.crash_handle(cx, &error.message);
            Err(BridgeExecError::post(error.message))
        }
        Err(failure) => {
            // ReplyErr or partial write: command may have run, host alive.
            let error = failure.error().clone();
            log::warn!(
                "kizra-fork: VS Code extension command {command_id} failed after dispatch: {error}"
            );
            Err(BridgeExecError::post(error.message))
        }
    }
}

async fn ensure_host(
    workspace: &Entity<Workspace>,
    cx: &AsyncApp,
) -> Result<Arc<BridgeHandle>, BridgeExecError> {
    let key = workspace.entity_id().as_u64();
    let hosts = cx.update(hosts_global);
    {
        let map = lock_inner(&hosts.hosts);
        if let Some(existing) = map.get(&key)
            && existing.is_alive()
        {
            return Ok(existing.clone());
        }
    }
    prune_crashes(&hosts);
    let last_crash = lock_inner(&hosts.crashes).get(&key).copied();
    if !restart_allowed(last_crash, Instant::now()) {
        return Err(BridgeExecError::pre(
            "Kizra: VS Code extension host is restarting soon after a crash",
        ));
    }

    let runtime = crate::vscode::find_host_runtime()
        .await
        .map_err(BridgeExecError::pre)?;
    let script = crate::vscode::write_host_script().map_err(BridgeExecError::pre)?;
    log::info!(
        "kizra-fork: launching persistent VS Code extension host via {} ({})",
        runtime.kind,
        runtime.path.display()
    );

    let (workspace_root, extensions, config_defaults_json, merged_defaults) = cx.update(|cx| {
        let project = workspace.read(cx).project().clone();
        let workspace_root = project
            .read(cx)
            .worktrees(cx)
            .next()
            .map(|tree| tree.read(cx).abs_path().to_path_buf());
        crate::vscode::ensure_catalog_loaded(cx);
        let catalog = crate::vscode::catalog_extensions(cx);
        let merged_defaults = merged_catalog_defaults(&catalog);
        let infos = catalog_extension_infos(&catalog);
        let defaults_object: JsonMap<String, Value> =
            merged_defaults.iter().map(|(key, value)| (key.clone(), value.clone())).collect();
        let defaults_json = serde_json::to_string(&Value::Object(defaults_object))
            .unwrap_or_else(|_| "{}".to_string());
        let defaults_json = if defaults_json.len() > MAX_CONFIG_DEFAULTS_ENV_BYTES {
            log::warn!(
                "kizra-fork: merged VS Code configuration defaults exceed the env size cap; starting persistent host without them"
            );
            "{}".to_string()
        } else {
            defaults_json
        };
        (workspace_root, infos, defaults_json, merged_defaults)
    });

    let state_dir = paths::state_dir().join("vscode-extension-data");
    let fallback_dir = std::env::temp_dir();
    let mut std_command = std::process::Command::new(&runtime.path);
    std_command
        .arg(&script)
        .env("KIZRA_HOST_MODE", "persistent")
        .env(
            "KIZRA_VSCODE_WORKSPACE",
            workspace_root.as_deref().unwrap_or(Path::new("")),
        )
        .env("KIZRA_VSCODE_STATE_DIR", &state_dir)
        .env("KIZRA_VSCODE_CONFIG_DEFAULTS", &config_defaults_json)
        .current_dir(
            workspace_root
                .as_deref()
                .unwrap_or_else(|| fallback_dir.as_path()),
        );
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        std_command.process_group(0);
    }
    let mut command = Command::from(std_command);
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        BridgeExecError::pre(format!(
            "failed to spawn persistent VS Code extension host: {error}"
        ))
    })?;
    let child_pid = child.id();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| BridgeExecError::pre("VS Code extension host stdout was not piped"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| BridgeExecError::pre("VS Code extension host stderr was not piped"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| BridgeExecError::pre("VS Code extension host stdin was not piped"))?;

    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    let handle = Arc::new(BridgeHandle {
        key,
        workspace: workspace.downgrade(),
        inner: Mutex::new(BridgeInner {
            state: BridgeState::Starting,
            generation,
            pid: Some(child_pid),
            writer: Some(Arc::new(smol::lock::Mutex::new(stdin))),
            extensions,
            registered_ids: Vec::new(),
            last_sent_config: merged_defaults,
            ..BridgeInner::default()
        }),
        stderr_ring: Arc::new(Mutex::new(VecDeque::new())),
        exited: AtomicBool::new(false),
    });
    {
        let mut inner = lock_inner(&handle.inner);
        inner.registered_ids = inner
            .extensions
            .iter()
            .map(|extension| extension.id.to_lowercase())
            .collect();
    }

    // A concurrent ensure may have won while this host was spawning; dropping
    // our child (kill_on_drop) and reusing the winner avoids a duplicate.
    {
        let mut map = lock_inner(&hosts.hosts);
        if let Some(existing) = map.get(&key)
            && existing.is_alive()
        {
            return Ok(existing.clone());
        }
        map.insert(key, handle.clone());
    }

    // Window-close cleanup + settings-change propagation live as long as
    // the handle; dropping them (handle removal + reader exit) unregisters.
    {
        let settings_handle = Arc::downgrade(&handle);
        let (release_subscription, settings_subscription) = cx.update(|cx| {
            let release_subscription =
                cx.observe_release(workspace, move |_released_workspace, cx| {
                    shutdown_workspace(key, generation, cx);
                });
            let settings_subscription = cx.observe_global::<SettingsStore>(move |cx| {
                if let Some(settings_handle) = settings_handle.upgrade() {
                    on_settings_changed(settings_handle, cx);
                }
            });
            (release_subscription, settings_subscription)
        });
        let mut inner = lock_inner(&handle.inner);
        inner.subscriptions.push(release_subscription);
        inner.subscriptions.push(settings_subscription);
    }

    let reader_handle = handle.clone();
    cx.spawn(async move |cx| {
        run_reader(reader_handle, child, stdout, stderr, cx).await;
    })
    .detach();
    Ok(handle)
}

async fn run_reader(
    handle: Arc<BridgeHandle>,
    _child: Child,
    stdout: ChildStdout,
    stderr: ChildStderr,
    cx: &mut AsyncApp,
) {
    let stderr_ring = handle.stderr_ring.clone();
    cx.spawn(async move |_cx| {
        let mut reader = smol::io::BufReader::new(stderr);
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) => break,
                Ok(count) => {
                    let mut ring = lock_inner(&stderr_ring);
                    ring.extend(&chunk[..count]);
                    let excess = ring.len().saturating_sub(MAX_STDERR_RING_BYTES);
                    if excess > 0 {
                        ring.drain(..excess);
                    }
                }
                Err(error) => {
                    log::warn!(
                        "kizra-fork: failed to drain VS Code extension host stderr: {error}"
                    );
                    break;
                }
            }
        }
    })
    .detach();

    // Byte-capped line accumulation: bytes past the cap are discarded up
    // to the next newline instead of buffering an unbounded frame.
    let mut reader = smol::io::BufReader::new(stdout);
    let mut chunk = [0u8; 8192];
    let mut line_bytes: Vec<u8> = Vec::new();
    let mut discarding = false;
    let mut oversize_logged = false;
    loop {
        let count = match reader.read(&mut chunk).await {
            Ok(0) => {
                if !line_bytes.is_empty() && !discarding {
                    let partial = String::from_utf8_lossy(&line_bytes).into_owned();
                    process_host_line(&handle, &partial, cx);
                }
                break;
            }
            Ok(count) => count,
            Err(error) => {
                log::warn!("kizra-fork: failed to read VS Code extension host stdout: {error}");
                break;
            }
        };
        let mut rest = &chunk[..count];
        while !rest.is_empty() {
            match rest.iter().position(|byte| *byte == b'\n') {
                Some(index) => {
                    if discarding {
                        discarding = false;
                        line_bytes.clear();
                    } else if line_bytes.len() + index + 1 > MAX_FRAME_BYTES {
                        if !oversize_logged {
                            log::warn!(
                                "kizra-fork: dropping oversized VS Code extension host frame"
                            );
                            oversize_logged = true;
                        }
                        line_bytes.clear();
                    } else {
                        line_bytes.extend_from_slice(&rest[..=index]);
                        let line = String::from_utf8_lossy(&line_bytes).into_owned();
                        line_bytes.clear();
                        oversize_logged = false;
                        process_host_line(&handle, &line, cx);
                    }
                    rest = &rest[index + 1..];
                }
                None => {
                    if !discarding {
                        if line_bytes.len() + rest.len() > MAX_FRAME_BYTES {
                            discarding = true;
                            line_bytes.clear();
                            if !oversize_logged {
                                log::warn!(
                                    "kizra-fork: dropping oversized VS Code extension host frame"
                                );
                                oversize_logged = true;
                            }
                        } else {
                            line_bytes.extend_from_slice(rest);
                        }
                    }
                    rest = &rest[rest.len()..];
                }
            }
        }
    }

    handle_eof(&handle, cx);
}

fn process_host_line(handle: &Arc<BridgeHandle>, line: &str, cx: &mut AsyncApp) {
    {
        let Some(value) = parse_frame_line(line) else {
            return;
        };
        match classify_frame(&value) {
            FrameKind::Ready => {
                let waiters = {
                    let mut inner = lock_inner(&handle.inner);
                    if inner.stopping {
                        Vec::new()
                    } else {
                        inner.state = BridgeState::Ready;
                        std::mem::take(&mut inner.ready_waiters)
                    }
                };
                for (_, waiter) in waiters {
                    if let Err(error) = waiter.try_send(()) {
                        log::debug!("kizra-fork: VS Code host ready waiter was gone: {error:?}");
                    }
                }
                let startup_handle = handle.clone();
                cx.spawn(async move |cx| {
                    startup_handle.run_startup_activations(cx).await;
                })
                .detach();
            }
            FrameKind::Response { id, result } => complete_pending(&handle, id, result),
            FrameKind::Request {
                id: Some(id),
                method,
                params,
            } => match method.as_str() {
                "window/showMessage" => {
                    if !try_acquire_handler_slot(handle) {
                        log::warn!(
                            "kizra-fork: dropping window/showMessage request; too many host handler tasks in flight"
                        );
                        let busy_handle = handle.clone();
                        cx.spawn(async move |cx| {
                            let error = RpcError {
                                code: -32005,
                                message: "Kizra: extension host is busy".to_string(),
                            };
                            if let Err(write_error) = busy_handle
                                .write_frame_best_effort(&encode_error_frame(id, &error), cx)
                                .await
                            {
                                log::warn!(
                                    "kizra-fork: failed to reply to busy showMessage: {write_error}"
                                );
                            }
                        })
                        .detach();
                        return;
                    }
                    let request_handle = handle.clone();
                    cx.spawn(async move |cx| {
                        let level = params
                            .get("level")
                            .and_then(Value::as_str)
                            .unwrap_or("info")
                            .to_string();
                        let text = params
                            .get("text")
                            .or_else(|| params.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let title = match level.as_str() {
                            "error" => "Extension Error",
                            "warning" => "Extension Warning",
                            _ => "Extension",
                        };
                        let body = if level == "info" || level.is_empty() {
                            text
                        } else {
                            format!("[{level}] {text}")
                        };
                        show_host_notification(&request_handle.workspace, title, body, cx);
                        if let Err(error) = request_handle
                            .write_frame_best_effort(&encode_response_frame(id, &Value::Null), cx)
                            .await
                        {
                            log::warn!("kizra-fork: failed to reply to showMessage: {error}");
                        }
                        release_handler_slot(&request_handle);
                    })
                    .detach();
                }
                "workspace/applyEdit" => {
                    if !try_acquire_handler_slot(handle) {
                        log::warn!(
                            "kizra-fork: dropping workspace/applyEdit request; too many host handler tasks in flight"
                        );
                        let busy_handle = handle.clone();
                        cx.spawn(async move |cx| {
                            let error = RpcError {
                                code: -32005,
                                message: "Kizra: extension host is busy".to_string(),
                            };
                            if let Err(write_error) = busy_handle
                                .write_frame_best_effort(&encode_error_frame(id, &error), cx)
                                .await
                            {
                                log::warn!(
                                    "kizra-fork: failed to reply to busy applyEdit: {write_error}"
                                );
                            }
                        })
                        .detach();
                        return;
                    }
                    let request_handle = handle.clone();
                    cx.spawn(async move |cx| {
                        let applied = apply_edit_request(&request_handle, &params, cx).await;
                        let result = serde_json::json!({ "applied": applied });
                        if let Err(error) = request_handle
                            .write_frame_best_effort(&encode_response_frame(id, &result), cx)
                            .await
                        {
                            log::warn!("kizra-fork: failed to reply to applyEdit: {error}");
                        }
                        release_handler_slot(&request_handle);
                    })
                    .detach();
                }
                "workspace/fs" => {
                    let request_handle = handle.clone();
                    cx.spawn(async move |cx| {
                        let error = RpcError {
                            code: -32004,
                            message: "Kizra: workspace/fs is handled inside the JS extension host in tranche 1".to_string(),
                        };
                        if let Err(write_error) = request_handle
                            .write_frame_best_effort(&encode_error_frame(id, &error), cx)
                            .await
                        {
                            log::warn!("kizra-fork: failed to reply to workspace/fs: {write_error}");
                        }
                    })
                    .detach();
                }
                other => {
                    let request_handle = handle.clone();
                    let other_method = other.to_string();
                    cx.spawn(async move |cx| {
                        let error = RpcError {
                            code: -32601,
                            message: format!(
                                "Kizra: method {other_method} is not supported by the extension host"
                            ),
                        };
                        if let Err(write_error) = request_handle
                            .write_frame_best_effort(&encode_error_frame(id, &error), cx)
                            .await
                        {
                            log::warn!(
                                "kizra-fork: failed to reply to host request: {write_error}"
                            );
                        }
                    })
                    .detach();
                }
            },
            FrameKind::Request { method, .. } => {
                log::warn!("kizra-fork: ignoring VS Code host request without id: {method}");
            }
            FrameKind::LegacyLog(message) => {
                log::info!("kizra-fork: VS Code extension: {message}");
            }
            FrameKind::LegacyMessage { level, message } => {
                let body = if level == "info" || level.is_empty() {
                    message
                } else {
                    format!("[{level}] {message}")
                };
                show_host_notification(&handle.workspace, "Extension", body, cx);
            }
            FrameKind::Ignored => {}
        }
    }
}

fn handle_eof(handle: &Arc<BridgeHandle>, cx: &mut AsyncApp) {
    handle.exited.store(true, Ordering::SeqCst);
    let crash_error = RpcError {
        code: -32603,
        message: "extension host exited unexpectedly".to_string(),
    };
    let (stopping, already_crashed) = {
        let mut inner = lock_inner(&handle.inner);
        inner.state = state_after_eof(inner.state, inner.stopping);
        let waiters = std::mem::take(&mut inner.ready_waiters);
        let stopping = inner.stopping;
        let already_crashed = inner.crash_recorded;
        drop(inner);
        for (_, waiter) in waiters {
            if let Err(error) = waiter.try_send(()) {
                log::debug!("kizra-fork: VS Code host ready waiter was gone: {error:?}");
            }
        }
        (stopping, already_crashed)
    };
    fail_all_pending(handle, &crash_error);
    let record_crash_now = !stopping && !already_crashed;
    let key = handle.key;
    let generation = lock_inner(&handle.inner).generation;
    cx.update(|cx| {
        let hosts = hosts_global(cx);
        remove_host_if_generation(&hosts, key, generation);
        if record_crash_now {
            record_crash(&hosts, key);
        }
    });
    if record_crash_now {
        show_host_notification(
            &handle.workspace,
            "Extension Host Stopped",
            "The extension host exited unexpectedly. Extensions will restart once.".to_string(),
            cx,
        );
    }
}

async fn apply_edit_request(handle: &BridgeHandle, params: &Value, cx: &mut AsyncApp) -> bool {
    let Some(file_name) = params.get("fileName").and_then(Value::as_str) else {
        log::warn!("kizra-fork: VS Code extension applyEdit without fileName; rejecting");
        return false;
    };
    let capture = cx.update(|cx| {
        let workspace = handle.workspace.upgrade()?;
        crate::vscode::capture_active_editor(&workspace, cx)
    });
    let Some(capture) = capture else {
        log::warn!(
            "kizra-fork: VS Code extension applyEdit for {file_name} but no active editor is captured"
        );
        return false;
    };
    if capture.file_name != file_name {
        log::warn!(
            "kizra-fork: ignoring VS Code extension applyEdit for {file_name}; only the active editor {} may be edited",
            capture.file_name
        );
        return false;
    }
    let open_task = cx.update(|cx| {
        let workspace = handle.workspace.upgrade()?;
        let project = workspace.read(cx).project().clone();
        Some(project.update(cx, |project, cx| {
            project.open_buffer(capture.project_path.clone(), cx)
        }))
    });
    let Some(open_task) = open_task else {
        log::warn!("kizra-fork: could not resolve VS Code extension edits target {file_name}");
        return false;
    };
    let buffer = match open_task.await {
        Ok(buffer) => buffer,
        Err(error) => {
            log::warn!(
                "kizra-fork: failed to open buffer for VS Code extension edits to {file_name}: {error}"
            );
            return false;
        }
    };
    let current_version = buffer.update(cx, |buffer, _cx| buffer.snapshot().version().clone());
    if current_version != capture.version {
        log::warn!(
            "kizra-fork: VS Code extension edits rejected for {file_name}; buffer changed since capture"
        );
        return false;
    }
    let text = buffer.update(cx, |buffer, _cx| buffer.snapshot().text());
    let Some(edits) = parse_apply_edits(params, &text) else {
        log::warn!(
            "kizra-fork: rejecting VS Code extension applyEdit for {file_name} (invalid edits)"
        );
        return false;
    };
    let Some(new_text) = crate::vscode::apply_edits_to_text(&text, &edits) else {
        log::warn!(
            "kizra-fork: rejecting VS Code extension applyEdit for {file_name} (invalid UTF-16 ranges)"
        );
        return false;
    };
    let applied = buffer.update(cx, |buffer, cx| {
        buffer
            .edit(vec![(0..text.len(), new_text)], None, cx)
            .is_some()
    });
    if applied {
        log::info!("kizra-fork: applied VS Code extension edits to {file_name}");
    }
    applied
}

fn parse_apply_edits(params: &Value, text: &str) -> Option<Vec<(usize, usize, String)>> {
    let edits = params.get("edits")?.as_array()?;
    if edits.len() > MAX_APPLY_EDITS {
        return None;
    }
    let mut parsed = Vec::with_capacity(edits.len());
    for edit in edits {
        let replacement = edit.get("text").or_else(|| edit.get("newText"))?.as_str()?;
        let (start, end) = match (
            edit.get("start").and_then(Value::as_u64),
            edit.get("end").and_then(Value::as_u64),
        ) {
            (Some(start), Some(end)) => (start as usize, end as usize),
            _ => {
                let range = edit.get("range")?;
                let start = range_position_to_utf16_offset(text, range.get("start")?)?;
                let end = range_position_to_utf16_offset(text, range.get("end")?)?;
                (start, end)
            }
        };
        parsed.push((start, end, replacement.to_string()));
    }
    Some(parsed)
}

fn range_position_to_utf16_offset(text: &str, position: &Value) -> Option<usize> {
    let line = position.get("line")?.as_u64()? as usize;
    let character = position.get("character")?.as_u64()? as usize;
    let mut units = 0usize;
    for (index, current_line) in text.split('\n').enumerate() {
        let line_text = current_line.strip_suffix('\r').unwrap_or(current_line);
        let line_units: usize = line_text.chars().map(char::len_utf16).sum();
        if index == line {
            return if character <= line_units {
                Some(units + character)
            } else {
                None
            };
        }
        units += current_line.chars().map(char::len_utf16).sum::<usize>() + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_frame_roundtrip_request_classifies() {
        let frame =
            encode_request_frame(7, "command/execute", &serde_json::json!({"id": "demo.run"}));
        assert!(frame.starts_with("@@KIZRA@@"));
        let parsed = parse_frame_line(&frame).expect("frame parses");
        match classify_frame(&parsed) {
            FrameKind::Request { id, method, params } => {
                assert_eq!(id, Some(7));
                assert_eq!(method, "command/execute");
                assert_eq!(params["id"], "demo.run");
            }
            _ => panic!("expected request frame"),
        }
    }

    #[test]
    fn test_frame_roundtrip_response_and_error_classify() {
        let frame = encode_response_frame(3, &serde_json::json!({"ok": true}));
        let parsed = parse_frame_line(&frame).expect("response parses");
        match classify_frame(&parsed) {
            FrameKind::Response { id, result } => {
                assert_eq!(id, 3);
                assert_eq!(result.expect("ok result")["ok"], true);
            }
            _ => panic!("expected response frame"),
        }

        let error = RpcError {
            code: -32601,
            message: "Kizra: command demo.run is not registered".to_string(),
        };
        let frame = encode_error_frame(4, &error);
        let parsed = parse_frame_line(&frame).expect("error parses");
        match classify_frame(&parsed) {
            FrameKind::Response { id, result } => {
                assert_eq!(id, 4);
                let rpc_error = result.expect_err("error result");
                assert_eq!(rpc_error.code, -32601);
                assert!(rpc_error.message.contains("not registered"));
            }
            _ => panic!("expected error response frame"),
        }
    }

    #[test]
    fn test_ready_and_notification_classify() {
        let ready: Value = serde_json::from_str(
            r#"{"type":"ready","jsonrpc":"2.0","method":"ready","params":{}}"#,
        )
        .expect("ready json");
        assert!(matches!(classify_frame(&ready), FrameKind::Ready));

        let frame =
            encode_notification_frame("config/changed", &serde_json::json!({"values": {"a.b": 1}}));
        let parsed = parse_frame_line(&frame).expect("notification parses");
        match classify_frame(&parsed) {
            FrameKind::Request { id, method, params } => {
                assert_eq!(id, None);
                assert_eq!(method, "config/changed");
                assert_eq!(params["values"]["a.b"], 1);
            }
            _ => panic!("expected notification frame"),
        }

        assert!(parse_frame_line("not a frame").is_none());
        let garbage = parse_frame_line("@@KIZRA@@not json");
        assert!(garbage.is_none());
    }

    #[test]
    fn test_state_after_eof_transitions() {
        assert_eq!(
            state_after_eof(BridgeState::Starting, false),
            BridgeState::Crashed
        );
        assert_eq!(
            state_after_eof(BridgeState::Ready, false),
            BridgeState::Crashed
        );
        assert_eq!(
            state_after_eof(BridgeState::Ready, true),
            BridgeState::Stopped
        );
        assert_eq!(
            state_after_eof(BridgeState::Stopped, false),
            BridgeState::Stopped
        );
    }

    #[test]
    fn test_restart_allowed_cap() {
        let now = Instant::now();
        assert!(restart_allowed(None, now));
        assert!(!restart_allowed(Some(now), now));
        let long_ago = now
            .checked_sub(RESTART_CAP + Duration::from_secs(1))
            .expect("checked sub");
        assert!(restart_allowed(Some(long_ago), now));
    }

    #[test]
    fn test_pending_completion_and_crash_failure() {
        let handle = BridgeHandle::new(1, WeakEntity::new_invalid(), Vec::new());
        let (sender, receiver) = smol::channel::bounded(1);
        lock_inner(&handle.inner).pending.insert(9, sender);
        complete_pending(&handle, 9, Ok(serde_json::json!("done")));
        assert!(lock_inner(&handle.inner).pending.is_empty());
        let value =
            smol::block_on(async { receiver.recv().await.expect("response") }).expect("ok result");
        assert_eq!(value, "done");

        let (sender, receiver) = smol::channel::bounded(1);
        lock_inner(&handle.inner).pending.insert(10, sender);
        fail_all_pending(
            &handle,
            &RpcError {
                code: -32603,
                message: "extension host exited unexpectedly".to_string(),
            },
        );
        assert!(lock_inner(&handle.inner).pending.is_empty());
        let error = smol::block_on(async { receiver.recv().await.expect("failure") })
            .expect_err("crash error");
        assert_eq!(error.code, -32603);
    }

    #[test]
    fn test_parse_apply_edits_offsets_and_ranges() {
        let text = "banana\napple\n";
        let params = serde_json::json!({
            "fileName": "/tmp/a.txt",
            "edits": [{ "start": 0, "end": 6, "text": "berry" }]
        });
        assert_eq!(
            parse_apply_edits(&params, text),
            Some(vec![(0, 6, "berry".to_string())])
        );

        let params = serde_json::json!({
            "fileName": "/tmp/a.txt",
            "edits": [{
                "range": {
                    "start": { "line": 1, "character": 0 },
                    "end": { "line": 1, "character": 5 }
                },
                "newText": "pie"
            }]
        });
        assert_eq!(
            parse_apply_edits(&params, text),
            Some(vec![(7, 12, "pie".to_string())])
        );
    }

    #[test]
    fn test_bridge_exec_error_stage_messages() {
        assert_eq!(
            BridgeExecError::PreDispatch("no runtime".to_string()).message(),
            "no runtime"
        );
        assert_eq!(
            BridgeExecError::PostDispatch("timed out".to_string()).message(),
            "timed out"
        );
        assert!(matches!(
            BridgeExecError::pre("x"),
            BridgeExecError::PreDispatch(_)
        ));
        assert!(matches!(
            BridgeExecError::post("x"),
            BridgeExecError::PostDispatch(_)
        ));
    }

    #[test]
    fn test_request_failure_dispatch_and_poison_flags() {
        let rpc_error = |code: i64| RpcError {
            code,
            message: format!("error {code}"),
        };
        // Error reply: dispatched, host alive — never poisoned.
        let reply_err = RequestFailure::ReplyErr(rpc_error(-32603));
        assert!(reply_err.dispatched());
        assert!(!reply_err.poison());
        assert_eq!(reply_err.error().code, -32603);
        // Timeout / closed channel: dispatched and poisoned.
        assert!(RequestFailure::Timeout(rpc_error(-32003)).poison());
        assert!(RequestFailure::Closed(rpc_error(-32603)).poison());
        // Write failure before any byte: not dispatched, not poisoned.
        let write_failed = RequestFailure::WriteFailed {
            error: rpc_error(-32603),
            dispatched: false,
        };
        assert!(!write_failed.dispatched());
        assert!(!write_failed.poison());
        // Partial write: conservatively dispatched, not poisoned.
        let partial = RequestFailure::WriteFailed {
            error: rpc_error(-32603),
            dispatched: true,
        };
        assert!(partial.dispatched());
        assert!(!partial.poison());
        // Never attempted.
        let not_sent = RequestFailure::NotSent(rpc_error(-32603));
        assert!(!not_sent.dispatched());
        assert!(!not_sent.poison());
    }

    #[test]
    fn test_write_outcome_dispatched_flags() {
        assert!(WriteOutcome::Written.dispatched());
        assert!(WriteOutcome::Partial.dispatched());
        let error = RpcError {
            code: -32603,
            message: "broken pipe".to_string(),
        };
        assert!(!WriteOutcome::Failed(error.clone()).dispatched());
        assert_eq!(
            WriteOutcome::Failed(error.clone()).error_or_timeout().code,
            -32603
        );
        assert!(WriteOutcome::TimedOut(error).dispatched());
    }

    #[test]
    fn test_didopen_dedupe_key_changes_with_content() {
        let selections_a =
            r#"[{"anchor":{"line":0,"character":0},"active":{"line":0,"character":0}}]"#;
        let selections_b =
            r#"[{"anchor":{"line":0,"character":0},"active":{"line":2,"character":6}}]"#;
        let first = didopen_dedupe_key("/tmp/a.txt", "banana\n", "plaintext", selections_a);
        assert_eq!(
            first,
            didopen_dedupe_key("/tmp/a.txt", "banana\n", "plaintext", selections_a)
        );
        assert_ne!(
            first,
            didopen_dedupe_key("/tmp/a.txt", "apple\n", "plaintext", selections_a)
        );
        assert_ne!(
            first,
            didopen_dedupe_key("/tmp/b.txt", "banana\n", "plaintext", selections_a)
        );
        // Cursor-only move: same text/file, new selection resends didOpen.
        assert_ne!(
            first,
            didopen_dedupe_key("/tmp/a.txt", "banana\n", "plaintext", selections_b)
        );
        assert_ne!(
            first,
            didopen_dedupe_key("/tmp/a.txt", "banana\n", "rust", selections_a)
        );
    }

    #[test]
    fn test_config_value_diff_only_changed_keys() {
        let last: HashMap<String, Value> = HashMap::from([
            ("a.one".to_string(), serde_json::json!(1)),
            ("a.two".to_string(), serde_json::json!("x")),
        ]);
        let current: HashMap<String, Value> = HashMap::from([
            ("a.one".to_string(), serde_json::json!(1)),
            ("a.two".to_string(), serde_json::json!("y")),
            ("a.three".to_string(), serde_json::json!(true)),
        ]);
        let diff = config_value_diff(&last, &current);
        assert_eq!(diff.len(), 2);
        assert_eq!(diff["a.two"], "y");
        assert_eq!(diff["a.three"], true);
        assert!(!diff.contains_key("a.one"));
    }

    #[test]
    fn test_handler_slot_cap() {
        let handle = BridgeHandle::new(1, WeakEntity::new_invalid(), Vec::new());
        for _ in 0..MAX_HANDLER_TASKS {
            assert!(try_acquire_handler_slot(&handle));
        }
        assert!(!try_acquire_handler_slot(&handle));
        release_handler_slot(&handle);
        assert!(try_acquire_handler_slot(&handle));
        // Saturating release at zero does not underflow.
        for _ in 0..(MAX_HANDLER_TASKS + 2) {
            release_handler_slot(&handle);
        }
        assert!(try_acquire_handler_slot(&handle));
    }

    #[test]
    fn test_record_crash_prunes_old_entries() {
        let hosts = PersistentHosts::default();
        let now = Instant::now();
        let long_ago = now
            .checked_sub(RESTART_CAP + Duration::from_secs(5))
            .expect("checked sub");
        lock_inner(&hosts.crashes).insert(7, long_ago);
        lock_inner(&hosts.crashes).insert(8, now);
        record_crash(&hosts, 2);
        let crashes = lock_inner(&hosts.crashes);
        assert!(!crashes.contains_key(&7));
        assert!(crashes.contains_key(&8));
        assert!(crashes.contains_key(&2));
        assert_eq!(crashes.len(), 2);
    }

    #[test]
    fn test_range_position_utf16_offset_with_emoji_line() {
        // "éclair\n" is 6 UTF-16 units + newline; "apple\n" is 5 + newline.
        let text = "éclair\napple\n😀smile\n";
        let position = serde_json::json!({ "line": 2, "character": 1 });
        assert_eq!(range_position_to_utf16_offset(text, &position), Some(14));
        let out_of_range = serde_json::json!({ "line": 2, "character": 99 });
        assert_eq!(range_position_to_utf16_offset(text, &out_of_range), None);
        let missing_line = serde_json::json!({ "line": 9, "character": 0 });
        assert_eq!(range_position_to_utf16_offset(text, &missing_line), None);
    }
}
