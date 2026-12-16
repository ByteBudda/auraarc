//! AuraArc — ядро: высокоуровневые операции с архивами (через aura-arc,
//! чистый Rust без внешних DLL) и собственный SFX-модуль (установщик).

pub mod archives;
pub mod aura;
pub mod disk;
mod extract_cache;
mod extract_order;
pub mod kem;
pub mod png;
pub mod sfx;
pub mod signer;
#[cfg(feature = "pkcs11-sign")]
pub mod signer_pkcs11;
pub mod vault;
pub mod volumes;

pub type Result<T> = std::result::Result<T, String>;

/// Отравленный мьютекс не должен ронять операцию: данные после паники
/// держателя обычно целы — продолжаем с реальным содержимым
/// (`unwrap_or_else(into_inner)`), а не с паникой на `lock().unwrap()`.
/// Тот же паттерн уже используется в auraarc-app (cliwin::LockRecover).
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
