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
pub mod vault;
pub mod volumes;

pub type Result<T> = std::result::Result<T, String>;
