//! Разделённый LZ (этап 02): собственный парсер HYBR.
//!
//! Блок (после трансформа) разбирается на последовательности
//! «литералы + совпадение (offset, length)», которые раскладываются в
//! 5 независимых потоков:
//! ```text
//! literals      — байты литералов подряд (этап 03: rANS Order-1)
//! tokens        — по байту на последовательность:
//!                 старший нибл — код длины литералов (0..15, 15 = extra),
//!                 младший — код длины совпадения (0..15, 15 = extra)
//! offset_slots  — по байту: bit_length(offset-1); 0 = offset 1
//! extra_lens    — LEB128-переменные для кодов 15 (сначала lit, потом match)
//! offset_bits   — младшие (slot-1) бит offset-1, упакованные LSB-first;
//!                 контейнер пробует rANS O0 и оставляет RAW, если тот длиннее
//! ```
//! Декодер `join` строго обратен энкодеру; сумма потоков бит-в-бит
//! восстанавливает вход.
//!
//! Скоростная часть: бакетизация — блок делится на бакеты по BUCKET_SIZE
//! (4 МиБ), под каждый — парные hash4/hash8 таблицы. L1 использует по одному
//! кандидату, L5/L9 — 4-way set-associative строки по 16 байт.
//! Поиск совпадений ограничен окном max_window (до 512 МиБ; LDM-хук:
//! на больших блоках поиск ведётся и по дальним бакетам).
//! Уровни HYBR 1..9 управляют глубиной (lazy с 3, шаг вставки, размер
//! таблиц). Оптимальный парсинг — этап 07.

pub const MIN_MATCH: usize = 4;

// Раунд 58 (11): rep-offsets (v3 контейнера). Слоты 253..255 — маркеры
// «расстояние равно одному из трёх последних» (MTF), стоят 1 слот-байт и
// ноль бит смещения вместо 14–17 бит. Конверсия выполняется в эмиттерах
// (greedy и DP) — парсер не меняется; декодер применяет семантику только
// для версии ≥ 3, старые архивы v2 читаются как раньше.
const REP_SLOT0: u8 = 255;
const REP_SLOT1: u8 = 254;
const REP_SLOT2: u8 = 253;

/// MTF-состояние rep-offsets; 0 = «пусто» (пока нет использованных дистанций).
#[derive(Clone, Copy, Default)]
struct RepState {
    mtf: [usize; 3],
}

impl RepState {
    #[inline]
    fn marker_for(&self, off: usize) -> Option<u8> {
        if self.mtf[0] == off {
            Some(REP_SLOT0)
        } else if self.mtf[1] == off {
            Some(REP_SLOT1)
        } else if self.mtf[2] == off {
            Some(REP_SLOT2)
        } else {
            None
        }
    }

    #[inline]
    fn push(&mut self, off: usize) {
        if off == 0 || self.mtf[0] == off {
            return;
        }
        // убрать существующий дубль, затем сдвинуть вниз и вставить наверх
        if self.mtf[1] == off {
            self.mtf[1] = self.mtf[2];
            self.mtf[2] = 0;
        } else if self.mtf[2] == off {
            self.mtf[2] = 0;
        }
        self.mtf[2] = self.mtf[1];
        self.mtf[1] = self.mtf[0];
        self.mtf[0] = off;
    }

    #[inline]
    fn move_to_front(&mut self, idx: usize) {
        let off = self.mtf[idx];
        if idx == 0 || off == 0 {
            return;
        }
        for i in (0..idx).rev() {
            self.mtf[i + 1] = self.mtf[i];
        }
        self.mtf[0] = off;
    }
}
pub const BUCKET_SIZE: usize = 4 * 1024 * 1024;
/// Максимальное окно поиска (LDM до 512 МиБ — этап 02, контракт).
pub const MAX_WINDOW: usize = 512 * 1024 * 1024;
pub const MAX_BLOCK: usize = 1024 * 1024 * 1024; // защита декодера от переполнения
const MAX_OFFSET_SLOT: u32 = usize::BITS - (MAX_WINDOW - 1).leading_zeros();
const SENTINEL: u32 = u32::MAX;
// Индексы ограничены размерами таблиц; `usize::MAX` — маркер отсутствующего хеша.
const NO_HASH: usize = usize::MAX;
const NO_POSITION_HASH: u32 = u32::MAX;
const SET_ASSOC_WAYS: usize = 4;

/// Уровневые параметры HYBR (этап 07.1).
///
/// L1 «Fast» — кэш-линейный однопроходный LZ: маленькие таблицы,
/// без ленивости, вставки через одну позицию.
/// L5 «Balanced» — ленивость, плотные вставки, 4 бакета, окно 256 МиБ.
/// L9 «Max» — большие таблицы (2^18), двойная ленивость (проверка i+1
/// и i+2), вставка всех покрытых позиций, окно 512 МиБ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HybrLevel {
    /// Битность хеш-таблиц (размер = 1 << bits на таблицу).
    pub bits: u32,
    /// Ленивое совпадение (проверка позиции i+1).
    pub lazy: bool,
    /// Двойная ленивость (дополнительно позиция i+2) — только с lazy.
    pub lazy2: bool,
    /// Ленивость применяется только к совпадениям короче этого предела.
    pub lazy_max_len: usize,
    /// Шаг вставки позиций внутри совпадения.
    pub insert_step: usize,
    /// Максимум бакетных таблиц (окно = tables × BUCKET_SIZE).
    pub max_tables: usize,
    /// Оптимальный (DP) парсинг вместо жадного+ленивого (только L9).
    pub optimal: bool,
    /// Отбой поиска дальних таблиц при найденном совпадении такой длины.
    pub good_len: usize,
    /// Цепочечный LDM (hash8-цепи, не вытесняются шумом).
    pub ldm_chains: bool,
}

/// HYBR-L1: Быстро.
pub const L1: HybrLevel = HybrLevel {
    bits: 16,
    lazy: false,
    lazy2: false,
    lazy_max_len: 0,
    insert_step: 2,
    max_tables: 2,
    good_len: 256,
    ldm_chains: false,
    optimal: false,
};

/// HYBR-L5: Сбалансированно (по умолчанию).
pub const L5: HybrLevel = HybrLevel {
    bits: 17,
    lazy: true,
    lazy2: false,
    lazy_max_len: 32,
    insert_step: 1,
    max_tables: 4,
    good_len: 512,
    ldm_chains: false,
    optimal: false,
};

/// HYBR-L9: Максимально.
pub const L9: HybrLevel = HybrLevel {
    bits: 18,
    lazy: true,
    lazy2: true,
    lazy_max_len: 128,
    insert_step: 1,
    max_tables: 8,
    good_len: 1024,
    ldm_chains: true,
    optimal: true,
};

/// Параметры по уровню 1..9.
pub fn hybr_level_cfg(level: u32) -> HybrLevel {
    let level = level.clamp(1, 9);
    if level <= 2 {
        L1
    } else if level <= 6 {
        L5
    } else {
        L9
    }
}

/// Хеш LDM (8 байт, независимый множитель — не коллидирует со scroll
/// hash8 основной таблицы). Принимает уже загруженное слово.
#[inline(always)]
fn hash8_ldm_value(v: u64) -> usize {
    (v.wrapping_mul(0xC2B2_AE3D_27D4_EB4F) >> (64 - LDM_BITS)) as usize
}

/// Битность head-таблицы цепочечного LDM (2^21 × 4 Б = 8 МиБ).
const LDM_BITS: u32 = 21;
/// Глубина обхода цепи LDM.
const LDM_DEPTH: usize = 16;
/// Первые 256 КиБ дают достаточно данных, чтобы оценить полезность дальнего
/// хеш-цепочечного поиска, но стоят ничтожно мало на фоне solid-блока.
const LDM_PROBE_BYTES: usize = 256 * 1024;
/// При покрытии совпадениями меньше 2% LDM переходит на глубину L1;
/// редкие rescue-пробы сохраняют шанс найти дальний повтор позже в блоке.
const LDM_PROBE_MIN_MATCH_BYTES: usize = LDM_PROBE_BYTES / 50;
const LDM_RESCUE_INTERVAL: usize = 256;
const LDM_REENABLE_MATCH: usize = 128;

#[derive(Default)]
struct LdmPrefixProbe {
    enabled: bool,
    checked: bool,
    matched_bytes: usize,
    sparse_prefix: bool,
}

impl LdmPrefixProbe {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Self::default()
        }
    }

    #[inline]
    fn observe_match(&mut self, pos: usize, len: usize) {
        if self.enabled && !self.checked && pos < LDM_PROBE_BYTES {
            self.matched_bytes += len.min(LDM_PROBE_BYTES - pos);
        }
    }

    #[inline]
    fn maybe_reduce_depth(&mut self, pos: usize, ldm_depth: &mut usize) {
        if self.enabled && !self.checked && pos >= LDM_PROBE_BYTES {
            self.checked = true;
            // Раунд 58 (8): умеренное покрытие (< 8%) — LDM на малую глубину,
            // а не 16: цепи LDM на 94%-литеральных данных стоили больше
            // находок. Полное отключение (sparse_prefix) только ниже 2%.
            if self.matched_bytes < LDM_PROBE_MIN_MATCH_BYTES {
                *ldm_depth = 1;
                self.sparse_prefix = true;
            } else if self.matched_bytes < LDM_PROBE_MIN_MATCH_BYTES * 4 {
                *ldm_depth = 2;
            }
        }
    }

    #[inline]
    fn should_rescue(&self, pos: usize) -> bool {
        self.sparse_prefix && pos % LDM_RESCUE_INTERVAL == 0
    }
}

/// Проверка: окупается ли совпадение длиной `len` на дистанции `offset`
/// с учётом цены токена, слота и битов смещения.
fn is_profitable_match(len: usize, offset: usize) -> bool {
    match len {
        0..=3 => false,
        4 => offset < (1 << 16), // < 64 КиБ
        5 => offset < (1 << 21), // < 2 МиБ
        6 => offset < (1 << 25), // < 32 МиБ
        _ => true,
    }
}

/// Переиспользуемая память матч-файндера (без аллокаций между блоками).
pub struct LzWorkspace {
    tables: Vec<TablePair>,
    // Цепочечный LDM (L9): head-таблица 2^21 + цепочка позиций (n u32).
    // Цепи не вытесняются шумом: сохраняются ВСЕ позиции с данным хешем.
    ldm_head: Vec<u32>,
    ldm_chain: Vec<u32>,
    ldm_on: bool,
}

impl Default for LzWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

impl LzWorkspace {
    pub fn new() -> Self {
        Self {
            tables: Vec::new(),
            ldm_head: Vec::new(),
            ldm_chain: Vec::new(),
            ldm_on: false,
        }
    }

    /// Подготовить под блок из n_buckets бакетов (заполнение нулями
    /// проходит только по уже выделенным таблицам).
    /// Сброс под конфиг уровня: не более max_tables бакетных таблиц
    /// (окно дальнего поиска = max_tables × BUCKET_SIZE);
    /// `ldm` — включить цепочечный дальний матч-файндер.
    fn reset_for(&mut self, n_buckets: usize, bits: u32, max_tables: usize, n: usize, ldm: bool) {
        let need = n_buckets.clamp(1, max_tables);
        let want = 1usize << bits;
        // Keep L1's original one-way footprint; the larger L5/L9 tables use
        // four candidates per hash (one 16-byte cache-line set).
        let ways = if max_tables >= 4 { SET_ASSOC_WAYS } else { 1 };
        if self.tables.len() != need
            || self.tables[0].ways != ways
            || self.tables[0].h4e.len() != want * ways
        {
            self.tables = (0..need).map(|_| TablePair::new(bits, ways)).collect();
        } else {
            for t in &mut self.tables {
                t.reset();
            }
        }
        self.ldm_on = ldm;
        if ldm {
            if self.ldm_head.len() != LDM_BITS as usize * 0 + (1usize << LDM_BITS) {
                self.ldm_head = vec![SENTINEL; 1usize << LDM_BITS];
            } else {
                self.ldm_head.fill(SENTINEL);
            }
            if self.ldm_chain.len() < n {
                self.ldm_chain = vec![SENTINEL; n.next_power_of_two()];
            }
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct SplitStreams {
    pub literals: Vec<u8>,
    pub tokens: Vec<u8>,
    pub offset_slots: Vec<u8>,
    pub extra_lens: Vec<u8>,
    pub offset_bits: Vec<u8>,
    /// Точное число полезных бит в offset_bits (добивка нулями до байта).
    pub offset_bits_count: u64,
}

impl SplitStreams {
    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct LzSplitTiming {
    pub(crate) greedy_ns: u64,
    pub(crate) prices_ns: u64,
    pub(crate) dp_ns: u64,
    pub(crate) score_ns: u64,
    pub(crate) dp_trials: u64,
    pub(crate) dp_wins: u64,
    pub(crate) dp_saved_bytes: u64,
}

#[derive(Clone, Copy)]
enum LzSplitPhase {
    Greedy,
    Prices,
    Dp,
    Score,
}

fn add_lz_split_phase_time(
    timing: &mut Option<&mut LzSplitTiming>,
    started: Option<std::time::Instant>,
    phase: LzSplitPhase,
) {
    let (Some(timing), Some(started)) = (timing.as_deref_mut(), started) else {
        return;
    };
    let elapsed = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    let counter = match phase {
        LzSplitPhase::Greedy => &mut timing.greedy_ns,
        LzSplitPhase::Prices => &mut timing.prices_ns,
        LzSplitPhase::Dp => &mut timing.dp_ns,
        LzSplitPhase::Score => &mut timing.score_ns,
    };
    *counter = (*counter).saturating_add(elapsed);
}

// ---------------------------------------------------------------------
// Битовый писатель/читатель (LSB-first)
// ---------------------------------------------------------------------

struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    nbits: u32,
    count: u64,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            acc: 0,
            nbits: 0,
            count: 0,
        }
    }
    fn write_bits(&mut self, val: u32, n: u32) {
        if n == 0 {
            return;
        }
        self.acc |= ((val as u64) & ((1u64 << n) - 1)) << self.nbits;
        self.nbits += n;
        self.count += n as u64;
        while self.nbits >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.nbits -= 8;
        }
    }
    fn finish(mut self) -> (Vec<u8>, u64) {
        if self.nbits > 0 {
            self.out.push(self.acc as u8);
            self.acc = 0;
            self.nbits = 0;
        }
        (self.out, self.count)
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize, // байт
    bit: u32,   // бит в текущем байте
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bit: 0,
        }
    }
    fn read_bits(&mut self, n: u32) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        let mut val: u32 = 0;
        let mut taken = 0u32;
        while taken < n {
            if self.pos >= self.data.len() {
                return Err("HYBR: обрыв offset_bits".into());
            }
            let avail = 8 - self.bit;
            let take = avail.min(n - taken);
            let b = (self.data[self.pos] >> self.bit) as u32 & ((1u32 << take) - 1);
            val |= b << taken;
            taken += take;
            self.bit += take;
            if self.bit == 8 {
                self.bit = 0;
                self.pos += 1;
            }
        }
        Ok(val)
    }
    /// Остаток бит до конца потока (для строгой проверки).
    fn remaining_bits(&self) -> u64 {
        (self.data.len() as u64 - self.pos as u64) * 8 - self.bit as u64
    }
}

// ---------------------------------------------------------------------
// Хеши
// ---------------------------------------------------------------------

#[inline]
fn hash4_value(v: u32, bits: u32) -> u32 {
    v.wrapping_mul(2654435761) >> (32 - bits)
}

#[inline]
fn hash8_value(v: u64, bits: u32) -> u32 {
    (v.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - bits)) as u32
}

/// Длина совпадения от (cand, i) вперёд (лимит — конец данных).
#[inline]
fn match_len(data: &[u8], cand: usize, i: usize, cap: usize) -> usize {
    let max = cap.min(data.len() - i);
    let mut l = 0usize;
    while l + 8 <= max && data[cand + l..cand + l + 8] == data[i + l..i + l + 8] {
        l += 8;
    }
    while l < max && data[cand + l] == data[i + l] {
        l += 1;
    }
    l
}

#[derive(Clone, Copy)]
#[repr(C)]
struct PositionHashes {
    word: u64, // исходное 8-байтовое слово для отложенного LDM-хеша
    h4: u32,
    h8: u32, // NO_POSITION_HASH, если осталось меньше 8 байт
}

#[inline]
fn position_hashes(data: &[u8], pos: usize, bits4: u32, bits8: u32) -> PositionHashes {
    if pos + 8 <= data.len() {
        let word = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
        PositionHashes {
            word,
            h4: hash4_value(word as u32, bits4),
            h8: hash8_value(word, bits8),
        }
    } else {
        let word4 = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
        PositionHashes {
            word: 0,
            h4: hash4_value(word4, bits4),
            h8: NO_POSITION_HASH,
        }
    }
}

#[inline]
fn bucket_table_index(bucket: usize, table_count: usize) -> usize {
    if table_count.is_power_of_two() {
        bucket & (table_count - 1)
    } else {
        bucket % table_count
    }
}

/// Подать позицию с уже вычисленными хешами в таблицу своего бакета.
#[inline]
fn insert_pos_hashed(tables: &mut [TablePair], pos: usize, hashes: PositionHashes, data: &[u8]) {
    let bucket = pos / BUCKET_SIZE;
    let table_index = bucket_table_index(bucket, tables.len());
    tables[table_index].insert(hashes, pos as u32, data);
}

struct TablePair {
    // Раунд 58: кандидат хранится одним u64 = (тег_префикса << 32) | позиция.
    // На гладких литерально-тяжёлых данных (дельта-PCM) почти каждое
    // попадание по хешу — коллизия; тег отсекает кандидата без обращения к
    // data[cand] (случайный кэш-промах). Позиция и тег в одном слове — одна
    // кэш-линия на набор кандидатов, как раньше.
    // h4e: тег = 4 байта data[pos..pos+4]; h8e: тег = старшие 4 байта слова.
    h4e: Box<[u64]>,
    h8e: Box<[u64]>,
    next_h4: Box<[u8]>,
    next_h8: Box<[u8]>,
    ways: usize,
}

const SENTINEL64: u64 = u64::MAX;

#[inline]
fn entry_pos(v: u64) -> u32 {
    (v & 0xFFFF_FFFF) as u32
}

#[inline]
fn entry_tag4(v: u64) -> u32 {
    (v >> 32) as u32
}

impl TablePair {
    fn new(bits: u32, ways: usize) -> Self {
        let count = 1usize << bits;
        Self {
            h4e: vec![SENTINEL64; count * ways].into_boxed_slice(),
            h8e: vec![SENTINEL64; count * ways].into_boxed_slice(),
            next_h4: vec![0; count].into_boxed_slice(),
            next_h8: vec![0; count].into_boxed_slice(),
            ways,
        }
    }

    fn reset(&mut self) {
        self.h4e.fill(SENTINEL64);
        self.h8e.fill(SENTINEL64);
        self.next_h4.fill(0);
        self.next_h8.fill(0);
    }

    #[inline]
    fn insert_one(values: &mut [u64], next: &mut [u8], ways: usize, hash: usize, entry: u64) {
        let slot = next[hash] as usize;
        values[hash * ways + slot] = entry;
        next[hash] = ((slot + 1) % ways) as u8;
    }

    #[inline]
    fn insert(&mut self, hashes: PositionHashes, pos: u32, data: &[u8]) {
        let ways = self.ways;
        let pu = pos as usize;
        let tag4 = u32::from_le_bytes(data[pu..pu + MIN_MATCH].try_into().unwrap());
        Self::insert_one(
            &mut self.h4e,
            &mut self.next_h4,
            ways,
            hashes.h4 as usize,
            ((tag4 as u64) << 32) | pos as u64,
        );
        if hashes.h8 != NO_POSITION_HASH && pu + 8 <= data.len() {
            let word = u64::from_le_bytes(data[pu..pu + 8].try_into().unwrap());
            Self::insert_one(
                &mut self.h8e,
                &mut self.next_h8,
                ways,
                hashes.h8 as usize,
                ((word >> 32) << 32) | pos as u64,
            );
        }
    }

    #[inline]
    fn candidates<'a>(&'a self, values: &'a [u64], hash: usize) -> &'a [u64] {
        let start = hash * self.ways;
        &values[start..start + self.ways]
    }
}

#[inline(always)]
fn consider_candidate(
    data: &[u8],
    i: usize,
    candidate: usize,
    match_cap: usize,
    min_len: usize,
    best: &mut (usize, usize),
) {
    if candidate == SENTINEL as usize {
        return;
    }
    if candidate >= i {
        return;
    }
    let len = match_len(data, candidate, i, match_cap);
    let offset = i - candidate;
    if len >= min_len && len > best.1 && is_profitable_match(len, offset) {
        *best = (offset, len);
    }
}

/// Поиск лучшего совпадения в позиции i (без вставки позиций).
/// Сначала проверяются наборы текущего бакета, затем более дальние бакеты.
/// `try_h8` — пробовать ли hash8-кандидатов (отключается на длинной серии
/// промахов: на литерально-тяжёлых данных — дельта-PCM, медиа — это половина
/// всех обращений к таблицам при почти нулевой отдаче).
fn find_match(
    tables: &[TablePair],
    data: &[u8],
    i: usize,
    hashes: PositionHashes,
    min_len: usize,
    good_len: usize,
    cap_len: usize,
    try_h8: bool,
    try_far: bool,
    try_all_ways: bool,
) -> (usize, usize) {
    // (offset, len); cap_len — потолок длины кандидата (DP: сегментируем
    // длинные совпадения, чтобы не получать квадратику на повторах)
    let mut best = (0usize, 0usize);
    let n = data.len();
    if i + MIN_MATCH > n || tables.is_empty() {
        return best;
    }
    let cur_bucket = i / BUCKET_SIZE;
    let match_cap = cap_len.min(n - i);
    // Тег текущей позиции: кандидат сначала проверяется по тегу (одна
    // кэш-горячая загрузка), и только при совпадении — по данным.
    let expect4 = u32::from_le_bytes(data[i..i + MIN_MATCH].try_into().unwrap());
    let expect8 = if hashes.h8 != NO_POSITION_HASH && i + 8 <= n {
        u64::from_le_bytes(data[i..i + 8].try_into().unwrap())
    } else {
        0
    };
    // Хеши рассчитаны вызывающим кодом, чтобы их же использовать при вставке.
    let tb = if try_far { tables.len() } else { 1 };
    let mut table_index = bucket_table_index(cur_bucket, tb);
    // Раунд 58 (3): на длинной серии промахов (литерально-тяжёлые гладкие
    // данные) L5/L9-конфиги с 4 способами на хеш находят лишь малополезные
    // матчи (по замеру — хуже и по ratio, и в 5–30 раз по скорости). В этом
    // режиме проверяем только MRU-кандидата (свежайшая вставка) —
    // эквивалент L1-поведения без пересоздания таблиц.
    for _ in 0..tb {
        let t = &tables[table_index];
        let h4_base = hashes.h4 as usize * t.ways;
        if try_all_ways {
            let c4s = t.candidates(&t.h4e, hashes.h4 as usize);
            for &entry in c4s {
                // Тег = 4 байта префикса кандидата: коллизия отсекается без
                // обращения к data[cand].
                if entry_tag4(entry) != expect4 {
                    continue;
                }
                consider_candidate(
                    data,
                    i,
                    entry_pos(entry) as usize,
                    match_cap,
                    min_len,
                    &mut best,
                );
            }
            // hash8 обычно быстрее приводит к длинному совпадению; пропускаем
            // кандидатов, уже проверенных в hash4 того же бакета.
            if try_h8 && hashes.h8 != NO_POSITION_HASH && i + 8 <= n {
                let expect8_hi = (expect8 >> 32) as u32;
                let c8s = t.candidates(&t.h8e, hashes.h8 as usize);
                for &entry in c8s {
                    if entry_tag4(entry) != expect8_hi {
                        continue;
                    }
                    let candidate = entry_pos(entry) as usize;
                    if !c4s.contains(&((candidate as u64) & 0xFFFF_FFFF)) {
                        consider_candidate(
                            data,
                            i,
                            candidate,
                            match_cap,
                            min_len,
                            &mut best,
                        );
                    }
                }
            }
        } else {
            // MRU-кандидат: следующий перезапишет слот next, значит свежайшая
            // вставка — прямо перед ним.
            let mru4 = (t.next_h4[hashes.h4 as usize] as usize + t.ways - 1) % t.ways;
            let entry = t.h4e[h4_base + mru4];
            if entry_tag4(entry) == expect4 {
                consider_candidate(
                    data,
                    i,
                    entry_pos(entry) as usize,
                    match_cap,
                    min_len,
                    &mut best,
                );
            }
            if try_h8 && hashes.h8 != NO_POSITION_HASH && i + 8 <= n {
                let expect8_hi = (expect8 >> 32) as u32;
                let mru8 = (t.next_h8[hashes.h8 as usize] as usize + t.ways - 1) % t.ways;
                let entry = t.h8e[hashes.h8 as usize * t.ways + mru8];
                if entry_tag4(entry) == expect8_hi {
                    consider_candidate(
                        data,
                        i,
                        entry_pos(entry) as usize,
                        match_cap,
                        min_len,
                        &mut best,
                    );
                }
            }
        }
        if best.1 >= good_len {
            break; // достаточно длинно — не тратим время на дальние таблицы
        }
        table_index = if table_index == 0 {
            tb - 1
        } else {
            table_index - 1
        };
    }
    best
}

/// Записать длину кодом+extra (LEB128) в потоки энкодера.
#[inline]
fn push_len_code(val: usize, base: usize, tok: &mut u8, nibble_hi: bool, extra: &mut Vec<u8>) {
    let v = val - base;
    let code = v.min(15) as u8;
    if nibble_hi {
        *tok |= code << 4;
    } else {
        *tok |= code;
    }
    if v >= 15 {
        // LEB128
        let mut x = (v - 15) as u32;
        loop {
            let mut b = (x & 0x7F) as u8;
            x >>= 7;
            if x != 0 {
                b |= 0x80;
            }
            extra.push(b);
            if x == 0 {
                break;
            }
        }
    }
}

/// Вставить позицию в цепи LDM (вызывается вместе с insert_pos_hashed).
/// Цепь не сбрасывается между блоками — валидность
/// обеспечивается тем, что head обнуляется, а ссылки ведут только на
/// позиции, вставленные в текущем блоке.
#[inline]
fn ldm_insert_hashed(head: &mut [u32], chain: &mut [u32], pos: usize, hash: usize) {
    chain[pos] = head[hash];
    head[hash] = pos as u32;
}

/// Поиск дальнего совпадения по цепям LDM. Возвращает лучшую пару из
/// (текущее, найденное по цепям).
fn ldm_find(
    head: &[u32],
    chain: &[u32],
    data: &[u8],
    i: usize,
    hash: usize,
    max_off: usize,
    depth_limit: usize,
    best: (usize, usize),
    cap_len: usize,
) -> (usize, usize) {
    let n = data.len();
    if i + 8 > n {
        return best;
    }
    let mut c = head[hash] as usize;
    let (mut b_off, mut b_len) = best;
    let mut depth = depth_limit.min(LDM_DEPTH);
    while c != SENTINEL as usize && depth > 0 {
        if c >= i {
            c = chain[c] as usize;
            continue;
        }
        let dist = i - c;
        if dist > max_off {
            break; // дальше по цепи только дальше в прошлое
        }
        if b_len >= 128 && dist > (1 << 20) {
            break; // достаточно близкий хороший матч — цепи дальше не нужны
        }
        let l = match_len(data, c, i, cap_len.min(n - i));
        if l > b_len && is_profitable_match(l, dist) {
            b_len = l;
            b_off = dist;
        }
        if b_len >= 1024 {
            break;
        }
        c = chain[c] as usize;
        depth -= 1;
    }
    (b_off, b_len)
}

/// Разобрать блок на 5 потоков (см. модульную документацию).
/// Оптимальный (DP) парсинг для L9: минимизируем оценочную стоимость
/// кодирования по статическим ценам (литерал, токен, слот, LEB128).
/// Один проход вперёд по позициям; совпадение можно обрезать до любой
/// длины (тот же offset), поэтому DP перебирает и «короткие совпадения»
/// ради длинных следующих. Сегменты по OPT_SEG — память DP ограничена.
const OPT_SEG: usize = 4 * 1024 * 1024;
/// Потолок длины кандидата в DP: длинные совпадения режутся на куски
/// (потеря ~0.05% на 64 КиБ-совпадении, зато нет квадратики на повторах).
const OPT_CAP: usize = 64 * 1024;
/// Run the expensive DP only if the greedy parse saves at least 3% versus raw.
// Раунд 58 (7): 3% → 6%. На реальных медиа (телестрим) DP при greedy-выигрыше
// 3.5–5% давал только ~0.3% поверх жадного результата ценой полного второго
// прохода (DP ≈ 50% времени матчера; 761 с на 2 ГиБ ради 2.4 МиБ). Текст/JSON
// с выигрышем 30–85% не затронуты.
const OPT_MIN_GREEDY_GAIN_PERCENT: u128 = 10;
/// Сколько коротких длин перебирать помимо полной (окно 256 — иначе DP
/// не может выравниваться под период данных и фрагментирует парсинг).
const OPT_LEN_WINDOW: usize = 256;

/// Цена совпадения: токен (средняя real-цена) + slot (точная) + сырые
/// биты офсета. (Была статической — фрагментировала парсинг.)

/// Доп. LEB128-байты для длины совпадения (len-MIN > 15); цена байта —
/// средняя по real-гистограмме extra_lens (в 1/64 бита).
#[inline]
fn opt_len_extra(len: usize, extra_avg: u32) -> i64 {
    let v = len.saturating_sub(MIN_MATCH + 15);
    (v / 127 + usize::from(v > 0)) as i64 * extra_avg as i64
}

/// Для длинных совпадений цена длины постоянна внутри каждой полосы —
/// одна range-min запись заменяет до 257 обычных релаксаций.
const OPT_LEN_DIRECT_LIMIT: usize = MIN_MATCH + 15;
const OPT_LEN_RANGES: [(usize, usize); 3] = [
    (MIN_MATCH, MIN_MATCH + 15),
    (MIN_MATCH + 16, MIN_MATCH + 141),
    (MIN_MATCH + 142, MIN_MATCH + OPT_LEN_WINDOW),
];
// Кольцо больше максимальной длины совпадения: слот source/band не
// переиспользуется, пока прежний интервал активен.
const OPT_RANGE_SLOT_RING: usize = MIN_MATCH + OPT_LEN_WINDOW + 1;
// Период больше максимального срока жизни expiry-события.
const OPT_RANGE_EXPIRY_RING: usize = OPT_RANGE_SLOT_RING + 1;
const OPT_RANGE_HEAP_REBUILD_LIMIT: usize = 1024;

type OptRangeHeap =
    std::collections::BinaryHeap<std::cmp::Reverse<(i64, usize, usize, u64)>>;

#[derive(Clone, Copy)]
struct PendingOptRange {
    start: usize,
    end: usize,
    source: usize,
    cost: i64,
}

#[derive(Clone, Copy, Default)]
struct ActiveOptRange {
    generation: u64,
    source: usize,
    cost: i64,
    active: bool,
}

fn schedule_opt_ranges(
    pending: &mut [Vec<Option<PendingOptRange>>; 3],
    source: usize,
    match_len: usize,
    base_cost: i64,
    extra_avg: u32,
) {
    for (band, (min_len, max_len)) in OPT_LEN_RANGES.iter().copied().enumerate() {
        if match_len < min_len {
            continue;
        }
        let start = source + min_len;
        let end = source + match_len.min(max_len);
        let ring = &mut pending[band];
        let slot = start % ring.len();
        debug_assert!(ring[slot].is_none());
        ring[slot] = Some(PendingOptRange {
            start,
            end,
            source,
            cost: base_cost + opt_len_extra(min_len, extra_avg),
        });
    }
}

fn relax_opt_lengths(
    cost: &mut [i64],
    choice: &mut [u32],
    pending: &mut [Vec<Option<PendingOptRange>>; 3],
    source: usize,
    match_len: usize,
    base_cost: i64,
    extra_avg: u32,
) {
    if match_len <= OPT_LEN_DIRECT_LIMIT {
        for len in MIN_MATCH..=match_len {
            let to = source + len;
            let candidate_cost = base_cost + opt_len_extra(len, extra_avg);
            if candidate_cost < cost[to] {
                cost[to] = candidate_cost;
                choice[to] = len as u32;
            }
        }
    } else {
        schedule_opt_ranges(pending, source, match_len, base_cost, extra_avg);
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_opt_range_updates(
    position: usize,
    cost: &mut [i64],
    choice: &mut [u32],
    pending: &mut [Vec<Option<PendingOptRange>>; 3],
    expirations: &mut [Vec<(usize, u64)>],
    active: &mut [ActiveOptRange],
    heap: &mut OptRangeHeap,
    generation: &mut u64,
) {
    let expiry_bucket = position % expirations.len();
    if heap.is_empty()
        && expirations[expiry_bucket].is_empty()
        && pending
            .iter()
            .all(|ring| ring[position % ring.len()].is_none())
    {
        return;
    }
    for &(slot, candidate_generation) in &expirations[expiry_bucket] {
        let state = &mut active[slot];
        if state.active && state.generation == candidate_generation {
            state.active = false;
        }
    }
    expirations[expiry_bucket].clear();

    for (band, (min_len, _)) in OPT_LEN_RANGES.iter().copied().enumerate() {
        let ring = &mut pending[band];
        let slot_in_ring = position % ring.len();
        let Some(candidate) = ring[slot_in_ring].take() else {
            continue;
        };
        debug_assert_eq!(candidate.start, position);

        let slot = (candidate.source % OPT_RANGE_SLOT_RING) * OPT_LEN_RANGES.len() + band;
        debug_assert!(!active[slot].active);
        *generation = (*generation).wrapping_add(1);
        active[slot] = ActiveOptRange {
            generation: *generation,
            source: candidate.source,
            cost: candidate.cost,
            active: true,
        };
        heap.push(std::cmp::Reverse((
            candidate.cost,
            candidate.source,
            slot,
            *generation,
        )));

        let expires_at = candidate.end + 1;
        let expiry_slot = expires_at % expirations.len();
        expirations[expiry_slot].push((slot, *generation));
        debug_assert!(position >= candidate.source + min_len);
    }

    // Lazy expiration keeps the common update O(log active_ranges). Bound
    // stale heap entries so a long-lived cheap range cannot grow it with n.
    if heap.len() > OPT_RANGE_HEAP_REBUILD_LIMIT {
        heap.clear();
        for (slot, state) in active.iter().enumerate() {
            if state.active {
                heap.push(std::cmp::Reverse((
                    state.cost,
                    state.source,
                    slot,
                    state.generation,
                )));
            }
        }
    }
    let best = loop {
        let Some(std::cmp::Reverse((range_cost, source, slot, candidate_generation))) =
            heap.peek().copied()
        else {
            break None;
        };
        let state = active[slot];
        if state.active && state.generation == candidate_generation {
            break Some((range_cost, source));
        }
        heap.pop();
    };

    if let Some((range_cost, source)) = best {
        // При равной цене прежний strict-relaxation сохраняет самый ранний
        // match-source; match также выигрывает tie у ребра-literal.
        let old_source = if choice[position] == 0 {
            position.saturating_sub(1)
        } else {
            position.saturating_sub(choice[position] as usize)
        };
        if range_cost < cost[position]
            || (range_cost == cost[position] && source < old_source)
        {
            cost[position] = range_cost;
            choice[position] = position.saturating_sub(source) as u32;
        }
    }
}

/// Цены символов (1/64 бита) из real-гистограммы потока (Laplace +0.5).
fn price_table(hist: &[u32; 256]) -> [u32; 256] {
    let total: u64 = hist.iter().map(|&c| c as u64).sum();
    let mut p = [0u32; 256];
    if total == 0 {
        return p;
    }
    for (b, &c) in hist.iter().enumerate() {
        if c == 0 {
            p[b] = 12 * 64; // маловероятный символ — максимум (12 бит)
            continue;
        }
        let f = (c as f64 + 0.5) / (total as f64 + 128.0);
        let bits = -f64::log2(f);
        p[b] = ((bits * 64.0) as u32).clamp(1, 12 * 64);
    }
    p
}

/// Раунд 58 (15): цены литералов с контекстом Order-1 (64 контекста =
/// `prev >> 2`, как в rANS::encode). Раньше DP ценит литералы по Order-0
/// гистограмме, а кодируются они Order-1 — на текстах литеральная серия
/// стоит НАМНОГО дешевле, чем считал DP, и парсер перебарщивал с матчами.
/// Контекст в DP приближается входным байтом слева (точно внутри литеральных
/// серий, граница серий — стандартное LZMA-приближение).
fn build_o1_prices(literals: &[u8]) -> [u16; 64 * 256] {
    let mut h = [0u64; 64 * 256];
    for w in literals.windows(2) {
        h[((w[0] >> 2) as usize) << 8 | (w[1] as usize)] += 1;
    }
    // маргинал — fallback для пустых контекстов
    let mut marg = [0u64; 256];
    for &b in literals {
        marg[b as usize] += 1;
    }
    let mut out = [0u16; 64 * 256];
    for ctx in 0..64usize {
        let row = &h[ctx << 8..(ctx << 8) + 256];
        let total: u64 = row.iter().sum();
        let (src_row, src_total): (&[u64], u64) = if total > 0 {
            (row, total)
        } else {
            (&marg[..], marg.iter().sum())
        };
        if src_total == 0 {
            for p in &mut out[ctx << 8..(ctx << 8) + 256] {
                *p = 8 * 64;
            }
            continue;
        }
        for (b, &c) in src_row.iter().enumerate() {
            let f = (c as f64 + 0.5) / (src_total as f64 + 128.0);
            out[(ctx << 8) | b] = ((-f64::log2(f) * 64.0) as u16).clamp(1, 12 * 64);
        }
    }
    out
}

/// Средняя цена байта потока (для varint-потоков extra_lens).
fn avg_price(hist: &[u32; 256], p: &[u32; 256]) -> u32 {
    let total: u64 = hist.iter().map(|&c| c as u64).sum();
    if total == 0 {
        return 8 * 64;
    }
    let sum: u64 = hist
        .iter()
        .enumerate()
        .map(|(b, &c)| c as u64 * p[b] as u64)
        .sum();
    (sum / total) as u32
}

/// Гистограмма байтов потока.
fn hist_of(data: &[u8]) -> [u32; 256] {
    let mut h = [0u32; 256];
    for &b in data {
        h[b as usize] += 1;
    }
    h
}

fn split_optimal(
    data: &[u8],
    start: usize,
    cfg: HybrLevel,
    ws: &mut LzWorkspace,
    timing: &mut Option<&mut LzSplitTiming>,
) -> SplitStreams {
    let bits = cfg.bits;
    let n = data.len();
    let n_buckets = n.div_ceil(BUCKET_SIZE);
    // Проход 1: жадный парсинг → реальные частоты потоков (цены).
    let greedy_started = timing.as_ref().map(|_| std::time::Instant::now());
    ws.reset_for(n_buckets, bits, cfg.max_tables, n, cfg.ldm_chains);
    let (greedy, sparse_prefix) = split_greedy_core(data, start, cfg, ws);
    add_lz_split_phase_time(timing, greedy_started, LzSplitPhase::Greedy);
    // DP не окупается на блоке, где даже L9 не нашёл полезных совпадений
    // в начальной пробе. Жадный результат уже валиден; поиск цепей снижен
    // до глубины L1 с редкими rescue-пробами на дальние повторы.
    if sparse_prefix {
        return greedy;
    }
    // Compare the exact greedy rANS payload cost with the raw input before
    // building DP prices. If greedy saves under 3%, the expensive parse is
    // unlikely to repay its CPU cost; callers still compare this result with
    // their zstd fallback.
    let score_started = timing.as_ref().map(|_| std::time::Instant::now());
    let g_cost = coded_total(&greedy);
    add_lz_split_phase_time(timing, score_started, LzSplitPhase::Score);
    if greedy_gain_below_dp_threshold(n, g_cost) {
        return greedy;
    }
    let prices_started = timing.as_ref().map(|_| std::time::Instant::now());
    let lit_o1_p = build_o1_prices(&greedy.literals);
    let tok_h = hist_of(&greedy.tokens);
    let tok_p = price_table(&tok_h);
    let tok_avg = avg_price(&tok_h, &tok_p);
    let ex_h = hist_of(&greedy.extra_lens);
    let ex_p = price_table(&ex_h);
    let ex_avg = avg_price(&ex_h, &ex_p);
    let sl_h = hist_of(&greedy.offset_slots);
    let slot_p = price_table(&sl_h);
    add_lz_split_phase_time(timing, prices_started, LzSplitPhase::Prices);
    // Проход 2: DP с ценами из прохода 1.
    let dp_started = timing.as_ref().map(|_| std::time::Instant::now());
    ws.reset_for(n_buckets, bits, cfg.max_tables, n, cfg.ldm_chains);
    let dp = dp_parse(data, start, cfg, ws, &lit_o1_p, tok_avg, ex_avg, &slot_p);
    add_lz_split_phase_time(timing, dp_started, LzSplitPhase::Dp);
    // Точная закодированная стоимость обоих кандидатов (rANS) — DP не может
    // проиграть жадному: модель цен неточна на «чужих» распределениях, поэтому
    // решает реальное кодирование.
    let score_started = timing.as_ref().map(|_| std::time::Instant::now());
    let d_cost = coded_total(&dp);
    add_lz_split_phase_time(timing, score_started, LzSplitPhase::Score);
    if let Some(timing) = timing.as_deref_mut() {
        timing.dp_trials = timing.dp_trials.saturating_add(1);
        if d_cost < g_cost {
            timing.dp_wins = timing.dp_wins.saturating_add(1);
            timing.dp_saved_bytes = timing
                .dp_saved_bytes
                .saturating_add(g_cost.saturating_sub(d_cost));
        }
    }
    if std::env::var_os("AURA_OPT_DEBUG").is_some() {
        eprintln!(
            "opt: greedy={} (tok={} lit={}) dp={} (tok={} lit={})",
            g_cost,
            greedy.tokens.len(),
            greedy.literals.len(),
            d_cost,
            dp.tokens.len(),
            dp.literals.len()
        );
    }
    // Раунд 58 (16): итерация цен по собственному выходу DP (фикспоинт).
    // Цены прохода 1 сняты с ЖАДНОГО распределения; DP создаёт своё
    // (длиннее матчи, другая смесь слотов) — повторный DP по уточнённым
    // ценам обычно немного плотнее. Решает точный rANS-счёт.
    // По умолчанию выключено: на тестовых корпусах повторный DP по своим
    // ценам даёт 0 байт (первая итерация уже у фиксpointа), а стоит ~60%
    // времени матчера. AURA_OPT_ITER=1 включает для экспериментов.
    let dp_final = if d_cost >= g_cost {
        dp // DP не выиграл жадного — уточнение цен не поможет
    } else if std::env::var_os("AURA_OPT_ITER").is_some() {
        let prices2_started = timing.as_ref().map(|_| std::time::Instant::now());
        let lit_o1_p2 = build_o1_prices(&dp.literals);
        let tok_h2 = hist_of(&dp.tokens);
        let tok_p2 = price_table(&tok_h2);
        let tok_avg2 = avg_price(&tok_h2, &tok_p2);
        let ex_h2 = hist_of(&dp.extra_lens);
        let ex_p2 = price_table(&ex_h2);
        let ex_avg2 = avg_price(&ex_h2, &ex_p2);
        let sl_h2 = hist_of(&dp.offset_slots);
        let slot_p2 = price_table(&sl_h2);
        add_lz_split_phase_time(timing, prices2_started, LzSplitPhase::Prices);
        let dp2_started = timing.as_ref().map(|_| std::time::Instant::now());
        ws.reset_for(n_buckets, bits, cfg.max_tables, n, cfg.ldm_chains);
        let dp2 = dp_parse(data, start, cfg, ws, &lit_o1_p2, tok_avg2, ex_avg2, &slot_p2);
        add_lz_split_phase_time(timing, dp2_started, LzSplitPhase::Dp);
        let score2_started = timing.as_ref().map(|_| std::time::Instant::now());
        let d2_cost = coded_total(&dp2);
        add_lz_split_phase_time(timing, score2_started, LzSplitPhase::Score);
        if let Some(timing) = timing.as_deref_mut() {
            timing.dp_trials = timing.dp_trials.saturating_add(1);
            if d2_cost < d_cost {
                timing.dp_saved_bytes = timing
                    .dp_saved_bytes
                    .saturating_add(d_cost.saturating_sub(d2_cost));
            }
        }
        if std::env::var_os("AURA_OPT_DEBUG").is_some() {
            eprintln!("opt iter2: dp={} dp2={}", d_cost, d2_cost);
        }
        if d2_cost < d_cost {
            dp2
        } else {
            dp
        }
    } else {
        dp
    };
    let d_cost = coded_total(&dp_final);
    if d_cost < g_cost {
        dp_final
    } else {
        greedy
    }
}

/// Whether greedy saves less than the configured percentage against raw input.
#[inline]
fn greedy_gain_below_dp_threshold(input_len: usize, greedy_cost: u64) -> bool {
    let required_saving_percent = 100 - OPT_MIN_GREEDY_GAIN_PERCENT;
    (greedy_cost as u128) * 100 > (input_len as u128) * required_saving_percent
}

/// Стоимость потоков после адаптивной rANS/RAW-упаковки.
/// Раунд 58 (21): собственный оценщик для проб — жадный L9-парсинг (без DP)
/// + точный rANS-счёт потоков. Заменяет zstd-пробы: оценка совпадает с
/// финальным кодеком, а не с чужим. Возвращает закодированный размер.
/// Без env-переключений (глобальный AURA_NO_OPT ломал бы параллельные тесты).
pub fn sample_coded_len(sample: &[u8]) -> u64 {
    if sample.is_empty() {
        return 0;
    }
    let cfg = hybr_level_cfg(9);
    let mut ws = LzWorkspace::new();
    ws.reset_for(
        sample.len().div_ceil(BUCKET_SIZE),
        cfg.bits,
        cfg.max_tables,
        sample.len(),
        cfg.ldm_chains,
    );
    let s = split_greedy_core(sample, 0, cfg, &mut ws).0;
    coded_total(&s)
}

fn coded_total(s: &SplitStreams) -> u64 {
    use crate::rans;
    let coded_len = |data: &[u8], order1: bool| -> u64 {
        if data.is_empty() {
            0
        } else if !rans::can_compress(data.len(), order1) {
            data.len() as u64
        } else {
            rans::encode(data, order1).len().min(data.len()) as u64
        }
    };
    let mut total = coded_len(&s.literals, true);
    for data in [&s.tokens, &s.offset_slots, &s.extra_lens, &s.offset_bits] {
        total += coded_len(data, false);
    }
    total
}

/// DP-парсинг с заданными ценами (единичная раскладка — emit внутри).
#[allow(clippy::too_many_arguments)]
fn dp_parse(
    data: &[u8],
    start: usize,
    cfg: HybrLevel,
    ws: &mut LzWorkspace,
    lit_o1_p: &[u16; 64 * 256],
    tok_avg: u32,
    ex_avg: u32,
    slot_p: &[u32; 256],
) -> SplitStreams {
    let bits = cfg.bits;
    let n = data.len();
    let mut out = SplitStreams::default();
    let max_off = MAX_WINDOW.min(n);
    let ldm_enabled = ws.ldm_on;
    let mut rep = RepState::default();
    let mut ldm_depth = if ldm_enabled { LDM_DEPTH } else { 0 };
    let mut ldm_probe = LdmPrefixProbe::new(ldm_enabled);
    seed_history(data, start, cfg, ws);
    let mut bw = BitWriter::new();
    let mut lit_start = start;
    let mut seg_pos = start;
    // Раунд 58 (12): реп-состояние для цен DP — из реконструированных
    // сегментов (эмиттер ниже ведёт точный MTF, после каждого сегмента
    // копируем его сюда; внутри сегмента цены слегка устаревшие —
    // приближение, как у zstd opt).
    let mut cur_rep = [0usize; 3];
    while seg_pos < n {
        let seg_end = (seg_pos + OPT_SEG).min(n);
        let m = seg_end - seg_pos;
        // cost[i] — цена кодирования data[seg_pos..seg_pos+i] (1/64 бита)
        let mut cost = vec![i64::MAX / 4; m + 1];
        let mut choice = vec![0u32; m + 1]; // 0 = литерал, иначе длина
        let mut cand_off = vec![0u32; m];
        let mut cand_len = vec![0u16; m];
        cost[0] = 0;
        let mut pending_ranges: [Vec<Option<PendingOptRange>>; 3] = [
            vec![None; OPT_LEN_RANGES[0].0 + 1],
            vec![None; OPT_LEN_RANGES[1].0 + 1],
            vec![None; OPT_LEN_RANGES[2].0 + 1],
        ];
        let mut range_expirations: Vec<Vec<(usize, u64)>> =
            (0..OPT_RANGE_EXPIRY_RING).map(|_| Vec::new()).collect();
        let mut active_ranges =
            vec![ActiveOptRange::default(); OPT_RANGE_SLOT_RING * OPT_LEN_RANGES.len()];
        let mut range_heap = OptRangeHeap::with_capacity(OPT_RANGE_HEAP_REBUILD_LIMIT);
        let mut range_generation = 0u64;
        for i in 0..=m {
            apply_opt_range_updates(
                i,
                &mut cost,
                &mut choice,
                &mut pending_ranges,
                &mut range_expirations,
                &mut active_ranges,
                &mut range_heap,
                &mut range_generation,
            );
            if i == m {
                break;
            }
            let gi = seg_pos + i;
            ldm_probe.maybe_reduce_depth(gi, &mut ldm_depth);
            let c = cost[i];
            if c >= i64::MAX / 8 {
                continue;
            }
            // переход: литерал (цена Order-1 по контексту левого байта)
            let lit_ctx = if gi > 0 {
                ((data[gi - 1] >> 2) as usize) << 8 | (data[gi] as usize)
            } else {
                data[gi] as usize
            };
            let lit_cost = lit_o1_p[lit_ctx] as i64;
            if c + lit_cost < cost[i + 1] {
                cost[i + 1] = c + lit_cost;
                choice[i + 1] = 0;
            }
            // переходы: совпадение (кандидат считается один раз)
            if gi + MIN_MATCH <= n {
                let hashes = position_hashes(data, gi, bits, bits);
                let (mut off, mut len0) = find_match(
                    &ws.tables,
                    data,
                    gi,
                    hashes,
                    MIN_MATCH,
                    cfg.good_len,
                    OPT_CAP,
                    true,
                    true,
                    true,
                );
                let rescue = ldm_probe.should_rescue(gi);
                let mut ldm_hash = NO_HASH;
                if ldm_depth > 0
                    && (gi & 3) == 0
                    && hashes.h8 != NO_POSITION_HASH
                    && (len0 == 0 || (rescue && len0 < LDM_REENABLE_MATCH))
                {
                    ldm_hash = hash8_ldm_value(hashes.word);
                    let depth = if rescue { LDM_DEPTH } else { ldm_depth };
                    (off, len0) = ldm_find(
                        &ws.ldm_head,
                        &ws.ldm_chain,
                        data,
                        gi,
                        ldm_hash,
                        max_off,
                        depth,
                        (off, len0),
                        OPT_CAP,
                    );
                    if rescue && len0 >= LDM_REENABLE_MATCH {
                        ldm_depth = LDM_DEPTH;
                    }
                }
                ldm_probe.observe_match(gi, len0);
                // вставляем позицию ПОСЛЕ поиска (в кандидаты не попадёт)
                insert_pos_hashed(&mut ws.tables, gi, hashes, data);
                if ldm_enabled && len0 < 4096 && hashes.h8 != NO_POSITION_HASH {
                    // У длинного кандидата позиция и так попадёт в пак —
                    // не забиваем LDM-цепь (важно для периодических данных).
                    if ldm_hash == NO_HASH {
                        ldm_hash = hash8_ldm_value(hashes.word);
                    }
                    ldm_insert_hashed(&mut ws.ldm_head, &mut ws.ldm_chain, gi, ldm_hash);
                }
                // Раунд 58 (12): реп-кандидат — матч по одной из последних
                // дистанций стоит tok+слот-маркер (0 сырых бит). Выбираем
                // лучший из {обычный, реп} по полной стоимости до конца.
                // Оценка ограничена: префиксная отсечка 4 байта + кап 2 КиБ
                // (реп даёт ~2 байта экономии, длиннее не нужно) — иначе на
                // повторяющихся данных match_len даёт квадратику.
                let mut rep_cand: (usize, usize) = (0, 0);

                let rep_cap = (n - gi).min(m - i).min(256);
                if rep_cap >= MIN_MATCH {
                    let expect4r = u32::from_le_bytes(data[gi..gi + 4].try_into().unwrap());
                    for &r in &cur_rep {
                        if r != 0 && r <= gi && r <= max_off && r <= i + 1 {
                            let lo = gi - r;
                            if u32::from_le_bytes(data[lo..lo + 4].try_into().unwrap()) != expect4r {
                                continue;
                            }
                            let l = match_len(data, lo, gi, rep_cap).min(m - i);
                            if l > rep_cand.1 {
                                rep_cand = (r, l);
                            }
                        }
                    }
                }

                let reg_ok = len0 >= MIN_MATCH && off > 0 && gi >= off;
                let rep_ok = rep_cand.1 >= MIN_MATCH;
                if reg_ok || rep_ok {
                    let reg_total: i64 = if reg_ok {
                        let len = len0.min(m - i);
                        let v = off - 1;
                        let slot = (usize::BITS - v.leading_zeros()) as usize;
                        let raw = if slot > 1 { (slot - 1) as i64 * 64 } else { 0 };
                        c
                            + tok_avg as i64
                            + slot_p[slot.min(255)] as i64
                            + raw
                            + opt_len_extra(len, ex_avg)
                    } else {
                        i64::MAX / 8
                    };
                    // Цена маркера фиксированная: в greedy-гистограмме маркер
                    // ещё редкий → цена завышена, а при частом использовании
                    // rANS O0 стоит ~4–6 бит. 384 ед. = 6/64-бита.
                    const REP_MARKER_PRICE: i64 = 384;
                    let rep_total: i64 = if rep_ok {
                        c + tok_avg as i64 + REP_MARKER_PRICE
                            + opt_len_extra(rep_cand.1, ex_avg)
                    } else {
                        i64::MAX / 8
                    };
                    let (use_off, use_len, base) = if rep_total < reg_total {
                        (rep_cand.0, rep_cand.1, c + tok_avg as i64 + REP_MARKER_PRICE)
                    } else {
                        (off as usize, len0.min(m - i), reg_total - opt_len_extra(len0.min(m - i), ex_avg))
                    };
                    cand_off[i] = use_off as u32;
                    cand_len[i] = use_len as u16;
                    // Короткие совпадения дешевле релаксировать напрямую;
                    // длинные группируются по трём постоянным ценам длины.
                    let lim = use_len.min(MIN_MATCH + OPT_LEN_WINDOW);
                    relax_opt_lengths(
                        &mut cost,
                        &mut choice,
                        &mut pending_ranges,
                        i,
                        use_len,
                        base,
                        ex_avg,
                    );
                    if use_len > lim {
                        let nc = base + opt_len_extra(use_len, ex_avg);
                        if nc < cost[i + use_len] {
                            cost[i + use_len] = nc;
                            choice[i + use_len] = use_len as u32;
                        }
                    }
                }
            }
        }
        // реконструкция сегмента: назад от seg_end, затем вперёд
        let mut acts: Vec<u32> = vec![0; m]; // длина действия в позиции (0 = литерал)
        let mut offs: Vec<u32> = vec![0; m];
        let mut k = m;
        while k > 0 {
            let a = choice[k];
            if a == 0 {
                acts[k - 1] = 0;
                k -= 1;
            } else {
                let l = a as usize;
                acts[k - l] = a;
                offs[k - l] = cand_off[k - l];
                k -= l;
            }
        }
        let mut p = seg_pos;
        while p < seg_end {
            let a = acts[p - seg_pos] as usize;
            if a == 0 {
                p += 1;
                continue;
            }
            let off = offs[p - seg_pos] as usize;
            // удлинение capped-совпадения: DP считал до OPT_CAP/границы
            // сегмента, реальный матч может быть длиннее — продлеваем один
            // раз (O(len) на эмит, не на позицию) до конца сегмента
            let len = if cand_len[p - seg_pos] as usize == a
                && a >= OPT_CAP.min(m - (p - seg_pos))
                && (p - seg_pos) + a <= m
            {
                let lo = p - off;
                let cap = (seg_end - p).min(n - p);
                let ext = match_len(data, lo, p, cap);
                ext.max(a)
            } else {
                a
            };
            // эмит: литералы [lit_start..p] + совпадение
            let lit_len = p - lit_start;
            let mut tok: u8 = 0;
            push_len_code(lit_len, 0, &mut tok, true, &mut out.extra_lens);
            push_len_code(len, MIN_MATCH, &mut tok, false, &mut out.extra_lens);
            out.tokens.push(tok);
            out.literals.extend_from_slice(&data[lit_start..p]);
            let v = off as usize - 1;
            // Раунд 58 (11): rep-offset — дистанция из MTF последних трёх
            if let Some(marker) = rep.marker_for(off as usize) {
                out.offset_slots.push(marker);
                rep.move_to_front(match marker {
                    REP_SLOT0 => 0,
                    REP_SLOT1 => 1,
                    _ => 2,
                });
            } else {
                let slot = (usize::BITS - v.leading_zeros()) as usize;
                out.offset_slots.push(slot as u8);
                if slot > 1 {
                    bw.write_bits((v & ((1usize << (slot - 1)) - 1)) as u32, (slot - 1) as u32);
                }
                rep.push(off as usize);
            }
            p += len as usize;
            lit_start = p;
        }
        // синхронизация реп-состояния для цен следующего сегмента
        cur_rep = rep.mtf;
        seg_pos = seg_end;
    }
    out.literals.extend_from_slice(&data[lit_start..]);
    let (bits_out, bits_count) = bw.finish();
    out.offset_bits = bits_out;
    out.offset_bits_count = bits_count;
    out
}

pub fn split(data: &[u8], hybr_level: u32) -> SplitStreams {
    let mut ws = LzWorkspace::new();
    split_into(data, hybr_level, &mut ws)
}

/// То же с переиспользуемой памятью матч-файндера (без аллокаций).
pub fn split_into(data: &[u8], hybr_level: u32, ws: &mut LzWorkspace) -> SplitStreams {
    split_into_inner(data, 0, hybr_level, ws, None)
}

/// Раунд 58 (18): парсинг с историей — `data` = история предыдущего чанка +
/// текущий чанк, `start` = длина истории. Матчи могут ссылаться на историю
/// (дистанции до start), токены эмитируются только для [start..n) — история
/// не дублируется в потоках. Декодер строит весь буфер и отрезает историю.
pub fn split_into_history(
    data: &[u8],
    start: usize,
    hybr_level: u32,
    ws: &mut LzWorkspace,
) -> SplitStreams {
    split_into_inner(data, start, hybr_level, ws, None)
}

/// Раунд 58 (18): профилированная версия split_into_history.
pub(crate) fn split_into_history_profiled(
    data: &[u8],
    start: usize,
    hybr_level: u32,
    ws: &mut LzWorkspace,
    timing: &mut LzSplitTiming,
) -> SplitStreams {
    split_into_inner(data, start, hybr_level, ws, Some(timing))
}

fn split_into_inner(
    data: &[u8],
    start: usize,
    hybr_level: u32,
    ws: &mut LzWorkspace,
    mut timing: Option<&mut LzSplitTiming>,
) -> SplitStreams {
    let cfg = hybr_level_cfg(hybr_level);
    let bits = cfg.bits;
    let n = data.len();
    debug_assert!(start <= n);
    if n == 0 {
        return SplitStreams::default();
    }
    if cfg.optimal && !std::env::var_os("AURA_NO_OPT").is_some() {
        return split_optimal(data, start, cfg, ws, &mut timing);
    }
    let n_buckets = n.div_ceil(BUCKET_SIZE);
    ws.reset_for(n_buckets, bits, cfg.max_tables, n, cfg.ldm_chains);
    split_greedy_core(data, start, cfg, ws).0
}

/// Раунд 58 (18): seed истории — позиции [0..start) объединённого буфера
/// (история предыдущего чанка + текущий чанк) вносятся в хеш-таблицы и LDM,
/// чтобы матчи у шва могли ссылаться на предыдущий чанк.
fn seed_history(data: &[u8], start: usize, cfg: HybrLevel, ws: &mut LzWorkspace) {
    if start == 0 {
        return;
    }
    let bits = cfg.bits;
    let ldm_on = ws.ldm_on;
    for hp in 0..start {
        let hashes = position_hashes(data, hp, bits, bits);
        insert_pos_hashed(&mut ws.tables, hp, hashes, data);
        if ldm_on && hashes.h8 != NO_POSITION_HASH {
            ldm_insert_hashed(
                &mut ws.ldm_head,
                &mut ws.ldm_chain,
                hp,
                hash8_ldm_value(hashes.word),
            );
        }
    }
}

/// Жадный+ленивый парсинг (тело split_into; ws уже сброшен под параметры).
/// Второй результат — редкий префикс, при котором L9 может отказаться от DP.
fn split_greedy_core(
    data: &[u8],
    start: usize,
    cfg: HybrLevel,
    ws: &mut LzWorkspace,
) -> (SplitStreams, bool) {
    let bits = cfg.bits;
    let n = data.len();
    seed_history(data, start, cfg, ws);
    let mut out = SplitStreams::default();
    let ldm_enabled = ws.ldm_on;
    let mut ldm_depth = if ldm_enabled { LDM_DEPTH } else { 0 };
    let mut ldm_probe = LdmPrefixProbe::new(ldm_enabled);
    let mut tables = &mut ws.tables;
    // borrow-check workaround: LDM-поля отдельно от tables
    let (ldm_head, ldm_chain) = if ldm_enabled {
        (&mut ws.ldm_head, &mut ws.ldm_chain)
    } else {
        (&mut Vec::new(), &mut Vec::new())
    };

    let mut rep = RepState::default();
    let mut bw = BitWriter::new();
    let mut i = start;
    let mut lit_start = start;
    let max_off = MAX_WINDOW.min(n);
    // Раунд 58: адаптивная экономия на литерально-тяжёлых данных. Длинная
    // серия позиций без совпадений означает, что hash8-кандидаты почти всегда
    // промахиваются; отключаем их (и дальнюю таблицу на очень длинной серии),
    // пока снова не найдём совпадение.
    const MISS_STREAK_H8_OFF: usize = 96;
    const MISS_STREAK_FAR_OFF: usize = 4096;
    let mut miss_streak = 0usize;
    // Раунд 58 (3): кумулятивный триггер «разреженных» данных. На дельта-PCM
    // L5/L9 находят МАССУ коротких (в среднем < 8 байт) матчей: по замеру
    // покрытие 74% против 45% у L1, но финальный ratio ХУЖЕ (потоки
    // токенов/офсетов стоят дороже сэкономленных литералов) и скорость
    // в 6 раз ниже. Раз в SPARSE_CHECK байт считаем среднюю длину эмитнутого
    // матча: < 8 → MRU-only режим (семантика L1), > 16 → обратно.
    const SPARSE_CHECK: usize = 256 * 1024;
    const SPARSE_ENTER_AVG: usize = 12;
    const SPARSE_LEAVE_AVG: usize = 24;
    // Sparse-режим имеет смысл только для 4-way конфигов (L5/L9): L1/L2
    // уже «разреженные» (1 способ, шаг вставки 2) — им прореживание
    // только снижает качество.
    let sparse_capable = cfg.max_tables >= 4;
    let mut sparse_mode = false;
    let mut cov_total = 0usize;
    let mut cov_matched = 0usize;
    let mut emit_count = 0usize;

    while i + MIN_MATCH <= n {
        ldm_probe.maybe_reduce_depth(i, &mut ldm_depth);
        let hashes = position_hashes(data, i, bits, bits);
        let streak_hot = miss_streak < MISS_STREAK_H8_OFF;
        let far_hot = miss_streak < MISS_STREAK_FAR_OFF && !sparse_mode;
        let (off1, len1) = find_match(
            &tables,
            data,
            i,
            hashes,
            MIN_MATCH,
            cfg.good_len,
            usize::MAX,
            streak_hot,
            far_hot,
            !sparse_mode,
        );
        let rescue = ldm_probe.should_rescue(i);
        let (mut use_off, mut use_len) = (off1, len1);
        // Раунд 58 (11): rep-кандидаты. Матч по последней из трёх дистанций
        // стоит на ~14+ бит дешевле (один слот-байт против слота+битов),
        // поэтому реп-совпадение выгоднее даже если оно короче на пару байт.
        // Оценка ограничена (префикс 4 байта + кап 2 КиБ) — иначе
        // match_len на повторяющихся данных даёт квадратику.
        if i + 4 <= n {
            let expect4r = u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
            let rep_cap = (n - i).min(256);
            let mut rep_best: (usize, usize) = (0, 0);
            for &r in &rep.mtf {
                if r != 0 && r <= i && r <= max_off {
                    let lo = i - r;
                    if u32::from_le_bytes(data[lo..lo + 4].try_into().unwrap()) != expect4r {
                        continue;
                    }
                    let l = match_len(data, lo, i, rep_cap);
                    if l > rep_best.1 {
                        rep_best = (r, l);
                    }
                }
            }
            let (r_off, r_len) = rep_best;
            if r_len >= MIN_MATCH && r_len + 2 >= use_len.max(MIN_MATCH) && (use_len == 0 || r_off <= max_off) {
                use_off = r_off;
                use_len = r_len;
            }
        }
        let mut ldm_hash = NO_HASH;
        if ldm_depth > 0
            && (i & 3) == 0
            && hashes.h8 != NO_POSITION_HASH
            && (len1 == 0 || (rescue && len1 < LDM_REENABLE_MATCH))
        {
            ldm_hash = hash8_ldm_value(hashes.word);
            let depth = if rescue { LDM_DEPTH } else { ldm_depth };
            (use_off, use_len) = ldm_find(
                ldm_head,
                ldm_chain,
                data,
                i,
                ldm_hash,
                max_off,
                depth,
                (off1, len1),
                usize::MAX,
            );
            if rescue && use_len >= LDM_REENABLE_MATCH {
                ldm_depth = LDM_DEPTH;
            }
        }
        if cfg.lazy && use_len > 0 && use_len < cfg.lazy_max_len {
            // ленивое совпадение: если совпадение в i+1 (или i+2 на L9)
            // лучше — пропускаем литерал(ы)
            if i + 1 + MIN_MATCH <= n {
                let next_hashes = position_hashes(data, i + 1, bits, bits);
                let (_, len2) = find_match(
                    &tables,
                    data,
                    i + 1,
                    next_hashes,
                    MIN_MATCH,
                    cfg.good_len,
                    usize::MAX,
                    streak_hot,
                    far_hot,
                        streak_hot,
                );
                if len2 > use_len {
                    use_off = 0;
                    use_len = 0;
                } else if cfg.lazy2 && use_len < 32 && i + 2 + MIN_MATCH <= n {
                    let next2_hashes = position_hashes(data, i + 2, bits, bits);
                    let (_, len3) = find_match(
                        &tables,
                        data,
                        i + 2,
                        next2_hashes,
                        MIN_MATCH,
                        cfg.good_len,
                        usize::MAX,
                        streak_hot,
                        far_hot,
                            streak_hot,
                    );
                    if len3 > use_len {
                        use_off = 0;
                        use_len = 0;
                    }
                }
            }
        }
        if use_len > 0 {
            ldm_probe.observe_match(i, use_len);
            miss_streak = 0;
            cov_matched = cov_matched.saturating_add(use_len);
            cov_total = cov_total.saturating_add(use_len);
            emit_count = emit_count.saturating_add(1);
        } else {
            cov_total = cov_total.saturating_add(1);
            if cov_total >= SPARSE_CHECK && sparse_capable {
                let avg_len = cov_matched / emit_count.max(1);
                if !sparse_mode && avg_len < SPARSE_ENTER_AVG {
                    sparse_mode = true;
                } else if sparse_mode && avg_len > SPARSE_LEAVE_AVG {
                    sparse_mode = false;
                }
                cov_total = 0;
                cov_matched = 0;
                emit_count = 0;
            }
        }
        if use_len == 0 {
            miss_streak = miss_streak.saturating_add(1);
            // Sparse-режим: вставляем каждую 4-ю позицию — вставки в 4 таблицы
            // (кэш-промахи) здесь дороже пользы от редких матчей.
            if !sparse_mode || (i & 1) == 0 {
                insert_pos_hashed(&mut tables, i, hashes, data);
            }
            if ldm_enabled && hashes.h8 != NO_POSITION_HASH {
                if ldm_hash == NO_HASH {
                    ldm_hash = hash8_ldm_value(hashes.word);
                }
                ldm_insert_hashed(ldm_head, ldm_chain, i, ldm_hash);
            }
            i += 1;
            continue;
        }
        if i - use_off > max_off {
            i += 1;
            continue;
        }
        // emit: литералы + совпадение
        let lit_len = i - lit_start;
        let mut tok: u8 = 0;
        push_len_code(lit_len, 0, &mut tok, true, &mut out.extra_lens);
        push_len_code(use_len, MIN_MATCH, &mut tok, false, &mut out.extra_lens);
        out.tokens.push(tok);
        out.literals.extend_from_slice(&data[lit_start..i]);
        let v = use_off - 1;
        // Раунд 58 (11): rep-offset — дистанция из MTF последних трёх
        if let Some(marker) = rep.marker_for(use_off) {
            out.offset_slots.push(marker);
            rep.move_to_front(match marker {
                REP_SLOT0 => 0,
                REP_SLOT1 => 1,
                _ => 2,
            });
        } else {
            let slot = (usize::BITS - v.leading_zeros()) as usize; // bit_length(v); v==0 → 0
            out.offset_slots.push(slot as u8);
            if slot > 1 {
                bw.write_bits((v & ((1usize << (slot - 1)) - 1)) as u32, (slot - 1) as u32);
            }
            rep.push(use_off);
        }
        // вставляем покрытые позиции
        let end = i + use_len;
        let mut p = i + 1;
        let insert_step_eff = if sparse_mode {
            cfg.insert_step.max(2)
        } else {
            cfg.insert_step
        };
        while p + MIN_MATCH <= n && p < end {
            if (p - i) % insert_step_eff == 0 {
                let hashes = position_hashes(data, p, bits, bits);
                insert_pos_hashed(&mut tables, p, hashes, data);
                if ldm_enabled && hashes.h8 != NO_POSITION_HASH {
                    ldm_insert_hashed(ldm_head, ldm_chain, p, hash8_ldm_value(hashes.word));
                }
            }
            p += 1;
        }
        i = end;
        lit_start = i;
    }
    ldm_probe.maybe_reduce_depth(i, &mut ldm_depth);
    // хвостовые литералы — без токена
    out.literals.extend_from_slice(&data[lit_start..]);
    let (bits_out, bits_count) = bw.finish();
    out.offset_bits = bits_out;
    out.offset_bits_count = bits_count;
    (out, ldm_probe.sparse_prefix)
}

#[inline]
fn read_varint(extra: &[u8], ei: &mut usize) -> Result<u32, String> {
    let mut x = 0u32;
    let mut shift = 0;
    for byte_index in 0..5 {
        if *ei >= extra.len() {
            return Err("HYBR: обрыв extra_lens".into());
        }
        let b = extra[*ei];
        *ei += 1;
        let value = (b & 0x7F) as u32;
        if shift == 28 && (b & 0x80 != 0 || value > 0x0F) {
            return Err("HYBR: переполнение varint".into());
        }
        x |= value << shift;
        if b & 0x80 == 0 {
            return Ok(x);
        }
        if byte_index == 4 {
            return Err("HYBR: слишком длинный varint".into());
        }
        shift += 7;
    }
    Err("HYBR: слишком длинный varint".into())
}

/// Собрать блок обратно из 5 потоков (строго обратен `split`).
/// Собрать данные из потоков, восстанавливая длину из токенов
/// (контейнер не хранит исходную длину блока отдельно от суммы потоков).
pub fn join_auto(s: &SplitStreams) -> Result<Vec<u8>, String> {
    join_inner(s, None, FORMAT_REP_MIN, MAX_BLOCK)
}

/// Вариант декодера с явным верхним пределом итогового блока.
/// Используется контейнерными парсерами, у которых есть собственный бюджет.
/// `version` — версия контейнера: для v2 rep-маркеров нет (легаси).
/// Раунд 58 (19): контейнерный декод с историей (выход начинается с history).
pub(crate) fn join_auto_limited_versioned_history(
    s: &SplitStreams,
    history: &[u8],
    max_output: usize,
    version: u8,
) -> Result<Vec<u8>, String> {
    join_inner_history(s, history, None, version, max_output.min(MAX_BLOCK))
}

/// Контейнерная версия, начиная с которой действуют rep-offsets.
pub(crate) const FORMAT_REP_MIN: u8 = 3;

pub fn join(s: &SplitStreams, orig_len: usize) -> Result<Vec<u8>, String> {
    join_inner(s, Some(orig_len), FORMAT_REP_MIN, orig_len.min(MAX_BLOCK))
}

/// Раунд 58 (18): декодирование с историей — матчи ссылаются на `history`,
/// итог = history + chunk. `orig_len` — полный размер (история + чанк).
pub fn join_with_history(
    s: &SplitStreams,
    history: &[u8],
    orig_len: usize,
) -> Result<Vec<u8>, String> {
    join_inner_history(s, history, Some(orig_len), FORMAT_REP_MIN, orig_len.min(MAX_BLOCK))
}

fn join_inner(
    s: &SplitStreams,
    orig_len: Option<usize>,
    rep_version: u8,
    max_output: usize,
) -> Result<Vec<u8>, String> {
    join_inner_history(s, &[], orig_len, rep_version, max_output)
}

fn join_inner_history(
    s: &SplitStreams,
    history: &[u8],
    orig_len: Option<usize>,
    rep_version: u8,
    max_output: usize,
) -> Result<Vec<u8>, String> {
    if orig_len.is_some_and(|len| len > max_output) {
        return Err("HYBR: ожидаемый блок слишком велик".into());
    }
    let mut out = Vec::new();
    if !history.is_empty() {
        out.extend_from_slice(history);
    }
    out.try_reserve(orig_len.unwrap_or(1 << 20).min(1 << 20).min(max_output))
        .map_err(|_| "HYBR: не удалось выделить память для блока")?;
    let mut rep = RepState::default();
    let mut li = 0usize;
    let mut ti = 0usize;
    let mut oi = 0usize;
    let mut ei = 0usize;
    let mut ob = BitReader::new(&s.offset_bits);
    while ti < s.tokens.len() {
        let tok = s.tokens[ti];
        ti += 1;
        let lit_code = (tok >> 4) as usize;
        let match_code = (tok & 0x0F) as usize;
        let mut lit_len = lit_code;
        if lit_code == 15 {
            lit_len = lit_len
                .checked_add(read_varint(&s.extra_lens, &mut ei)? as usize)
                .ok_or("HYBR: длина литералов переполнена")?;
        }
        let lit_end = li
            .checked_add(lit_len)
            .filter(|&end| end <= s.literals.len())
            .ok_or("HYBR: обрыв literals")?;
        let after_literals = out
            .len()
            .checked_add(lit_len)
            .filter(|&len| len <= max_output)
            .ok_or("HYBR: блок слишком велик")?;
        if after_literals > out.capacity() {
            out.try_reserve(lit_len)
                .map_err(|_| "HYBR: не удалось выделить память для блока")?;
        }
        out.extend_from_slice(&s.literals[li..lit_end]);
        li = lit_end;

        let mut m = MIN_MATCH + match_code;
        if match_code == 15 {
            m = m
                .checked_add(read_varint(&s.extra_lens, &mut ei)? as usize)
                .ok_or("HYBR: длина совпадения переполнена")?;
        }
        if oi >= s.offset_slots.len() {
            return Err("HYBR: обрыв offset_slots".into());
        }
        let slot = s.offset_slots[oi] as u32;
        oi += 1;
        // Раунд 58 (11): rep-offsets для v3+
        let offset: usize;
        if rep_version >= FORMAT_REP_MIN && slot >= 253 {
            let idx = (255 - slot) as usize;
            let ro = rep.mtf[idx];
            if ro == 0 {
                return Err("HYBR: rep-offset не инициализирован".into());
            }
            offset = ro;
            rep.move_to_front(idx);
        } else {
        if slot > MAX_OFFSET_SLOT {
            return Err(format!(
                "HYBR: offset slot {slot} превышает допустимый предел"
            ));
        }
        let v = if slot == 0 {
            0
        } else {
            (1u64 << (slot - 1)) | ob.read_bits(slot - 1)? as u64
        };
        let offset_value = v.checked_add(1).ok_or("HYBR: offset переполнен")?;
        offset =
            usize::try_from(offset_value).map_err(|_| "HYBR: offset вне адресного пространства")?;
        if offset > MAX_WINDOW || offset > out.len() {
            return Err("HYBR: offset за пределами данных".into());
        }
        if rep_version >= FORMAT_REP_MIN {
            rep.push(offset);
        }
        } // конец ветки не-rep
        let after_match = out
            .len()
            .checked_add(m)
            .filter(|&len| len <= max_output)
            .ok_or("HYBR: блок слишком велик")?;
        if after_match > out.capacity() {
            out.try_reserve(m)
                .map_err(|_| "HYBR: не удалось выделить память для блока")?;
        }
        for _ in 0..m {
            let b = out[out.len() - offset];
            out.push(b);
        }
    }
    // хвостовые литералы
    let tail_len = s
        .literals
        .len()
        .checked_sub(li)
        .ok_or("HYBR: некорректная позиция literals")?;
    let final_len = out
        .len()
        .checked_add(tail_len)
        .filter(|&len| len <= max_output)
        .ok_or("HYBR: блок слишком велик")?;
    if final_len > out.capacity() {
        out.try_reserve(tail_len)
            .map_err(|_| "HYBR: не удалось выделить память для блока")?;
    }
    out.extend_from_slice(&s.literals[li..]);
    if let Some(orig) = orig_len {
        if out.len() != orig {
            return Err(format!("HYBR: длина {} ≠ {}", out.len(), orig));
        }
    }
    if oi != s.offset_slots.len() || ei != s.extra_lens.len() {
        return Err("HYBR: потоки не совпали по длине".into());
    }
    if ob.remaining_bits() > 7 {
        return Err("HYBR: offset_bits не исчерпан".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Раунд 58 (18): история предыдущего чанка — матчи через шов, история
    /// не дублируется в потоках.
    #[test]
    fn history_start_matches_across_boundary() {
        let block: Vec<u8> = (0..8192u32).map(|i| (i as u8).wrapping_mul(7)).collect();
        let mut data = Vec::new();
        for _ in 0..4 {
            data.extend_from_slice(&block); // история 32 КиБ
        }
        let start = data.len();
        let chunk_tail: Vec<u8> = (0..4096u32).map(|i| (i as u8) ^ 0x5A).collect();
        data.extend_from_slice(&block); // точный повтор у шва
        data.extend_from_slice(&chunk_tail);
        let n = data.len();

        let mut ws = LzWorkspace::new();
        let s = split_into_history(&data, start, 9, &mut ws);
        // полный буфер декодируется обратно (с историей)
        let joined = join_with_history(&s, &data[..start], n).unwrap();
        assert_eq!(&joined[..], &data[..], "roundtrip combined");
        assert_eq!(&joined[start..], &data[start..], "chunk-часть совпадает");

        // база: тот же chunk без истории (самостоятельный парсинг)
        let mut chunk = data[start..].to_vec();
        let mut ws2 = LzWorkspace::new();
        let s0 = split_into(&chunk, 9, &mut ws2);
        std::mem::take(&mut chunk);
        assert!(
            s.literals.len() <= s0.literals.len() / 2,
            "с историей литералов вдвое меньше: {} vs {}",
            s.literals.len(),
            s0.literals.len()
        );
    }

    #[test]
    fn bucket_table_index_matches_modulo_for_all_table_counts() {
        for table_count in 1..=8 {
            for bucket in 0..257 {
                assert_eq!(
                    bucket_table_index(bucket, table_count),
                    bucket % table_count,
                    "bucket={bucket}, table_count={table_count}"
                );
            }
        }
    }

    #[test]
    fn four_way_hash_sets_preserve_non_mru_match_candidates() {
        let mut data = vec![b'!'; 40];
        data[0..8].copy_from_slice(b"ABCDxxxx");
        data[8..12].copy_from_slice(b"EFGH");
        data[16..20].copy_from_slice(b"IJKL");
        data[24..28].copy_from_slice(b"MNOP");
        data[32..40].copy_from_slice(b"ABCDyyyy");
        let hashes = PositionHashes {
            word: 0,
            h4: 0,
            h8: NO_POSITION_HASH,
        };

        let mut four_way = vec![TablePair::new(1, SET_ASSOC_WAYS)];
        for pos in [0, 8, 16, 24] {
            insert_pos_hashed(&mut four_way, pos, hashes, &data);
        }
        assert_eq!(
            find_match(&four_way, &data, 32, hashes, 4, usize::MAX, 8, true, true, true),
            (32, 4),
            "the useful older candidate should survive three hash collisions"
        );

        let mut direct_mapped = vec![TablePair::new(1, 1)];
        for pos in [0, 8, 16, 24] {
            insert_pos_hashed(&mut direct_mapped, pos, hashes, &data);
        }
        assert_eq!(
            find_match(&direct_mapped, &data, 32, hashes, 4, usize::MAX, 8, true, true, true),
            (0, 0),
            "single-slot table is expected to have evicted the match"
        );
    }

    #[test]
    fn position_hashes_are_16_bytes() {
        assert_eq!(std::mem::size_of::<PositionHashes>(), 16);
    }

    #[test]
    fn position_hashes_match_individual_reference_hashes() {
        let data: Vec<u8> = (0..37).map(|i| (i * 29) as u8).collect();
        for pos in 0..=data.len() - MIN_MATCH {
            let hashes = position_hashes(&data, pos, 18, 18);
            let h4 = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
            let expected_h4 = (h4.wrapping_mul(2654435761) >> (32 - 18)) as u32;
            assert_eq!(hashes.h4, expected_h4);

            if pos + 8 <= data.len() {
                let word8 = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
                let expected_h8 =
                    (word8.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - 18)) as u32;
                let expected_ldm = (word8.wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
                    >> (64 - LDM_BITS)) as usize;
                assert_eq!(hashes.word, word8);
                assert_eq!(hashes.h8, expected_h8);
                assert_eq!(hash8_ldm_value(hashes.word), expected_ldm);
            } else {
                assert_eq!(hashes.h8, NO_POSITION_HASH);
                assert_eq!(hashes.word, 0);
            }
        }
    }

    fn synthetic_code(len: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(len);
        let mut seed = 0xA5A5_1234u64;
        let mut rnd = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        while v.len() < len {
            match rnd() % 8 {
                0 | 1 => v.extend_from_slice(&[0xE8, 0, 0, 0, 0]),
                2 => v.extend_from_slice(&[0xE9, 0, 0, 0, 0]),
                _ => v.extend_from_slice(&(rnd() as u32).to_le_bytes()),
            }
        }
        v.truncate(len);
        v
    }

    fn synthetic_pcm(len: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(len * 2);
        let mut seed = 0x1234_5678u64;
        let mut rnd = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        for i in 0..len {
            let t = i as f64;
            let wave = ((t * 0.01).sin() * 8000.0) + ((t * 0.001).sin() * 16000.0);
            let s = wave as i16 + (rnd() % 128) as i16 - 64;
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    #[test]
    fn roundtrip_various() {
        let cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"hello hybr hello hybr hello hybr".to_vec(),
            vec![0u8; 1 << 20],
            (0..256u32)
                .cycle()
                .take(700_000)
                .flat_map(|b| b.to_le_bytes())
                .collect(),
            synthetic_code(4 << 20),
            synthetic_pcm(1 << 20),
        ];
        for data in &cases {
            let s = split(data, 5);
            let out = join(&s, data.len()).unwrap();
            assert_eq!(&out, data, "len {}", data.len());
        }
    }

    #[test]
    fn long_distance_match() {
        // копия блока из начала в конец — далеко за пределами одного бакета
        let part = synthetic_code(512 * 1024);
        let mut data = part.clone();
        data.extend_from_slice(&[0xAB; 300 * 1024]);
        data.extend_from_slice(&part);
        let s = split(&data, 9);
        let out = join(&s, data.len()).unwrap();
        assert_eq!(out, data);
        // совпадение через 300К должно быть найдено
        assert!(s.tokens.len() > 0);
        let max_slot = *s.offset_slots.iter().max().unwrap();
        assert!(
            max_slot as u32 >= 20,
            "должен найтись дальний офсет, slot={max_slot}"
        );
    }

    #[test]
    fn streams_separated() {
        let data = b"abcabcabcXXXXXabcabcabc";
        let s = split(data, 9);
        assert!(!s.tokens.is_empty(), "должны найтись совпадения");
        assert_eq!(s.offset_slots.len(), s.tokens.len());
        let out = join(&s, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn malformed_offset_slot_is_rejected_without_shift_panic() {
        let streams = SplitStreams {
            tokens: vec![0x0F],
            offset_slots: vec![65],
            extra_lens: vec![0],
            ..SplitStreams::default()
        };
        assert!(join_auto(&streams).is_err());
    }

    #[test]
    fn extra_length_varint_rejects_overflow_and_accepts_u32_max() {
        let mut pos = 0;
        assert!(read_varint(&[0xFF, 0xFF, 0xFF, 0xFF, 0x7F], &mut pos).is_err());

        let mut pos = 0;
        assert_eq!(
            read_varint(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F], &mut pos).unwrap(),
            u32::MAX
        );
    }

    #[test]
    fn level_roundtrips() {
        let data = synthetic_code(2 << 20);
        for lv in [1u32, 2, 5, 6, 9] {
            let s = split(&data, lv);
            let out = join(&s, data.len()).unwrap();
            assert_eq!(out, data, "уровень {lv}");
        }
    }

    #[test]
    fn l9_adapts_search_for_sparse_prefix_but_keeps_dense_matches() {
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        let noise: Vec<u8> = (0..320 * 1024)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (seed >> 32) as u8
            })
            .collect();

        let parse_greedy = |data: &[u8]| {
            let cfg = hybr_level_cfg(9);
            let mut ws = LzWorkspace::new();
            ws.reset_for(
                data.len().div_ceil(BUCKET_SIZE),
                cfg.bits,
                cfg.max_tables,
                data.len(),
                cfg.ldm_chains,
            );
            split_greedy_core(data, 0, cfg, &mut ws)
        };

        let (sparse, sparse_prefix) = parse_greedy(&noise);
        assert!(
            sparse_prefix,
            "LDM должен перейти на глубину L1 при <2% совпадений"
        );
        assert_eq!(join(&sparse, noise.len()).unwrap(), noise);

        let dense_data = vec![0x5A; 320 * 1024];
        let (dense, sparse_prefix) = parse_greedy(&dense_data);
        assert!(!sparse_prefix, "плотные повторы должны сохранить LDM-поиск");
        assert_eq!(join(&dense, dense_data.len()).unwrap(), dense_data);
    }

    /// Дальнее совпадение сквозь шум: копия блока через 9 МиБ случайных
    /// данных. Однослотовые таблицы вытесняются шумом (λ ≈ 4 попаданий
    /// на слот) — цепи LDM на L9 сохраняют ВСЕ позиции с данным хешем.
    #[test]
    fn far_repeat_through_noise() {
        let mut rnd: u64 = 0x1234_5678;
        let mut next = move || -> u8 {
            rnd = rnd
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (rnd >> 33) as u8
        };
        let r1: Vec<u8> = (0..64 * 1024).map(|_| next()).collect();
        let noise: Vec<u8> = (0..9 * 1024 * 1024).map(|_| next()).collect();
        let mut data = r1.clone();
        data.extend_from_slice(&noise);
        data.extend_from_slice(&r1); // повтор на ~9.06 МиБ (slot 24)
        let s5 = split(&data, 5);
        let s9 = split(&data, 9);
        let max_slot5 = *s5.offset_slots.iter().max().unwrap_or(&0);
        let max_slot9 = *s9.offset_slots.iter().max().unwrap_or(&0);
        let s2 = split(&data, 2);
        let max_slot2 = *s2.offset_slots.iter().max().unwrap_or(&0);
        assert_eq!(join(&s9, data.len()).unwrap(), data, "раундтрип L9");
        assert!(
            max_slot9 as u32 >= 24,
            "L9 должен найти дальний повтор, slot={max_slot9}"
        );
        // Раунд 58 (3): после тег-фильтра/спарс-режима L5 тоже добирает дальние
        // повторы сквозь шум — требуем от L9 неухудшения относительно L5 и
        // строгого превосходства над однотабличным L2.
        assert!(
            max_slot9 >= max_slot5,
            "L9 не хуже L5 (L5={max_slot5})"
        );
        assert!(
            max_slot9 > max_slot2,
            "L9 лучше однотабличного L2 (L2={max_slot2})"
        );
    }

    /// Плотность уровней: L9 не хуже L5, L5 не хуже L1
    /// (сравнение размера rANS-потоков + offset_bits).
    #[test]
    fn level_density_monotonic() {
        // текстоподобные данные: слова из словаря — таблицы L1 (2^16)
        // коллидируют, ленивость и 2^18 L9 дают лучшие матчи
        let mut rnd: u64 = 0x9E37_79B9;
        let mut next = move || -> u8 {
            rnd = rnd
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (rnd >> 33) as u8
        };
        let mut dict: Vec<Vec<u8>> = Vec::new();
        for _ in 0..256 {
            let wl = 4 + ((next() as usize) % 13);
            dict.push((0..wl).map(|_| next()).collect());
        }
        let mut data = Vec::new();
        while data.len() < 2 << 20 {
            let idx = (next() as usize) % 256;
            data.extend_from_slice(&dict[idx]);
        }
        let size = |lv: u32| -> usize {
            let s = split(&data, lv);
            let mut total = 0usize;
            for (p, order1) in [
                (s.literals.clone(), true),
                (s.tokens.clone(), false),
                (s.offset_slots.clone(), false),
                (s.extra_lens.clone(), false),
                (s.offset_bits.clone(), false),
            ] {
                if p.is_empty() {
                    continue;
                }
                let enc = crate::rans::encode(&p, order1);
                total += enc.len().min(p.len());
            }
            total
        };
        let s1 = size(1);
        let s5 = size(5);
        let s9 = size(9);
        assert!(s9 <= s5 && s5 <= s1, "L1={s1} L5={s5} L9={s9}");
    }

    #[test]
    fn corrupt_rejected() {
        let data = synthetic_code(1 << 20);
        let mut s = split(&data, 5);
        s.tokens.push(0xFF);
        assert!(join(&s, data.len()).is_err());
        let s2 = split(&data, 5);
        let mut s3 = s2.clone();
        s3.offset_bits.clear();
        s3.offset_bits_count = 100;
        assert!(join(&s3, data.len()).is_err());
    }
}

#[cfg(test)]
mod opt_price_tests {
    use super::*;
    use crate::rans;

    fn coded_total(s: &SplitStreams) -> usize {
        let l1 = if s.literals.is_empty() {
            0
        } else {
            rans::encode(&s.literals, true).len().min(s.literals.len())
        };
        let o0 = |d: &[u8]| {
            if d.is_empty() {
                0
            } else {
                rans::encode(d, false).len().min(d.len())
            }
        };
        l1
            + o0(&s.tokens)
            + o0(&s.offset_slots)
            + o0(&s.extra_lens)
            + o0(&s.offset_bits)
    }

    #[test]
    fn range_relaxer_matches_naive_length_relaxations() {
        const N: usize = 2048;
        const INF: i64 = i64::MAX / 4;
        let mut cost = vec![INF; N + 1];
        let mut reference_cost = vec![INF; N + 1];
        let mut choice = vec![0u32; N + 1];
        let mut reference_choice = vec![0u32; N + 1];
        cost[0] = 0;
        reference_cost[0] = 0;

        let mut pending = [
            vec![None; OPT_LEN_RANGES[0].0 + 1],
            vec![None; OPT_LEN_RANGES[1].0 + 1],
            vec![None; OPT_LEN_RANGES[2].0 + 1],
        ];
        let mut expirations: Vec<Vec<(usize, u64)>> =
            (0..OPT_RANGE_EXPIRY_RING).map(|_| Vec::new()).collect();
        let mut active =
            vec![ActiveOptRange::default(); OPT_RANGE_SLOT_RING * OPT_LEN_RANGES.len()];
        let mut heap = OptRangeHeap::with_capacity(OPT_RANGE_HEAP_REBUILD_LIMIT);
        let mut generation = 0u64;
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 32) as usize
        };

        for i in 0..=N {
            apply_opt_range_updates(
                i,
                &mut cost,
                &mut choice,
                &mut pending,
                &mut expirations,
                &mut active,
                &mut heap,
                &mut generation,
            );
            assert_eq!(cost[i], reference_cost[i], "cost at {i}");
            assert_eq!(choice[i], reference_choice[i], "choice at {i}");
            if i == N {
                break;
            }

            let literal_cost = (next() % 8) as i64;
            if cost[i] + literal_cost < cost[i + 1] {
                cost[i + 1] = cost[i] + literal_cost;
                choice[i + 1] = 0;
            }
            if reference_cost[i] + literal_cost < reference_cost[i + 1] {
                reference_cost[i + 1] = reference_cost[i] + literal_cost;
                reference_choice[i + 1] = 0;
            }

            let match_len = (next() % 301).min(N - i);
            if match_len < MIN_MATCH {
                continue;
            }
            let base = cost[i] + (next() % 8) as i64;
            let extra_avg = (next() % 8) as u32;
            relax_opt_lengths(
                &mut cost,
                &mut choice,
                &mut pending,
                i,
                match_len,
                base,
                extra_avg,
            );

            let lim = match_len.min(MIN_MATCH + OPT_LEN_WINDOW);
            for len in MIN_MATCH..=lim {
                let to = i + len;
                let candidate_cost = base + opt_len_extra(len, extra_avg);
                if candidate_cost < reference_cost[to] {
                    reference_cost[to] = candidate_cost;
                    reference_choice[to] = len as u32;
                }
            }
            if match_len > lim {
                let candidate_cost = base + opt_len_extra(match_len, extra_avg);
                let to = i + match_len;
                if candidate_cost < cost[to] {
                    cost[to] = candidate_cost;
                    choice[to] = match_len as u32;
                }
                if candidate_cost < reference_cost[to] {
                    reference_cost[to] = candidate_cost;
                    reference_choice[to] = match_len as u32;
                }
            }
        }
    }

    #[test]
    fn greedy_with_under_ten_percent_gain_skips_dp() {
        // Раунд 58 (7): порог 3% → 10% — на реальных медиа DP при
        // greedy-выигрыше 3.5–5% давал ~0.3% ценой полного второго прохода.
        assert!(greedy_gain_below_dp_threshold(1_000, 901));
        assert!(!greedy_gain_below_dp_threshold(1_000, 900));

        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        let data: Vec<u8> = (0..32 * 1024)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (seed >> 32) as u8
            })
            .collect();
        let cfg = hybr_level_cfg(9);
        let mut ws = LzWorkspace::new();
        ws.reset_for(
            data.len().div_ceil(BUCKET_SIZE),
            cfg.bits,
            cfg.max_tables,
            data.len(),
            cfg.ldm_chains,
        );
        let (greedy, sparse_prefix) = split_greedy_core(&data, 0, cfg, &mut ws);
        assert!(!sparse_prefix, "this case must exercise the 10% gate, not sparse-prefix");
        assert!(greedy_gain_below_dp_threshold(
            data.len(),
            super::coded_total(&greedy),
        ));

        let mut timing = LzSplitTiming::default();
        let parsed = {
            let mut profile = Some(&mut timing);
            split_optimal(&data, 0, cfg, &mut ws, &mut profile)
        };
        assert_eq!(timing.dp_ns, 0, "DP should not run");
        assert_eq!(timing.prices_ns, 0, "price tables should not be built");
        assert_eq!(timing.dp_trials, 0);
        assert!(timing.score_ns > 0, "greedy cost must be measured");
        assert_eq!(join(&parsed, data.len()).unwrap(), data);
    }

    #[test]
    fn profiled_optimal_records_subphases() {
        let data = vec![0xA5; 32 * 1024];
        let mut ws = LzWorkspace::new();
        let mut timing = LzSplitTiming::default();
        {
            let mut profile = Some(&mut timing);
            let _ = split_optimal(&data, 0, L9, &mut ws, &mut profile);
        }
        assert!(timing.greedy_ns > 0);
        assert!(timing.prices_ns > 0);
        assert!(timing.dp_ns > 0);
        assert!(timing.score_ns > 0);
        assert_eq!(timing.dp_trials, 1);
        assert!(timing.dp_wins <= timing.dp_trials);
    }

    #[test]
    fn opt_parse_beats_or_matches_greedy_on_mixed() {
        let mut data = Vec::new();
        for i in 0..200_000u32 {
            data.extend_from_slice(
                format!("строка данных {} с повторяющимся текстом\n", i % 1000).as_bytes(),
            );
        }
        for i in 0..500_000 {
            data.push((i as u64).wrapping_mul(0x9E37_79B9).to_le_bytes()[0]);
        }
        std::env::remove_var("AURA_NO_OPT");
        let a = split(&data, 9);
        std::env::set_var("AURA_NO_OPT", "1");
        let b = split(&data, 9);
        std::env::remove_var("AURA_NO_OPT");
        let ca = coded_total(&a);
        let cb = coded_total(&b);
        eprintln!(
            "opt coded={} (tok={} lit={}) vs gre coded={} (tok={} lit={})",
            ca,
            a.tokens.len(),
            a.literals.len(),
            cb,
            b.tokens.len(),
            b.literals.len()
        );
        assert!(
            ca <= cb + cb / 200,
            "DP не должен проигрывать жадному больше 0.5%: {ca} vs {cb}"
        );
        assert_eq!(join(&a, data.len()).unwrap(), data);
        assert_eq!(join(&b, data.len()).unwrap(), data);
    }
}
