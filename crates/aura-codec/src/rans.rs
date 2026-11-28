//! 4-way interleaved rANS (этап 03) — энтропийное кодирование потоков
//! Split-LZ вместо zstd (схема ryg_rans, 32-битные состояния).
//!
//! Поток делится на N ≤ 4 чередующиеся подпоследовательности (round-robin
//! по позиции), каждая кодируется своим автоматом. Литeралы — Order-1:
//! 16 контекстов по `prev >> 4` (prev — предыдущий байт ВНУТРИ
//! подпоследовательности; начальный контекст подпотока передаётся явно).
//! tokens / offset_slots / extra_lens — Order-0.
//! Декодирование подпотоков параллельно на пуле потоков.
//!
//! Инварианты (проверены численно, схема ryg):
//! * энкодер ренормализует ДО put, порог x_max = ((L>>S)<<8)·freq;
//! * декодер ренормализует ПОСЛЕ шага, while x < L — число потреблённых
//!   байт в точности равно числу эмиссий энкодера для того же перехода;
//! * состояние всегда в [L, 2^31), переполнений нет.
//!
//! Раскладка payload'а (little-endian):
//! ```text
//! u8 mode (0 = Order-0, 1 = Order-1), u8 n_streams (0 = пустой вход)
//! таблицы частот: Order-0 — 256 × u16; Order-1 — 16 × 256 × u16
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
/// Число чередующихся потоков.
pub const N: usize = 4;
/// Порог параллельного декодирования (байты выхода).
const PARALLEL_THRESHOLD: usize = 1024 * 1024;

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

/// Кодировать поток. order1: Order-1 (16 контекстов) или Order-0.
pub fn encode(data: &[u8], order1: bool) -> Vec<u8> {
    if data.is_empty() {
        return vec![if order1 { 1 } else { 0 }, 0];
    }
    let n_streams = N.min(data.len());

    // 1) частоты по всему потоку (правило контекста совпадает с подпотоками:
    //    в полном потоке prev = data[i-N], в подпотоке sub[k-1] — тот же байт)
    let (tables, table_bytes) = if order1 {
        let mut counts = vec![[0u32; 256]; 16];
        for (i, &b) in data.iter().enumerate() {
            let ctx = if i >= N {
                (data[i - N] >> 4) as usize
            } else {
                0
            };
            counts[ctx][b as usize] += 1;
        }
        let tables: Vec<Table> = counts.iter().map(Table::from_counts).collect();
        let mut tb = Vec::with_capacity(16 * 512);
        for t in &tables {
            tb.extend_from_slice(&t.serialize());
        }
        (tables, tb)
    } else {
        let mut counts = [0u32; 256];
        for &b in data {
            counts[b as usize] += 1;
        }
        let t = Table::from_counts(&counts);
        let tb = t.serialize();
        (vec![t], tb)
    };

    // 2) подпотоки: обратный обход, свои состояния
    let mut out = Vec::with_capacity(2 + table_bytes.len() + data.len() / 2 + 64);
    out.push(if order1 { 1 } else { 0 });
    out.push(n_streams as u8);
    out.extend_from_slice(&table_bytes);

    // начальные контексты (Order-1): для подпотока j ≥ N prev = data[j-N]
    if order1 {
        for j in 0..n_streams {
            out.push(if j >= N { data[j - N] >> 4 } else { 0 });
        }
    }

    let mut states: Vec<u32> = Vec::with_capacity(n_streams);
    let mut parts: Vec<Vec<u8>> = Vec::with_capacity(n_streams);
    for j in 0..n_streams {
        let sub: Vec<u8> = data[j..].iter().step_by(N).copied().collect();
        let init_ctx = if order1 && j >= N {
            (data[j - N] >> 4) as usize
        } else {
            0
        };
        // эмиссии собираются в хронологическом порядке; раскладка вперёд —
        // обратная (ryg пишет в убывающий указатель)
        let mut emitted: Vec<u8> = Vec::with_capacity(sub.len() / 2 + 8);
        let mut x = L;
        for k in (0..sub.len()).rev() {
            let b = sub[k] as usize;
            let (f, c) = if order1 {
                let ctx = if k > 0 {
                    (sub[k - 1] >> 4) as usize
                } else {
                    init_ctx
                };
                (tables[ctx].freq[b], tables[ctx].cum[b])
            } else {
                (tables[0].freq[b], tables[0].cum[b])
            };
            // renorm ДО put: while x ≥ (L>>S)<<8 · f
            let x_max = X_MAX_BASE * f;
            while x >= x_max {
                emitted.push((x & 0xFF) as u8);
                x >>= 8;
            }
            x = ((x / f) << S) + (x % f) + c;
        }
        // раскладка вперёд = обратный порядок эмиссий (состояние идёт
        // отдельным полем в заголовке payload'а)
        emitted.reverse();
        states.push(x);
        parts.push(emitted);
    }
    for st in &states {
        out.extend_from_slice(&st.to_le_bytes());
    }
    for p in &parts {
        out.extend_from_slice(&(p.len() as u32).to_le_bytes());
    }
    for p in &parts {
        out.extend_from_slice(p);
    }
    out
}

// ---------------------------------------------------------------------
// Декодирование (параллельное по подпотокам)
// ---------------------------------------------------------------------

fn decode_substream(
    tables: &[Table],
    state: u32,
    payload: &[u8],
    orig_len_sub: usize,
    init_ctx: u8,
    order1: bool,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    out.try_reserve_exact(orig_len_sub)
        .map_err(|_| "rANS: не удалось выделить память для подпотока")?;
    let mut x = state;
    let mut pos = 0usize;
    let mut ctx = init_ctx as usize;
    for _ in 0..orig_len_sub {
        // renorm ПОСЛЕ шага — но перед первым шагом состояние ≥ L гарантировано
        // (энкодер put всегда даёт x ≥ L); ryg: renorm внутри advance после шага
        // — здесь: peek → step → renorm
        let cum = (x & MASK) as usize;
        let sym = tables[if order1 { ctx } else { 0 }]
            .lookup
            .get(cum)
            .copied()
            .ok_or("rANS: кумулятив вне таблицы")?;
        let t = &tables[if order1 { ctx } else { 0 }];
        let f = t.freq[sym as usize];
        let c = t.cum[sym as usize];
        x = f * (x >> S) + (cum as u32 - c);
        // renorm
        while x < L {
            if pos >= payload.len() {
                return Err("rANS: обрыв подпотока".into());
            }
            x = (x << 8) | payload[pos] as u32;
            pos += 1;
        }
        out.push(sym);
        if order1 {
            ctx = (sym >> 4) as usize;
        }
    }
    if pos != payload.len() {
        return Err("rANS: подпоток не исчерпан".into());
    }
    Ok(out)
}

/// Декодировать payload, созданный `encode`. orig_len — длина исходного
/// потока (берётся из контейнера). Подпотоки декодируются параллельно.
pub fn decode(payload: &[u8], orig_len: usize) -> Result<Vec<u8>, String> {
    if orig_len > MAX_DECODE_LEN {
        return Err(format!(
            "rANS: длина потока {orig_len} превышает лимит {MAX_DECODE_LEN}"
        ));
    }
    if payload.len() < 2 {
        return Err("rANS: обрыв заголовка".into());
    }
    let order1 = match payload[0] {
        0 => false,
        1 => true,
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
    let n_tables = if order1 { 16 } else { 1 };
    let mut pos = 2usize;
    let tables = Table::deserialize(&payload[pos..], n_tables)?;
    pos += n_tables * 512;
    let mut init_ctx = vec![0u8; n_streams];
    if order1 {
        let ctx_end = pos
            .checked_add(n_streams)
            .ok_or_else(|| "rANS: переполнение контекстов".to_string())?;
        if ctx_end > payload.len() {
            return Err("rANS: обрыв контекстов".into());
        }
        init_ctx.copy_from_slice(&payload[pos..ctx_end]);
        if init_ctx.iter().any(|&ctx| ctx >= 16) {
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
    // число символов подпотока j; n_streams <= orig_len гарантировано выше.
    let sub_len = |j: usize| (orig_len - j).div_ceil(n_streams);

    // подпотоки → декодирование (параллельно на больших объёмах)
    let mut parts: Vec<Option<Vec<u8>>> = (0..n_streams).map(|_| None).collect();
    let big = orig_len >= PARALLEL_THRESHOLD;
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for j in 0..n_streams {
            let pay = stream_payloads[j];
            if big {
                let tables = &tables;
                let st = states[j];
                let sub_n = sub_len(j);
                let init = init_ctx[j];
                handles
                    .push(s.spawn(move || decode_substream(tables, st, pay, sub_n, init, order1)));
            } else {
                parts[j] = Some(decode_substream(
                    &tables,
                    states[j],
                    pay,
                    sub_len(j),
                    init_ctx[j],
                    order1,
                )?);
            }
        }
        for (j, h) in handles.into_iter().enumerate() {
            parts[j] = Some(
                h.join()
                    .map_err(|_| "rANS: поток декодирования прерван")??,
            );
        }
        Ok::<(), String>(())
    })?;

    // интерливинг: out[j + N*k] = sub_j[k]
    let mut out = Vec::new();
    out.try_reserve_exact(orig_len)
        .map_err(|_| "rANS: не удалось выделить память для результата")?;
    out.resize(orig_len, 0);
    for j in 0..n_streams {
        let part = parts[j].take().ok_or("rANS: подпоток потерян")?;
        if part.len() != sub_len(j) {
            return Err(format!(
                "rANS: подпоток {j}: длина {} ≠ {}",
                part.len(),
                sub_len(j)
            ));
        }
        for (k, &b) in part.iter().enumerate() {
            out[j + N * k] = b;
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

    #[test]
    fn invalid_order1_initial_context_is_rejected() {
        let mut payload = encode(b"a", true);
        payload[2 + 16 * 512] = 16;
        assert!(decode(&payload, 1).is_err());
    }

    #[test]
    fn malformed_mode_and_empty_payload_are_rejected() {
        let mut payload = encode(b"a", false);
        payload[0] = 2;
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
