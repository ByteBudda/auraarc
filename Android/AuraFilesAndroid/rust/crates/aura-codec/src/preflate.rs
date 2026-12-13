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
        self.next_bits(1)
    }
    fn next_bits(&mut self, n: u32) -> Result<u32, String> {
        if n > 32 {
            return Err("deflate: слишком длинное поле битов".into());
        }
        let total_bits = self
            .data
            .len()
            .checked_mul(8)
            .ok_or("deflate: длина потока переполнена")?;
        let end = self
            .pos
            .checked_add(n as usize)
            .filter(|&end| end <= total_bits)
            .ok_or("deflate: обрыв потока")?;
        let value = self.peek_bits(n)?;
        self.pos = end;
        Ok(value)
    }
    fn peek_bits(&mut self, n: u32) -> Result<u32, String> {
        if n > 32 {
            return Err("deflate: слишком длинное поле битов".into());
        }
        if n == 0 {
            return Ok(0);
        }
        // Собираем максимум пять соседних байтов в 64-битное окно. Нули за
        // концом ввода сохраняют старую peek-семантику; следующий skip/next
        // всё равно проверит, что реальные биты присутствуют.
        let byte_pos = self.pos >> 3;
        let bit_offset = (self.pos & 7) as u32;
        let needed = (bit_offset + n).div_ceil(8) as usize;
        let available = self.data.len().saturating_sub(byte_pos).min(needed);
        let mut word = 0u64;
        for index in 0..available {
            word |= (self.data[byte_pos + index] as u64) << (index * 8);
        }
        let mask = if n == 32 {
            u32::MAX as u64
        } else {
            (1u64 << n) - 1
        };
        Ok(((word >> bit_offset) & mask) as u32)
    }
    fn skip(&mut self, n: u32) -> Result<(), String> {
        let total_bits = self
            .data
            .len()
            .checked_mul(8)
            .ok_or("deflate: длина потока переполнена")?;
        let end = self
            .pos
            .checked_add(n as usize)
            .filter(|&end| end <= total_bits)
            .ok_or("deflate: обрыв потока")?;
        self.pos = end;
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
    max_len: usize,
}

impl BitWriter {
    fn new(max_len: usize) -> Self {
        BitWriter {
            out: Vec::new(),
            buf: 0,
            cnt: 0,
            max_len,
        }
    }
    fn bits(&mut self, v: u32, n: u32) -> Result<(), String> {
        if n > 32 || self.cnt.checked_add(n).is_none_or(|cnt| cnt > 64) {
            return Err("preflate: недопустимая длина битовой записи".into());
        }
        self.buf |= (v as u64) << self.cnt;
        self.cnt += n;
        while self.cnt >= 8 {
            if self.out.len() >= self.max_len {
                return Err("preflate: восстановленный DEFLATE превышает лимит".into());
            }
            if self.out.len() == self.out.capacity() {
                self.out
                    .try_reserve(1)
                    .map_err(|_| "preflate: не удалось выделить память для DEFLATE")?;
            }
            self.out.push((self.buf & 0xFF) as u8);
            self.buf >>= 8;
            self.cnt -= 8;
        }
        Ok(())
    }
    fn align(&mut self) -> Result<(), String> {
        if self.cnt > 0 {
            self.bits(0, 8 - self.cnt)?;
        }
        Ok(())
    }
    /// Код Хаффмана: старший бит кода — первым (RFC 1951). Разворачиваем
    /// порядок один раз и записываем целое поле в аккумулятор вместо цикла
    /// с отдельным вызовом `bits` на каждый разряд.
    fn code(&mut self, code: u16, len: u8) -> Result<(), String> {
        let mut reversed = 0u32;
        for bit in 0..len {
            reversed = (reversed << 1) | ((code >> bit) & 1) as u32;
        }
        self.bits(reversed, len as u32)
    }
    fn finish(mut self, pad: (u8, u8)) -> Result<Vec<u8>, String> {
        for i in 0..pad.0 {
            self.bits(((pad.1 >> i) & 1) as u32, 1)?;
        }
        if self.cnt > 0 {
            if self.out.len() >= self.max_len {
                return Err("preflate: восстановленный DEFLATE превышает лимит".into());
            }
            if self.out.len() == self.out.capacity() {
                self.out
                    .try_reserve(1)
                    .map_err(|_| "preflate: не удалось выделить память для DEFLATE")?;
            }
            self.out.push((self.buf & 0xFF) as u8);
        }
        Ok(self.out)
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
/// Preflate применяется только к контейнерам до 256 МиБ; держим те же
/// пределы на распакованный поток и журнал при обработке недоверенных данных.
const MAX_PREFLATE_OUTPUT: usize = 256 * 1024 * 1024;
const MAX_PREFLATE_JOURNAL: usize = 512 * 1024 * 1024;
const MAX_PREFLATE_BLOCKS: usize = 1_000_000;

impl Huff {
    fn from_lengths(lens: &[u8], allow_incomplete: bool) -> Result<Huff, String> {
        if lens.iter().any(|&len| len > 15) {
            return Err("deflate: длина кода Хаффмана больше 15".into());
        }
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
        Ok(Huff {
            enc,
            root,
            long,
            max_len,
        })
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
                    return Ok(sym);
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
            return Ok(sym);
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
            return Ok(sym);
        }
        // окно целиком — префикс какого-то длинного кода
        s.skip(ROOT_BITS)?;
        let mut code = w as u16;
        let mut len = ROOT_BITS as u8;
        while len < self.max_len {
            code = (code << 1) | s.next_bit()? as u16;
            len += 1;
            if let Some(&sym) = self.long.get(&(len, code)) {
                return Ok(sym);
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
        w.code(c, l)
    }
}

fn fixed_lit() -> Result<Huff, String> {
    let mut lens = vec![0u8; 288];
    for (i, l) in lens.iter_mut().enumerate() {
        *l = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    Huff::from_lengths(&lens, false)
}

fn fixed_dist() -> Result<Huff, String> {
    let lens = vec![5u8; 30];
    Huff::from_lengths(&lens, true)
}

// === Таблицы len/dist (RFC 1951, §3.2.5) ===

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CLC_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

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

fn append_journal(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    let end = out
        .len()
        .checked_add(bytes.len())
        .filter(|&end| end <= MAX_PREFLATE_JOURNAL)
        .ok_or("preflate: журнал превышает лимит")?;
    if end > out.capacity() {
        out.try_reserve(bytes.len())
            .map_err(|_| "preflate: не удалось выделить память для журнала")?;
    }
    out.extend_from_slice(bytes);
    Ok(())
}

fn push_journal(out: &mut Vec<u8>, byte: u8) -> Result<(), String> {
    append_journal(out, &[byte])
}

fn put_varint_journal(out: &mut Vec<u8>, mut value: u64) -> Result<(), String> {
    let mut bytes = [0u8; 10];
    let mut len = 0usize;
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        bytes[len] = byte;
        len += 1;
        if value == 0 {
            break;
        }
    }
    append_journal(out, &bytes[..len])
}

pub(crate) fn get_varint(data: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut value = 0u64;
    for byte_index in 0..10 {
        let byte = *data.get(*pos).ok_or("preflate: обрыв varint")?;
        *pos = pos
            .checked_add(1)
            .ok_or("preflate: позиция varint переполнена")?;
        let payload = (byte & 0x7F) as u64;
        if byte_index == 9 && (byte & 0x80 != 0 || payload > 1) {
            return Err("preflate: переполнение varint".into());
        }
        value |= payload << (byte_index * 7);
        if byte & 0x80 == 0 {
            if byte_index > 0 && payload == 0 {
                return Err("preflate: неканонический varint".into());
            }
            return Ok(value);
        }
    }
    Err("preflate: слишком длинный varint".into())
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
            let new_len = out
                .len()
                .checked_add(1)
                .filter(|&len| len <= MAX_PREFLATE_OUTPUT)
                .ok_or("preflate: распакованный поток превышает лимит")?;
            if new_len > out.capacity() {
                out.try_reserve(1)
                    .map_err(|_| "preflate: не удалось выделить память для данных")?;
            }
            if lit_bytes.len() == lit_bytes.capacity() {
                lit_bytes
                    .try_reserve(1)
                    .map_err(|_| "preflate: не удалось выделить память для литералов")?;
            }
            out.push(sym as u8);
            lit_bytes.push(sym as u8);
        } else if sym == 256 {
            toks.try_reserve(1)
                .map_err(|_| "preflate: не удалось выделить память для токенов")?;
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
            let new_len = out
                .len()
                .checked_add(len as usize)
                .filter(|&len| len <= MAX_PREFLATE_OUTPUT)
                .ok_or("preflate: распакованный поток превышает лимит")?;
            if new_len > out.capacity() {
                out.try_reserve(len as usize)
                    .map_err(|_| "preflate: не удалось выделить память для данных")?;
            }
            toks.try_reserve(2)
                .map_err(|_| "preflate: не удалось выделить память для токенов")?;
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
fn put_tokens(out: &mut Vec<u8>, toks: &[Tok], raw_len: u64) -> Result<(), String> {
    let mut emitted = 0u64;
    for token in toks {
        match token {
            Tok::Lits(bytes) => {
                put_varint_journal(
                    out,
                    u64::try_from(bytes.len())
                        .map_err(|_| "preflate: длина литералов не помещается в varint")?,
                )?;
                append_journal(out, bytes)?;
                emitted = emitted
                    .checked_add(bytes.len() as u64)
                    .ok_or("preflate: длина токенов переполнена")?;
            }
            Tok::Match(len, dist, alt) => {
                if !(3..=258).contains(len) || *dist == 0 || *dist > 32768 {
                    return Err("preflate: некорректный внутренний токен".into());
                }
                put_varint_journal(out, (*len - 3) as u64)?;
                put_varint_journal(out, *dist as u64)?;
                if *len == 258 {
                    put_varint_journal(out, u64::from(*alt))?;
                }
                emitted = emitted
                    .checked_add(*len as u64)
                    .ok_or("preflate: длина токенов переполнена")?;
            }
        }
    }
    if emitted != raw_len {
        return Err("preflate: токены не покрывают длину блока".into());
    }
    Ok(())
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
            let n = usize::try_from(get_varint(self.data, &mut self.pos)?)
                .map_err(|_| "preflate: длина литералов вне адресного пространства")?;
            let end = self
                .pos
                .checked_add(n)
                .filter(|&end| end <= self.data.len())
                .ok_or("preflate: обрыв литералов журнала")?;
            let emitted = self
                .emitted
                .checked_add(n as u64)
                .filter(|&count| count <= self.raw_len)
                .ok_or("preflate: литералы превышают блок")?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(n)
                .map_err(|_| "preflate: не удалось выделить память для литералов")?;
            bytes.extend_from_slice(&self.data[self.pos..end]);
            self.pos = end;
            self.emitted = emitted;
            if self.emitted == self.raw_len {
                self.done = true;
            } else {
                self.want_lit = false;
            }
            Ok(Some(Tok::Lits(bytes)))
        } else {
            let length_extra = get_varint(self.data, &mut self.pos)?;
            if length_extra > 255 {
                return Err("preflate: длина совпадения вне диапазона".into());
            }
            let len = 3 + length_extra as u16;
            let distance = get_varint(self.data, &mut self.pos)?;
            if !(1..=32768).contains(&distance) {
                return Err("preflate: дистанция вне диапазона".into());
            }
            let alt = if len == 258 {
                match get_varint(self.data, &mut self.pos)? {
                    0 => false,
                    1 => true,
                    _ => return Err("preflate: некорректный alt-флаг".into()),
                }
            } else {
                false
            };
            let emitted = self
                .emitted
                .checked_add(len as u64)
                .filter(|&count| count <= self.raw_len)
                .ok_or("preflate: матч превышает блок")?;
            self.emitted = emitted;
            self.want_lit = true;
            Ok(Some(Tok::Match(len, distance as u16, alt)))
        }
    }
}

/// Биты заголовка блока, упакованные в байты (LSB-first).
fn pack_bits(bits: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; bits.len().div_ceil(8)];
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
fn dtok(
    lit: &Huff,
    dist: &Huff,
    r: &mut BitReader,
    raw: &mut Vec<u8>,
) -> Result<(Vec<Tok>, u64), String> {
    decode_tokens(r, lit, dist, raw)
}

pub fn split(deflate: &[u8]) -> Result<Split, String> {
    if deflate.is_empty() {
        return Err("preflate: пустой поток".into());
    }
    if deflate.len() > MAX_PREFLATE_JOURNAL || deflate.len().checked_mul(8).is_none() {
        return Err("preflate: входной DEFLATE-поток превышает лимит".into());
    }
    let mut r = BitReader::new(deflate);
    let mut raw = Vec::new();
    raw.try_reserve_exact(deflate.len().min(1 << 20))
        .map_err(|_| "preflate: не удалось выделить буфер распаковки")?;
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
                while !r.consumed().is_multiple_of(8) {
                    hdr_bits.push(r.next_bit()? as u8);
                }
                let l1 = r.next_bits(16)? as usize;
                let l2 = r.next_bits(16)? as usize;
                if l1 != (!l2 & 0xFFFF) {
                    return Err("deflate: LEN/NLEN не совпали".into());
                }
                let byte_pos = r.consumed() / 8;
                let byte_end = byte_pos
                    .checked_add(l1)
                    .filter(|&end| end <= deflate.len())
                    .ok_or("deflate: обрыв stored-блока")?;
                let raw_end = raw
                    .len()
                    .checked_add(l1)
                    .filter(|&end| end <= MAX_PREFLATE_OUTPUT)
                    .ok_or("preflate: распакованный поток превышает лимит")?;
                if raw_end > raw.capacity() {
                    raw.try_reserve(l1)
                        .map_err(|_| "preflate: не удалось выделить память для stored-блока")?;
                }
                raw.extend_from_slice(&deflate[byte_pos..byte_end]);
                r.skip((l1 as u32) * 8)?;
                (Vec::new(), l1 as u64)
            }
            1 => {
                let lit = fixed_lit()?;
                let dist = fixed_dist()?;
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
        if blocks.len() >= MAX_PREFLATE_BLOCKS {
            return Err("preflate: слишком много DEFLATE-блоков".into());
        }
        blocks
            .try_reserve(1)
            .map_err(|_| "preflate: не удалось выделить таблицу блоков")?;
        blocks.push(BlockRec {
            kind,
            raw_len,
            hdr_bits,
            toks,
        });
        if final_bit == 1 {
            break;
        }
    }
    let consumed = r.consumed();
    if consumed.div_ceil(8) != deflate.len() {
        return Err("preflate: мусор после конца потока".into());
    }
    let pad = tail_bits(deflate, consumed);
    let mut rec = Vec::new();
    rec.try_reserve_exact(deflate.len().min(1 << 20))
        .map_err(|_| "preflate: не удалось выделить журнал")?;
    append_journal(&mut rec, b"PRF1")?;
    push_journal(&mut rec, pad.0)?;
    push_journal(&mut rec, pad.1)?;
    put_varint_journal(&mut rec, blocks.len() as u64)?;
    for block in &blocks {
        push_journal(&mut rec, block.kind)?;
        put_varint_journal(&mut rec, block.raw_len)?;
        put_varint_journal(&mut rec, block.hdr_bits.len() as u64)?;
        append_journal(&mut rec, &pack_bits(&block.hdr_bits))?;
        if block.kind != 0 {
            put_tokens(&mut rec, &block.toks, block.raw_len)?;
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
    if rec.len() < 6 || rec.len() > MAX_PREFLATE_JOURNAL || &rec[..4] != b"PRF1" {
        return Err("preflate: неверный или слишком большой журнал".into());
    }
    if raw.len() > MAX_PREFLATE_OUTPUT {
        return Err("preflate: распакованные данные превышают лимит".into());
    }
    let mut pos = 4usize;
    let pad = (rec[pos], rec[pos + 1]);
    pos += 2;
    if pad.0 > 7 || (pad.0 == 0 && pad.1 != 0) || (pad.0 > 0 && pad.1 >= (1u8 << pad.0)) {
        return Err("preflate: некорректные хвостовые биты".into());
    }
    let n_blocks = usize::try_from(get_varint(rec, &mut pos)?)
        .map_err(|_| "preflate: число блоков вне адресного пространства")?;
    let remaining = rec.len().saturating_sub(pos);
    if n_blocks == 0 || n_blocks > MAX_PREFLATE_BLOCKS || n_blocks > remaining / 3 {
        return Err("preflate: некорректное число блоков".into());
    }
    let mut w = BitWriter::new(MAX_PREFLATE_JOURNAL);
    let mut out = Vec::new(); // общий выход (окно сквозное)
    out.try_reserve_exact(raw.len())
        .map_err(|_| "preflate: не удалось выделить буфер результата")?;
    for _ in 0..n_blocks {
        let kind = *rec.get(pos).ok_or("preflate: обрыв журнала")?;
        pos += 1;
        let block_raw_len = usize::try_from(get_varint(rec, &mut pos)?)
            .map_err(|_| "preflate: длина блока вне адресного пространства")?;
        if block_raw_len > MAX_PREFLATE_OUTPUT {
            return Err("preflate: длина блока превышает лимит".into());
        }
        let block_end = out
            .len()
            .checked_add(block_raw_len)
            .filter(|&end| end <= raw.len())
            .ok_or("preflate: raw короче блока")?;
        let bit_len = usize::try_from(get_varint(rec, &mut pos)?)
            .map_err(|_| "preflate: длина заголовка вне адресного пространства")?;
        let max_header_bits = match kind {
            0 => 10,
            1 => 3,
            2 => 8192,
            _ => return Err("preflate: неизвестный тип блока".into()),
        };
        if bit_len < 3 || bit_len > max_header_bits || (kind == 1 && bit_len != 3) {
            return Err("preflate: некорректная длина заголовка блока".into());
        }
        if kind == 0 && block_raw_len > u16::MAX as usize {
            return Err("preflate: stored-блок длиннее 65535 байт".into());
        }
        let nbytes = bit_len
            .checked_add(7)
            .ok_or("preflate: длина заголовка переполнена")?
            / 8;
        let hdr_end = pos
            .checked_add(nbytes)
            .filter(|&end| end <= rec.len())
            .ok_or("preflate: обрыв заголовка блока")?;
        let hdr = &rec[pos..hdr_end];
        pos = hdr_end;
        let get = |j: usize| -> u32 { ((hdr[j >> 3] >> (j & 7)) & 1) as u32 };
        match kind {
            0 => {
                // Байты stored-блока лежат в raw на позиции уже собранного выхода.
                for j in 0..bit_len {
                    w.bits(get(j), 1)?;
                }
                w.align()?;
                w.bits(block_raw_len as u32, 16)?;
                w.bits(!(block_raw_len as u32) & 0xFFFF, 16)?;
                w.align()?;
                let start = out.len();
                for &byte in &raw[start..block_end] {
                    w.bits(byte as u32, 8)?;
                    out.push(byte);
                }
            }
            1 | 2 => {
                for j in 0..bit_len {
                    w.bits(get(j), 1)?;
                }
                let (lit, dist) = if kind == 1 {
                    (fixed_lit()?, fixed_dist()?)
                } else {
                    // Пере-разбор таблиц из заголовка (те же биты).
                    let mut bits_vec = Vec::new();
                    bits_vec
                        .try_reserve_exact(bit_len)
                        .map_err(|_| "preflate: не удалось выделить заголовок Хаффмана")?;
                    for j in 0..bit_len {
                        bits_vec.push(get(j) as u8);
                    }
                    let mut hr = HdrBits {
                        bits: bits_vec,
                        pos: 3,
                    };
                    read_dyn_tables(&mut hr)?
                };
                emit_tokens(&mut w, rec, &mut pos, &lit, &dist, &mut out, block_raw_len)?;
            }
            _ => return Err("preflate: неизвестный тип блока".into()),
        }
        if out.len() != block_end {
            return Err("preflate: длина блока не совпала".into());
        }
    }
    if out.len() != raw.len() || pos != rec.len() {
        return Err("preflate: журнал не исчерпан или raw использован не полностью".into());
    }
    w.finish(pad)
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
    let block_end = out
        .len()
        .checked_add(block_raw_len)
        .filter(|&end| end <= MAX_PREFLATE_OUTPUT)
        .ok_or("preflate: восстановленный блок превышает лимит")?;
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
                let end = out
                    .len()
                    .checked_add(bytes.len())
                    .filter(|&end| end <= block_end)
                    .ok_or("preflate: литералы превышают длину блока")?;
                if end > out.capacity() {
                    out.try_reserve(bytes.len())
                        .map_err(|_| "preflate: не удалось выделить память для результата")?;
                }
                for b in bytes {
                    out.push(b);
                    lit.encode(w, b as u16)?;
                    emitted += 1;
                }
            }
            Tok::Match(len, d, alt) => {
                if d == 0 || d > 32768 || d as usize > out.len() || !(3..=258).contains(&len) {
                    return Err("preflate: журнал нарушен (длина или дистанция)".into());
                }
                let new_end = out
                    .len()
                    .checked_add(len as usize)
                    .filter(|&end| end <= block_end)
                    .ok_or("preflate: совпадение превышает длину блока")?;
                if new_end > out.capacity() {
                    out.try_reserve(len as usize)
                        .map_err(|_| "preflate: не удалось выделить память для результата")?;
                }
                let lc = if len == 258 && alt { 27 } else { len_code(len) };
                lit.encode(w, (257 + lc) as u16)?;
                w.bits((len - LEN_BASE[lc]) as u32, LEN_EXTRA[lc] as u32)?;
                let dc = dist_code(d);
                dist.encode(w, dc as u16)?;
                w.bits((d - DIST_BASE[dc]) as u32, DIST_EXTRA[dc] as u32)?;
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
            c = if c & 1 != 0 {
                0xEDB88320 ^ (c >> 1)
            } else {
                c >> 1
            };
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
    let mut orig_len_bytes = [0u8; 8];
    orig_len_bytes.copy_from_slice(&blob[6..14]);
    let orig_len = u64::from_le_bytes(orig_len_bytes);
    let mut rec_len_bytes = [0u8; 8];
    rec_len_bytes.copy_from_slice(&blob[14..22]);
    let rec_len = usize::try_from(u64::from_le_bytes(rec_len_bytes))
        .map_err(|_| "preflate: длина журнала ASPL вне адресного пространства")?;
    let rec_end = 22usize
        .checked_add(rec_len)
        .filter(|&end| end <= blob.len())
        .ok_or("preflate: обрыв ASPL")?;
    let rec = &blob[22..rec_end];
    let raw = &blob[rec_end..];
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
    if data.len() > MAX_PREFLATE_JOURNAL {
        return Err("png: файл превышает лимит preflate".into());
    }
    let mut pos = 8usize;
    let mut out = Vec::new();
    let mut saw_iend = false;
    while pos.checked_add(8).is_some_and(|end| end <= data.len()) {
        if out.len() >= MAX_PREFLATE_BLOCKS {
            return Err("png: слишком много чанков".into());
        }
        let len = usize::try_from(u32::from_be_bytes(
            data[pos..pos + 4]
                .try_into()
                .map_err(|_| "png: обрыв заголовка чанка")?,
        ))
        .map_err(|_| "png: длина чанка вне адресного пространства")?;
        let data_start = pos.checked_add(8).ok_or("png: позиция чанка переполнена")?;
        let data_end = data_start
            .checked_add(len)
            .ok_or("png: длина чанка переполнена")?;
        let chunk_end = data_end
            .checked_add(4)
            .filter(|&end| end <= data.len())
            .ok_or("png: обрыв чанка")?;
        let kind: [u8; 4] = data[pos + 4..data_start]
            .try_into()
            .map_err(|_| "png: обрыв типа чанка")?;
        let crc = u32::from_be_bytes(
            data[data_end..chunk_end]
                .try_into()
                .map_err(|_| "png: обрыв CRC чанка")?,
        );
        if crc32(&data[pos + 4..data_end]) != crc {
            return Err("png: CRC чанка не совпал".into());
        }
        out.try_reserve(1)
            .map_err(|_| "png: не удалось выделить таблицу чанков")?;
        out.push(PngChunkRef {
            kind,
            data: (data_start, data_end),
        });
        pos = chunk_end;
        if kind == *b"IEND" {
            saw_iend = true;
            break;
        }
    }
    if !saw_iend || pos != data.len() {
        return Err("png: отсутствует IEND или есть данные после него".into());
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
    let z_len = idat.iter().try_fold(0usize, |sum, (i, _)| {
        let (start, end) = chunks[*i].data;
        sum.checked_add(end - start)
            .ok_or("png: длина zlib-потока переполнена")
    })?;
    let mut z = Vec::new();
    z.try_reserve_exact(z_len)
        .map_err(|_| "png: не удалось выделить zlib-поток")?;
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
    let stored_adler = u32::from_be_bytes(
        z[z.len() - 4..]
            .try_into()
            .map_err(|_| "png: обрыв adler32")?,
    );
    let s = split(deflate)?;
    if adler32(&s.raw) != stored_adler {
        return Err("png: adler32 не совпал".into());
    }
    let mut rec = Vec::new();
    append_journal(&mut rec, b"PNG1")?;
    append_journal(&mut rec, &z[..2])?;
    put_varint_journal(&mut rec, s.rec.len() as u64)?;
    append_journal(&mut rec, &s.rec)?;
    append_journal(&mut rec, &stored_adler.to_be_bytes())?;
    put_varint_journal(&mut rec, idat.len() as u64)?;
    for (_, len) in &idat {
        put_varint_journal(&mut rec, *len as u64)?;
    }
    // Скелет: все чанки по порядку; IDAT → маркер 0, остальные verbatim.
    append_journal(&mut rec, b"SKEL")?;
    put_varint_journal(&mut rec, chunks.len() as u64)?;
    for chunk in &chunks {
        if chunk.kind == *b"IDAT" {
            push_journal(&mut rec, 0)?;
        } else {
            push_journal(&mut rec, 1)?;
            append_journal(&mut rec, &chunk.kind)?;
            let (start, end) = chunk.data;
            put_varint_journal(&mut rec, (end - start) as u64)?;
            append_journal(&mut rec, &file[start..end])?;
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
    if rec.len() < 8 || rec.len() > MAX_PREFLATE_JOURNAL || &rec[..4] != b"PNG1" {
        return Err("preflate: неверный или слишком большой PNG-журнал".into());
    }
    if raw.len() > MAX_PREFLATE_OUTPUT {
        return Err("preflate: распакованные PNG-данные превышают лимит".into());
    }
    let mut pos = 4usize;
    let zhdr = [rec[pos], rec[pos + 1]];
    pos += 2;
    let defl_len = usize::try_from(get_varint(rec, &mut pos)?)
        .map_err(|_| "preflate: длина DEFLATE-журнала вне адресного пространства")?;
    let defl_end = pos
        .checked_add(defl_len)
        .filter(|&end| {
            end.checked_add(4)
                .is_some_and(|with_adler| with_adler <= rec.len())
        })
        .ok_or("preflate: обрыв PNG-журнала")?;
    let defl_rec = &rec[pos..defl_end];
    pos = defl_end;
    let adler_end = pos
        .checked_add(4)
        .ok_or("preflate: позиция PNG переполнена")?;
    let adler = u32::from_be_bytes(
        rec[pos..adler_end]
            .try_into()
            .map_err(|_| "preflate: обрыв adler32 в PNG-журнале")?,
    );
    pos = adler_end;
    let n_idat = usize::try_from(get_varint(rec, &mut pos)?)
        .map_err(|_| "preflate: число IDAT вне адресного пространства")?;
    if n_idat == 0 || n_idat > MAX_PREFLATE_BLOCKS || n_idat > rec.len().saturating_sub(pos) {
        return Err("preflate: некорректное число IDAT".into());
    }
    let mut idat_lens = Vec::new();
    idat_lens
        .try_reserve_exact(n_idat)
        .map_err(|_| "preflate: не удалось выделить таблицу IDAT")?;
    for _ in 0..n_idat {
        let len = usize::try_from(get_varint(rec, &mut pos)?)
            .map_err(|_| "preflate: длина IDAT вне адресного пространства")?;
        if len > u32::MAX as usize {
            return Err("preflate: длина IDAT превышает формат PNG".into());
        }
        idat_lens.push(len);
    }
    let idat_total = idat_lens.iter().try_fold(0usize, |sum, &len| {
        sum.checked_add(len)
            .ok_or("preflate: сумма длин IDAT переполнена")
    })?;

    // DEFLATE восстанавливается байт-в-байт из журнала.
    let deflate = recombine(raw, defl_rec)?;
    if adler32(raw) != adler {
        return Err("png: adler32 восстановления не совпал".into());
    }
    let z_len = deflate
        .len()
        .checked_add(6)
        .filter(|&len| len <= MAX_PREFLATE_JOURNAL)
        .ok_or("preflate: восстановленный zlib-поток превышает лимит")?;
    let mut z = Vec::new();
    z.try_reserve_exact(z_len)
        .map_err(|_| "preflate: не удалось выделить zlib-поток")?;
    z.extend_from_slice(&zhdr);
    z.extend_from_slice(&deflate);
    z.extend_from_slice(&adler.to_be_bytes());
    if z.len() != idat_total {
        return Err("png: длины IDAT не сходятся".into());
    }

    // Скелет PNG.
    let skel_end = pos
        .checked_add(4)
        .filter(|&end| end <= rec.len())
        .ok_or("preflate: нет скелета PNG")?;
    if &rec[pos..skel_end] != b"SKEL" {
        return Err("preflate: нет скелета PNG".into());
    }
    pos = skel_end;
    let n_chunks = usize::try_from(get_varint(rec, &mut pos)?)
        .map_err(|_| "preflate: число PNG-чанков вне адресного пространства")?;
    if n_chunks == 0
        || n_chunks > MAX_PREFLATE_BLOCKS
        || n_chunks > rec.len().saturating_sub(pos) / 2
    {
        return Err("preflate: некорректное число PNG-чанков".into());
    }
    let mut out = Vec::new();
    out.try_reserve(8)
        .map_err(|_| "preflate: не удалось выделить PNG".to_string())?;
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut idat_used = 0usize;
    let mut zpos = 0usize;
    for _ in 0..n_chunks {
        let tag = *rec.get(pos).ok_or("preflate: обрыв скелета")?;
        pos += 1;
        if tag == 0 {
            let len = *idat_lens
                .get(idat_used)
                .ok_or("preflate: IDAT в скелете больше журнала")?;
            let data_end = zpos
                .checked_add(len)
                .filter(|&end| end <= z.len())
                .ok_or("preflate: IDAT выходит за zlib-поток")?;
            let chunk_len = len
                .checked_add(12)
                .ok_or("preflate: размер PNG-чанка переполнен")?;
            let out_end = out
                .len()
                .checked_add(chunk_len)
                .filter(|&end| end <= MAX_PREFLATE_JOURNAL)
                .ok_or("preflate: восстановленный PNG превышает лимит")?;
            if out_end > out.capacity() {
                out.try_reserve(chunk_len)
                    .map_err(|_| "preflate: не удалось выделить PNG-чанк")?;
            }
            let chunk_start = out.len();
            out.extend_from_slice(&(len as u32).to_be_bytes());
            out.extend_from_slice(b"IDAT");
            out.extend_from_slice(&z[zpos..data_end]);
            let crc = crc32(&out[chunk_start + 4..chunk_start + 8 + len]);
            out.extend_from_slice(&crc.to_be_bytes());
            idat_used += 1;
            zpos = data_end;
        } else if tag == 1 {
            let kind_end = pos
                .checked_add(4)
                .filter(|&end| end <= rec.len())
                .ok_or("preflate: обрыв скелета")?;
            let kind: [u8; 4] = rec[pos..kind_end]
                .try_into()
                .map_err(|_| "preflate: обрыв типа PNG-чанка")?;
            pos = kind_end;
            let len = usize::try_from(get_varint(rec, &mut pos)?)
                .map_err(|_| "preflate: длина PNG-чанка вне адресного пространства")?;
            if len > u32::MAX as usize {
                return Err("preflate: длина PNG-чанка превышает формат".into());
            }
            let data_end = pos
                .checked_add(len)
                .filter(|&end| end <= rec.len())
                .ok_or("preflate: обрыв данных PNG-чанка")?;
            let chunk_len = len
                .checked_add(12)
                .ok_or("preflate: размер PNG-чанка переполнен")?;
            let out_end = out
                .len()
                .checked_add(chunk_len)
                .filter(|&end| end <= MAX_PREFLATE_JOURNAL)
                .ok_or("preflate: восстановленный PNG превышает лимит")?;
            if out_end > out.capacity() {
                out.try_reserve(chunk_len)
                    .map_err(|_| "preflate: не удалось выделить PNG-чанк")?;
            }
            let chunk_start = out.len();
            out.extend_from_slice(&(len as u32).to_be_bytes());
            out.extend_from_slice(&kind);
            out.extend_from_slice(&rec[pos..data_end]);
            let crc = crc32(&out[chunk_start + 4..chunk_start + 8 + len]);
            out.extend_from_slice(&crc.to_be_bytes());
            pos = data_end;
        } else {
            return Err("preflate: неизвестный маркер PNG".into());
        }
    }
    if idat_used != n_idat || zpos != z.len() || pos != rec.len() {
        return Err("preflate: PNG-журнал не исчерпан".into());
    }
    Ok(out)
}

// === ZIP-контейнер (zip/jar/apk/docx) ===

/// Запись центрального каталога.
struct ZipEntry {
    flags: u16,
    method: u16,
    crc: u32,
    comp: u64,
    uncomp: u64,
    local_off: u64,
}

const CD_SIG: u32 = 0x0201_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4b50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;
const ZIP64_EXTRA_ID: u16 = 0x0001;
const MAX_ZIP_ENTRIES: usize = 1_000_000;

fn u16le(d: &[u8], o: usize) -> u16 {
    let mut bytes = [0u8; 2];
    bytes.copy_from_slice(&d[o..o + 2]);
    u16::from_le_bytes(bytes)
}

fn u32le(d: &[u8], o: usize) -> u32 {
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&d[o..o + 4]);
    u32::from_le_bytes(bytes)
}

fn u64le_checked(data: &[u8], offset: usize) -> Result<u64, String> {
    let end = offset
        .checked_add(8)
        .ok_or("zip: смещение u64 переполнено")?;
    let bytes = data.get(offset..end).ok_or("zip: обрыв поля u64")?;
    let mut bytes_array = [0u8; 8];
    bytes_array.copy_from_slice(bytes);
    Ok(u64::from_le_bytes(bytes_array))
}

/// Найти EOCD (последние 64 КиБ + комментарий) и разобрать центральный
/// каталог, включая ZIP64 locator и 64-битные размеры/смещения.
fn zip_entries(file: &[u8]) -> Result<Vec<ZipEntry>, String> {
    if file.len() < 22 || file.len() > MAX_PREFLATE_JOURNAL {
        return Err("zip: неверный размер файла".into());
    }
    let search = file.len().saturating_sub(22 + 0xFFFF);
    let eocd = file[search..]
        .windows(4)
        .enumerate()
        .filter_map(|(relative, signature)| {
            if u32le(signature, 0) != EOCD_SIG {
                return None;
            }
            let offset = search + relative;
            let base_end = offset.checked_add(22)?;
            if base_end > file.len() {
                return None;
            }
            let full_end = base_end.checked_add(u16le(file, offset + 20) as usize)?;
            (full_end == file.len()).then_some(offset)
        })
        .next_back()
        .ok_or("zip: EOCD не найден")?;
    let eocd_end = eocd
        .checked_add(22)
        .filter(|&end| end <= file.len())
        .ok_or("zip: обрыв EOCD")?;
    let disk_number = u16le(file, eocd + 4);
    let cd_disk = u16le(file, eocd + 6);
    let entries_on_disk16 = u16le(file, eocd + 8);
    let total_entries16 = u16le(file, eocd + 10);
    let cd_size32 = u32le(file, eocd + 12);
    let cd_offset32 = u32le(file, eocd + 16);
    if disk_number != 0 || cd_disk != 0 {
        return Err("zip: многотомный ZIP не поддерживается".into());
    }

    let locator_offset = eocd
        .checked_sub(20)
        .filter(|&offset| u32le(&file[offset..offset + 4], 0) == ZIP64_LOCATOR_SIG);
    let (total_entries, cd_size_u64, cd_offset_u64, cd_limit) =
        if let Some(locator) = locator_offset {
            let locator_disk = u32le(file, locator + 4);
            let record_offset = usize::try_from(u64le_checked(file, locator + 8)?)
                .map_err(|_| "zip: смещение ZIP64 EOCD вне адресного пространства")?;
            let disk_count = u32le(file, locator + 16);
            if locator_disk != 0 || disk_count != 1 || record_offset >= locator {
                return Err("zip: некорректный ZIP64 locator".into());
            }
            let record_prefix_end = record_offset
                .checked_add(12)
                .filter(|&end| end <= locator)
                .ok_or("zip: обрыв ZIP64 EOCD".to_string())?;
            if u32le(file, record_offset) != ZIP64_EOCD_SIG {
                return Err("zip: неверная сигнатура ZIP64 EOCD".into());
            }
            let record_size = usize::try_from(u64le_checked(file, record_offset + 4)?)
                .map_err(|_| "zip: размер ZIP64 EOCD вне адресного пространства")?;
            if record_size < 44 {
                return Err("zip: короткая запись ZIP64 EOCD".into());
            }
            let record_end = record_prefix_end
                .checked_add(record_size)
                .filter(|&end| end <= locator)
                .ok_or("zip: ZIP64 EOCD за locator".to_string())?;
            let fixed_end = record_offset
                .checked_add(56)
                .filter(|&end| end <= record_end)
                .ok_or("zip: обрыв полей ZIP64 EOCD".to_string())?;
            let disk64 = u32le(file, record_offset + 16);
            let cd_disk64 = u32le(file, record_offset + 20);
            let entries_on_disk64 = u64le_checked(file, record_offset + 24)?;
            let total_entries64 = u64le_checked(file, record_offset + 32)?;
            let cd_size64 = u64le_checked(file, record_offset + 40)?;
            let cd_offset64 = u64le_checked(file, record_offset + 48)?;
            if fixed_end > record_end
                || disk64 != 0
                || cd_disk64 != 0
                || entries_on_disk64 != total_entries64
                || (entries_on_disk16 != u16::MAX && entries_on_disk16 as u64 != entries_on_disk64)
                || (total_entries16 != u16::MAX && total_entries16 as u64 != total_entries64)
                || (cd_size32 != u32::MAX && cd_size32 as u64 != cd_size64)
                || (cd_offset32 != u32::MAX && cd_offset32 as u64 != cd_offset64)
            {
                return Err("zip: противоречивые поля ZIP64 EOCD".into());
            }
            (total_entries64, cd_size64, cd_offset64, record_offset)
        } else {
            if entries_on_disk16 != total_entries16
                || entries_on_disk16 == u16::MAX
                || total_entries16 == u16::MAX
                || cd_size32 == u32::MAX
                || cd_offset32 == u32::MAX
            {
                return Err("zip: ZIP64 locator отсутствует или ZIP64 не поддержан".into());
            }
            (
                total_entries16 as u64,
                cd_size32 as u64,
                cd_offset32 as u64,
                eocd,
            )
        };
    let comment_len = u16le(file, eocd + 20) as usize;
    if eocd_end.checked_add(comment_len) != Some(file.len()) {
        return Err("zip: некорректная длина комментария EOCD".into());
    }
    let total = usize::try_from(total_entries)
        .map_err(|_| "zip: число записей вне адресного пространства")?;
    let cd_off = usize::try_from(cd_offset_u64)
        .map_err(|_| "zip: смещение каталога вне адресного пространства")?;
    let cd_size = usize::try_from(cd_size_u64)
        .map_err(|_| "zip: размер каталога вне адресного пространства")?;
    if total > MAX_ZIP_ENTRIES || total > cd_size / 46 {
        return Err("zip: число записей превышает размер каталога или лимит".into());
    }
    let cd_end = cd_off
        .checked_add(cd_size)
        .filter(|&end| end <= cd_limit)
        .ok_or("zip: центральный каталог за EOCD".to_string())?;

    let mut entries = Vec::new();
    entries
        .try_reserve_exact(total)
        .map_err(|_| "zip: не удалось выделить таблицу записей")?;
    let mut p = cd_off;
    for _ in 0..total {
        let header_end = p
            .checked_add(46)
            .filter(|&end| end <= cd_end)
            .ok_or("zip: обрыв центрального каталога")?;
        if u32le(file, p) != CD_SIG {
            return Err("zip: неверная сигнатура центрального каталога".into());
        }
        let flags = u16le(file, p + 8);
        let method = u16le(file, p + 10);
        let crc = u32le(file, p + 16);
        let comp32 = u32le(file, p + 20);
        let uncomp32 = u32le(file, p + 24);
        let nlen = u16le(file, p + 28) as usize;
        let elen = u16le(file, p + 30) as usize;
        let clen = u16le(file, p + 32) as usize;
        let disk_start16 = u16le(file, p + 34);
        let local_off32 = u32le(file, p + 42);
        let variable_len = nlen
            .checked_add(elen)
            .and_then(|len| len.checked_add(clen))
            .ok_or("zip: длина записи каталога переполнена")?;
        let record_end = header_end
            .checked_add(variable_len)
            .filter(|&end| end <= cd_end)
            .ok_or("zip: обрыв имени/поля центрального каталога")?;
        let extra_start = header_end
            .checked_add(nlen)
            .ok_or("zip: смещение extra-поля переполнено")?;
        let extra_end = extra_start
            .checked_add(elen)
            .ok_or("zip: длина extra-поля переполнена")?;

        let mut comp = comp32 as u64;
        let mut uncomp = uncomp32 as u64;
        let mut local_off = local_off32 as u64;
        let needs_zip64 = comp32 == u32::MAX
            || uncomp32 == u32::MAX
            || local_off32 == u32::MAX
            || disk_start16 == u16::MAX;
        if disk_start16 != 0 && disk_start16 != u16::MAX {
            return Err("zip: запись относится к другому тому".into());
        }
        if needs_zip64 {
            let mut extra_pos = extra_start;
            let mut zip64_extra = None;
            while extra_pos < extra_end {
                let field_header_end = extra_pos
                    .checked_add(4)
                    .filter(|&end| end <= extra_end)
                    .ok_or("zip: обрыв заголовка extra-поля".to_string())?;
                let field_id = u16le(file, extra_pos);
                let field_len = u16le(file, extra_pos + 2) as usize;
                let field_end = field_header_end
                    .checked_add(field_len)
                    .filter(|&end| end <= extra_end)
                    .ok_or("zip: обрыв данных extra-поля".to_string())?;
                if field_id == ZIP64_EXTRA_ID {
                    zip64_extra = Some((field_header_end, field_end));
                    break;
                }
                extra_pos = field_end;
            }
            let (mut value_pos, value_end) =
                zip64_extra.ok_or("zip: обязательное ZIP64 extra-поле отсутствует")?;
            let mut read_zip64_u64 = |label: &str| -> Result<u64, String> {
                let next = value_pos
                    .checked_add(8)
                    .filter(|&end| end <= value_end)
                    .ok_or_else(|| format!("zip: обрыв ZIP64 {label}"))?;
                let value = u64le_checked(file, value_pos)?;
                value_pos = next;
                Ok(value)
            };
            if uncomp32 == u32::MAX {
                uncomp = read_zip64_u64("uncompressed size")?;
            }
            if comp32 == u32::MAX {
                comp = read_zip64_u64("compressed size")?;
            }
            if local_off32 == u32::MAX {
                local_off = read_zip64_u64("local header offset")?;
            }
            if disk_start16 == u16::MAX {
                let disk_end = value_pos
                    .checked_add(4)
                    .filter(|&end| end <= value_end)
                    .ok_or("zip: обрыв ZIP64 disk number".to_string())?;
                if u32le(file, value_pos) != 0 {
                    return Err("zip: запись относится к другому тому".into());
                }
                value_pos = disk_end;
            }
            if value_pos != value_end {
                return Err("zip: некорректная длина ZIP64 extra-поля".into());
            }
        }
        p = record_end;
        entries.push(ZipEntry {
            flags,
            method,
            crc,
            comp,
            uncomp,
            local_off,
        });
    }
    if p != cd_end {
        return Err("zip: размер каталога не сходится".into());
    }
    Ok(entries)
}

/// Найти DEFLATE-диапазоны в ZIP без предварительного inflate. `split()` ниже
/// одновременно строит raw-поток и проверяет размер/CRC, поэтому каждую запись
/// распаковываем ровно один раз. Прочие методы и шифрованные — пропускаются.
fn zip_deflate_entries(
    file: &[u8],
    entries: &[ZipEntry],
) -> Result<Vec<(usize, usize, usize, u32)>, String> {
    let mut out = Vec::new();
    let mut raw_total = 0usize;
    for e in entries {
        if e.method != 8 || e.flags & 0x1 != 0 || e.comp == 0 {
            continue;
        }
        let lo = usize::try_from(e.local_off)
            .map_err(|_| "zip: смещение локального заголовка вне адресного пространства")?;
        let local_end = lo
            .checked_add(30)
            .filter(|&end| end <= file.len())
            .ok_or("zip: локальный заголовок не найден")?;
        if u32le(file, lo) != 0x0403_4b50 {
            return Err("zip: неверная сигнатура локального заголовка".into());
        }
        let nlen = u16le(file, lo + 26) as usize;
        let elen = u16le(file, lo + 28) as usize;
        let data_off = local_end
            .checked_add(nlen)
            .and_then(|off| off.checked_add(elen))
            .ok_or("zip: смещение данных переполнено")?;
        let comp_len =
            usize::try_from(e.comp).map_err(|_| "zip: длина DEFLATE вне адресного пространства")?;
        let _data_end = data_off
            .checked_add(comp_len)
            .filter(|&end| end <= file.len())
            .ok_or("zip: данные записи за файлом")?;
        let uncomp_len = usize::try_from(e.uncomp)
            .map_err(|_| "zip: длина записи вне адресного пространства")?;
        if uncomp_len > MAX_PREFLATE_OUTPUT {
            return Err("zip: распакованная запись превышает лимит".into());
        }
        raw_total = raw_total
            .checked_add(uncomp_len)
            .filter(|&total| total <= MAX_PREFLATE_OUTPUT)
            .ok_or("zip: суммарный распакованный размер превышает лимит")?;
        out.try_reserve(1)
            .map_err(|_| "zip: не удалось выделить таблицу записей")?;
        out.push((data_off, comp_len, uncomp_len, e.crc));
    }
    // порядок локальных заголовков в файле может отличаться от порядка
    // центрального каталога — выравниваем по смещению данных
    out.sort_by_key(|(off, _, _, _)| *off);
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
    let mut rec = Vec::new();
    append_journal(&mut rec, b"ZIP1")?;
    put_varint_journal(&mut rec, defs.len() as u64)?;
    let mut raw = Vec::new();
    for &(off, clen, uncomp_len, expected_crc) in &defs {
        let end = off
            .checked_add(clen)
            .filter(|&end| end <= file.len())
            .ok_or("zip: DEFLATE-диапазон вне файла")?;
        let defl = &file[off..end];
        let mut split = split(defl)?;
        let split_raw_len = split.raw.len();
        if split_raw_len != uncomp_len {
            return Err("zip: размер deflate/inflate не сходится".into());
        }
        if crc32(&split.raw) != expected_crc {
            return Err("zip: CRC32 записи не совпал".into());
        }
        let raw_end = raw
            .len()
            .checked_add(split_raw_len)
            .filter(|&len| len <= MAX_PREFLATE_OUTPUT)
            .ok_or("zip: распакованные записи превышают лимит")?;
        if raw_end > raw.capacity() {
            raw.try_reserve(split_raw_len)
                .map_err(|_| "zip: не удалось собрать распакованные записи")?;
        }
        raw.append(&mut split.raw);
        put_varint_journal(&mut rec, clen as u64)?;
        put_varint_journal(&mut rec, split_raw_len as u64)?;
        put_varint_journal(&mut rec, split.rec.len() as u64)?;
        append_journal(&mut rec, &split.rec)?;
    }
    // Скелет: непрерывный проход по файлу, DEFLATE-записи — маркеры.
    let mut segs = Vec::new();
    segs.try_reserve(defs.len().saturating_mul(2).saturating_add(1))
        .map_err(|_| "zip: не удалось выделить таблицу сегментов")?;
    let mut pos = 0usize;
    for &(off, clen, _, _) in &defs {
        if off > pos {
            segs.push((0u8, pos, off - pos));
        }
        segs.push((1, off, clen));
        pos = off
            .checked_add(clen)
            .ok_or("zip: конец записи переполнен")?;
    }
    if pos < file.len() {
        segs.push((0, pos, file.len() - pos));
    }
    append_journal(&mut rec, b"SKEL")?;
    put_varint_journal(&mut rec, segs.len() as u64)?;
    for (tag, off, len) in &segs {
        push_journal(&mut rec, *tag)?;
        put_varint_journal(&mut rec, *len as u64)?;
        if *tag == 0 {
            let end = off
                .checked_add(*len)
                .filter(|&end| end <= file.len())
                .ok_or("zip: сегмент вне файла")?;
            append_journal(&mut rec, &file[*off..end])?;
        }
    }
    Ok(Split { raw, rec })
}

/// Собрать zip байт-в-байт из (raw, rec).
pub fn zip_recombine(raw: &[u8], rec: &[u8]) -> Result<Vec<u8>, String> {
    if rec.len() < 4 || rec.len() > MAX_PREFLATE_JOURNAL || &rec[..4] != b"ZIP1" {
        return Err("preflate: неверный или слишком большой ZIP-журнал".into());
    }
    if raw.len() > MAX_PREFLATE_OUTPUT {
        return Err("preflate: распакованные ZIP-данные превышают лимит".into());
    }
    let mut pos = 4usize;
    let n = usize::try_from(get_varint(rec, &mut pos)?)
        .map_err(|_| "preflate: число ZIP-записей вне адресного пространства")?;
    if n == 0 || n > MAX_PREFLATE_BLOCKS || n > rec.len().saturating_sub(pos) / 3 {
        return Err("preflate: некорректное число ZIP-записей".into());
    }
    let mut defls = Vec::new();
    defls
        .try_reserve_exact(n)
        .map_err(|_| "preflate: не удалось выделить таблицу ZIP-записей")?;
    let mut rpos = 0usize;
    let mut deflate_total = 0usize;
    for _ in 0..n {
        let clen = usize::try_from(get_varint(rec, &mut pos)?)
            .map_err(|_| "preflate: длина DEFLATE-записи вне адресного пространства")?;
        let ulen = usize::try_from(get_varint(rec, &mut pos)?)
            .map_err(|_| "preflate: длина распакованной записи вне адресного пространства")?;
        let prf_len = usize::try_from(get_varint(rec, &mut pos)?)
            .map_err(|_| "preflate: длина журнала записи вне адресного пространства")?;
        if clen > MAX_PREFLATE_JOURNAL || ulen > MAX_PREFLATE_OUTPUT {
            return Err("preflate: размер ZIP-записи превышает лимит".into());
        }
        let prf_end = pos
            .checked_add(prf_len)
            .filter(|&end| end <= rec.len())
            .ok_or("preflate: обрыв ZIP-журнала")?;
        let raw_end = rpos
            .checked_add(ulen)
            .filter(|&end| end <= raw.len())
            .ok_or("preflate: raw короче ZIP-записи")?;
        let deflate = recombine(&raw[rpos..raw_end], &rec[pos..prf_end])?;
        if deflate.len() != clen {
            return Err("preflate: длина deflate-записи не совпала".into());
        }
        deflate_total = deflate_total
            .checked_add(deflate.len())
            .filter(|&total| total <= MAX_PREFLATE_JOURNAL)
            .ok_or("preflate: сумма DEFLATE-записей превышает лимит")?;
        rpos = raw_end;
        pos = prf_end;
        defls.push(deflate);
    }
    let skel_end = pos
        .checked_add(4)
        .filter(|&end| end <= rec.len())
        .ok_or("preflate: нет скелета ZIP")?;
    if &rec[pos..skel_end] != b"SKEL" {
        return Err("preflate: нет скелета ZIP".into());
    }
    pos = skel_end;
    let nsegs = usize::try_from(get_varint(rec, &mut pos)?)
        .map_err(|_| "preflate: число сегментов ZIP вне адресного пространства")?;
    if nsegs == 0 || nsegs > MAX_PREFLATE_BLOCKS || nsegs > rec.len().saturating_sub(pos) / 2 {
        return Err("preflate: некорректное число сегментов ZIP".into());
    }
    let mut out = Vec::new();
    let mut di = 0usize;
    for _ in 0..nsegs {
        let tag = *rec.get(pos).ok_or("preflate: обрыв скелета ZIP")?;
        pos += 1;
        let len = usize::try_from(get_varint(rec, &mut pos)?)
            .map_err(|_| "preflate: длина сегмента ZIP вне адресного пространства")?;
        let segment: &[u8] = match tag {
            0 => {
                let end = pos
                    .checked_add(len)
                    .filter(|&end| end <= rec.len())
                    .ok_or("preflate: обрыв скелета ZIP")?;
                let bytes = &rec[pos..end];
                pos = end;
                bytes
            }
            1 => {
                let bytes = defls
                    .get(di)
                    .ok_or("preflate: deflate-записей меньше маркеров")?;
                if bytes.len() != len {
                    return Err("preflate: длина маркера не совпала".into());
                }
                di += 1;
                bytes
            }
            _ => return Err("preflate: неизвестный сегмент ZIP".into()),
        };
        let out_end = out
            .len()
            .checked_add(segment.len())
            .filter(|&end| end <= MAX_PREFLATE_JOURNAL)
            .ok_or("preflate: восстановленный ZIP превышает лимит")?;
        if out_end > out.capacity() {
            out.try_reserve(segment.len())
                .map_err(|_| "preflate: не удалось выделить сегмент ZIP")?;
        }
        out.extend_from_slice(segment);
    }
    if di != defls.len() || rpos != raw.len() || pos != rec.len() {
        return Err("preflate: ZIP-журнал не исчерпан".into());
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

    #[test]
    fn bit_reader_accumulator_matches_lsb_reference_at_all_offsets() {
        let data = [0x96, 0x3A, 0xC5, 0x7F, 0x02];
        let total_bits = data.len() * 8;
        for start in 0..=total_bits {
            for width in 0..=32u32 {
                let mut expected = 0u32;
                for bit in 0..width as usize {
                    let pos = start + bit;
                    if pos < total_bits {
                        expected |= (((data[pos >> 3] >> (pos & 7)) & 1) as u32) << bit;
                    }
                }

                let mut peek = BitReader::new(&data);
                peek.skip(start as u32).unwrap();
                assert_eq!(
                    peek.peek_bits(width).unwrap(),
                    expected,
                    "start={start}, width={width}"
                );
                assert_eq!(peek.consumed(), start);

                let mut next = BitReader::new(&data);
                next.skip(start as u32).unwrap();
                if start + width as usize <= total_bits {
                    assert_eq!(next.next_bits(width).unwrap(), expected);
                    assert_eq!(next.consumed(), start + width as usize);
                } else {
                    assert!(next.next_bits(width).is_err());
                    assert_eq!(next.consumed(), start);
                }
            }
        }
    }

    #[test]
    fn huffman_code_writes_one_reversed_field() {
        let mut writer = BitWriter::new(8);
        writer.code(0b110, 3).unwrap();
        assert_eq!(writer.finish((0, 0)).unwrap(), [0b0000_0011]);
    }

    #[test]
    fn leb128_rejects_overflow_and_noncanonical_forms() {
        let mut pos = 0;
        assert!(get_varint(
            &[0x80; 9].into_iter().chain([0x02]).collect::<Vec<_>>(),
            &mut pos
        )
        .is_err());

        let mut pos = 0;
        let ten_byte_continuation = [0x80; 10];
        assert!(get_varint(&ten_byte_continuation, &mut pos).is_err());

        for bytes in [&[0x80, 0x00][..], &[0x81, 0x00][..]] {
            let mut pos = 0;
            assert!(get_varint(bytes, &mut pos).is_err(), "accepted {bytes:?}");
        }

        let mut encoded = Vec::new();
        put_varint(&mut encoded, u64::MAX);
        let mut pos = 0;
        assert_eq!(get_varint(&encoded, &mut pos).unwrap(), u64::MAX);
        assert_eq!(pos, encoded.len());
    }

    fn deflate_of(data: &[u8], level: u32) -> Vec<u8> {
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(level));
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn zlib_of(data: &[u8], level: u32) -> Vec<u8> {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(level));
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn corpus(n: usize, seed: u64) -> Vec<u8> {
        let mut v = Vec::with_capacity(n);
        let mut s = seed;
        v.push((seed >> 33) as u8);
        // смесь случайных байтов и повторов — чтобы были матчи всех видов
        while v.len() < n {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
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
    fn stored_deflate_roundtrip_without_external_compressor() {
        let deflate = [0x01, 0x03, 0x00, 0xFC, 0xFF, b'a', b'b', b'c'];
        let split = split(&deflate).unwrap();
        assert_eq!(split.raw, b"abc");
        assert_eq!(recombine(&split.raw, &split.rec).unwrap(), deflate);
    }

    #[test]
    fn malformed_reconstruction_seed_corpus_never_panics() {
        use std::panic::{catch_unwind, AssertUnwindSafe};
        let mut seed = 0xA11C_E55u64;
        for case in 0..128usize {
            let len = case % 97;
            let mut bytes = Vec::with_capacity(len);
            for _ in 0..len {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                bytes.push((seed >> 33) as u8);
            }
            let raw = &bytes[..bytes.len() / 2];
            assert!(catch_unwind(AssertUnwindSafe(|| recombine(raw, &bytes))).is_ok());
            assert!(catch_unwind(AssertUnwindSafe(|| png_recombine(raw, &bytes))).is_ok());
            assert!(catch_unwind(AssertUnwindSafe(|| zip_recombine(raw, &bytes))).is_ok());
            assert!(catch_unwind(AssertUnwindSafe(|| zip_entries(&bytes))).is_ok());
        }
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
        assert!(
            split_checked(&data).is_none(),
            "не-deflate не должен разбираться"
        );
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
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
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
                let s = png_split_checked(&png).unwrap_or_else(|| {
                    panic!("png_split_checked (level {level}, split {split_idat})")
                });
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
        let mut entry =
            |file: &mut Vec<u8>, cd: &mut Vec<u8>, name: &[u8], method: u16, data: &[u8]| {
                let off = file.len() as u32;
                let (comp, crc, method, comp_data) = if method == 8 {
                    let mut e =
                        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(9));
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
        entry(
            &mut file,
            &mut cd,
            b"a.txt",
            8,
            &b"repeating text repeating text ".repeat(3000),
        );
        entry(
            &mut file,
            &mut cd,
            b"lib/payload.bin",
            0,
            &b"PK\x03\x04 fake sig inside stored entry ".repeat(2000),
        );
        entry(
            &mut file,
            &mut cd,
            b"b.txt",
            8,
            &b"other content other content ".repeat(4000),
        );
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

    fn zip64_extra_sizes(uncompressed: u64, compressed: u64) -> Vec<u8> {
        let mut extra = Vec::with_capacity(20);
        extra.extend_from_slice(&ZIP64_EXTRA_ID.to_le_bytes());
        extra.extend_from_slice(&16u16.to_le_bytes());
        extra.extend_from_slice(&uncompressed.to_le_bytes());
        extra.extend_from_slice(&compressed.to_le_bytes());
        extra
    }

    fn zip64_extra_with_offset(uncompressed: u64, compressed: u64, local_offset: u64) -> Vec<u8> {
        let mut extra = Vec::with_capacity(28);
        extra.extend_from_slice(&ZIP64_EXTRA_ID.to_le_bytes());
        extra.extend_from_slice(&24u16.to_le_bytes());
        extra.extend_from_slice(&uncompressed.to_le_bytes());
        extra.extend_from_slice(&compressed.to_le_bytes());
        extra.extend_from_slice(&local_offset.to_le_bytes());
        extra
    }

    fn make_zip64() -> (Vec<u8>, Vec<u8>) {
        let plain = b"Zip64 locator and 64-bit central-directory sizes. ".repeat(100);
        let compressed = deflate_of(&plain, 6);
        let checksum = crc32(&plain);
        let name = b"entry.txt";
        let local_extra = zip64_extra_sizes(plain.len() as u64, compressed.len() as u64);
        let central_extra = zip64_extra_with_offset(plain.len() as u64, compressed.len() as u64, 0);
        let mut zip = Vec::new();

        zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        zip.extend_from_slice(&45u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&8u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&checksum.to_le_bytes());
        zip.extend_from_slice(&u32::MAX.to_le_bytes());
        zip.extend_from_slice(&u32::MAX.to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&(local_extra.len() as u16).to_le_bytes());
        zip.extend_from_slice(name);
        zip.extend_from_slice(&local_extra);
        zip.extend_from_slice(&compressed);

        let cd_offset = zip.len() as u64;
        let mut central = Vec::new();
        central.extend_from_slice(&CD_SIG.to_le_bytes());
        central.extend_from_slice(&45u16.to_le_bytes());
        central.extend_from_slice(&45u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&checksum.to_le_bytes());
        central.extend_from_slice(&u32::MAX.to_le_bytes());
        central.extend_from_slice(&u32::MAX.to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&(central_extra.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // int attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // ext attrs
        central.extend_from_slice(&u32::MAX.to_le_bytes()); // Zip64 local header offset
        central.extend_from_slice(name);
        central.extend_from_slice(&central_extra);
        let cd_size = central.len() as u64;
        zip.extend_from_slice(&central);

        let zip64_eocd_offset = zip.len() as u64;
        zip.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
        zip.extend_from_slice(&44u64.to_le_bytes()); // fixed Zip64 EOCD payload size
        zip.extend_from_slice(&45u16.to_le_bytes()); // version made by
        zip.extend_from_slice(&45u16.to_le_bytes()); // version needed
        zip.extend_from_slice(&0u32.to_le_bytes()); // disk number
        zip.extend_from_slice(&0u32.to_le_bytes()); // central-directory disk
        zip.extend_from_slice(&1u64.to_le_bytes()); // entries on disk
        zip.extend_from_slice(&1u64.to_le_bytes()); // total entries
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes()); // disk with Zip64 EOCD
        zip.extend_from_slice(&zip64_eocd_offset.to_le_bytes());
        zip.extend_from_slice(&1u32.to_le_bytes()); // total disks
        zip.extend_from_slice(&EOCD_SIG.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&u16::MAX.to_le_bytes());
        zip.extend_from_slice(&u16::MAX.to_le_bytes());
        zip.extend_from_slice(&u32::MAX.to_le_bytes());
        zip.extend_from_slice(&u32::MAX.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes()); // comment length
        (zip, plain)
    }

    #[test]
    fn zip64_locator_and_extra_sizes_roundtrip() {
        let (zip, plain) = make_zip64();
        let entries = zip_entries(&zip).expect("Zip64 entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].uncomp, plain.len() as u64);
        assert_eq!(entries[0].comp as usize, deflate_of(&plain, 6).len());
        assert_eq!(entries[0].local_off, 0);

        let split = zip_split_checked(&zip).expect("Zip64 zip_split_checked");
        assert_eq!(split.raw, plain);
        assert_eq!(zip_recombine(&split.raw, &split.rec).unwrap(), zip);
    }

    #[test]
    fn malformed_zip64_metadata_is_rejected_without_panics() {
        use std::panic::{catch_unwind, AssertUnwindSafe};

        fn signature(bytes: &[u8], sig: u32) -> usize {
            bytes
                .windows(4)
                .position(|window| u32le(window, 0) == sig)
                .expect("fixture signature")
        }
        fn patch<const N: usize>(bytes: &mut [u8], offset: usize, value: [u8; N]) {
            bytes[offset..offset + N].copy_from_slice(&value);
        }

        let (good, _) = make_zip64();
        let eocd = signature(&good, EOCD_SIG);
        let locator = signature(&good, ZIP64_LOCATOR_SIG);
        let record = signature(&good, ZIP64_EOCD_SIG);
        let central = signature(&good, CD_SIG);
        let extra = central + 46 + u16le(&good, central + 28) as usize;
        let mut malformed = Vec::new();

        let mut bad = good.clone();
        patch(&mut bad, locator, 0u32.to_le_bytes()); // missing locator
        malformed.push(("missing locator", bad));

        let mut bad = good.clone();
        patch(&mut bad, locator + 8, u64::MAX.to_le_bytes());
        malformed.push(("locator offset overflow", bad));

        let mut bad = good.clone();
        patch(&mut bad, locator + 16, 2u32.to_le_bytes());
        malformed.push(("multiple disks", bad));

        let mut bad = good.clone();
        patch(&mut bad, record + 4, 43u64.to_le_bytes());
        malformed.push(("short Zip64 EOCD", bad));

        let mut bad = good.clone();
        patch(&mut bad, record + 4, u64::MAX.to_le_bytes());
        malformed.push(("Zip64 EOCD size overflow", bad));

        let mut bad = good.clone();
        patch(&mut bad, eocd + 10, 2u16.to_le_bytes());
        malformed.push(("EOCD entry count mismatch", bad));

        let mut bad = good.clone();
        patch(&mut bad, central + 42, 1u32.to_le_bytes());
        malformed.push(("conflicting 32-bit local offset", bad));

        let mut bad = good.clone();
        patch(&mut bad, extra, 0xCAFEu16.to_le_bytes());
        malformed.push(("missing ZIP64 extra field", bad));

        let mut bad = good.clone();
        patch(&mut bad, extra + 2, 15u16.to_le_bytes());
        malformed.push(("truncated ZIP64 values", bad));

        for (label, bytes) in malformed {
            let outcome = catch_unwind(AssertUnwindSafe(|| zip_entries(&bytes)));
            assert!(outcome.is_ok(), "panic for {label}");
            assert!(outcome.unwrap().is_err(), "accepted {label}");
        }
    }

    #[test]
    fn zip_split_recombine_bit_exact() {
        let zip = make_zip();
        let s = zip_split_checked(&zip).unwrap_or_else(|| panic!("zip_split_checked"));
        let back = zip_recombine(&s.raw, &s.rec).expect("zip_recombine");
        assert_eq!(back, zip, "zip не собрался байт-в-байт");
        // stored-запись содержала PK-сигнатуры — сканер не должен на них ловиться
        assert!(s.raw.len() > 40_000);
    }
}
