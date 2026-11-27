//! Preflate (этап 06): побитово обратимая распаковка DEFLATE (RFC 1951).
//!
//! `split` разбирает deflate-поток и выдаёт пару
//! (raw — полностью распакованные данные, rec — журнал реконструкции:
//! бит-в-бит заголовки блоков, структура токенов, хвостовые биты).
//! `recombine` восстанавливает исходный поток байт-в-байт: канонические
//! коды Хаффмана и кодирование len/dist однозначны по RFC 1951.
//!
//! Окно матчей в deflate сквозное (через границы блоков) — recombine
//! держит общий выходной буфер.
//!
//! Контейнерный уровень — PNG: IDAT-чанки (zlib, RFC 1950). Журнал хранит
//! zlib-заголовок, adler32, границы IDAT-чанков и скелет файла (не-IDAT
//! чанки verbatim, crc32 пересчитывается детерминированно) — сборка даёт
//! файл байт-в-байт. `*_checked` при любом расхождении возвращает None
//! (откат в Raw).

// === Битовый вход (LSB-first, как в deflate) ===

trait BitSource {
    fn next_bit(&mut self) -> Result<u32, String>;
    fn next_bits(&mut self, n: u32) -> Result<u32, String>;
    fn peek_bits(&mut self, n: u32) -> Result<u32, String>;
    fn skip(&mut self, n: u32) -> Result<(), String>;
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize, // битовая позиция
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader { data, pos: 0 }
    }
    fn consumed(&self) -> usize {
        self.pos
    }
}

impl BitSource for BitReader<'_> {
    fn next_bit(&mut self) -> Result<u32, String> {
        let byte = self.pos >> 3;
        if byte >= self.data.len() {
            return Err("deflate: обрыв потока".into());
        }
        let b = (self.data[byte] >> (self.pos & 7)) & 1;
        self.pos += 1;
        Ok(b as u32)
    }
    fn next_bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            v |= self.next_bit()? << i;
        }
        Ok(v)
    }
    fn peek_bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            let byte = (self.pos + i as usize) >> 3;
            let b = if byte < self.data.len() {
                (self.data[byte] >> ((self.pos + i as usize) & 7)) & 1
            } else {
                0
            };
            v |= (b as u32) << i;
        }
        Ok(v)
    }
    fn skip(&mut self, n: u32) -> Result<(), String> {
        if self.pos + n as usize > self.data.len() * 8 {
            return Err("deflate: обрыв потока".into());
        }
        self.pos += n as usize;
        Ok(())
    }
}

/// Прочитать оставшиеся биты последнего байта (хвостовые биты потока).
fn tail_bits(data: &[u8], consumed: usize) -> (u8, u8) {
    let rem = consumed % 8;
    if rem == 0 || data.is_empty() {
        return (0, 0);
    }
    let last = data[data.len() - 1];
    let count = (8 - rem) as u8;
    (count, last >> rem)
}

// === Битовый выход (LSB-first) ===

struct BitWriter {
    out: Vec<u8>,
    buf: u64,
    cnt: u32,
}

impl BitWriter {
    fn new() -> Self {
        BitWriter { out: Vec::new(), buf: 0, cnt: 0 }
    }
    fn bits(&mut self, v: u32, n: u32) {
        self.buf |= (v as u64) << self.cnt;
        self.cnt += n;
        while self.cnt >= 8 {
            self.out.push((self.buf & 0xFF) as u8);
            self.buf >>= 8;
            self.cnt -= 8;
        }
    }
    fn align(&mut self) {
        if self.cnt > 0 {
            self.bits(0, 8 - self.cnt);
        }
    }
    /// Код Хаффмана: старший бит кода — первым (RFC 1951).
    fn code(&mut self, code: u16, len: u8) {
        for i in (0..len).rev() {
            self.bits(((code >> i) & 1) as u32, 1);
        }
    }
    fn finish(mut self, pad: (u8, u8)) -> Vec<u8> {
        for i in 0..pad.0 {
            self.bits(((pad.1 >> i) & 1) as u32, 1);
        }
        if self.cnt > 0 {
            self.out.push((self.buf & 0xFF) as u8);
        }
        self.out
    }
}

// === Канонический Хаффман (RFC 1951, §3.2.2) ===

/// Коды: символ → (длина, канонический код); декодирование — корневая
/// таблица на 9 бит (MSB-first) + побитовый дозор для длин 10–15.
#[derive(Clone)]
struct Huff {
    enc: Vec<(u8, u16)>,
    /// корневая таблица: индекс — окно 9 бит потока, значение (len, sym)
    root: Vec<(u8, u16)>,
    /// коды длин 10-15: (len, code) → sym
    long: std::collections::HashMap<(u8, u16), u16>,
    max_len: u8,
}

const ROOT_BITS: u32 = 9;

impl Huff {
    fn from_lengths(lens: &[u8], allow_incomplete: bool) -> Result<Huff, String> {
        let mut enc = vec![(0u8, 0u16); lens.len()];
        let max_len = *lens.iter().max().unwrap_or(&0);
        if max_len == 0 {
            // пустая таблица (например, блок без матчей: нет кодов дистанций)
            return Ok(Huff {
                enc,
                root: Vec::new(),
                long: Default::default(),
                max_len: 0,
            });
        }
        let mut bl_count = [0u16; 16];
        for &l in lens {
            if l > 0 {
                bl_count[l as usize] += 1;
            }
        }
        let mut kraft: u32 = 0;
        for l in 1..16 {
            kraft += (bl_count[l] as u32) << (15 - l);
        }
        let symbols: u16 = bl_count.iter().sum();
        if kraft != (1 << 15) && symbols != 1 && !allow_incomplete {
            return Err("deflate: некорректные длины кодов".into());
        }
        let mut next = [0u16; 16];
        let mut code = 0u16;
        for l in 1..16 {
            code = (code + bl_count[l - 1]) << 1;
            next[l] = code;
        }
        let mut root = vec![(0u8, 0u16); 1 << ROOT_BITS];
        let mut long: std::collections::HashMap<(u8, u16), u16> = Default::default();
        let slow = std::env::var_os("PF_SLOW").is_some();
        for (sym, &l) in lens.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let c = next[l as usize];
            next[l as usize] += 1;
            enc[sym] = (l, c);
            if !slow && l as u32 <= ROOT_BITS {
                let base = (c as usize) << (ROOT_BITS - l as u32);
                let n = 1usize << (ROOT_BITS - l as u32);
                for k in 0..n {
                    root[base + k] = (l, sym as u16);
                }
            } else {
                long.insert((l, c), sym as u16);
            }
        }
        Ok(Huff { enc, root, long, max_len })
    }

    /// Декодировать символ: окно 9 бит (старший бит потока — в старшем
    /// разряде окна) → корень; длиннее — побитовый дозор.
    fn decode<S: BitSource>(&self, s: &mut S) -> Result<u16, String> {
        if self.max_len == 0 {
            return Err("deflate: пустая таблица".into());
        }
        if self.root.is_empty() {
            // отладочный режим PF_SLOW: чисто побитовый канонический декод
            let mut code = 0u16;
            let mut len = 0u8;
            loop {
                code = (code << 1) | s.next_bit()? as u16;
                len += 1;
                if len > self.max_len {
                    return Err("deflate: неизвестный код".into());
                }
                if let Some(&sym) = self.long.get(&(len, code)) {
                    return Ok(sym as u16);
                }
            }
        }
        if self.max_len as u32 <= ROOT_BITS {
            let raw = s.peek_bits(ROOT_BITS)?;
            // реверс: сырой бит i (i-й по порядку потока) — в разряд 8−i
            let mut w = 0u32;
            for i in 0..ROOT_BITS {
                w |= ((raw >> i) & 1) << (ROOT_BITS - 1 - i);
            }
            let (l, sym) = self.root[w as usize];
            if l == 0 {
                return Err("deflate: неизвестный код".into());
            }
            s.skip(l as u32)?;
            return Ok(sym as u16);
        }
        // длинные коды: первые ROOT_BITS бит (MSB-first) + дозор
        let raw = s.peek_bits(ROOT_BITS)?;
        let mut w = 0u32;
        for i in 0..ROOT_BITS {
            w |= ((raw >> i) & 1) << (ROOT_BITS - 1 - i);
        }
        let (l0, sym) = self.root[w as usize];
        if l0 > 0 {
            s.skip(l0 as u32)?;
            return Ok(sym as u16);
        }
        // окно целиком — префикс какого-то длинного кода
        s.skip(ROOT_BITS)?;
        let mut code = w as u16;
        let mut len = ROOT_BITS as u8;
        while len < self.max_len {
            code = (code << 1) | s.next_bit()? as u16;
            len += 1;
            if let Some(&sym) = self.long.get(&(len, code)) {
                return Ok(sym as u16);
            }
        }
        Err("deflate: неизвестный код".into())
    }

    fn encode(&self, w: &mut BitWriter, sym: u16) -> Result<(), String> {
        let (l, c) = self
            .enc
            .get(sym as usize)
            .copied()
            .filter(|&(l, _)| l > 0)
            .ok_or_else(|| "deflate: символ вне таблицы".to_string())?;
        w.code(c, l);
        Ok(())
    }
}

fn fixed_lit() -> Huff {
    let mut lens = vec![0u8; 288];
    for (i, l) in lens.iter_mut().enumerate() {
        *l = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    Huff::from_lengths(&lens, false).expect("фиксированная таблица корректна")
}

fn fixed_dist() -> Huff {
    let lens = vec![5u8; 30];
    Huff::from_lengths(&lens, true).expect("фиксированная таблица дистанций корректна")
}

// === Таблицы len/dist (RFC 1951, §3.2.5) ===

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67,
    83, 99, 115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5,
    5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513,
    769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11,
    11, 12, 12, 13, 13,
];
const CLC_ORDER: [usize; 19] =
    [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn len_code(len: u16) -> usize {
    for (i, &b) in LEN_BASE.iter().enumerate().rev() {
        if len >= b {
            return i;
        }
    }
    0
}

fn dist_code(dist: u16) -> usize {
    for (i, &b) in DIST_BASE.iter().enumerate().rev() {
        if dist >= b {
            return i;
        }
    }
    0
}

// === varint (LEB128) ===

pub(crate) fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            break;
        }
        out.push(b | 0x80);
    }
}

pub(crate) fn get_varint(data: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut x = 0u64;
    let mut shift = 0;
    loop {
        if *pos >= data.len() {
            return Err("preflate: обрыв varint".into());
        }
        let b = data[*pos];
        *pos += 1;
        x |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(x);
        }
        shift += 7;
        if shift > 63 {
            return Err("preflate: слишком длинный varint".into());
        }
    }
}

// === Динамическая таблица ===

/// Разобрать определение динамической таблицы (после 3 бит заголовка
/// блока). Работает с любым источником битов (поток или журнал).
fn read_dyn_tables<S: BitSource>(s: &mut S) -> Result<(Huff, Huff), String> {
    let hlit = s.next_bits(5)? as usize + 257;
    let hdist = s.next_bits(5)? as usize + 1;
    let hclen = s.next_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err("deflate: некорректные размеры таблиц".into());
    }
    let mut cl_lens = vec![0u8; 19];
    for i in 0..hclen {
        cl_lens[CLC_ORDER[i]] = s.next_bits(3)? as u8;
    }
    let cl = Huff::from_lengths(&cl_lens, false)?;
    let mut lens: Vec<u8> = Vec::with_capacity(hlit + hdist);
    while lens.len() < hlit + hdist {
        let sym = cl.decode(s)?;
        match sym {
            0..=15 => lens.push(sym as u8),
            16 => {
                let prev = *lens.last().ok_or("deflate: 16 без предыдущего")?;
                let n = 3 + s.next_bits(2)? as usize;
                for _ in 0..n {
                    lens.push(prev);
                }
            }
            17 => {
                let n = 3 + s.next_bits(3)? as usize;
                for _ in 0..n {
                    lens.push(0);
                }
            }
            18 => {
                let n = 11 + s.next_bits(7)? as usize;
                for _ in 0..n {
                    lens.push(0);
                }
            }
            _ => return Err("deflate: символ длин вне диапазона".into()),
        }
    }
    if lens.len() != hlit + hdist {
        return Err("deflate: таблицы длин переполнены".into());
    }
    let lit = Huff::from_lengths(&lens[..hlit], false)?;
    let dist = Huff::from_lengths(&lens[hlit..], true)?;
    Ok((lit, dist))
}

// === Токены ===

#[derive(Debug)]
enum Tok {
    Lits(Vec<u8>),
    // len: длина матча; alt: len == 258, закодирован симом 284 (extra 31),
    // а не симом 285 — выбор энкодера, RFC допускает оба
    Match(u16, u16, bool),
}

/// Декодировать данные блока (после заголовка) до EOB. Выход — общий
/// для всего потока (окно сквозное). Возвращает токены и вклад блока
/// в объём.
fn decode_tokens<S: BitSource>(
    s: &mut S,
    lit: &Huff,
    dist: &Huff,
    out: &mut Vec<u8>,
) -> Result<(Vec<Tok>, u64), String> {
    let before = out.len();
    let mut toks = Vec::new();
    let mut lit_bytes = Vec::new();
    loop {
        let sym = lit.decode(s)?;
        if sym < 256 {
            out.push(sym as u8);
            lit_bytes.push(sym as u8);
        } else if sym == 256 {
            toks.push(Tok::Lits(std::mem::take(&mut lit_bytes)));
            return Ok((toks, (out.len() - before) as u64));
        } else {
            if sym < 257 {
                return Err("deflate: некорректный символ".into());
            }
            let lc = (sym - 257) as usize;
            if lc >= 29 {
                return Err("deflate: некорректный код длины".into());
            }
            let len = LEN_BASE[lc] + s.next_bits(LEN_EXTRA[lc] as u32)? as u16;
            let dsym = dist.decode(s)? as usize;
            if dsym >= 30 {
                return Err("deflate: некорректный код дистанции".into());
            }
            let d = DIST_BASE[dsym] + s.next_bits(DIST_EXTRA[dsym] as u32)? as u16;
            if d == 0 || d as usize > out.len() {
                return Err("deflate: дистанция за пределами окна".into());
            }
            for _ in 0..len {
                let b = out[out.len() - d as usize];
                out.push(b);
            }
            toks.push(Tok::Lits(std::mem::take(&mut lit_bytes)));
            toks.push(Tok::Match(len, d, lc == 27 && len == 258));
        }
    }
}

// === Журнал ===

/// Сжатие токенов: (varint lit_run, varint len−3, varint dist)* —
/// самозавершается: после последней записи литералов emitted == raw_len.
fn put_tokens(out: &mut Vec<u8>, toks: &[Tok], raw_len: u64) {
    let mut emitted: u64 = 0;
    for t in toks {
        match t {
            Tok::Lits(bytes) => {
                put_varint(out, bytes.len() as u64);
                out.extend_from_slice(bytes);
                emitted += bytes.len() as u64;
            }
            Tok::Match(len, d, alt) => {
                put_varint(out, (*len - 3) as u64);
                put_varint(out, *d as u64);
                if *len == 258 {
                    put_varint(out, *alt as u64);
                }
                emitted += *len as u64;
            }
        }
    }
    debug_assert_eq!(emitted, raw_len, "токены не покрывают блок");
}

struct TokenCursor<'a> {
    data: &'a [u8],
    pos: usize,
    emitted: u64,
    raw_len: u64,
    /// ожидается серия литералов или матч
    want_lit: bool,
    done: bool,
}

impl<'a> TokenCursor<'a> {
    fn next(&mut self) -> Result<Option<Tok>, String> {
        if self.done {
            return Ok(None);
        }
        if self.want_lit {
            let n = get_varint(self.data, &mut self.pos)? as usize;
            if self.pos + n > self.data.len() {
                return Err("preflate: обрыв литералов журнала".into());
            }
            let bytes = self.data[self.pos..self.pos + n].to_vec();
            self.pos += n;
            self.emitted += n as u64;
            if self.emitted > self.raw_len {
                return Err("preflate: литералы превышают блок".into());
            }
            if self.emitted == self.raw_len {
                self.done = true;
            } else {
                self.want_lit = false;
            }
            Ok(Some(Tok::Lits(bytes)))
        } else {
            let len = 3 + get_varint(self.data, &mut self.pos)? as u16;
            let d = get_varint(self.data, &mut self.pos)? as u16;
            let alt = if len == 258 {
                get_varint(self.data, &mut self.pos)? != 0
            } else {
                false
            };
            self.emitted += len as u64;
            if self.emitted > self.raw_len {
                return Err("preflate: матч превышает блок".into());
            }
            self.want_lit = true;
            Ok(Some(Tok::Match(len, d, alt)))
        }
    }
}

/// Биты заголовка блока, упакованные в байты (LSB-first).
fn pack_bits(bits: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; (bits.len() + 7) / 8];
    for (j, &b) in bits.iter().enumerate() {
        if b != 0 {
            out[j >> 3] |= 1 << (j & 7);
        }
    }
    out
}

struct BlockRec {
    kind: u8, // 0 stored, 1 fixed, 2 dynamic
    raw_len: u64,
    hdr_bits: Vec<u8>, // verbatim, включая выравнивающие
    toks: Vec<Tok>,
}

// === Split ===

pub struct Split {
    /// полностью распакованные данные всех блоков
    pub raw: Vec<u8>,
    /// журнал реконструкции
    pub rec: Vec<u8>,
}

/// Разобрать deflate-поток. Поток должен исчерпать ввод (с точностью до
/// хвостовых бит последнего байта).
fn dtok(lit: &Huff, dist: &Huff, r: &mut BitReader, raw: &mut Vec<u8>) -> Result<(Vec<Tok>, u64), String> {
    decode_tokens(r, lit, dist, raw)
}

pub fn split(deflate: &[u8]) -> Result<Split, String> {
    if deflate.is_empty() {
        return Err("preflate: пустой поток".into());
    }
    let mut r = BitReader::new(deflate);
    let mut raw: Vec<u8> = Vec::with_capacity(deflate.len() * 3);
    let mut blocks: Vec<BlockRec> = Vec::new();
    loop {
        let block_start = r.consumed();
        let final_bit = r.next_bit()?;
        let btype = r.next_bits(2)?;
        if btype == 3 {
            return Err("deflate: зарезервированный тип блока".into());
        }
        let kind = btype as u8;
        let mut hdr_bits: Vec<u8> = Vec::new();
        hdr_bits.push(final_bit as u8);
        hdr_bits.push((btype & 1) as u8);
        hdr_bits.push((btype >> 1) as u8);
        let (toks, raw_len) = match btype {
            0 => {
                // выравнивающие биты — verbatim
                while r.consumed() % 8 != 0 {
                    hdr_bits.push(r.next_bit()? as u8);
                }
                let l1 = r.next_bits(16)? as usize;
                let l2 = r.next_bits(16)? as usize;
                if l1 != (!l2 & 0xFFFF) {
                    return Err("deflate: LEN/NLEN не совпали".into());
                }
                let byte_pos = r.consumed() / 8;
                if byte_pos + l1 > deflate.len() {
                    return Err("deflate: обрыв stored-блока".into());
                }
                raw.extend_from_slice(&deflate[byte_pos..byte_pos + l1]);
                r.pos += l1 * 8;
                (Vec::new(), l1 as u64)
            }
            1 => {
                let lit = fixed_lit();
                let dist = fixed_dist();
                dtok(&lit, &dist, &mut r, &mut raw)?
            }
            _ => {
                let (lit, dist) = read_dyn_tables(&mut r)?;
                // consumed() — абсолютная позиция в потоке; длина заголовка — внутри блока
                let hdr_bit_len = r.consumed() - block_start;
                for j in 3..hdr_bit_len {
                    let bit = block_start + j;
                    hdr_bits.push((deflate[bit >> 3] >> (bit & 7)) & 1);
                }
                dtok(&lit, &dist, &mut r, &mut raw)?
            }
        };
        blocks.push(BlockRec { kind, raw_len, hdr_bits, toks });
        if final_bit == 1 {
            break;
        }
    }
    let consumed = r.consumed();
    if (consumed + 7) / 8 != deflate.len() {
        return Err("preflate: мусор после конца потока".into());
    }
    let pad = tail_bits(deflate, consumed);
    let mut rec = Vec::with_capacity(deflate.len() / 4 + 64);
    rec.extend_from_slice(b"PRF1");
    rec.push(pad.0);
    rec.push(pad.1);
    put_varint(&mut rec, blocks.len() as u64);
    for b in &blocks {
        rec.push(b.kind);
        put_varint(&mut rec, b.raw_len);
        put_varint(&mut rec, b.hdr_bits.len() as u64);
        rec.extend_from_slice(&pack_bits(&b.hdr_bits));
        if b.kind != 0 {
            put_tokens(&mut rec, &b.toks, b.raw_len);
        }
    }
    Ok(Split { raw, rec })
}

/// Разобрать и сразу проверить обратимость (recombine == ввод).
pub fn split_checked(deflate: &[u8]) -> Option<Split> {
    let s = split(deflate).ok()?;
    let back = recombine(&s.raw, &s.rec).ok()?;
    if back == deflate {
        Some(s)
    } else {
        None
    }
}

/// Восстановить deflate-поток байт-в-байт из (raw, rec).
pub fn recombine(raw: &[u8], rec: &[u8]) -> Result<Vec<u8>, String> {
    if rec.len() < 6 || &rec[..4] != b"PRF1" {
        return Err("preflate: неверный журнал".into());
    }
    let mut pos = 4usize;
    let pad = (rec[pos], rec[pos + 1]);
    pos += 2;
    let n_blocks = get_varint(rec, &mut pos)?;
    let mut w = BitWriter::new();
    let mut out: Vec<u8> = Vec::with_capacity(raw.len()); // общий выход (окно сквозное)
    for _ in 0..n_blocks {
        let kind = *rec.get(pos).ok_or("preflate: обрыв журнала")?;
        pos += 1;
        let block_raw_len = get_varint(rec, &mut pos)? as usize;
        let bit_len = get_varint(rec, &mut pos)? as usize;
        let nbytes = (bit_len + 7) / 8;
        if pos + nbytes > rec.len() {
            return Err("preflate: обрыв заголовка блока".into());
        }
        let hdr = &rec[pos..pos + nbytes];
        pos += nbytes;
        let get = |j: usize| -> u32 { ((hdr[j >> 3] >> (j & 7)) & 1) as u32 };
        match kind {
            0 => {
                // байты stored-блока лежат в raw на позиции, равной объёму
                // уже восстановленного выхода (литералы динамических блоков
                // идут из журнала, raw для них не расходуется)
                for j in 0..bit_len {
                    w.bits(get(j), 1);
                }
                w.align();
                w.bits(block_raw_len as u32, 16);
                w.bits(!(block_raw_len as u32) & 0xFFFF, 16);
                w.align();
                let sp = out.len();
                if sp + block_raw_len > raw.len() {
                    return Err("preflate: raw короче блока".into());
                }
                for k in 0..block_raw_len {
                    w.bits(raw[sp + k] as u32, 8);
                    out.push(raw[sp + k]);
                }
            }
            1 | 2 => {
                for j in 0..bit_len {
                    w.bits(get(j), 1);
                }
                let (lit, dist) = if kind == 1 {
                    (fixed_lit(), fixed_dist())
                } else {
                    // пере-разбор таблиц из заголовка (те же биты)
                    let mut bits_vec = Vec::with_capacity(bit_len);
                    for j in 0..bit_len {
                        bits_vec.push(get(j) as u8);
                    }
                    let mut hr = HdrBits { bits: bits_vec, pos: 3 };
                    let t = read_dyn_tables(&mut hr)?;
                    t
                };
                emit_tokens(
                    &mut w, rec, &mut pos, &lit, &dist, &mut out, block_raw_len,
                )?;
            }
            _ => return Err("preflate: неизвестный тип блока".into()),
        }
    }
    Ok(w.finish(pad))
}

/// Битовый источник поверх вектора битов (для пере-разбора заголовка).
struct HdrBits {
    bits: Vec<u8>,
    pos: usize,
}

impl BitSource for HdrBits {
    fn next_bit(&mut self) -> Result<u32, String> {
        if self.pos >= self.bits.len() {
            return Err("preflate: обрыв заголовка".into());
        }
        let b = self.bits[self.pos];
        self.pos += 1;
        Ok(b as u32)
    }
    fn next_bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            v |= self.next_bit()? << i;
        }
        Ok(v)
    }
    fn peek_bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            let j = self.pos + i as usize;
            let b = if j < self.bits.len() { self.bits[j] } else { 0 };
            v |= (b as u32) << i;
        }
        Ok(v)
    }
    fn skip(&mut self, n: u32) -> Result<(), String> {
        self.pos += n as usize;
        Ok(())
    }
}

/// Выдать токены блока: литералы из raw, матчи копированием из общего
/// выхода, EOB в конце.
#[allow(clippy::too_many_arguments)]
fn emit_tokens(
    w: &mut BitWriter,
    rec: &[u8],
    pos: &mut usize,
    lit: &Huff,
    dist: &Huff,
    out: &mut Vec<u8>,
    block_raw_len: usize,
) -> Result<(), String> {
    let mut emitted = 0usize;
    let mut tc = TokenCursor {
        data: rec,
        pos: *pos,
        emitted: 0,
        raw_len: block_raw_len as u64,
        want_lit: true,
        done: false,
    };
    while let Some(tok) = tc.next()? {
        match tok {
            Tok::Lits(bytes) => {
                for b in bytes {
                    out.push(b);
                    lit.encode(w, b as u16)?;
                    emitted += 1;
                }
            }
            Tok::Match(len, d, alt) => {
                if d as usize > out.len() {
                    return Err("preflate: журнал нарушен (дистанция)".into());
                }
                let lc = if len == 258 && alt { 27 } else { len_code(len) };
                lit.encode(w, (257 + lc) as u16)?;
                w.bits((len - LEN_BASE[lc]) as u32, LEN_EXTRA[lc] as u32);
                let dc = dist_code(d);
                dist.encode(w, dc as u16)?;
                w.bits((d - DIST_BASE[dc]) as u32, DIST_EXTRA[dc] as u32);
                for _ in 0..len {
                    let b = out[out.len() - d as usize];
                    out.push(b);
                }
                emitted += len as usize;
            }
        }
    }
    *pos = tc.pos;
    if emitted != block_raw_len {
        return Err("preflate: блок не собран".into());
    }
    // EOB
    lit.encode(w, 256)
}

// === Контрольные суммы ===

/// CRC32 (IEEE), таблица в const-вычислении.
const fn build_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = build_crc_table();

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = CRC_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

// === ASPL-контейнер хранения ===

pub const KIND_PNG: u8 = 1;

/// Универсальный контейнер: b"ASPL" + v1 + kind + u64 orig_len +
/// u64 rec_len + rec + raw.
pub fn pack_aspl(kind: u8, orig_len: u64, rec: &[u8], raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(22 + rec.len() + raw.len());
    out.extend_from_slice(b"ASPL");
    out.push(1);
    out.push(kind);
    out.extend_from_slice(&orig_len.to_le_bytes());
    out.extend_from_slice(&(rec.len() as u64).to_le_bytes());
    out.extend_from_slice(rec);
    out.extend_from_slice(raw);
    out
}

/// Разобрать ASPL (для извлечения на стороне core).
pub fn unpack_aspl(blob: &[u8]) -> Result<(u8, u64, &[u8], &[u8]), String> {
    if blob.len() < 22 || &blob[..4] != b"ASPL" || blob[4] != 1 {
        return Err("preflate: неверный ASPL".into());
    }
    let kind = blob[5];
    let orig_len = u64::from_le_bytes(blob[6..14].try_into().unwrap());
    let rec_len = u64::from_le_bytes(blob[14..22].try_into().unwrap()) as usize;
    if 22 + rec_len > blob.len() {
        return Err("preflate: обрыв ASPL".into());
    }
    let rec = &blob[22..22 + rec_len];
    let raw = &blob[22 + rec_len..];
    Ok((kind, orig_len, rec, raw))
}

// === PNG-контейнер ===

struct PngChunkRef {
    kind: [u8; 4],
    data: (usize, usize), // диапазон данных в файле
}

fn png_chunks(data: &[u8]) -> Result<Vec<PngChunkRef>, String> {
    if data.len() < 8 || &data[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("png: неверная сигнатура".into());
    }
    let mut pos = 8usize;
    let mut out = Vec::new();
    while pos + 8 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        if pos + 12 + len > data.len() {
            return Err("png: обрыв чанка".into());
        }
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
        let crc = u32::from_be_bytes(
            data[pos + 8 + len..pos + 12 + len].try_into().unwrap(),
        );
        if crc32(&data[pos + 4..pos + 8 + len]) != crc {
            return Err("png: CRC чанка не совпал".into());
        }
        out.push(PngChunkRef {
            kind,
            data: (pos + 8, pos + 8 + len),
        });
        pos += 12 + len;
        if kind == *b"IEND" {
            break;
        }
    }
    if pos != data.len() {
        return Err("png: данные после IEND".into());
    }
    Ok(out)
}

/// Разобрать PNG: единственный подряд идущий диапазон IDAT-чанков → zlib
/// → preflate split. rec: PNG1 + zlib hdr (2) + rec deflate + adler (4) +
/// длины IDAT-чанков + скелет файла.
pub fn png_split(file: &[u8]) -> Result<Split, String> {
    let chunks = png_chunks(file)?;
    let mut idat: Vec<(usize, usize)> = Vec::new(); // (индекс, длина данных)
    for (i, ch) in chunks.iter().enumerate() {
        if ch.kind == *b"IDAT" {
            if let Some(&(li, _)) = idat.last() {
                if li + 1 != i {
                    return Err("png: IDAT не подряд".into());
                }
            }
            idat.push((i, ch.data.1 - ch.data.0));
        }
    }
    if idat.is_empty() {
        return Err("png: нет IDAT".into());
    }
    // IDAT не должны перемежаться другими чанками
    let first = idat[0].0;
    let last = idat[idat.len() - 1].0;
    if last - first + 1 != idat.len() {
        return Err("png: IDAT не подряд".into());
    }
    let mut z = Vec::new();
    for (i, _) in &idat {
        let (a, b) = chunks[*i].data;
        z.extend_from_slice(&file[a..b]);
    }
    if z.len() < 6 {
        return Err("png: короткий zlib".into());
    }
    if z[0] & 0x0F != 8 || z[0] >> 4 > 7 || z[1] & 0x20 != 0 {
        return Err("png: неподдерживаемый zlib".into());
    }
    let deflate = &z[2..z.len() - 4];
    let stored_adler = u32::from_be_bytes(z[z.len() - 4..].try_into().unwrap());
    let s = split(deflate)?;
    if adler32(&s.raw) != stored_adler {
        return Err("png: adler32 не совпал".into());
    }
    let mut rec = Vec::with_capacity(s.rec.len() + 64);
    rec.extend_from_slice(b"PNG1");
    rec.extend_from_slice(&z[..2]);
    put_varint(&mut rec, s.rec.len() as u64);
    rec.extend_from_slice(&s.rec);
    rec.extend_from_slice(&stored_adler.to_be_bytes());
    put_varint(&mut rec, idat.len() as u64);
    for (_, l) in &idat {
        put_varint(&mut rec, *l as u64);
    }
    // скелет: все чанки по порядку; IDAT → маркер 0, остальные verbatim
    rec.extend_from_slice(b"SKEL");
    put_varint(&mut rec, chunks.len() as u64);
    for ch in &chunks {
        if ch.kind == *b"IDAT" {
            rec.push(0);
        } else {
            rec.push(1);
            rec.extend_from_slice(&ch.kind);
            let (a, b) = ch.data;
            put_varint(&mut rec, (b - a) as u64);
            rec.extend_from_slice(&file[a..b]);
        }
    }
    Ok(Split { raw: s.raw, rec })
}

/// Проверить обратимость PNG: recombine == исходный файл байт-в-байт.
pub fn png_split_checked(file: &[u8]) -> Option<Split> {
    let s = png_split(file).ok()?;
    let back = png_recombine(&s.raw, &s.rec).ok()?;
    if back == file {
        Some(s)
    } else {
        None
    }
}

/// Собрать PNG байт-в-байт из (raw, rec).
pub fn png_recombine(raw: &[u8], rec: &[u8]) -> Result<Vec<u8>, String> {
    if rec.len() < 8 || &rec[..4] != b"PNG1" {
        return Err("preflate: неверный PNG-журнал".into());
    }
    let mut pos = 4usize;
    let zhdr = [rec[pos], rec[pos + 1]];
    pos += 2;
    let defl_len = get_varint(rec, &mut pos)? as usize;
    if pos + defl_len + 4 > rec.len() {
        return Err("preflate: обрыв PNG-журнала".into());
    }
    let defl_rec = &rec[pos..pos + defl_len];
    pos += defl_len;
    let adler = u32::from_be_bytes(rec[pos..pos + 4].try_into().unwrap());
    pos += 4;
    let n_idat = get_varint(rec, &mut pos)? as usize;
    let mut idat_lens = Vec::with_capacity(n_idat);
    for _ in 0..n_idat {
        idat_lens.push(get_varint(rec, &mut pos)? as usize);
    }
    // deflate байт-в-байт
    let deflate = recombine(raw, defl_rec)?;
    if adler32(raw) != adler {
        return Err("png: adler32 восстановления не совпал".into());
    }
    let mut z = Vec::with_capacity(2 + deflate.len() + 4);
    z.extend_from_slice(&zhdr);
    z.extend_from_slice(&deflate);
    z.extend_from_slice(&adler.to_be_bytes());
    if z.len() != idat_lens.iter().sum::<usize>() {
        return Err("png: длины IDAT не сходятся".into());
    }
    // скелет
    if rec.len() < pos + 4 || &rec[pos..pos + 4] != b"SKEL" {
        return Err("preflate: нет скелета PNG".into());
    }
    pos += 4;
    let n_chunks = get_varint(rec, &mut pos)? as usize;
    let mut out = Vec::with_capacity(raw.len() + 256);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut idat_used = 0usize;
    for _ in 0..n_chunks {
        let tag = *rec.get(pos).ok_or("preflate: обрыв скелета")?;
        pos += 1;
        if tag == 0 {
            // IDAT: длина из журнала, данные из zlib-потока по порядку
            let l = idat_lens
                .get(idat_used)
                .copied()
                .ok_or("preflate: IDAT в скелете больше журнала")?;
            idat_used += 1;
            if idat_used > n_idat {
                return Err("preflate: слишком много IDAT".into());
            }
            let start = idat_lens[..idat_used - 1].iter().sum::<usize>();
            out.extend_from_slice(&(l as u32).to_be_bytes());
            out.extend_from_slice(b"IDAT");
            out.extend_from_slice(&z[start..start + l]);
            out.extend_from_slice(&crc32(&out[out.len() - 4 - l..]).to_be_bytes());
        } else {
            if pos + 4 > rec.len() {
                return Err("preflate: обрыв скелета".into());
            }
            let kind: [u8; 4] = rec[pos..pos + 4].try_into().unwrap();
            pos += 4;
            let l = get_varint(rec, &mut pos)? as usize;
            if pos + l > rec.len() {
                return Err("preflate: обрыв скелета".into());
            }
            out.extend_from_slice(&(l as u32).to_be_bytes());
            out.extend_from_slice(&kind);
            out.extend_from_slice(&rec[pos..pos + l]);
            out.extend_from_slice(&crc32(&out[out.len() - 4 - l..]).to_be_bytes());
            pos += l;
        }
    }
    Ok(out)
}

// === ZIP-контейнер (zip/jar/apk/docx) ===

/// Запись центрального каталога.
struct ZipEntry {
    flags: u16,
    method: u16,
    crc: u32,
    comp: u32,
    uncomp: u32,
    local_off: u32,
}

const CD_SIG: u32 = 0x0201_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;

fn u16le(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(d[o..o + 2].try_into().unwrap())
}

fn u32le(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

/// Найти EOCD (последние 64 КиБ + комментарий) и разобрать центральный
/// каталог. Zip64 не поддерживается (jar/apk/docx в него не попадают).
fn zip_entries(file: &[u8]) -> Result<Vec<ZipEntry>, String> {
    if file.len() < 22 {
        return Err("zip: слишком короткий".into());
    }
    let search = file.len().saturating_sub(22 + 0xFFFF);
    let eocd = file[search..]
        .windows(4)
        .rposition(|w| u32le(w, 0) == EOCD_SIG)
        .map(|p| search + p)
        .ok_or("zip: EOCD не найден")?;
    if eocd + 22 > file.len() {
        return Err("zip: обрыв EOCD".into());
    }
    let total = u16le(file, eocd + 10) as usize;
    let cd_off = u32le(file, eocd + 16) as usize;
    let cd_size = u32le(file, eocd + 12) as usize;
    if total == 0xFFFF || cd_off == 0xFFFF_FFFF || cd_size == 0xFFFF_FFFF {
        return Err("zip: zip64 не поддерживается".into());
    }
    if cd_off + cd_size > eocd {
        return Err("zip: центральный каталог за EOCD".into());
    }
    let mut entries = Vec::with_capacity(total);
    let mut p = cd_off;
    for _ in 0..total {
        if p + 46 > file.len() || u32le(file, p) != CD_SIG {
            return Err("zip: обрыв центрального каталога".into());
        }
        let flags = u16le(file, p + 8);
        let method = u16le(file, p + 10);
        let crc = u32le(file, p + 16);
        let comp = u32le(file, p + 20);
        let uncomp = u32le(file, p + 24);
        let nlen = u16le(file, p + 28) as usize;
        let elen = u16le(file, p + 30) as usize;
        let clen = u16le(file, p + 32) as usize;
        let local_off = u32le(file, p + 42);
        entries.push(ZipEntry { flags, method, crc, comp, uncomp, local_off });
        p += 46 + nlen + elen + clen;
    }
    if p != cd_off + cd_size {
        return Err("zip: размер каталога не сходится".into());
    }
    Ok(entries)
}

/// Разобрать deflate-записи zip: позиции данных в файле + распакованные
/// данные (с проверкой CRC32). Прочие методы и шифрованные — пропускаются.
fn zip_deflate_entries(file: &[u8], entries: &[ZipEntry]) -> Result<Vec<(usize, usize, Vec<u8>)>, String> {
    let mut out = Vec::new();
    for e in entries {
        if e.method != 8 || e.flags & 0x1 != 0 || e.comp == 0 {
            continue;
        }
        // локальный заголовок: сигнатура, имя, extra — данные сразу после
        if e.local_off as usize + 30 > file.len() || u32le(file, e.local_off as usize) != 0x0403_4b50 {
            return Err("zip: локальный заголовок не найден".into());
        }
        let lo = e.local_off as usize;
        let nlen = u16le(file, lo + 26) as usize;
        let elen = u16le(file, lo + 28) as usize;
        let data_off = lo + 30 + nlen + elen;
        if data_off + e.comp as usize > file.len() {
            return Err("zip: данные записи за файлом".into());
        }
        let comp_data = &file[data_off..data_off + e.comp as usize];
        use std::io::Read as _;
        let mut rd = flate2::read::DeflateDecoder::new(comp_data);
        let mut raw = Vec::with_capacity(e.uncomp as usize);
        rd.read_to_end(&mut raw).map_err(|_: std::io::Error| "zip: inflate не удался")?;
        if raw.len() != e.uncomp as usize {
            return Err("zip: размер после inflate не совпал".into());
        }
        if crc32(&raw) != e.crc {
            return Err("zip: CRC32 записи не совпал".into());
        }
        out.push((data_off, e.comp as usize, raw));
    }
    // порядок локальных заголовков в файле может отличаться от порядка
    // центрального каталога — выравниваем по смещению данных
    out.sort_by_key(|(off, _, _)| *off);
    Ok(out)
}

/// Разобрать zip/jar/apk/docx: deflate-записи (метод 8, без шифрования)
/// переупаковываются через preflate; всё прочее хранится verbatim.
/// Журнал: `ZIP1` + varint(число записей) + на запись: varint(comp_len),
/// varint(uncomp_len), varint(len PRF1), PRF1; затем скелет `SKEL`:
/// varint(сегментов), сегмент: 0 = verbatim (varint len + байты),
/// 1 = deflate-запись (журнал и raw расходуются по порядку).
pub fn zip_split(file: &[u8]) -> Result<Split, String> {
    let entries = zip_entries(file)?;
    let defs = zip_deflate_entries(file, &entries)?;
    if defs.is_empty() {
        return Err("zip: нет deflate-записей".into());
    }
    let mut rec = Vec::with_capacity(file.len() / 4 + 64);
    rec.extend_from_slice(b"ZIP1");
    put_varint(&mut rec, defs.len() as u64);
    let mut raw = Vec::with_capacity(file.len() / 2);
    for (off, clen, data) in &defs {
        let defl = &file[*off..*off + *clen];
        let s = split(defl)?;
        if s.raw.len() != data.len() {
            return Err("zip: размер deflate/inflate не сходится".into());
        }
        put_varint(&mut rec, *clen as u64);
        put_varint(&mut rec, s.raw.len() as u64);
        put_varint(&mut rec, s.rec.len() as u64);
        rec.extend_from_slice(&s.rec);
        raw.extend_from_slice(data);
    }
    // скелет: непрерывный проход по файлу, deflate-записи — маркеры;
    // записи уже упорядочены по смещению данных
    rec.extend_from_slice(b"SKEL");
    let mut segs = Vec::new();
    let mut pos = 0usize;
    for (off, clen, _) in &defs {
        if *off > pos {
            segs.push((0u8, pos, off - pos));
        }
        segs.push((1, *off, *clen));
        pos = off + clen;
    }
    if pos < file.len() {
        segs.push((0, pos, file.len() - pos));
    }
    put_varint(&mut rec, segs.len() as u64);
    for (tag, off, len) in &segs {
        rec.push(*tag);
        put_varint(&mut rec, *len as u64);
        if *tag == 0 {
            rec.extend_from_slice(&file[*off..*off + *len]);
        }
    }
    Ok(Split { raw, rec })
}

/// Собрать zip байт-в-байт из (raw, rec).
pub fn zip_recombine(raw: &[u8], rec: &[u8]) -> Result<Vec<u8>, String> {
    if rec.len() < 4 || &rec[..4] != b"ZIP1" {
        return Err("preflate: неверный ZIP-журнал".into());
    }
    let mut pos = 4usize;
    let n = get_varint(rec, &mut pos)? as usize;
    let mut defls = Vec::with_capacity(n);
    let mut rpos = 0usize;
    for _ in 0..n {
        let clen = get_varint(rec, &mut pos)? as usize;
        let ulen = get_varint(rec, &mut pos)? as usize;
        let prf_len = get_varint(rec, &mut pos)? as usize;
        if pos + prf_len > rec.len() {
            return Err("preflate: обрыв ZIP-журнала".into());
        }
        let prf = &rec[pos..pos + prf_len];
        pos += prf_len;
        if rpos + ulen > raw.len() {
            return Err("preflate: raw короче ZIP-записи".into());
        }
        let defl = recombine(&raw[rpos..rpos + ulen], prf)?;
        if defl.len() != clen {
            return Err("preflate: длина deflate-записи не совпала".into());
        }
        rpos += ulen;
        defls.push(defl);
    }
    if rec.len() < pos + 4 || &rec[pos..pos + 4] != b"SKEL" {
        return Err("preflate: нет скелета ZIP".into());
    }
    pos += 4;
    let nsegs = get_varint(rec, &mut pos)? as usize;
    let mut out = Vec::with_capacity(raw.len() * 2);
    let mut di = 0usize;
    for _ in 0..nsegs {
        let tag = *rec.get(pos).ok_or("preflate: обрыв скелета ZIP")?;
        pos += 1;
        let l = get_varint(rec, &mut pos)? as usize;
        match tag {
            0 => {
                if pos + l > rec.len() {
                    return Err("preflate: обрыв скелета ZIP".into());
                }
                out.extend_from_slice(&rec[pos..pos + l]);
                pos += l;
            }
            1 => {
                let d = defls.get(di).ok_or("preflate: deflate-записей меньше маркеров")?;
                if d.len() != l {
                    return Err("preflate: длина маркера не совпала".into());
                }
                out.extend_from_slice(d);
                di += 1;
            }
            _ => return Err("preflate: неизвестный сегмент ZIP".into()),
        }
    }
    Ok(out)
}

/// Проверить обратимость zip: recombine == исходный файл байт-в-байт.
pub fn zip_split_checked(file: &[u8]) -> Option<Split> {
    let s = zip_split(file).ok()?;
    let back = zip_recombine(&s.raw, &s.rec).ok()?;
    if back == file {
        Some(s)
    } else {
        None
    }
}

// === Тесты ===

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn deflate_of(data: &[u8], level: u32) -> Vec<u8> {
        let mut e = flate2::write::DeflateEncoder::new(
            Vec::new(),
            flate2::Compression::new(level),
        );
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn zlib_of(data: &[u8], level: u32) -> Vec<u8> {
        let mut e = flate2::write::ZlibEncoder::new(
            Vec::new(),
            flate2::Compression::new(level),
        );
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn corpus(n: usize, seed: u64) -> Vec<u8> {
        let mut v = Vec::with_capacity(n);
        let mut s = seed;
        v.push((seed >> 33) as u8);
        // смесь случайных байтов и повторов — чтобы были матчи всех видов
        while v.len() < n {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            match (s >> 33) % 4 {
                0..=1 => v.push((s >> 40) as u8),
                2 => {
                    let d = ((s >> 20) as usize % 512).max(1);
                    let l = ((s >> 45) as usize % 64).max(3);
                    let start = v.len().saturating_sub(d);
                    for k in 0..l {
                        let b = v[start + k % (v.len() - start).max(1)];
                        v.push(b);
                    }
                }
                _ => {
                    let d = ((s >> 24) as usize % 60000).max(1).min(v.len());
                    let l = ((s >> 50) as usize % 200).max(3);
                    let start = v.len() - d;
                    for k in 0..l {
                        v.push(v[start + k]);
                    }
                }
            }
        }
        v.truncate(n);
        v
    }

    #[test]
    fn split_recombine_various_levels() {
        for level in [0u32, 1, 6, 9] {
            let data = corpus(1 << 20, 11);
            let defl = deflate_of(&data, level);
            let s = split(&defl).expect("split");
            assert_eq!(s.raw, data, "raw не совпал (level {level})");
            let back = recombine(&s.raw, &s.rec).expect("recombine");
            assert_eq!(back, defl, "recombine не байт-в-байт (level {level})");
        }
    }

    #[test]
    fn split_checked_accepts_and_rejects() {
        let data = corpus(256 * 1024, 12);
        let defl = deflate_of(&data, 9);
        assert!(split_checked(&defl).is_some());
        assert!(split_checked(&data).is_none(), "не-deflate не должен разбираться");
        let mut broken = defl.clone();
        let m = broken.len() / 2;
        broken[m] ^= 0xFF;
        // повреждение может как сломать разбор, так и дать другой валидный
        // поток — главное, что split_checked либо None, либо проверен
        if let Some(s) = split_checked(&broken) {
            assert_ne!(s.raw, data);
        }
    }

    #[test]
    fn zlib_adler_and_crc() {
        let data = corpus(64 * 1024, 13);
        let z = zlib_of(&data, 6);
        // adler32 в конце zlib-потока
        let a = u32::from_be_bytes(z[z.len() - 4..].try_into().unwrap());
        assert_eq!(adler32(&data), a);
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
    }

    fn make_png(idat_split: bool, level: u32) -> Vec<u8> {
        // мини-PNG: IHDR (1×N, 8 бит, truecolor) + IDAT + IEND
        let w: u32 = 64;
        let h: u32 = 128;
        let mut raw_img = Vec::with_capacity(h as usize * (1 + 3 * w as usize));
        let mut s = 0x5EED_0001u64;
        for _ in 0..h {
            raw_img.push(0); // фильтр none
            for _ in 0..w {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                raw_img.push((s >> 33) as u8);
                raw_img.push((s >> 41) as u8);
                raw_img.push((s >> 49) as u8);
            }
        }
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let z = zlib_of(&raw_img, level);
        let chunk = |kind: &[u8; 4], data: &[u8]| -> Vec<u8> {
            let mut c = Vec::with_capacity(12 + data.len());
            c.extend_from_slice(&(data.len() as u32).to_be_bytes());
            c.extend_from_slice(kind);
            c.extend_from_slice(data);
            let crc = crc32(&c[4..]);
            c.extend_from_slice(&crc.to_be_bytes());
            c
        };
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&chunk(b"IHDR", &ihdr));
        if idat_split {
            let m = z.len() / 2;
            png.extend_from_slice(&chunk(b"IDAT", &z[..m]));
            png.extend_from_slice(&chunk(b"IDAT", &z[m..]));
        } else {
            png.extend_from_slice(&chunk(b"IDAT", &z));
        }
        png.extend_from_slice(&chunk(b"IEND", b""));
        png
    }

    #[test]
    fn png_split_recombine_bit_exact() {
        for level in [1u32, 6, 9] {
            for split_idat in [false, true] {
                let png = make_png(split_idat, level);
                let s = png_split_checked(&png)
                    .unwrap_or_else(|| panic!("png_split_checked (level {level}, split {split_idat})"));
                let back = png_recombine(&s.raw, &s.rec).expect("png_recombine");
                assert_eq!(back, png, "PNG не собрался байт-в-байт");
            }
        }
    }

    #[test]
    fn aspl_roundtrip() {
        let png = make_png(true, 9);
        let s = png_split_checked(&png).expect("split");
        let blob = pack_aspl(KIND_PNG, png.len() as u64, &s.rec, &s.raw);
        let (kind, orig, rec, raw) = unpack_aspl(&blob).expect("unpack");
        assert_eq!(kind, KIND_PNG);
        assert_eq!(orig, png.len() as u64);
        assert_eq!(png_recombine(raw, rec).unwrap(), png);
    }

    /// Синтетический zip: 3 записи — 2 deflate (уровни 1 и 9), 1 stored,
    /// имена с разной длиной, stored-запись содержит байты PK-сигнатур.
    fn make_zip() -> Vec<u8> {
        let mut file = Vec::new();
        let mut cd = Vec::new();
        let mut cd_count = 0u16;
        let mut entry = |file: &mut Vec<u8>, cd: &mut Vec<u8>, name: &[u8], method: u16, data: &[u8]| {
            let off = file.len() as u32;
            let (comp, crc, method, comp_data) = if method == 8 {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(9));
                e.write_all(data).unwrap();
                let c = e.finish().unwrap();
                (c.len() as u32, crc32(data), 8u16, c)
            } else {
                (data.len() as u32, crc32(data), 0u16, data.to_vec())
            };
            file.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            file.extend_from_slice(&20u16.to_le_bytes()); // version needed
            file.extend_from_slice(&0u16.to_le_bytes()); // flags
            file.extend_from_slice(&method.to_le_bytes());
            file.extend_from_slice(&0u16.to_le_bytes()); // time
            file.extend_from_slice(&0u16.to_le_bytes()); // date
            file.extend_from_slice(&crc.to_le_bytes());
            file.extend_from_slice(&comp.to_le_bytes());
            file.extend_from_slice(&(data.len() as u32).to_le_bytes());
            file.extend_from_slice(&(name.len() as u16).to_le_bytes());
            file.extend_from_slice(&0u16.to_le_bytes()); // extra len
            file.extend_from_slice(name);
            file.extend_from_slice(&comp_data);
            // центральный каталог
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes()); // version made
            cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
            cd.extend_from_slice(&0u16.to_le_bytes()); // flags
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // time
            cd.extend_from_slice(&0u16.to_le_bytes()); // date
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&comp.to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk start
            cd.extend_from_slice(&0u16.to_le_bytes()); // int attrs
            cd.extend_from_slice(&0u32.to_le_bytes()); // ext attrs
            cd.extend_from_slice(&off.to_le_bytes());
            cd.extend_from_slice(name);
            cd_count += 1;
        };
        entry(&mut file, &mut cd, b"a.txt", 8, &b"repeating text repeating text ".repeat(3000));
        entry(&mut file, &mut cd, b"lib/payload.bin", 0, &b"PK\x03\x04 fake sig inside stored entry ".repeat(2000));
        entry(&mut file, &mut cd, b"b.txt", 8, &b"other content other content ".repeat(4000));
        let cd_off = file.len() as u32;
        let cd_size = cd.len() as u32;
        file.extend_from_slice(&cd);
        file.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        file.extend_from_slice(&0u16.to_le_bytes()); // disk
        file.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        file.extend_from_slice(&cd_count.to_le_bytes());
        file.extend_from_slice(&cd_count.to_le_bytes());
        file.extend_from_slice(&cd_size.to_le_bytes());
        file.extend_from_slice(&cd_off.to_le_bytes());
        file.extend_from_slice(&0u16.to_le_bytes()); // comment len
        file
    }

    #[test]
    fn zip_split_recombine_bit_exact() {
        let zip = make_zip();
        let s = zip_split_checked(&zip)
            .unwrap_or_else(|| panic!("zip_split_checked"));
        let back = zip_recombine(&s.raw, &s.rec).expect("zip_recombine");
        assert_eq!(back, zip, "zip не собрался байт-в-байт");
        // stored-запись содержала PK-сигнатуры — сканер не должен на них ловиться
        assert!(s.raw.len() > 40_000);
    }
}
