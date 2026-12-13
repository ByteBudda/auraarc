//! Reed-Solomon FEC (этап 07.2): побайтовая коррекция ошибок для защиты
//! от битых секторов.
//!
//! Систематический код: данные нарезаются на `k` шардов равной длины
//! (последний дополняется нулями; длина шарда возвращается кодеком),
//! для них вычисляется `m` шардов чётности. До `m` потерянных шардов
//! (данных или чётности) восстанавливаются на декодере.
//!
//! Матрица — Vandermonde (k+m)×k над GF(2^8) (полином 0x11D), верхняя
//! часть приведена Гауссом к единичной (стиль Backblaze/JavaReedSolomon):
//! любые k строк матрицы линейно независимы ⇒ восстановление при любых
//! ≤ m потерях.
//!
//! Контейнерная интеграция (HYSD) — отдельный шаг этапа 07.

/// Максимум шардов всего (k + m ≤ 255 — предел GF(2^8)).
pub const MAX_SHARDS: usize = 255;
/// Верхняя граница памяти одной операции FEC decode/encode.
const MAX_FEC_BUFFER_BYTES: usize = 1024 * 1024 * 1024;

fn allocate_zeroed(len: usize, what: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    out.try_reserve_exact(len)
        .map_err(|_| format!("fec: не удалось выделить память для {what}"))?;
    out.resize(len, 0);
    Ok(out)
}

fn try_clone_bytes(bytes: &[u8], what: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    out.try_reserve_exact(bytes.len())
        .map_err(|_| format!("fec: не удалось выделить память для {what}"))?;
    out.extend_from_slice(bytes);
    Ok(out)
}

// ---------------------------------------------------------------------
// GF(2^8), полином x^8 + x^4 + x^3 + x^2 + 1 (0x11D)
// ---------------------------------------------------------------------

struct Gf {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Gf {
    const fn new() -> Self {
        // exp/log строим в const fn (циклы в const разрешены с 1.46)
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u16 = 1;
        let mut i = 0;
        while i < 255 {
            exp[i] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11D;
            }
            i += 1;
        }
        let mut j = 255;
        while j < 512 {
            exp[j] = exp[j - 255];
            j += 1;
        }
        Self { exp, log }
    }

    #[inline]
    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            0
        } else {
            self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize]
        }
    }

    #[inline]
    fn div(&self, a: u8, b: u8) -> u8 {
        debug_assert!(b != 0);
        if a == 0 {
            0
        } else {
            self.exp[(self.log[a as usize] as usize + 255 - self.log[b as usize] as usize) % 255]
        }
    }

    #[inline]
    fn inv(&self, a: u8) -> u8 {
        debug_assert!(a != 0);
        self.exp[255 - self.log[a as usize] as usize]
    }
}

static GF: Gf = Gf::new();

// ---------------------------------------------------------------------
// Матрицы над GF(2^8)
// ---------------------------------------------------------------------

/// Плотная матрица rows×cols.
struct Matrix {
    rows: usize,
    cols: usize,
    data: Vec<u8>,
}

impl Matrix {
    fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            data: vec![0; rows * cols],
        }
    }

    #[inline]
    fn at(&self, r: usize, c: usize) -> u8 {
        self.data[r * self.cols + c]
    }

    #[inline]
    fn set(&mut self, r: usize, c: usize, v: u8) {
        self.data[r * self.cols + c] = v;
    }

    /// Единичная матрица.
    fn identity(n: usize) -> Self {
        let mut m = Self::new(n, n);
        for i in 0..n {
            m.set(i, i, 1);
        }
        m
    }

    /// Инвертирование Гауссом-Жорданом (побитовые операции над GF(2^8)).
    /// None — матрица вырождена (на корректных входах не бывает:
    /// квадратные подматрицы Cauchy-системы невырождены).
    fn invert(&self) -> Option<Matrix> {
        let n = self.rows;
        debug_assert_eq!(n, self.cols);
        let mut a = self.data.clone();
        let mut inv = Matrix::identity(n).data;
        let get = |m: &[u8], r: usize, c: usize| m[r * n + c];
        let set = |m: &mut [u8], r: usize, c: usize, v: u8| m[r * n + c] = v;
        for col in 0..n {
            // поиск ненулевого ведущего элемента
            let mut pivot = None;
            for r in col..n {
                if get(&a, r, col) != 0 {
                    pivot = Some(r);
                    break;
                }
            }
            let p = pivot?;
            // своп строк целиком
            let mut tmp_a = Vec::with_capacity(n);
            let mut tmp_i = Vec::with_capacity(n);
            for c in 0..n {
                tmp_a.push(get(&a, p, c));
                tmp_i.push(get(&inv, p, c));
            }
            for c in 0..n {
                let v = get(&a, col, c);
                set(&mut a, p, c, v);
                let v2 = get(&inv, col, c);
                set(&mut inv, p, c, v2);
            }
            for c in 0..n {
                set(&mut a, col, c, tmp_a[c]);
                set(&mut inv, col, c, tmp_i[c]);
            }
            let pivot_val = get(&a, col, col);
            let scale = GF.inv(pivot_val);
            for c in 0..n {
                let v = GF.mul(get(&a, col, c), scale);
                set(&mut a, col, c, v);
                let v2 = GF.mul(get(&inv, col, c), scale);
                set(&mut inv, col, c, v2);
            }
            for r in 0..n {
                if r == col {
                    continue;
                }
                let factor = get(&a, r, col);
                if factor == 0 {
                    continue;
                }
                for c in 0..n {
                    let v = get(&a, r, c) ^ GF.mul(factor, get(&a, col, c));
                    set(&mut a, r, c, v);
                    let v2 = get(&inv, r, c) ^ GF.mul(factor, get(&inv, col, c));
                    set(&mut inv, r, c, v2);
                }
            }
        }
        Some(Matrix {
            rows: n,
            cols: n,
            data: inv,
        })
    }
}

/// Матрица кодирования: единичная k×k сверху + Cauchy m×k снизу.
/// Cauchy-матрица C[i][j] = 1/(x_i ⊕ y_j), x_i и y_j — попарно различные
/// ненулевые элементы (x_i ∈ 1..m, y_j ∈ m+1..m+k) — любая квадратная
/// подматрица невырождена (MDS-свойство, стандарт Jerasure/ISA-L).
/// Кэшируется по (k, m).
fn coding_matrix(k: usize, m: usize) -> Matrix {
    let mut parity = Matrix::new(m, k);
    for r in 0..m {
        let x = (r + 1) as u8;
        for c in 0..k {
            let y = (m + 1 + c) as u8;
            parity.set(r, c, GF.div(1, x ^ y));
        }
    }
    parity
}

// ---------------------------------------------------------------------
// Кодирование/декодирование
// ---------------------------------------------------------------------

/// Систематическое FEC-кодирование.
///
/// Возвращает (shard_len, шарды): сначала k шардов данных (копии полос
/// исходных данных, последний дополнен нулями), затем m шардов чётности.
/// `data` пуста → шарды пусты.
pub fn encode(data: &[u8], k: usize, m: usize) -> Result<(usize, Vec<Vec<u8>>), String> {
    if k == 0 || m == 0 {
        return Err("fec: k и m должны быть больше нуля".into());
    }
    let total_shards = k
        .checked_add(m)
        .filter(|&total| total <= MAX_SHARDS)
        .ok_or_else(|| format!("fec: k+m превышает {MAX_SHARDS}"))?;
    if data.is_empty() {
        return Ok((0, Vec::new()));
    }
    let shard_len = data.len().div_ceil(k);
    let _total_bytes = shard_len
        .checked_mul(total_shards)
        .filter(|&bytes| bytes <= MAX_FEC_BUFFER_BYTES)
        .ok_or("fec: объём шардов превышает лимит памяти")?;
    let mut shards = Vec::with_capacity(total_shards);
    for i in 0..k {
        let start = i * shard_len;
        let end = start.saturating_add(shard_len).min(data.len());
        let mut s = allocate_zeroed(shard_len, "шарда данных")?;
        if start < data.len() {
            s[..end - start].copy_from_slice(&data[start..end]);
        }
        shards.push(s);
    }
    // чётность: parity_j[x] = Σ_i data_i[x] · g[j][i]
    let matrix = coding_matrix(k, m);
    for j in 0..m {
        let mut p = allocate_zeroed(shard_len, "шарда чётности")?;
        for i in 0..k {
            let g = matrix.at(j, i);
            if g == 0 {
                continue;
            }
            let d = &shards[i];
            if g == 1 {
                for x in 0..shard_len {
                    p[x] ^= d[x];
                }
            } else {
                let lg = GF.log[g as usize] as usize;
                for x in 0..shard_len {
                    if d[x] != 0 {
                        p[x] ^= GF.exp[lg + GF.log[d[x] as usize] as usize];
                    }
                }
            }
        }
        shards.push(p);
    }
    Ok((shard_len, shards))
}

/// FEC-декодирование.
///
/// `shards` — все k+m шардов, `present[i] = false` — шард потерян.
/// Восстанавливает отсутствующие шарды (данные и чётность) и возвращает
/// копию полного набора. Если потеряно больше m шардов — Err.
pub fn decode(
    shard_len: usize,
    shards: &[Option<Vec<u8>>],
    k: usize,
    m: usize,
) -> Result<Vec<Vec<u8>>, String> {
    if k == 0 || m == 0 {
        return Err("fec: k и m должны быть больше нуля".into());
    }
    let total_shards = k
        .checked_add(m)
        .filter(|&total| total <= MAX_SHARDS)
        .ok_or_else(|| format!("fec: k+m превышает {MAX_SHARDS}"))?;
    if shards.len() != total_shards {
        return Err(format!(
            "fec: ожидалось {total_shards} шардов, получено {}",
            shards.len()
        ));
    }
    if shard_len == 0 {
        return Err("fec: нулевая длина шарда".into());
    }
    let _total_bytes = shard_len
        .checked_mul(total_shards)
        .filter(|&bytes| bytes <= MAX_FEC_BUFFER_BYTES)
        .ok_or("fec: объём шардов превышает лимит памяти")?;

    // Проверяем длины до fast path: иначе полный набор с коротким шардом
    // обходил валидацию и принимался как успешное восстановление.
    for (i, shard) in shards.iter().enumerate() {
        if let Some(shard) = shard {
            if shard.len() != shard_len {
                return Err(format!(
                    "fec: шард {i} длиной {}, ожидалось {shard_len}",
                    shard.len()
                ));
            }
        }
    }
    let missing: Vec<usize> = (0..total_shards).filter(|&i| shards[i].is_none()).collect();
    if missing.is_empty() {
        let mut out = Vec::new();
        out.try_reserve_exact(total_shards)
            .map_err(|_| "fec: не удалось выделить таблицу шардов")?;
        for (i, shard) in shards.iter().enumerate() {
            let shard = shard
                .as_deref()
                .ok_or_else(|| format!("fec: шард {i} неожиданно отсутствует"))?;
            out.push(try_clone_bytes(shard, "копии шарда")?);
        }
        return Ok(out);
    }
    if missing.len() > m {
        return Err(format!(
            "fec: потеряно {} шардов, максимум восстановления {m}",
            missing.len()
        ));
    }
    // Для восстановления достаточно ровно k шардов: берём первые k
    // присутствующих (лишние не нужны).
    let present: Vec<usize> = (0..total_shards)
        .filter(|&i| shards[i].is_some())
        .take(k)
        .collect();
    if present.len() != k {
        return Err("fec: недостаточно шардов для восстановления".into());
    }

    // Подматрица строк кодирующей матрицы, соответствующая присутствующим
    // шардам, инвертируется; умножение на неё даёт все исходные k шардов.
    let full = coding_matrix(k, m);
    let mut sub = Matrix::new(k, k);
    for (r, &src) in present.iter().enumerate() {
        for c in 0..k {
            let v = if src < k {
                if src == c {
                    1
                } else {
                    0
                }
            } else {
                full.at(src - k, c)
            };
            sub.set(r, c, v);
        }
    }
    let inv = sub.invert().ok_or("fec: вырожденная подматрица")?;

    let mut recovered = Vec::new();
    recovered
        .try_reserve_exact(total_shards)
        .map_err(|_| "fec: не удалось выделить таблицу восстановленных шардов")?;
    for shard in shards {
        recovered.push(match shard {
            Some(shard) => try_clone_bytes(shard, "копии шарда")?,
            None => Vec::new(),
        });
    }

    // Восстановить все исходные данные; результаты сразу записываются в
    // recovered, чтобы не держать вторую копию набора data shards.
    for di in 0..k {
        let mut data = allocate_zeroed(shard_len, "восстановленного шарда")?;
        for (r, &src) in present.iter().enumerate() {
            let coef = inv.at(di, r);
            if coef == 0 {
                continue;
            }
            let shard = shards[src]
                .as_ref()
                .ok_or("fec: выбранный шард отсутствует")?;
            if coef == 1 {
                for x in 0..shard_len {
                    data[x] ^= shard[x];
                }
            } else {
                let lg = GF.log[coef as usize] as usize;
                for x in 0..shard_len {
                    if shard[x] != 0 {
                        data[x] ^= GF.exp[lg + GF.log[shard[x] as usize] as usize];
                    }
                }
            }
        }
        recovered[di] = data;
    }

    // Недостающая чётность пересчитывается из восстановленных данных.
    for &mi in &missing {
        if mi < k {
            continue;
        }
        let j = mi - k;
        let mut parity = allocate_zeroed(shard_len, "восстановленного шарда чётности")?;
        for i in 0..k {
            let g = full.at(j, i);
            if g == 0 {
                continue;
            }
            let data = &recovered[i];
            if g == 1 {
                for x in 0..shard_len {
                    parity[x] ^= data[x];
                }
            } else {
                let lg = GF.log[g as usize] as usize;
                for x in 0..shard_len {
                    if data[x] != 0 {
                        parity[x] ^= GF.exp[lg + GF.log[data[x] as usize] as usize];
                    }
                }
            }
        }
        recovered[mi] = parity;
    }
    Ok(recovered)
}

/// Потоковый вычислитель чётности для контейнерной FEC (эта чётность
/// считается один шар за раз при последовательном чтении потока — не
/// нужен весь поток в памяти).
///
/// Использование: `new(k, m, shard_len)`, затем ровно k вызовов
/// `push_shard` (по одному шарду данных в порядке 0..k), затем `finish`
/// → m шардов чётности.
pub struct ParityBuilder {
    k: usize,
    m: usize,
    shard_len: usize,
    matrix: Matrix,
    fed: usize,
    acc: Vec<Vec<u8>>,
}

impl ParityBuilder {
    pub fn new(k: usize, m: usize, shard_len: usize) -> Result<Self, String> {
        if k == 0 || m == 0 {
            return Err("fec: k и m должны быть больше нуля".into());
        }
        k.checked_add(m)
            .filter(|&total| total <= MAX_SHARDS)
            .ok_or_else(|| format!("fec: k+m превышает {MAX_SHARDS}"))?;
        if shard_len == 0 {
            return Err("fec: нулевая длина шарда".into());
        }
        m.checked_mul(shard_len)
            .filter(|&bytes| bytes <= MAX_FEC_BUFFER_BYTES)
            .ok_or("fec: объём шардов чётности превышает лимит памяти")?;
        let matrix = coding_matrix(k, m);
        let mut acc = Vec::with_capacity(m);
        for _ in 0..m {
            acc.push(allocate_zeroed(shard_len, "шарда чётности")?);
        }
        Ok(Self {
            k,
            m,
            shard_len,
            matrix,
            fed: 0,
            acc,
        })
    }

    /// Добавить шард данных i (i == счётчик вызовов). Длина должна быть
    /// shard_len (последний шард может быть укорочен — недостающее
    /// считается нулями).
    pub fn push_shard(&mut self, shard: &[u8]) -> Result<(), String> {
        if self.fed >= self.k {
            return Err("fec: лишний push_shard".into());
        }
        if shard.len() > self.shard_len {
            return Err("fec: шард длиннее shard_len".into());
        }
        for j in 0..self.m {
            let g = self.matrix.at(j, self.fed);
            if g == 0 {
                continue;
            }
            let a = &mut self.acc[j];
            if g == 1 {
                for (x, &b) in shard.iter().enumerate() {
                    a[x] ^= b;
                }
            } else {
                let lg = GF.log[g as usize] as usize;
                for (x, &b) in shard.iter().enumerate() {
                    if b != 0 {
                        a[x] ^= GF.exp[lg + GF.log[b as usize] as usize];
                    }
                }
            }
        }
        self.fed += 1;
        Ok(())
    }

    /// Завершить: вернуть m шардов чётности (по shard_len байт).
    pub fn finish(self) -> Vec<Vec<u8>> {
        debug_assert_eq!(self.fed, self.k);
        self.acc
    }
}

/// Урезанные данные из шардов: склейка первых k шардов и обрезка до
/// исходной длины. Восстановление всей полезной нагрузки:
/// `decode` → `shards_to_data(shard_len, k)`.
pub fn shards_to_data(
    shard_len: usize,
    shards: &[Vec<u8>],
    orig_len: usize,
) -> Result<Vec<u8>, String> {
    if orig_len > MAX_FEC_BUFFER_BYTES {
        return Err("fec: длина исходных данных превышает лимит памяти".into());
    }
    if orig_len == 0 {
        return Ok(Vec::new());
    }
    if shard_len == 0 {
        return Err("fec: нулевая длина шарда".into());
    }
    let required_shards = orig_len.div_ceil(shard_len);
    if required_shards > shards.len() {
        return Err("fec: orig_len больше суммарной ёмкости шардов".into());
    }
    let mut out = Vec::new();
    out.try_reserve_exact(orig_len)
        .map_err(|_| "fec: не удалось выделить память для исходных данных")?;
    for shard in shards.iter().take(required_shards) {
        if shard.len() < shard_len {
            return Err("fec: шард короче shard_len".into());
        }
        let take = (orig_len - out.len()).min(shard_len);
        out.extend_from_slice(&shard[..take]);
    }
    if out.len() != orig_len {
        return Err("fec: восстановленные данные короче orig_len".into());
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Тесты
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn rnd_data(len: usize) -> Vec<u8> {
        let mut seed = 0xFEC0_FEEu64;
        (0..len)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (seed >> 33) as u8
            })
            .collect()
    }

    #[test]
    fn encode_shapes() {
        let data = rnd_data(10_003);
        let (shard_len, shards) = encode(&data, 8, 4).unwrap();
        assert_eq!(shards.len(), 12);
        assert_eq!(shard_len, 10_003usize.div_ceil(8));
        assert!(shards.iter().all(|s| s.len() == shard_len));
        // систематичность: первые k шардов — данные
        let mut joined = Vec::new();
        for s in &shards[..8] {
            joined.extend_from_slice(s);
        }
        joined.truncate(data.len());
        assert_eq!(joined, data);
    }

    #[test]
    fn roundtrip_all_erasures() {
        // все возможные комбинации до m = 4 потерь на 12 шардах —
        // выборочно: детерминированные маски
        let data = rnd_data(50_001);
        let k = 8;
        let m = 4;
        let (shard_len, shards) = encode(&data, k, m).unwrap();
        let mut masks = Vec::new();
        // 0, 1, ..., m потерь: каждую маску задаём битами rnd
        for trial in 0..64u32 {
            let mut present = vec![true; k + m];
            let mut lost = trial % (m as u32 + 1);
            let mut s = 0x9E37u64.wrapping_add(trial as u64);
            while lost > 0 {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
                let i = (s >> 33) as usize % (k + m);
                if present[i] {
                    present[i] = false;
                    lost -= 1;
                }
            }
            masks.push(present);
        }
        // маска «нет потерь»
        masks.push(vec![true; k + m]);
        for mask in masks {
            let input: Vec<Option<Vec<u8>>> = shards
                .iter()
                .enumerate()
                .map(|(i, s)| if mask[i] { Some(s.clone()) } else { None })
                .collect();
            let out = decode(shard_len, &input, k, m).unwrap();
            let mut joined = Vec::new();
            for s in &out[..k] {
                joined.extend_from_slice(s);
            }
            joined.truncate(data.len());
            assert_eq!(joined, data, "маска {mask:?}");
        }
    }

    #[test]
    fn too_many_losses_rejected() {
        let data = rnd_data(4_096);
        let (shard_len, shards) = encode(&data, 4, 2).unwrap();
        let mut input: Vec<Option<Vec<u8>>> = shards.into_iter().map(Some).collect();
        input[0] = None;
        input[1] = None;
        input[2] = None; // 3 > m=2
        assert!(decode(shard_len, &input, 4, 2).is_err());
    }

    #[test]
    fn malformed_dimensions_and_present_shard_lengths_are_rejected() {
        assert!(decode(1, &[], usize::MAX, 1).is_err());
        assert!(decode(1, &[], 1, 0).is_err());
        assert!(decode(3, &[Some(vec![7, 8]), Some(vec![9, 10])], 1, 1).is_err());
        assert!(decode(0, &[Some(Vec::new()), Some(Vec::new())], 1, 1).is_err());
    }

    #[test]
    fn fec_output_budget_is_checked_before_allocation() {
        let oversized_shard = MAX_FEC_BUFFER_BYTES / 2 + 1;
        assert!(decode(oversized_shard, &[Some(Vec::new()), Some(Vec::new())], 1, 1).is_err());
        assert!(ParityBuilder::new(1, 1, MAX_FEC_BUFFER_BYTES + 1).is_err());
    }

    #[test]
    fn parity_only_recovery() {
        // потеряны только шарды чётности — данные не трогаем
        let data = rnd_data(8_192);
        let (shard_len, shards) = encode(&data, 6, 3).unwrap();
        let mut input: Vec<Option<Vec<u8>>> = shards.into_iter().map(Some).collect();
        input[6] = None;
        input[8] = None;
        let out = decode(shard_len, &input, 6, 3).unwrap();
        let mut joined = Vec::new();
        for s in &out[..6] {
            joined.extend_from_slice(s);
        }
        joined.truncate(data.len());
        assert_eq!(joined, data);
    }

    #[test]
    fn single_byte_and_exact_multiple() {
        // крайние случаи длины: 1 байт и ровно кратное k
        for len in [1usize, 64, 1000] {
            let data = rnd_data(len);
            let (shard_len, shards) = encode(&data, 4, 2).unwrap();
            assert_eq!(shard_len, len.div_ceil(4));
            let mut input: Vec<Option<Vec<u8>>> = shards.into_iter().map(Some).collect();
            input[4] = None;
            input[5] = None;
            let out = decode(shard_len, &input, 4, 2).unwrap();
            let mut joined = Vec::new();
            for s in &out[..4] {
                joined.extend_from_slice(s);
            }
            joined.truncate(len);
            assert_eq!(joined, data, "len {len}");
        }
    }

    #[test]
    fn shards_to_data_roundtrip() {
        let data = rnd_data(33_333);
        let (shard_len, shards) = encode(&data, 10, 4).unwrap();
        let back = shards_to_data(shard_len, &shards[..10], data.len()).unwrap();
        assert_eq!(back, data);
    }

    #[test]
    fn parity_builder_matches_encode() {
        let data = rnd_data(70_000);
        let (shard_len, shards) = encode(&data, 12, 5).unwrap();
        let mut pb = ParityBuilder::new(12, 5, shard_len).unwrap();
        for s in &shards[..12] {
            pb.push_shard(s).unwrap();
        }
        let parity = pb.finish();
        assert_eq!(parity, shards[12..]);
    }

    #[test]
    fn gf_arithmetic() {
        // базовые свойства поля
        for a in 1..=255u8 {
            assert_eq!(GF.mul(a, 1), a);
            assert_eq!(GF.mul(a, GF.inv(a)), 1);
            assert_eq!(GF.div(a, a), 1);
        }
        // дистрибутивность на выборке
        for &a in &[3u8, 77, 200, 255] {
            for &b in &[5u8, 128, 254] {
                for &c in &[9u8, 61] {
                    assert_eq!(GF.mul(a, b ^ c), GF.mul(a, b) ^ GF.mul(a, c));
                }
            }
        }
    }

    #[test]
    fn coding_matrix_rows_independent() {
        // любые k строк матрицы (единичная часть + чётность) невырождены:
        // проверяем все подмножества размера k для k=4, m=3
        let k = 4;
        let m = 3;
        let full = coding_matrix(k, m);
        // собираем строки: единичная k×k сверху, чётность снизу
        let mut rows: Vec<Vec<u8>> = Vec::new();
        for i in 0..k {
            let mut row = vec![0u8; k];
            row[i] = 1;
            rows.push(row);
        }
        for j in 0..m {
            rows.push((0..k).map(|c| full.at(j, c)).collect());
        }
        // все C(7,4) подмножества
        let total = (0..1usize << (k + m))
            .filter(|b| b.count_ones() == k as u32)
            .count();
        let mut checked = 0;
        for mask in 0..1usize << (k + m) {
            if mask.count_ones() != k as u32 {
                continue;
            }
            let mut sub = Matrix::new(k, k);
            let mut r = 0;
            for i in 0..k + m {
                if mask & (1 << i) != 0 {
                    for c in 0..k {
                        sub.set(r, c, rows[i][c]);
                    }
                    r += 1;
                }
            }
            assert!(
                sub.invert().is_some(),
                "невырожденность нарушена, маска {mask:#b}"
            );
            checked += 1;
        }
        assert_eq!(checked, total);
    }
}
