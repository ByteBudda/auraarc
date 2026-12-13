//! Библиотека SFX: UI-компоненты установщика (карточки, окно прогресса,
//! поле ввода) и разбор конфига — для полного стаба (`auraarc-sfx`).
//! Лёгкий стаб (`auraarc-sfx-lite`) — автономный CLI без UI и без этого
//! крейта (общие потоковые хелперы там дублируются в урезанном виде).
//!
//! UI — GPUI Kit на всех платформах: установщик собирается и для Windows,
//! и для Linux с одинаковыми карточками. Платформенно-нейтральная логика
//! (формат трейлера) живёт в auraarc-core; здесь остаются только
//! платформенные операции (ярлыки, запуск программ, выбор папки —
//! cfg-разветвления внутри installer_ui) и встраивание иконки в PE
//! (embed, только Windows: UpdateResourceW).

/// Отравленный мьютекс не должен ронять установщик: продолжаем с реальным
/// содержимым (`into_inner`), а не с паникой на `lock().unwrap()`.
pub(crate) trait LockRecover {
    type Guard<'a>
    where
        Self: 'a;
    fn lock_recover(&self) -> Self::Guard<'_>;
}

impl<T> LockRecover for std::sync::Mutex<T> {
    type Guard<'a>
        = std::sync::MutexGuard<'a, T>
    where
        T: 'a;
    fn lock_recover(&self) -> Self::Guard<'_> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub mod common;
pub mod config;
// Вставка .ico в exe установщика через UpdateResourceW — Windows PE.
#[cfg(windows)]
pub mod embed;
pub mod installer_ui;
