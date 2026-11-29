//! 4-way interleaved rANS (этап 03) — энтропийное кодирование потоков
//! Split-LZ вместо zstd (схема ryg_rans, 32-битные состояния).
//!
//! Order-0 и legacy Order-1 (mode 0/1) делят поток round-robin; mode 1
//! сохраняется для чтения существующих блоков. Новый Order-1 (mode 2)
//! делит поток на N ≤ 4 непрерывных четверти и использует 64 контекста
//! `prev >> 2` с явным граничным контекстом каждой четверти.
//! tokens / offset_slots / extra_lens — Order-0.
//! Декодирование чередует состояния подпотоков в одном цикле без создания
//! OS-потоков на каждый HYBR-блок.
//!
//! Инварианты (проверены численно, схема ryg):
//! * энкодер ренормализует ДО put, порог x_max = ((L>>S)<<8)·freq;
//! * декодер ренормализует ПОСЛЕ шага, while x < L — число потреблённых
//!   байт в точности равно числу эмиссий энкодера для того же перехода;
//! * состояние всегда в [L, 2^31), переполнений нет.
//!
//! Раскладка payload'а (little-endian):
//! ```text
//! u8 mode (0 = Order-0 round-robin; 1 = legacy Order-1 round-robin;
//!         2 = Order-1 6-bit context / contiguous quarters),
//! u8 n_streams (0 = пустой вход)
//! таблицы частот: mode 0 — 256 × u16; mode 1 — 16 × 256 × u16;
//! mode 2 — 64 × 256 × u16
//! Order-1: n_streams × u8 начальный контекст
//! n_streams × u32 состояние (LE)      // после put, до эмиссий
//! n_streams × u32 длина подпотока (байт)
//! подпотоки подряд (= reverse(эмиссий) каждого)
//! ```

pub const RANS_SCALE_BITS: u32 = 12;
const S: u32 = RANS_SCALE_BITS;
const M: u32 = 1 << S;
const MASK: u32 = M - 1;
const L: u32 = 1 << 23;
const X_MAX_BASE: u32 = (L >> S) << 8; // 2^19; порог = X_MAX_BASE * freq
/// Максимальный декодируемый поток совпадает с лимитом блока HYBR.
const MAX_DECODE_LEN: usize = 1024 * 1024 * 1024;
/// Число независимых состояний rANS.
pub const N: usize = 4;
/// Число контекстов нового Order-1 режима (prev >> 2).
pub const ORDER1_CONTEXT_COUNT: usize = 64;
const LEGACY_CONTEXT_COUNT: usize = 16;
const MODE_ORDER0: u8 = 0;
const MODE_ORDER1_LEGACY: u8 = 1;
const MODE_ORDER1_6BIT: u8 = 2;
const LEGACY_CONTEXT_SHIFT: u32 = 4;
const CONTEXT_SHIFT: u32 = 2;
const ORDER1_LEGACY_HEADER_LEN: usize = 2 + LEGACY_CONTEXT_COUNT * 512 + 9 * N;
const ORDER1_6BIT_HEADER_LEN: usize = 2 + ORDER1_CONTEXT_COUNT * 512 + 9 * N;

// ---------------------------------------------------------------------
// Таблицы частот
// ---------------------------------------------------------------------

pub struct Table {
    freq: Vec<u32>,
    cum: Vec<u32>,
    /// M-байтная таблица «кумулятив → символ».
    lookup: Vec<u8>,
}

impl Table {
    fn from_counts(counts: &[u32; 256]) -> Table {
        let total: u64 = counts.iter().map(|&c| c as u64).sum();
        let mut freq = vec![0u32; 256];
        if total == 0 {
            freq[0] = M;
        } else {
            let mut sum: u64 = 0;
            for s in 0..256 {
                if counts[s] > 0 {
                    let f = ((counts[s] as u64 * M as u64 + total / 2) / total).clamp(1, M as u64)
                        as u32;
                    freq[s] = f;
                    sum += f as u64;
                }
            }
            let mut delta = M as i64 - sum as i64;
            let mut order: Vec<usize> = (0..256).filter(|&s| freq[s] > 0).collect();
            order.sort_by_key(|&s| std::cmp::Reverse(freq[s]));
            if delta < 0 {
                for &s in &order {
                    if delta == 0 {
                        break;
                    }
                    let cut = ((-delta) as u32).min(freq[s] - 1);
                    freq[s] -= cut;
                    delta += cut as i64;
                }
            } else if delta > 0 {
                for &s in &order {
                    if delta == 0 {
                        break;
                    }
                    let add = (delta as u32).min(M - freq[s]);
                    freq[s] += add;
                    delta -= add as i64;
                }
            }
            debug_assert_eq!(delta, 0);
        }
        let mut cum = vec![0u32; 257];
        for s in 0..256 {
            cum[s + 1] = cum[s] + freq[s];
            debug_assert!(cum[s + 1] <= M);
        }
        let mut lookup = vec![0u8; M as usize];
        for s in (0..256).rev() {
            for c in cum[s]..cum[s + 1] {
                lookup[c as usize] = s as u8;
            }
        }
        Table { freq, cum, lookup }
    }

    fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(512);
        for s in 0..256 {
            out.extend_from_slice(&(self.freq[s] as u16).to_le_bytes());
        }
        out
    }

    fn deserialize(payload: &[u8], n_tables: usize) -> Result<Vec<Table>, String> {
        let need = n_tables * 512;
        if payload.len() < need {
            return Err("rANS: обрыв таблицы".into());
        }
        let mut tables = Vec::with_capacity(n_tables);
        for t in 0..n_tables {
            let mut freq = vec![0u32; 256];
            let mut sum: u32 = 0;
            for s in 0..256 {
                let off = t * 512 + s * 2;
                freq[s] = u16::from_le_bytes([payload[off], payload[off + 1]]) as u32;
                sum += freq[s];
            }
            if sum != M {
                return Err(format!("rANS: сумма частот {} ≠ {}", sum, M));
            }
            let mut cum = vec![0u32; 257];
            for s in 0..256 {
                cum[s + 1] = cum[s] + freq[s];
            }
            let mut lookup = vec![0u8; M as usize];
            for s in (0..256).rev() {
                for c in cum[s]..cum[s + 1] {
                    lookup[c as usize] = s as u8;
                }
            }
            tables.push(Table { freq, cum, lookup });
        }
        Ok(tables)
    }
}

// ---------------------------------------------------------------------
// Кодирование (обратный обход символов, подпотоки последовательно)
// ---------------------------------------------------------------------

fn contiguous_substream_range(total: usize, streams: usize, lane: usize) -> (usize, usize) {
    let base = total / streams;
    let extra = total % streams;
    let len = base + usize::from(lane < extra);
    let start = lane * base + lane.min(extra);
    (start, len)
}

fn encoder_mode(data_len: usize, order1: bool) -> u8 {
    if !order1 {
        MODE_ORDER0
    } else if data_len > ORDER1_6BIT_HEADER_LEN {
        MODE_ORDER1_6BIT
    } else {
        MODE_ORDER1_LEGACY
    }
}

/// Быстрая нижняя граница payload. Если исходный поток не длиннее заголовка,
/// rANS физически не может уменьшить его, поэтому вызывающим кодерам/оценщикам
/// не нужно строить частотные таблицы.
pub fn can_compress(data_len: usize, order1: bool) -> bool {
    if data_len == 0 {
        return false;
    }
    let mode = encoder_mode(data_len, order1);
    let n_streams = N.min(data_len);
    let table_count = match mode {
        MODE_ORDER0 => 1,
        MODE_ORDER1_LEGACY => LEGACY_CONTEXT_COUNT,
        MODE_ORDER1_6BIT => ORDER1_CONTEXT_COUNT,
        _ => unreachable!(),
    };
    let context_bytes = if mode == MODE_ORDER0 { 0 } else { n_streams };
    let minimum_payload = if n_streams == N && mode == MODE_ORDER1_LEGACY {
        ORDER1_LEGACY_HEADER_LEN
    } else if n_streams == N && mode == MODE_ORDER1_6BIT {
        ORDER1_6BIT_HEADER_LEN
    } else {
        2 + table_count * 512 + context_bytes + n_streams * 8
    };
    data_len > minimum_payload
}

/// Кодировать поток. Order-1 использует legacy mode 1 на коротких потоках
/// (16 контекстов, round-robin), а mode 2 на крупных (64 контекста и
/// непрерывные четверти). Order-0 остаётся в mode 0.
pub fn encode(data: &[u8], order1: bool) -> Vec<u8> {
    let mode = encoder_mode(data.len(), order1);
    if data.is_empty() {
        return vec![mode, 0];
    }
    let n_streams = N.min(data.len());
    let context_shift = match mode {
        MODE_ORDER0 => None,
        MODE_ORDER1_LEGACY => Some(LEGACY_CONTEXT_SHIFT),
        MODE_ORDER1_6BIT => Some(CONTEXT_SHIFT),
        _ => unreachable!(),
    };
    let contiguous = mode == MODE_ORDER1_6BIT;
    let table_count = match mode {
        MODE_ORDER0 => 1,
        MODE_ORDER1_LEGACY => LEGACY_CONTEXT_COUNT,
        MODE_ORDER1_6BIT => ORDER1_CONTEXT_COUNT,
        _ => unreachable!(),
    };

    // Частотные модели используют ровно ту зависимость, которую читает
    // соответствующий lane: i-N для legacy round-robin, i-1 для новых
    // непрерывных четвертей.
    let mut counts = vec![[0u32; 256]; table_count];
    for (i, &byte) in data.iter().enumerate() {
        let context = match mode {
            MODE_ORDER0 => 0,
            MODE_ORDER1_LEGACY if i >= N => (data[i - N] >> LEGACY_CONTEXT_SHIFT) as usize,
            MODE_ORDER1_LEGACY => 0,
            MODE_ORDER1_6BIT if i > 0 => (data[i - 1] >> CONTEXT_SHIFT) as usize,
            MODE_ORDER1_6BIT => 0,
            _ => unreachable!(),
        };
        counts[context][byte as usize] += 1;
    }
    let tables: Vec<Table> = counts.iter().map(Table::from_counts).collect();
    let mut table_bytes = Vec::with_capacity(table_count * 512);
    for table in &tables {
        table_bytes.extend_from_slice(&table.serialize());
    }

    let mut starts = Vec::with_capacity(n_streams);
    let mut sub_lens = Vec::with_capacity(n_streams);
    for lane in 0..n_streams {
        if contiguous {
            let (start, len) = contiguous_substream_range(data.len(), n_streams, lane);
            starts.push(start);
            sub_lens.push(len);
        } else {
            starts.push(lane);
            sub_lens.push((data.len() - lane).div_ceil(n_streams));
        }
    }

    let mut out = Vec::with_capacity(2 + table_bytes.len() + data.len() / 2 + 64);
    out.push(mode);
    out.push(n_streams as u8);
    out.extend_from_slice(&table_bytes);

    let mut initial_contexts = Vec::with_capacity(n_streams);
    if let Some(shift) = context_shift {
        for &start in &starts {
            let context = if contiguous && start > 0 {
                data[start - 1] >> shift
            } else {
                0
            };
            initial_contexts.push(context);
            out.push(context);
        }
    }

    let mut states: Vec<u32> = Vec::with_capacity(n_streams);
    let mut parts: Vec<Vec<u8>> = Vec::with_capacity(n_streams);
    for lane in 0..n_streams {
        let mut emitted: Vec<u8> = Vec::with_capacity(sub_lens[lane] / 2 + 8);
        let mut state = L;
        for k in (0..sub_lens[lane]).rev() {
            let index = if contiguous {
                starts[lane] + k
            } else {
                lane + N * k
            };
            let symbol = data[index] as usize;
            let table_index = if let Some(shift) = context_shift {
                let context = if k == 0 {
                    initial_contexts[lane]
                } else {
                    let previous = if contiguous { index - 1 } else { index - N };
                    data[previous] >> shift
                };
                context as usize
            } else {
                0
            };
            let frequency = tables[table_index].freq[symbol];
            let cumulative = tables[table_index].cum[symbol];
            // renorm ДО put: while x ≥ (L>>S)<<8 · freq
            let x_max = X_MAX_BASE * frequency;
            while state >= x_max {
                emitted.push((state & 0xFF) as u8);
                state >>= 8;
            }
            state = ((state / frequency) << S) + (state % frequency) + cumulative;
        }
        // Раскладка вперёд — обратный порядок эмиссий (ryg пишет вниз).
        emitted.reverse();
        states.push(state);
        parts.push(emitted);
    }
    for state in &states {
        out.extend_from_slice(&state.to_le_bytes());
    }
    for part in &parts {
        out.extend_from_slice(&(part.len() as u32).to_le_bytes());
    }
    for part in &parts {
        out.extend_from_slice(part);
    }
    out
}

// ---------------------------------------------------------------------
// Декодирование (4 interleaved states в одном потоке выполнения)
// ---------------------------------------------------------------------

#[inline(always)]
fn decode_symbol_step(
    tables: &[Table],
    state: &mut u32,
    payload: &[u8],
    payload_pos: &mut usize,
    context: &mut usize,
    context_shift: Option<u32>,
) -> Result<u8, String> {
    // peek → advance → renorm; для четырёх состояний шаги интерливятся
    // вызывающим циклом, чтобы CPU мог перекрывать независимые зависимости.
    let cum = (*state & MASK) as usize;
    let table = &tables[if context_shift.is_some() { *context } else { 0 }];
    let sym = table
        .lookup
        .get(cum)
        .copied()
        .ok_or("rANS: кумулятив вне таблицы")?;
    let frequency = table.freq[sym as usize];
    let cumulative = table.cum[sym as usize];
    let mut next_state = frequency * (*state >> S) + (cum as u32 - cumulative);
    while next_state < L {
        let byte = payload
            .get(*payload_pos)
            .copied()
            .ok_or("rANS: обрыв подпотока")?;
        next_state = (next_state << 8) | byte as u32;
        *payload_pos += 1;
    }
    *state = next_state;
    if let Some(shift) = context_shift {
        *context = (sym >> shift) as usize;
    }
    Ok(sym)
}

/// Декодировать payload, созданный `encode`. orig_len — длина исходного
/// потока (берётся из контейнера). Подпотоки читаются interleaved, без spawn.
pub fn decode(payload: &[u8], orig_len: usize) -> Result<Vec<u8>, String> {
    if orig_len > MAX_DECODE_LEN {
        return Err(format!(
            "rANS: длина потока {orig_len} превышает лимит {MAX_DECODE_LEN}"
        ));
    }
    if payload.len() < 2 {
        return Err("rANS: обрыв заголовка".into());
    }
    let (context_shift, n_tables, contiguous) = match payload[0] {
        MODE_ORDER0 => (None, 1usize, false),
        MODE_ORDER1_LEGACY => (Some(LEGACY_CONTEXT_SHIFT), 16usize, false),
        MODE_ORDER1_6BIT => (Some(CONTEXT_SHIFT), ORDER1_CONTEXT_COUNT, true),
        mode => return Err(format!("rANS: неизвестный режим {mode}")),
    };
    let n_streams = payload[1] as usize;
    if orig_len == 0 {
        if n_streams == 0 && payload.len() == 2 {
            return Ok(Vec::new());
        }
        return Err("rANS: пустой поток с не-пустым payload".into());
    }
    if n_streams == 0 || n_streams > N || n_streams > orig_len {
        return Err(format!(
            "rANS: некорректное число потоков {n_streams} для длины {orig_len}"
        ));
    }
    let mut pos = 2usize;
    let tables = Table::deserialize(&payload[pos..], n_tables)?;
    pos += n_tables * 512;
    let mut init_ctx = vec![0u8; n_streams];
    if context_shift.is_some() {
        let ctx_end = pos
            .checked_add(n_streams)
            .ok_or_else(|| "rANS: переполнение контекстов".to_string())?;
        if ctx_end > payload.len() {
            return Err("rANS: обрыв контекстов".into());
        }
        init_ctx.copy_from_slice(&payload[pos..ctx_end]);
        if init_ctx.iter().any(|&ctx| ctx as usize >= n_tables) {
            return Err("rANS: начальный контекст вне таблиц".into());
        }
        pos = ctx_end;
    }
    let state_bytes = n_streams
        .checked_mul(8)
        .ok_or_else(|| "rANS: переполнение состояний".to_string())?;
    let states_end = pos
        .checked_add(state_bytes)
        .ok_or_else(|| "rANS: переполнение состояний".to_string())?;
    if states_end > payload.len() {
        return Err("rANS: обрыв состояний".into());
    }
    let mut states = Vec::with_capacity(n_streams);
    let mut lens = Vec::with_capacity(n_streams);
    for j in 0..n_streams {
        let state_start = pos + j * 4;
        let state = u32::from_le_bytes(payload[state_start..state_start + 4].try_into().unwrap());
        if !(L..(1 << 31)).contains(&state) {
            return Err(format!("rANS: недопустимое начальное состояние {state}"));
        }
        states.push(state);

        let len_start = pos + n_streams * 4 + j * 4;
        lens.push(u32::from_le_bytes(
            payload[len_start..len_start + 4].try_into().unwrap(),
        ));
    }
    pos = states_end;
    let total_comp = lens.iter().try_fold(0usize, |sum, &len| {
        let len = usize::try_from(len)
            .map_err(|_| "rANS: длина подпотока не помещается в адресное пространство")?;
        sum.checked_add(len)
            .ok_or("rANS: переполнение длин подпотоков")
    })?;
    if pos.checked_add(total_comp) != Some(payload.len()) {
        return Err("rANS: длина подпотоков не сходится".into());
    }
    let mut stream_payloads = Vec::with_capacity(n_streams);
    let mut off = pos;
    for &len in &lens {
        let len = usize::try_from(len)
            .map_err(|_| "rANS: длина подпотока не помещается в адресное пространство")?;
        let end = off
            .checked_add(len)
            .filter(|&end| end <= payload.len())
            .ok_or("rANS: длина подпотока вне payload")?;
        stream_payloads.push(&payload[off..end]);
        off = end;
    }
    // Legacy modes 0/1 round-robin; mode 2 хранит непрерывные четверти.
    let mut lane_starts = Vec::with_capacity(n_streams);
    let mut sub_lens = Vec::with_capacity(n_streams);
    for lane in 0..n_streams {
        if contiguous {
            let (start, len) = contiguous_substream_range(orig_len, n_streams, lane);
            lane_starts.push(start);
            sub_lens.push(len);
        } else {
            lane_starts.push(lane);
            sub_lens.push((orig_len - lane).div_ceil(n_streams));
        }
    }
    let max_sub_len = sub_lens.iter().copied().max().unwrap_or(0);

    // Каждая позиция результата заполняется прямо из соответствующего
    // состояния; не создаём 4 промежуточных Vec и не запускаем OS-потоки.
    let mut out = Vec::new();
    out.try_reserve_exact(orig_len)
        .map_err(|_| "rANS: не удалось выделить память для результата")?;
    out.resize(orig_len, 0);
    let mut payload_positions = vec![0usize; n_streams];
    let mut contexts: Vec<usize> = init_ctx.iter().map(|&ctx| ctx as usize).collect();

    // Макрос явно разворачивает до четырёх независимых шагов на один round.
    // Это оставляет четыре state-dependency chains доступными для ILP.
    macro_rules! decode_lane {
        ($lane:expr, $round:expr) => {
            if n_streams > $lane && $round < sub_lens[$lane] {
                let output_index = if contiguous {
                    lane_starts[$lane] + $round
                } else {
                    $lane + N * $round
                };
                out[output_index] = decode_symbol_step(
                    &tables,
                    &mut states[$lane],
                    stream_payloads[$lane],
                    &mut payload_positions[$lane],
                    &mut contexts[$lane],
                    context_shift,
                )?;
            }
        };
    }
    for k in 0..max_sub_len {
        decode_lane!(0, k);
        decode_lane!(1, k);
        decode_lane!(2, k);
        decode_lane!(3, k);
    }

    for j in 0..n_streams {
        if payload_positions[j] != stream_payloads[j].len() {
            return Err("rANS: подпоток не исчерпан".into());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn roundtrip_various() {
        let cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"a".to_vec(),
            b"ab".to_vec(),
            b"abc".to_vec(),
            b"abcabcabcXXXXXabcabcabc".to_vec(),
            vec![0u8; 1 << 20],
            (0..256u32)
                .cycle()
                .take(300_000)
                .flat_map(|b| b.to_le_bytes())
                .collect(),
            synthetic_code(1 << 20),
        ];
        for order1 in [false, true] {
            for data in &cases {
                let payload = encode(data, order1);
                let out = decode(&payload, data.len()).unwrap();
                assert_eq!(&out, data, "order1={} len {}", order1, data.len());
            }
        }
    }

    #[test]
    fn skewed_frequencies() {
        // экстремальные частоты: один символ почти всегда, редкие — 1/4096
        let mut data = vec![7u8; 500_000];
        let mut seed = 99u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 33) as u32
        };
        for i in (0..data.len()).step_by(997) {
            data[i] = (rnd() % 256) as u8;
        }
        for order1 in [false, true] {
            let payload = encode(&data, order1);
            let out = decode(&payload, data.len()).unwrap();
            assert_eq!(out, data);
        }
    }

    #[test]
    fn interleaving_positions() {
        // позиции j + N*k восстанавливаются точно
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        for order1 in [false, true] {
            let payload = encode(&data, order1);
            assert_eq!(decode(&payload, data.len()).unwrap(), data);
        }
    }

    #[test]
    fn malformed_stream_count_larger_than_output_is_rejected() {
        let encoded = encode(&[7], false);
        let table_end = 2 + 512;
        let mut payload = encoded[..table_end].to_vec();
        payload[1] = 4;
        payload.extend_from_slice(&encoded[table_end..table_end + 4]); // stream 0 state
        payload.extend_from_slice(&L.to_le_bytes());
        payload.extend_from_slice(&L.to_le_bytes());
        payload.extend_from_slice(&L.to_le_bytes());
        payload.extend_from_slice(&encoded[table_end + 4..table_end + 8]); // stream 0 len
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&encoded[table_end + 8..]); // stream 0 bytes
        assert!(decode(&payload, 1).is_err());
    }

    fn append_constant_table(payload: &mut Vec<u8>, symbol: u8) {
        for index in 0..256 {
            let frequency = if index == symbol as usize { M as u16 } else { 0 };
            payload.extend_from_slice(&frequency.to_le_bytes());
        }
    }

    fn deterministic_order1_payload(
        mode: u8,
        table_symbols: &[u8],
        initial_contexts: &[u8],
    ) -> Vec<u8> {
        let mut payload = vec![mode, initial_contexts.len() as u8];
        for &symbol in table_symbols {
            append_constant_table(&mut payload, symbol);
        }
        payload.extend_from_slice(initial_contexts);
        for _ in initial_contexts {
            payload.extend_from_slice(&L.to_le_bytes());
        }
        for _ in initial_contexts {
            payload.extend_from_slice(&0u32.to_le_bytes());
        }
        payload
    }

    #[test]
    fn legacy_order1_payload_keeps_round_robin_layout() {
        // Старый mode 1: stream 0 выдаёт два символа, остальные — по одному.
        let mut symbols = vec![0u8; 16];
        symbols[0] = 0x10;
        symbols[1] = 0x11;
        symbols[2] = 0x20;
        symbols[3] = 0x30;
        symbols[4] = 0x40;
        let payload = deterministic_order1_payload(1, &symbols, &[0, 2, 3, 4]);
        assert_eq!(decode(&payload, 5).unwrap(), [0x10, 0x20, 0x30, 0x40, 0x11]);
    }

    #[test]
    fn six_bit_order1_uses_contiguous_quarters_and_boundary_contexts() {
        let mut symbols = vec![0u8; 64];
        symbols[0] = 0x04; // context 0 → 1
        symbols[1] = 0x09; // context 1 → 2
        symbols[2] = 0x0C; // boundary context of lane 1 → 3
        symbols[3] = 0x10; // boundary context of lane 2 → 4
        let payload = deterministic_order1_payload(2, &symbols, &[0, 1, 2, 3]);
        assert_eq!(decode(&payload, 5).unwrap(), [0x04, 0x09, 0x09, 0x0C, 0x10]);

        let encoded_data = vec![b'X'; ORDER1_6BIT_HEADER_LEN + 1];
        let encoded = encode(&encoded_data, true);
        assert_eq!(encoded[0], MODE_ORDER1_6BIT);
        assert_eq!(decode(&encoded, encoded_data.len()).unwrap(), encoded_data);
    }

    #[test]
    fn invalid_order1_initial_context_is_rejected() {
        let data = vec![b'a'; ORDER1_6BIT_HEADER_LEN + 1];
        let mut payload = encode(&data, true);
        payload[2 + ORDER1_CONTEXT_COUNT * 512] = ORDER1_CONTEXT_COUNT as u8;
        assert!(decode(&payload, 1).is_err());
    }

    #[test]
    fn malformed_mode_and_empty_payload_are_rejected() {
        let mut payload = encode(b"a", false);
        payload[0] = 3;
        assert!(decode(&payload, 1).is_err());
        assert!(decode(&[0, 0, 0], 0).is_err());
    }

    #[test]
    fn impossible_output_length_is_rejected_before_allocation() {
        assert!(decode(&[0, 1], MAX_DECODE_LEN + 1).is_err());
    }

    #[test]
    fn corrupt_rejected() {
        let data = synthetic_code(1 << 20);
        let mut payload = encode(&data, false);
        let mid = payload.len() / 2;
        payload[mid] ^= 0xFF;
        // может не детектироваться (байт внутри данных меняет символы,
        // но длина та же) — проверяем что ошибки ловятся на структуре
        let mut p2 = encode(&data, false);
        p2[1] = 9; // n_streams = 9
        assert!(decode(&p2, data.len()).is_err());
        let mut p3 = encode(&data, false);
        p3.truncate(p3.len() / 2);
        assert!(decode(&p3, data.len()).is_err());
    }
}
