//! Библиотека SFX: UI-компоненты установщика (карточки, окно прогресса,
//! поле ввода) и разбор конфига. Используется и полным стабом
//! (`auraarc-sfx`), и лёгким (`auraarc-sfx-lite`, раунд 56/L1) — общий код
//! без дублирования.

/// Отравленный мьютекс не должен ронять установщик: продолжаем с реальным
/// содержимым (`into_inner`), а не с паникой на `lock().unwrap()`.
#[cfg(windows)]
pub(crate) trait LockRecover {
    type Guard<'a>
    where
        Self: 'a;
    fn lock_recover(&self) -> Self::Guard<'_>;
}

#[cfg(windows)]
impl<T> LockRecover for std::sync::Mutex<T> {
    type Guard<'a>
        = std::sync::MutexGuard<'a, T>
    where
        T: 'a;
    fn lock_recover(&self) -> Self::Guard<'_> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// common/embed/installer_ui — Win32 (окна установщика, UpdateResourceW,
// HWND-хелперы): сам SFX-установщик — Windows PE по построению.
#[cfg(windows)]
pub mod common;
pub mod config;
// Раунд 57 (10.2): вставка .ico в exe установщика через UpdateResourceW
#[cfg(windows)]
pub mod embed;
#[cfg(windows)]
pub mod installer_ui;
