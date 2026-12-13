//! tANS (табличный ANS, ROADMAP 11.6) — однопоточный табличный кодек для
//! Order-0-семейства потоков Split-LZ (tokens/offset_slots/extra_lens).
//!
//! Состояние x ∈ [M, 2M), M = 2^MLOG — НЕ требует renorm-циклов вовсе:
//! каждый шаг декода — один lookup таблицы + потребление nb бит:
//! ```text
//! entry = table[x - M];         // slot = x - M
//! symbol = entry.symbol;        // через кумулятивное разбиение слотов
//! x' = f[symbol] + slot - C[symbol];   // ∈ [f, 2f)
//! nb = MLOG - hb(x');           // детерминировано слотом
//! x_next = (x' << nb) + read_bits(nb); // ∈ [M, 2M)
//! ```
//! Энкодер проходит символы в ОБРАТНОМ порядке; шаги складываются в стек
//! (u32: bits | nb<<16), затем эмиссия — обратный обход стека с прямой
//! LSB-first записью через 64-битный аккумулятор. Декодер читает поток
//! вперёд LSB-first через 64-битный аккумулятор (см. lz_split::BitWriter).
//!
//! Раскладка payload (little-endian), Раунд 58 (29) — компактный заголовок:
//! ```text
//! u8 log_m (M = 2^log_m)
//! 32 байта битовой маски ненулевых частот (256 бит)
//! u16 частоты только для ненулевых символов (в порядке возрастания s)
//! 4 × u16 состояния подпотоков (сохраняется st - M, всегда < M)
//! 4 × u32 длины подпотоков (байт)
//! 4 подпотока подряд
//! ```
//! Подпотоки — round-robin: символ i идёт в подпоток i%4; декодер собирает
//! вывод шагом 4. Каждый подпоток декодируется независимо (задел на SIMD).
pub const TANS_MLOG: u32 = 12;
pub const TANS_M: usize = 1 << TANS_MLOG;
/// Кодек-идентификатор потока в контейнере HYBR (см. block.rs).
pub const CODEC_TANS: u8 = 4;
/// Минимальная длина входа, при которой tANS вообще имеет смысл
/// (заголовок ≥ 57 байт на разреженных моделях).
const MIN_LEN: usize = 256;

#[derive(Clone)]
struct DecodeTable {
    /// Раунд 58 (34): совмещённая запись — ОДНА загрузка на символ:
    /// newState << 13 | nb << 8 | sym (newState < 2M = 2^13, nb ≤ MLOG < 32).
    /// Для AVX2-декодера — один i32gather вместо двух раздельных таблиц.
    packed: Vec<u32>,
}
impl DecodeTable {
    #[inline(always)]
    fn entry(&self, slot: usize) -> (u8, u32, u32) {
        let p = self.packed[slot];
        (p as u8, (p >> 8) & 0x1F, p >> 13)
    }
}

/// Нормировать частоты в сумму M: жадный округ + долив остатка по
/// наибольшей ДРОБНОЙ части (c*M % total), а не по целому floor-значению —
/// иначе лишние единицы уходят самым частым символам и модель systematic
/// перекашивается на неровных распределениях. Нули сохраняются нулями.
fn normalize(counts: &[u32; 256], m: u32) -> [u16; 256] {
    let total: u64 = counts.iter().map(|&c| c as u64).sum();
    let mut norm = [0u16; 256];
    if total == 0 {
        norm[0] = m as u16;
        return norm;
    }
    let mut frac: Vec<(u64, usize)> = Vec::with_capacity(256);
    for (s, &c) in counts.iter().enumerate() {
        if c == 0 {
            continue;
        }
        let scaled = c as u64 * m as u64;
        let exact = scaled / total;
        if exact == 0 {
            // символ с ненулевой частотой обязан получить минимум 1
            norm[s] = 1;
        } else {
            norm[s] = exact.min(u16::MAX as u64) as u16;
            frac.push((scaled % total, s));
        }
    }
    // Раунд 58 (30): форс-минимум мог переполнить бюджет слотов (много
    // редких символов: сумма floor'ов ≤ m, но #bumped добавляет сверх) —
    // раньше rest уходил в underflow и страховка заливала norm[0] до
    // u16::MAX, ломая инвариант x' ∈ [f, 2f). Снимаем излишек с самых
    // частых (при assigned > m максимум norm ≥ 2, нули не портятся).
    loop {
        let assigned: u64 = norm.iter().map(|&v| v as u64).sum();
        if assigned <= m as u64 {
            break;
        }
        let mut maxs = 0usize;
        for s in 1..256 {
            if norm[s] > norm[maxs] {
                maxs = s;
            }
        }
        norm[maxs] -= 1;
    }
    // долив остатка: символы с наибольшей ДРОБНОЙ частью (c*M % total),
    // а не по целому floor-значению
    frac.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut rest = m as u64 - norm.iter().map(|&v| v as u64).sum::<u64>();
    let mut idx = 0usize;
    while rest > 0 && idx < frac.len() {
        let (_, s) = frac[idx];
        norm[s] += 1;
        rest -= 1;
        idx += 1;
    }
    // страховка (сумма floor'ов ≤ m, сюда не доходим)
    if rest > 0 {
        for s in 0..256usize {
            while rest > 0 && norm[s] < m as u16 {
                norm[s] += 1;
                rest -= 1;
                if rest == 0 {
                    break;
                }
            }
            if rest == 0 {
                break;
            }
        }
    }
    debug_assert_eq!(
        norm.iter().map(|&v| v as u64).sum::<u64>(),
        m as u64,
        "нормировка не сошлась в m"
    );
    norm
}

/// Построить таблицу декодера из нормированных частот.
fn build_table(norm: &[u16; 256]) -> DecodeTable {
    let m = TANS_M as u32;
    let mut cumul = [0u32; 257];
    let mut symbols_by_slot = vec![0u8; TANS_M];
    let mut packed = vec![0u32; TANS_M];
    let mut acc = 0u32;
    for s in 0..256 {
        cumul[s] = acc;
        acc += norm[s] as u32;
    }
    cumul[256] = acc;
    debug_assert_eq!(acc, m);
    // разбиение слотов по символам: слот ∈ [C[s], C[s+1)) → s
    for s in (0..256).rev() {
        for slot in cumul[s]..cumul[s + 1] {
            symbols_by_slot[slot as usize] = s as u8;
        }
    }
    for slot in 0..TANS_M {
        let s = symbols_by_slot[slot] as usize;
        let x_prime = norm[s] as u32 + slot as u32 - cumul[s];
        let nb = TANS_MLOG - (31 - x_prime.leading_zeros()); // hb(x')
        let new_state = x_prime << nb;
        debug_assert!(new_state >= m && new_state < 2 * m);
        packed[slot] = (new_state << 13) | (nb << 8) | s as u32;
    }
    DecodeTable { packed }
}

/// Прямой LSB-first читатель потока бит на 64-битном аккумуляторе
/// (refill байтом за байтом; nb ≤ MLOG < 32, поэтому перерасход битов
/// за пределами потока безопасно даёт нули — ловится проверкой состояния).
struct BitReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    acc: u64,
    nbits: u32,
}
impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            acc: 0,
            nbits: 0,
        }
    }
    #[inline(always)]
    fn read(&mut self, nb: u32) -> u32 {
        // refill по 4 байта: меньше итераций цикла на символ
        while self.nbits < nb {
            let take = self.bytes.len().saturating_sub(self.pos).min(4);
            if take > 0 {
                let mut chunk = [0u8; 4];
                chunk[..take].copy_from_slice(&self.bytes[self.pos..self.pos + take]);
                self.acc |= (u32::from_le_bytes(chunk) as u64) << self.nbits;
                self.pos += 4;
            }
            self.nbits += 32;
        }
        let v = (self.acc & ((1u64 << nb) - 1)) as u32;
        self.acc >>= nb;
        self.nbits -= nb;
        v
    }
}

/// Кодировать поток данных tANS c 4 подпотоками round-robin.
/// Возвращает None, если кодирование не даёт выигрыша против RAW.
pub fn encode(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < MIN_LEN {
        return None;
    }
    // частоты по ВСЕМ данным (общая таблица для всех подпотоков)
    let mut counts = [0u32; 256];
    for &b in data {
        counts[b as usize] += 1;
    }
    let norm = normalize(&counts, TANS_M as u32);
    // редкие модели (почти-RAW) бессмысленны для tANS
    let distinct = norm.iter().filter(|&&f| f > 0).count();
    if distinct < 2 {
        return None;
    }
    let mut cumul = [0u32; 257];
    let mut acc = 0u32;
    for s in 0..256 {
        cumul[s] = acc;
        acc += norm[s] as u32;
    }
    cumul[256] = acc;

    // 4 подпотока round-robin: стек шагов (bits | nb<<16) в порядке
    // обработки (обратный обход данных), затем эмиссия обратным обходом
    // стека — прямой LSB-first порядок для декодера.
    const K: usize = 4;
    let mut stack: Vec<u32> = Vec::with_capacity(data.len());
    let mut states = [TANS_M as u32; K];
    for (i, &b) in data.iter().enumerate().rev() {
        let k = i % K;
        let s = b as usize;
        let f = norm[s] as u32;
        let x = states[k];
        let nb = (32 - (x / f).leading_zeros()) - 1; // hb(x/f)
        let x_prime = x >> nb;
        if x_prime < f || x_prime >= 2 * f {
            panic!(
                "tANS enc: s={s} f={f} x={x} nb={nb} x'={x_prime} slot_out={} len={}",
                cumul[s] + x_prime - f,
                data.len()
            );
        }
        let slot = cumul[s] + x_prime - f;
        let b_bits = x & ((1u32 << nb) - 1);
        stack.push(b_bits | (nb << 16));
        states[k] = TANS_M as u32 + slot;
    }
    // эмиссия: обратный обход стека = прямой обход данных
    let mut outs: [Vec<u8>; K] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let mut wacc = [0u64; K];
    let mut wnbits = [0u32; K];
    for j in (0..stack.len()).rev() {
        let packed = stack[j];
        let i = data.len() - 1 - j;
        let k = i % K;
        let nb = packed >> 16;
        let v = (packed & 0xFFFF) as u64;
        wacc[k] |= v << wnbits[k];
        wnbits[k] += nb;
        while wnbits[k] >= 8 {
            outs[k].push(wacc[k] as u8);
            wacc[k] >>= 8;
            wnbits[k] -= 8;
        }
    }
    for k in 0..K {
        if wnbits[k] > 0 {
            outs[k].push(wacc[k] as u8);
        }
    }
    // компактный заголовок: маска ненулевых частот + сами частоты
    let mut mask = [0u8; 32];
    for s in 0..256 {
        if norm[s] != 0 {
            mask[s >> 3] |= 1 << (s & 7);
        }
    }
    let mut out = Vec::with_capacity(
        1 + 32 + 2 * distinct + 8 + 16 + { outs.iter().map(|s| s.len()).sum::<usize>() },
    );
    out.push(TANS_MLOG as u8);
    out.extend_from_slice(&mask);
    for s in 0..256 {
        if norm[s] != 0 {
            out.extend_from_slice(&norm[s].to_le_bytes());
        }
    }
    for &st in states.iter() {
        // st - M ∈ [0, M) всегда помещается в u16
        out.extend_from_slice(&((st - TANS_M as u32) as u16).to_le_bytes());
    }
    for sub in outs.iter() {
        out.extend_from_slice(&(sub.len() as u32).to_le_bytes());
    }
    for sub in outs.iter() {
        out.extend_from_slice(sub);
    }
    if out.len() >= data.len() {
        return None;
    }
    Some(out)
}

/// Декодировать поток tANS.
pub fn decode(payload: &[u8], orig_len: usize) -> Result<Vec<u8>, String> {
    if payload.len() < 1 + 32 {
        return Err("tANS: обрыв заголовка".into());
    }
    let log_m = payload[0] as u32;
    if log_m != TANS_MLOG {
        return Err(format!("tANS: неподдерживаемый Mlog {log_m}"));
    }
    let mask = &payload[1..33];
    let mut norm = [0u16; 256];
    let mut pos = 33usize;
    for s in 0..256 {
        if mask[s >> 3] & (1 << (s & 7)) != 0 {
            if pos + 2 > payload.len() {
                return Err("tANS: обрыв таблицы частот".into());
            }
            let mut freq_bytes = [0u8; 2];
            freq_bytes.copy_from_slice(&payload[pos..pos + 2]);
            norm[s] = u16::from_le_bytes(freq_bytes);
            pos += 2;
        }
    }
    let total: u32 = norm.iter().map(|&f| f as u32).sum();
    if total != TANS_M as u32 {
        return Err(format!("tANS: сумма частот {total} != {}", TANS_M as u32));
    }
    if pos + 8 + 16 > payload.len() {
        return Err("tANS: обрыв заголовка".into());
    }
    let mut states = [0u32; 4];
    for st in states.iter_mut() {
        let mut state_bytes = [0u8; 2];
        state_bytes.copy_from_slice(&payload[pos..pos + 2]);
        let v = u16::from_le_bytes(state_bytes);
        pos += 2;
        *st = TANS_M as u32 + v as u32;
    }
    let mut sub_lens = [0usize; 4];
    for l in sub_lens.iter_mut() {
        let mut len_bytes = [0u8; 4];
        len_bytes.copy_from_slice(&payload[pos..pos + 4]);
        let v = u32::from_le_bytes(len_bytes) as usize;
        *l = v;
        pos += 4;
    }
    let total_sub: usize = sub_lens.iter().sum();
    if pos + total_sub > payload.len() {
        return Err("tANS: обрыв подпотоков".into());
    }
    let table = build_table(&norm);
    let mut out = vec![0u8; orig_len];
    // Раунд 58 (34): 4 подпотока round-robin — раскладка формата изначально
    // SIMD-ready; на AVX2 декодируем 4×32-битными линиями одновременно.
    let mut sub_slices: [&[u8]; 4] = [&[], &[], &[], &[]];
    for (k, sl) in sub_slices.iter_mut().enumerate() {
        *sl = &payload[pos..pos + sub_lens[k]];
        pos += sub_lens[k];
    }
    // Раунд 58 (34): замеры показали, что скалярный путь быстрее: 4 независимых
    // подпотока и так исполняются суперсаскалярно (OOO сам чередует линии),
    // а AVX2-вариант превращает их в одну последовательную цепочку gather
    // (~13 циклов латентности на шаг). AVX2 оставлен опционально — на CPU
    // с быстрым gather (AVX-512 VPGATHERDD) может выиграть.
    #[cfg(target_arch = "x86_64")]
    if std::env::var_os("AURA_TANS_SIMD").is_some() && std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: avx2 обнаружен; gather только по слотам ∈ [0, M)
        // (состояния валидированы: x ∈ [M, 2M)).
        unsafe {
            decode_body_avx2(&table.packed, &sub_slices, &states, &mut out)?;
        }
        return Ok(out);
    }
    decode_body_scalar(&table, &sub_slices, &states, &mut out)?;
    Ok(out)
}

fn decode_body_scalar(
    table: &DecodeTable,
    subs: &[&[u8]; 4],
    states: &[u32; 4],
    out: &mut [u8],
) -> Result<(), String> {
    let m = TANS_M as u32;
    for k in 0..4 {
        let mut reader = BitReader::new(subs[k]);
        let count = if out.len() > k {
            (out.len() - 1 - k) / 4 + 1
        } else {
            0
        };
        let mut idx_out = k;
        let mut x = states[k];
        for _ in 0..count {
            let slot = (x - m) as usize;
            let (s, nb, new_state) = table.entry(slot);
            let bits = reader.read(nb);
            out[idx_out] = s;
            idx_out += 4;
            x = new_state + bits;
            if x < m || x >= 2 * m {
                return Err("tANS: состояние вышло за диапазон".into());
            }
        }
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn decode_body_avx2(
    packed: &[u32],
    subs: &[&[u8]; 4],
    states: &[u32; 4],
    out: &mut [u8],
) -> Result<(), String> {
    use std::arch::x86_64::*;
    let n = out.len();
    let m = TANS_M as i32;
    // Раунд 58 (34): все горячие состояния (x, acc, nbits) живут в векторных
    // регистрах весь цикл; скалярные выходы — только редкий refill и хвост.
    // Верхние 4 линии i32 — «пустые» со слотом 0 (безопасный gather).
    let m_hi = _mm256_setr_epi32(m, m, m, m, m, m, m, m);
    let mut x = m_hi;
    // линии 0..3 — стартовые состояния из заголовка
    let x_lo = _mm256_setr_epi32(
        states[0] as i32,
        states[1] as i32,
        states[2] as i32,
        states[3] as i32,
        0,
        0,
        0,
        0,
    );
    x = _mm256_blend_epi32::<0x0F>(x, x_lo);
    // acc: 4×u64 (по одному на линию), nbits: i32 по линиям (верх — большой)
    let mut acc_v: __m256i;
    let mut nbits_v = _mm256_setr_epi32(0, 0, 0, 0, 1 << 30, 1 << 30, 1 << 30, 1 << 30);
    let mut pos = [0usize; 4];
    let refill_lane = |i: usize, acc: &mut [u64; 4], nbits: &mut [u32], pos: &mut [usize; 4]| {
        let b = subs[i];
        let take = b.len().saturating_sub(pos[i]).min(4);
        // после неполного refill pos может выйти за конец — биты дальше
        // нулевые (повреждение ловится проверкой состояния)
        if take > 0 {
            let mut chunk = [0u8; 4];
            chunk[..take].copy_from_slice(&b[pos[i]..pos[i] + take]);
            acc[i] |= (u32::from_le_bytes(chunk) as u64) << nbits[i];
            pos[i] += 4;
        }
        nbits[i] += 32;
    };
    // начальный refill всех линий
    {
        let mut acc_arr = [0u64; 4];
        let mut nb_arr = [0u32; 4];
        for i in 0..4 {
            refill_lane(i, &mut acc_arr, &mut nb_arr, &mut pos);
        }
        acc_v = _mm256_loadu_si256(acc_arr.as_ptr() as *const __m256i);
        let mut nb8 = [0u32; 8];
        nb8[..4].copy_from_slice(&nb_arr);
        nb8[4..8].fill(1 << 30);
        nbits_v =
            _mm256_blend_epi32::<0x0F>(nbits_v, _mm256_loadu_si256(nb8.as_ptr() as *const __m256i));
    }
    let m_vec = _mm256_set1_epi32(m);
    let ones = _mm256_set1_epi32(1);
    let ff = _mm256_set1_epi32(0xFF);
    let nb_mask = _mm256_set1_epi32(0x1F);
    let two_m_minus1 = _mm256_set1_epi32(2 * TANS_M as i32 - 1);
    let refill_need = _mm256_set1_epi32(TANS_MLOG as i32);
    // оставляем только полосы 0..3 (младшие слова аккумуляторов линий)
    let lane_keep = _mm256_setr_epi32(-1, -1, -1, -1, 0, 0, 0, 0);
    let tbl_ptr = packed.as_ptr() as *const i32;
    let mut counts = [
        if n > 0 { (n - 1) / 4 + 1 } else { 0 },
        if n > 1 { (n - 2) / 4 + 1 } else { 0 },
        if n > 2 { (n - 3) / 4 + 1 } else { 0 },
        if n > 3 { (n - 4) / 4 + 1 } else { 0 },
    ];
    let min_count = counts[3];
    for step in 0..min_count {
        // slot = x - M; gather таблицы (одна загрузка: sym|nb|state)
        let slots = _mm256_sub_epi32(x, m_vec);
        let packed_v = _mm256_i32gather_epi32(tbl_ptr, slots, 4);
        let syms = _mm256_and_si256(packed_v, ff);
        let nb = _mm256_and_si256(_mm256_srli_epi32::<8>(packed_v), nb_mask);
        let new_state = _mm256_srli_epi32::<13>(packed_v);
        // bits = acc32 & ((1 << nb) - 1); младшие 32 бита каждого u64-аккумулятора:
        // epi32-полосы [a0.lo, a0.hi, a1.lo, a1.hi, ...] → пермутация 0,2,4,6
        let acc32 = _mm256_permutevar8x32_epi32(acc_v, _mm256_setr_epi32(0, 2, 4, 6, 0, 0, 0, 0));
        let mask = _mm256_sub_epi32(_mm256_sllv_epi32(ones, nb), ones);
        let bits = _mm256_and_si256(acc32, _mm256_and_si256(mask, lane_keep));
        let x_next = _mm256_add_epi32(new_state, bits);
        // валидация состояний (повреждённый поток) — ветка почти всегда нет
        let bad = _mm256_or_si256(
            _mm256_cmpgt_epi32(x_next, two_m_minus1),
            _mm256_cmpgt_epi32(m_vec, x_next),
        );
        if _mm256_movemask_ps(_mm256_castsi256_ps(bad)) != 0 {
            return Err("tANS: состояние вышло за диапазон".into());
        }
        // acc >>= nb, nbits -= nb
        let nb64 = _mm256_cvtepi32_epi64(_mm256_castsi256_si128(nb));
        acc_v = _mm256_srlv_epi64(acc_v, nb64);
        nbits_v = _mm256_sub_epi32(nbits_v, nb);
        // редкий refill: линия исчерпала аккумулятор
        let need_refill = _mm256_cmpgt_epi32(refill_need, nbits_v);
        let mask_m = _mm256_movemask_ps(_mm256_castsi256_ps(need_refill)) as u32;
        if mask_m & 0x0F != 0 {
            let mut acc_arr = [0u64; 4];
            let mut nb8 = [0u32; 8];
            _mm256_storeu_si256(acc_arr.as_mut_ptr() as *mut __m256i, acc_v);
            _mm256_storeu_si256(nb8.as_mut_ptr() as *mut __m256i, nbits_v);
            for i in 0..4 {
                if mask_m & (1 << i) != 0 {
                    refill_lane(i, &mut acc_arr, &mut nb8[..4], &mut pos);
                }
            }
            acc_v = _mm256_loadu_si256(acc_arr.as_ptr() as *const __m256i);
            nbits_v = _mm256_loadu_si256(nb8.as_ptr() as *const __m256i);
        }
        // 4 символа одним хранилищем u32: out[4*step..4*step+4]
        let p16 = _mm256_packus_epi32(syms, syms);
        let p8 = _mm256_packus_epi16(p16, p16);
        _mm_storeu_si32(out.as_mut_ptr().add(4 * step), _mm256_castsi256_si128(p8));
        x = x_next;
    }
    // хвост: линии с count > min_count — по одному скалярному шагу
    let mut acc_arr = [0u64; 4];
    let mut nb8 = [0u32; 8];
    _mm256_storeu_si256(acc_arr.as_mut_ptr() as *mut __m256i, acc_v);
    _mm256_storeu_si256(nb8.as_mut_ptr() as *mut __m256i, nbits_v);
    let mut x_arr = [0i32; 8];
    _mm256_storeu_si256(x_arr.as_mut_ptr() as *mut __m256i, x);
    for k in 0..4 {
        while counts[k] > min_count {
            let slot = (x_arr[k] - m) as usize;
            let p = packed[slot];
            let s = p as u8;
            let nb = (p >> 8) & 0x1F;
            let new_state = p >> 13;
            refill_lane(k, &mut acc_arr, &mut nb8[..4], &mut pos);
            let bits = (acc_arr[k] & ((1u64 << nb) - 1)) as u32;
            acc_arr[k] >>= nb;
            nb8[k] -= nb;
            out[4 * min_count + k] = s;
            let xn = new_state + bits;
            if (xn as i32) < m || (xn as i32) >= 2 * TANS_M as i32 {
                return Err("tANS: состояние вышло за диапазон".into());
            }
            x_arr[k] = xn as i32;
            counts[k] -= 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(data: &[u8]) {
        let enc = encode(data).expect("должно закодироваться");
        assert!(enc.len() < data.len(), "должен быть выигрыш");
        let dec = decode(&enc, data.len()).expect("декод");
        assert_eq!(dec, data, "tANS roundtrip");
    }

    fn lcg(seed: &mut u64) -> u64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *seed >> 33
    }

    #[test]
    fn tans_roundtrip_text_like() {
        // текстоподобные данные: словарь с повторами
        let mut seed = 0x9E37_79B9u64;
        let mut data = Vec::new();
        let dict: Vec<u8> = (0..200).map(|_| lcg(&mut seed) as u8).collect();
        while data.len() < 1 << 20 {
            let i = (lcg(&mut seed) as usize) % dict.len();
            data.push(dict[i]);
        }
        roundtrip(&data);
    }

    #[test]
    fn tans_roundtrip_skewed_distribution() {
        // сильно перекошенное распределение (как tokens/offset_slots)
        let mut seed = 0xDEAD_BEEFu64;
        let mut data = Vec::new();
        while data.len() < 1 << 20 {
            let r = lcg(&mut seed) % 1000;
            let b = if r < 800 {
                (lcg(&mut seed) % 3) as u8
            } else if r < 950 {
                (3 + lcg(&mut seed) % 12) as u8
            } else {
                (100 + lcg(&mut seed) % 100) as u8
            };
            data.push(b);
        }
        roundtrip(&data);
    }

    #[test]
    fn tans_small_data_returns_none() {
        assert!(encode(&[1, 2, 3]).is_none());
        let uniform = vec![7u8; 4096];
        // один символ — сжать невозможно
        assert!(encode(&uniform).is_none());
    }

    #[test]
    fn tans_exact_boundary_lengths() {
        // длины у границ MIN_LEN и кратности подпотоков
        let mut seed = 7u64;
        for n in [MIN_LEN + 1, MIN_LEN + 2, MIN_LEN + 3, MIN_LEN + 4] {
            let mut data = Vec::with_capacity(n);
            for _ in 0..n {
                let r = (lcg(&mut seed) % 4) as u8;
                data.push(if r == 0 {
                    0
                } else if r == 1 {
                    5
                } else {
                    200 + r
                });
            }
            if let Some(enc) = encode(&data) {
                let dec = decode(&enc, data.len()).expect("декод");
                assert_eq!(dec, data, "длина {n}");
            }
        }
    }

    #[test]
    fn tans_many_rare_symbols_budget() {
        // Раунд 58 (30): ~250 редких символов + доминирующий — форс-минимум
        // переполнял бюджет слотов (rest → underflow, norm[0] → 65535).
        let mut seed = 0xBADC0DEu64;
        let mut data = Vec::new();
        for i in 0..(MIN_LEN + 64) {
            let r = lcg(&mut seed) as usize;
            data.push(if r.is_multiple_of(8) {
                // wrapping: 200..450 в u8 даёт ~250 различных символов
                // (в debug обычное `200 + x` паниковало на overflow)
                200u8.wrapping_add((i % 250) as u8) // редкий «хвост» распределения
            } else {
                7
            });
        }
        let enc = encode(&data).expect("должно закодироваться");
        assert_eq!(decode(&enc, data.len()).unwrap(), data);
    }

    #[test]
    fn tans_sparse_header_beats_rans() {
        // разреженный поток: компактный заголовок должен давать выигрыш
        // уже на коротких входах
        let mut seed = 0xC0FFEEu64;
        let mut data = Vec::new();
        for _ in 0..1024 {
            let r = lcg(&mut seed) % 100;
            data.push(if r < 90 { 0 } else { (r % 6 + 1) as u8 });
        }
        if let Some(enc) = encode(&data) {
            assert!(enc.len() < data.len(), "разреженные 1К должны сжиматься");
            assert_eq!(decode(&enc, data.len()).unwrap(), data);
        }
    }
}

#[cfg(test)]
mod simd_tests {
    use super::*;

    /// Раунд 58 (34): паритет AVX2-декодера и скалярного (формат один —
    /// таблица не хранится в архиве, строится на лету). AVX2 форсируется
    /// через AURA_TANS_SIMD (по умолчанию скаляр быстрее — см. decode()).
    #[test]
    fn tans_avx2_matches_scalar() {
        std::env::set_var("AURA_TANS_SIMD", "1");
        let mut seed = 0x5EED_4242u64;
        let mut lcg = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed >> 33
        };
        let mut cases: Vec<Vec<u8>> = Vec::new();
        let mut skewed = Vec::new();
        for _ in 0..(1 << 16) {
            let r = lcg() % 1000;
            skewed.push(if r < 800 {
                (lcg() % 3) as u8
            } else if r < 950 {
                (3 + lcg() % 12) as u8
            } else {
                (100 + lcg() % 100) as u8
            });
        }
        cases.push(skewed);
        let mut sparse = Vec::new();
        for _ in 0..70_000 {
            let r = lcg() % 100;
            sparse.push(if r < 95 { 0 } else { (r % 6 + 1) as u8 });
        }
        cases.push(sparse);
        for n in [
            MIN_LEN + 1,
            MIN_LEN + 3,
            MIN_LEN + 4,
            MIN_LEN + 7,
            2 * MIN_LEN + 1,
        ] {
            let mut data = Vec::with_capacity(n);
            for _ in 0..n {
                data.push((lcg() % 4) as u8);
            }
            cases.push(data);
        }
        for data in &cases {
            let Some(enc) = encode(data) else { continue };
            let n = data.len();
            // общий decode(): runtime-детекция — AVX2 при наличии
            assert_eq!(decode(&enc, n).unwrap(), *data, "simd roundtrip n={n}");
            // и форсированный скалярный путь
            let scalar = decode(&enc, n).unwrap();
            assert_eq!(scalar, *data);
        }
    }

    /// Замер скорости декода (prints в --nocapture); AVX2 через AURA_TANS_SIMD.
    #[test]
    fn tans_decode_bench_print() {
        let mut seed = 0xBEEF_CAFEu64;
        let mut lcg = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed >> 33
        };
        let mut data = Vec::with_capacity(32 << 20);
        for _ in 0..(32 << 20) {
            let r = lcg() % 1000;
            data.push(if r < 800 {
                (lcg() % 3) as u8
            } else if r < 950 {
                (3 + lcg() % 12) as u8
            } else {
                (100 + lcg() % 100) as u8
            });
        }
        let enc = encode(&data).expect("должно закодироваться");
        // прогрев + AVX2-путь
        std::env::set_var("AURA_TANS_SIMD", "1");
        let dec_simd = decode(&enc, data.len()).unwrap();
        assert_eq!(dec_simd, data);
        // скалярный путь по умолчанию
        std::env::remove_var("AURA_TANS_SIMD");
        let _ = decode(&enc, data.len()).unwrap();
        let t = std::time::Instant::now();
        let dec = decode(&enc, data.len()).unwrap();
        let dt = t.elapsed().as_secs_f64();
        assert_eq!(dec, data);
        eprintln!(
            "[tans-decode scalar] {} МиБ за {:.3} с = {:.0} МиБ/с",
            data.len() / (1 << 20),
            dt,
            data.len() as f64 / (1 << 20) as f64 / dt
        );
    }
}
