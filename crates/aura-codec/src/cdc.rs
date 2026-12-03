//! Субфайловый FastCDC (этап 05): нарезка данных на чанки Gear rolling hash.
//!
//! Схема FastCDC (Xia et al.): байтовый Gear-хеш `h = (h << 1) + GEAR[b]`,
//! проверка границы, когда длина текущего чанка ≥ MIN: до AVG — редкая маска
//! `MASK_S` (вероятность 2⁻¹⁶ на байт), после AVG — плотная `MASK_L` (2⁻¹⁵),
//! жёсткая граница MAX. Средний чанк ≈ 70–90 КБ (цель 64–128 КБ).
//!
//! Границы определяются только содержимым чанка — переезд файла, вставка
//! в середину и смена начала файла не ломают нарезку → дедуп индекс
//! находит общие чанки между версиями и разными файлами.

/// Минимальный чанк (до него границ не ищем).
pub const CHUNK_MIN: usize = 16 * 1024;
/// Целевой средний чанк.
pub const CHUNK_AVG: usize = 64 * 1024;
/// Максимальный чанк (жёсткая граница).
pub const CHUNK_MAX: usize = 256 * 1024;

/// Редкая маска (порог 2⁻¹⁶): чанки реже цели до AVG.
pub const MASK_S: u64 = (1 << 16) - 1;
/// Плотная маска (порог 2⁻¹⁵): после AVG режем чаще, против бимодальности.
pub const MASK_L: u64 = (1 << 15) - 1;

/// Детерминированная таблица Gear (константный LCG — одинакова на всех машинах).
const GEAR: [u64; 256] = build_gear();

const fn build_gear() -> [u64; 256] {
    let mut t = [0u64; 256];
    let mut s: u64 = 0x243F_6A88_85A3_08D3;
    let mut i = 0;
    while i < 256 {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        t[i] = s;
        i += 1;
    }
    t
}

/// Одноразовая нарезка буфера: список (offset, len), покрывающий все данные.
/// Внимание: у потокового `Chunker::scan` кортежи — (start, end)!
pub fn cut(data: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if data.len() <= CHUNK_MIN {
        if !data.is_empty() {
            out.push((0, data.len()));
        }
        return out;
    }
    let mut start = 0usize;
    let mut h: u64 = 0;
    let mut i = 0usize;
    // прогрев: до MIN границ нет
    let warm = CHUNK_MIN.min(data.len());
    while i < warm {
        h = (h << 1).wrapping_add(GEAR[data[i] as usize]);
        i += 1;
    }
    while i < data.len() {
        h = (h << 1).wrapping_add(GEAR[data[i] as usize]);
        i += 1;
        let len = i - start;
        let hit = if len >= CHUNK_MAX {
            true
        } else if len >= CHUNK_AVG {
            h & MASK_L == 0
        } else if len >= CHUNK_MIN {
            h & MASK_S == 0
        } else {
            false
        };
        if hit {
            out.push((start, len));
            start = i;
            h = 0;
            // следующий чанк прогревается с нуля
            let warm2 = CHUNK_MIN.min(data.len() - start);
            for _ in 0..warm2 {
                h = (h << 1).wrapping_add(GEAR[data[i] as usize]);
                i += 1;
            }
            if start + warm2 >= data.len() {
                break;
            }
        }
    }
    if start < data.len() {
        out.push((start, data.len() - start));
    }
    out
}

/// Потоковый нарезчик: буфер вызывающего + перенос неполного чанка в начало.
pub struct Chunker {
    /// Длина неполного чанка в начале буфера (переносится при следующем чтении).
    pub in_chunk: usize,
    h: u64,
    /// Сколько байт текущего чанка уже прогнано через хеш.
    scanned: usize,
    /// Начало неполного хвоста после scan (до rotate).
    tail: usize,
}

impl Chunker {
    pub fn new() -> Self {
        Chunker {
            in_chunk: 0,
            h: 0,
            scanned: 0,
            tail: 0,
        }
    }

    /// Просканировать `buf[..filled]`; возвращает границы завершённых чанков
    /// (в порядке следования). Данные не перемещает — перенос хвоста делает
    /// `rotate` после обработки чанков.
    pub fn scan(&mut self, buf: &[u8], filled: usize) -> Vec<(usize, usize)> {
        let mut bounds: Vec<(usize, usize)> = Vec::new();
        let mut start = 0usize; // начало текущего чанка в буфере
        let mut i = self.scanned; // сколько байт чанка уже в хеше
        let n = filled;
        while i < n {
            self.h = (self.h << 1).wrapping_add(GEAR[buf[i] as usize]);
            i += 1;
            let len = i - start;
            let hit = if len >= CHUNK_MAX {
                true
            } else if len >= CHUNK_AVG {
                self.h & MASK_L == 0
            } else if len >= CHUNK_MIN {
                self.h & MASK_S == 0
            } else {
                false
            };
            if hit {
                bounds.push((start, i));
                start = i;
                self.h = 0;
                self.scanned = 0;
            }
        }
        self.tail = start;
        bounds
    }

    /// Перенести неполный хвост (`buf[tail..filled]`) в начало буфера;
    /// после вызова неполный чанк — `buf[..in_chunk]`.
    pub fn rotate(&mut self, buf: &mut [u8], filled: usize) {
        if self.tail > 0 {
            buf.copy_within(self.tail..filled, 0);
        }
        self.in_chunk = filled - self.tail;
        self.scanned = self.in_chunk;
    }

    /// Завершить файл: длина последнего (неполного) чанка, если он есть
    /// (сам чанк — `buf[..len]`).
    pub fn finish(&mut self) -> Option<usize> {
        if self.in_chunk == 0 {
            return None;
        }
        let n = self.in_chunk;
        self.in_chunk = 0;
        self.h = 0;
        self.scanned = 0;
        Some(n)
    }
}

impl Default for Chunker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(len: usize, seed: u64) -> Vec<u8> {
        let mut v = Vec::with_capacity(len);
        let mut s = seed;
        for _ in 0..len {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            v.push((s >> 33) as u8);
        }
        v
    }

    #[test]
    fn cut_bounds_and_coverage() {
        let d = data(8 << 20, 1);
        let cs = cut(&d);
        assert!(!cs.is_empty());
        let mut pos = 0usize;
        for (o, l) in &cs {
            assert_eq!(*o, pos);
            assert!(*l >= 1);
            assert!(*l <= CHUNK_MAX, "чанк {} > MAX", l);
            pos += l;
        }
        assert_eq!(pos, d.len());
    }

    #[test]
    fn cut_average_in_range() {
        let d = data(64 << 20, 2);
        let cs = cut(&d);
        let avg: usize = cs.iter().map(|(_, l)| *l).sum::<usize>() / cs.len();
        assert!(
            avg >= CHUNK_MIN && avg <= CHUNK_MAX,
            "средний чанк {} КБ",
            avg / 1024
        );
    }

    #[test]
    fn cut_small_data() {
        assert!(cut(&[]).is_empty());
        let d = data(CHUNK_MIN - 1, 3);
        assert_eq!(cut(&d), vec![(0, d.len())]);
        let d = data(CHUNK_MIN + 5, 4);
        assert_eq!(cut(&d).iter().map(|(_, l)| *l).sum::<usize>(), d.len());
    }

    #[test]
    fn cut_content_defined_prefix() {
        // границы внутри общего префикса не зависят от продолжения данных:
        // все внутренние границы cut(a) совпадают с границами cut(a+b)
        let a = data(4 << 20, 5);
        let b = data(2 << 20, 7);
        let mut ab = a.clone();
        ab.extend_from_slice(&b);
        let ends_a: Vec<usize> = cut(&a).iter().map(|(o, l)| o + l).collect();
        let ends_ab: Vec<usize> = cut(&ab).iter().map(|(o, l)| o + l).collect();
        for &e in &ends_a {
            if e < a.len() {
                assert!(ends_ab.contains(&e), "граница {} потеряна", e);
            }
        }
    }

    #[test]
    fn chunker_streaming_matches_cut() {
        let d = data(9 << 20, 8);
        let want_lens: Vec<usize> = cut(&d).into_iter().map(|(_, l)| l).collect();
        let mut c = Chunker::new();
        let mut got_lens: Vec<usize> = Vec::new();
        let mut buf = vec![0u8; 1 << 21];
        let mut pos = 0usize;
        while pos < d.len() {
            let take = (d.len() - pos).min(1 << 20);
            // buf[..in_chunk] уже содержит неполный чанк с прошлого прохода
            buf[c.in_chunk..c.in_chunk + take].copy_from_slice(&d[pos..pos + take]);
            for (a, b) in c.scan(&mut buf, c.in_chunk + take) {
                got_lens.push(b - a);
            }
            c.rotate(&mut buf, c.in_chunk + take);
            pos += take;
        }
        if let Some(n) = c.finish() {
            got_lens.push(n);
        }
        assert_eq!(want_lens, got_lens);
    }
}

/// Значение Gear-таблицы (для отладки/расширенных проверок).
pub fn gear_at(b: u8) -> u64 {
    GEAR[b as usize]
}
