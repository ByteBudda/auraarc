//! Прогресс упаковки/распаковки: глобальный хук (callback), который
//! экстракторы и архиваторы вызывают на каждой записи. Приложение
//! устанавливает обработчик через [`set_progress_handler`] перед
//! запуском операции и снимает его после; на каждую запись сообщается
//! её начало (done=false) и завершение (done=true, байты учтены).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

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
    /// Размер текущей записи, если известен.
    pub file_size: Option<u64>,
    /// true — запись начата, false — завершена.
    pub done: bool,
}

pub type ProgressHandler = Arc<dyn Fn(&ProgressInfo) + Send + Sync>;

static HANDLER: RwLock<Option<ProgressHandler>> = RwLock::new(None);
static BYTES: AtomicU64 = AtomicU64::new(0);
static INDEX: AtomicU64 = AtomicU64::new(0);

/// Установить (или снять) обработчик прогресса. Начинает новую операцию:
/// счётчики байт и записей сбрасываются.
pub fn set_progress_handler(h: Option<ProgressHandler>) {
    if let Ok(mut slot) = HANDLER.write() {
        *slot = h;
    }
    reset_progress();
}

/// Сбросить счётчики (байты, записи).
pub fn reset_progress() {
    BYTES.store(0, Ordering::Relaxed);
    INDEX.store(0, Ordering::Relaxed);
}

/// Сообщить о записи: `done=false` — начата, `done=true` — завершена
/// (её размер добавляется к общему счётчику). Публично, чтобы ядро
/// могло сообщать о своих этапах (например, копирование в stage-каталог).
pub fn report_progress(file: &str, stage: &str, size: Option<u64>, done: bool) {
    let index = if done {
        INDEX.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        INDEX.load(Ordering::Relaxed)
    };
    if let Some(sz) = size {
        if done {
            BYTES.fetch_add(sz, Ordering::Relaxed);
        }
    }
    let bytes = BYTES.load(Ordering::Relaxed);
    if let Ok(slot) = HANDLER.read() {
        if let Some(h) = slot.as_ref() {
            let info = ProgressInfo {
                file: file.to_string(),
                stage: stage.to_string(),
                index,
                bytes_done: bytes,
                file_size: size,
                done,
            };
            h(&info);
        }
    }
}
