//! AuraArc UI — общий слой на GPUI Kit: тема «тёмное стекло», виджеты и форматирование.
//!
//! Палитра повторяет референс: глубокий синий фон, стеклянные панели,
//! акценты — циан/фиолетовый/розовый.

pub mod fmt;
pub mod i18n;
pub mod theme;
pub mod widgets;

pub use fmt::*;
pub use theme::*;
pub use widgets::*;
