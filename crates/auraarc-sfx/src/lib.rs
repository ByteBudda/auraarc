//! Библиотека SFX: UI-компоненты установщика (карточки, окно прогресса,
//! поле ввода) и разбор конфига. Используется и полным стабом
//! (`auraarc-sfx`), и лёгким (`auraarc-sfx-lite`, раунд 56/L1) — общий код
//! без дублирования.

pub mod common;
pub mod config;
// Раунд 57 (10.2): вставка .ico в exe установщика через UpdateResourceW
pub mod embed;
pub mod installer_ui;
