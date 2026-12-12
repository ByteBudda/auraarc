//! Гибридный кодек HYBR для формата .aura (дорожная карта v2).
//!
//! Этап 01 — контейнер блока: заголовок `b"HYBR"`, маска трансформа и
//! таблица независимых потоков (CodecID, OrigLen, CompLen). Пока потоки
//! кодируются zstd/RAW как временным кодеком; собственный Split-LZ +
//! rANS (этапы 02–03) будет писать свои потоки в эту же таблицу.

/// Отравленный мьютекс не должен ронять операцию: продолжаем с реальным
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

pub mod bcj2;
pub mod block;
pub mod cdc;
pub mod fec;
pub mod lz_split;
pub mod preflate;
pub mod rans;
pub mod stand;
pub mod tans;
