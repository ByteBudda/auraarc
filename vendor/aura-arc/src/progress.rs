//! Прогресс упаковки/распаковки.
//!
//! Сохранён глобальный обработчик для CLI и старых потребителей. GUI-операции
//! используют отдельные scoped-сессии: параллельные задания больше не
//! перезаписывают обработчики и счётчики друг друга.

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// Снимок прогресса на одну запись.
#[derive(Debug, Clone)]
pub struct ProgressInfo {
    /// Имя записи (путь в архиве или исходный файл).
    pub file: String,
    /// Этап операции («Извлечение», «Упаковка», «Подготовка»…).
    pub stage: String,
    /// Сколько записей завершено к этому моменту.
    pub index: u64,
    /// Суммарный объём завершённых записей, байт.
    pub bytes_done: u64,
    /// Полный размер текущей записи, если известен.
    pub file_size: Option<u64>,
    /// Байты текущей записи, фактически обработанные на данный момент.
    pub file_bytes_done: u64,
    /// true — запись завершена (её размер уже учтён в bytes_done).
    pub done: bool,
}

pub type ProgressHandler = Arc<dyn Fn(&ProgressInfo) + Send + Sync>;
/// Operation-specific cancellation/pause check shared with scoped workers.
pub type CancelCheck = Arc<dyn Fn() -> bool + Send + Sync>;

static HANDLER: RwLock<Option<ProgressHandler>> = RwLock::new(None);
static BYTES: AtomicU64 = AtomicU64::new(0);
static INDEX: AtomicU64 = AtomicU64::new(0);

struct ProgressState {
    handler: ProgressHandler,
    cancel_check: Option<CancelCheck>,
    bytes: AtomicU64,
    index: AtomicU64,
}

thread_local! {
    /// Текущий scoped-контекст действует на потоке, который исполняет
    /// синхронную операцию. Внутренние worker-пулы сообщают прогресс через
    /// поток-координатор, поэтому не требуют распространения TLS.
    static CURRENT: RefCell<Option<Arc<ProgressState>>> = const { RefCell::new(None) };
}

/// Независимая прогресс-сессия одной операции.
#[derive(Clone)]
pub struct ProgressSession(Arc<ProgressState>);

/// A progress callback captured from the current scope. Unlike thread-local
/// reporting functions, this reporter can safely be moved into worker threads.
#[derive(Clone)]
pub struct ProgressReporter(Option<Arc<ProgressState>>);

/// Guard восстанавливает предыдущую сессию при выходе из scoped-операции.
pub struct ProgressScope(Option<Arc<ProgressState>>);

impl ProgressSession {
    pub fn new(handler: ProgressHandler) -> Self {
        Self::with_cancel_check(handler, None)
    }

    /// Create a scoped session with a cancellation check that is also visible
    /// to reporters moved into worker threads. The callback should return
    /// promptly unless a pause is active.
    pub fn with_cancel_check(
        handler: ProgressHandler,
        cancel_check: Option<CancelCheck>,
    ) -> Self {
        Self(Arc::new(ProgressState {
            handler,
            cancel_check,
            bytes: AtomicU64::new(0),
            index: AtomicU64::new(0),
        }))
    }

    /// Подключить сессию к текущему потоку до drop возвращённого guard.
    pub fn enter(&self) -> ProgressScope {
        let previous = CURRENT.with(|current| current.replace(Some(self.0.clone())));
        ProgressScope(previous)
    }
}

impl ProgressReporter {
    /// Capture the scoped session on this thread, if one is active.
    pub fn capture() -> Self {
        Self(CURRENT.with(|current| current.borrow().clone()))
    }

    /// Check whether the operation's cancellation flag is set. Unlike the
    /// thread-local reporting functions, this works from worker threads after
    /// the reporter has been captured by the caller.
    pub fn is_cancelled(&self) -> bool {
        self.0
            .as_ref()
            .and_then(|state| state.cancel_check.as_ref())
            .is_some_and(|check| check())
    }

    /// Report a partial update through the captured scope, or through the
    /// legacy global handler when no scoped session was active at capture.
    pub fn report_partial(
        &self,
        file: &str,
        stage: &str,
        file_size: Option<u64>,
        file_bytes_done: u64,
    ) {
        if let Some(state) = &self.0 {
            report_scoped(
                state,
                file,
                stage,
                file_size,
                file_bytes_done,
                false,
            );
        } else {
            report_progress_partial(file, stage, file_size, file_bytes_done);
        }
    }
}

impl Drop for ProgressScope {
    fn drop(&mut self) {
        let previous = self.0.take();
        CURRENT.with(|current| {
            current.replace(previous);
        });
    }
}

/// Установить (или снять) глобальный обработчик прогресса.
/// Начинает новую глобальную операцию: счётчики сбрасываются.
pub fn set_progress_handler(handler: Option<ProgressHandler>) {
    if let Ok(mut slot) = HANDLER.write() {
        *slot = handler;
    }
    reset_progress();
}

/// Сбросить глобальные счётчики (байты, записи).
pub fn reset_progress() {
    BYTES.store(0, Ordering::Relaxed);
    INDEX.store(0, Ordering::Relaxed);
}

/// Сообщить о начале/завершении записи. `size` — полный размер файла;
/// завершённые байты добавляются в общий счётчик только при `done=true`.
pub fn report_progress(file: &str, stage: &str, size: Option<u64>, done: bool) {
    let file_bytes_done = if done { size.unwrap_or(0) } else { 0 };
    report(file, stage, size, file_bytes_done, done);
}

/// Сообщить о частичном ходе обработки текущей записи. `file_bytes_done`
/// не добавляется к сумме завершённых файлов и поэтому не удваивает общий
/// прогресс при следующем событии завершения.
pub fn report_progress_partial(
    file: &str,
    stage: &str,
    file_size: Option<u64>,
    file_bytes_done: u64,
) {
    report(file, stage, file_size, file_bytes_done, false);
}

fn report(file: &str, stage: &str, file_size: Option<u64>, file_bytes_done: u64, done: bool) {
    let scoped = CURRENT.with(|current| current.borrow().clone());
    if let Some(state) = scoped {
        report_scoped(&state, file, stage, file_size, file_bytes_done, done);
        return;
    }

    let index = if done {
        INDEX.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        INDEX.load(Ordering::Relaxed)
    };
    if done {
        if let Some(size) = file_size {
            BYTES.fetch_add(size, Ordering::Relaxed);
        }
    }
    let bytes_done = BYTES.load(Ordering::Relaxed);
    if let Ok(slot) = HANDLER.read() {
        if let Some(handler) = slot.as_ref() {
            handler(&ProgressInfo {
                file: file.to_string(),
                stage: stage.to_string(),
                index,
                bytes_done,
                file_size,
                file_bytes_done,
                done,
            });
        }
    }
}

fn report_scoped(
    state: &ProgressState,
    file: &str,
    stage: &str,
    file_size: Option<u64>,
    file_bytes_done: u64,
    done: bool,
) {
    let index = if done {
        state.index.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        state.index.load(Ordering::Relaxed)
    };
    if done {
        if let Some(size) = file_size {
            state.bytes.fetch_add(size, Ordering::Relaxed);
        }
    }
    (state.handler)(&ProgressInfo {
        file: file.to_string(),
        stage: stage.to_string(),
        index,
        bytes_done: state.bytes.load(Ordering::Relaxed),
        file_size,
        file_bytes_done,
        done,
    });
}

/// Потоковый reader, периодически сообщающий фактический offset файла.
/// Подходит и для `std::io::copy`, и для сторонних упаковщиков, принимающих
/// `Read`: UI остаётся живым, а отмена срабатывает на ближайшей порции данных.
pub struct ProgressReader<R> {
    inner: R,
    file: String,
    stage: String,
    file_size: Option<u64>,
    bytes_read: u64,
    last_reported: u64,
    last_report_at: Instant,
    /// Capture the operation scope so progress remains correctly attributed
    /// if a container library reads this adapter on one of its worker threads.
    session: Option<Arc<ProgressState>>,
}

impl<R> ProgressReader<R> {
    pub fn new(
        inner: R,
        file: impl Into<String>,
        stage: impl Into<String>,
        file_size: Option<u64>,
    ) -> Self {
        Self {
            inner,
            file: file.into(),
            stage: stage.into(),
            file_size,
            bytes_read: 0,
            last_reported: 0,
            last_report_at: Instant::now(),
            session: CURRENT.with(|current| current.borrow().clone()),
        }
    }

    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }
}

impl<R: Read> Read for ProgressReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self
            .session
            .as_ref()
            .and_then(|state| state.cancel_check.as_ref())
            .is_some_and(|check| check())
        {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "operation cancelled",
            ));
        }
        let read = self.inner.read(buffer)?;
        if self
            .session
            .as_ref()
            .and_then(|state| state.cancel_check.as_ref())
            .is_some_and(|check| check())
        {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "operation cancelled",
            ));
        }
        if read > 0 {
            self.bytes_read = self.bytes_read.saturating_add(read as u64);
            if self.bytes_read.saturating_sub(self.last_reported) >= 256 * 1024
                || self.last_report_at.elapsed() >= Duration::from_millis(100)
            {
                self.last_reported = self.bytes_read;
                self.last_report_at = Instant::now();
                if let Some(session) = &self.session {
                    report_scoped(
                        session,
                        &self.file,
                        &self.stage,
                        self.file_size,
                        self.bytes_read,
                        false,
                    );
                } else {
                    report_progress_partial(
                        &self.file,
                        &self.stage,
                        self.file_size,
                        self.bytes_read,
                    );
                }
            }
        }
        Ok(read)
    }
}

/// Копировать поток с прогрессом по фактически записанным байтам.
pub fn copy_with_progress<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    file: &str,
    stage: &str,
    file_size: Option<u64>,
) -> io::Result<u64> {
    let mut reader = ProgressReader::new(reader, file, stage, file_size);
    io::copy(&mut reader, writer)
}
