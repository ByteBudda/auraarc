//! Scoped progress streaming & cooperative cancellation for Android operations.
//!
//! Bridges `aura_arc::progress::ProgressSession` into Android JNI callbacks
//! without ever leaking thread-local state across parallel jobs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use aura_arc::progress::{ProgressInfo, ProgressSession};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ProgressEvent {
    pub op_id: String,
    pub stage: String,
    pub file: String,
    pub index: u64,
    pub bytes_done: u64,
    pub file_size: Option<u64>,
    pub file_bytes_done: u64,
    pub done: bool,
}

pub type ProgressSink = Arc<dyn Fn(&ProgressEvent) + Send + Sync>;

static CANCEL_REGISTRY: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    CANCEL_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

pub struct OpGuard {
    op_id: String,
}

impl Drop for OpGuard {
    fn drop(&mut self) {
        let mut map = registry().lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&self.op_id);
    }
}

pub fn register_operation(op_id: &str) -> (Arc<AtomicBool>, OpGuard) {
    let flag = Arc::new(AtomicBool::new(false));
    let mut map = registry().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(op_id.to_string(), flag.clone());
    (
        flag,
        OpGuard {
            op_id: op_id.to_string(),
        },
    )
}

pub fn cancel_operation(op_id: &str) -> bool {
    let map = registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(flag) = map.get(op_id) {
        flag.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

/// Runs a synchronous `auraarc-core` or filesystem operation inside a scoped
/// `ProgressSession` with throttled progress callbacks and instant cancel check.
pub fn run_with_progress<T, F>(op_id: &str, sink: Option<ProgressSink>, f: F) -> T
where
    F: FnOnce(Arc<AtomicBool>) -> T,
{
    let (cancel_flag, _guard) = register_operation(op_id);
    let cancel_for_session = cancel_flag.clone();
    let op_id_owned = op_id.to_string();

    let last_emit = Arc::new(Mutex::new((
        Instant::now() - Duration::from_secs(1),
        String::new(),
    )));

    let handler: aura_arc::progress::ProgressHandler = Arc::new(move |info: &ProgressInfo| {
        let Some(ref cb) = sink else {
            return;
        };
        let mut guard = last_emit.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let stage_changed = guard.1 != info.stage;
        if !info.done && !stage_changed && now.duration_since(guard.0) < Duration::from_millis(60) {
            return;
        }
        guard.0 = now;
        guard.1.clone_from(&info.stage);
        drop(guard);

        let evt = ProgressEvent {
            op_id: op_id_owned.clone(),
            stage: info.stage.clone(),
            file: info.file.clone(),
            index: info.index,
            bytes_done: info.bytes_done,
            file_size: info.file_size,
            file_bytes_done: info.file_bytes_done,
            done: info.done,
        };
        cb(&evt);
    });

    let cancel_check: aura_arc::progress::CancelCheck =
        Arc::new(move || cancel_for_session.load(Ordering::Relaxed));

    let session = ProgressSession::with_cancel_check(handler, Some(cancel_check));
    let _scope = session.enter();
    f(cancel_flag)
}
