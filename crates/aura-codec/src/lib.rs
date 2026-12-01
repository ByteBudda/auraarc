//! Гибридный кодек HYBR для формата .aura (дорожная карта v2).
//!
//! Этап 01 — контейнер блока: заголовок `b"HYBR"`, маска трансформа и
//! таблица независимых потоков (CodecID, OrigLen, CompLen). Пока потоки
//! кодируются zstd/RAW как временным кодеком; собственный Split-LZ +
//! rANS (этапы 02–03) будет писать свои потоки в эту же таблицу.

pub mod bcj2;
pub mod block;
pub mod cdc;
pub mod fec;
pub mod lz_split;
pub mod preflate;
pub mod tans;
pub mod rans;
pub mod stand;
