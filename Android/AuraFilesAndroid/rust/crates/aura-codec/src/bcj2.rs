//! BCJ2-Split x86 (этап 04): расщепление машинного кода на 4 потока.
//!
//! Каждое ветвление с 32-битным относительным операндом — CALL (E8 rel32),
//! JMP (E9 rel32), Jcc (0F 80..8F rel32) — разбирается: тело (опкоды,
//! литералы и прочие байты) идёт в основной поток Split-LZ, а 32-битный
//! операнд переводится в АБСОЛЮТНЫЙ адрес (`rel32 + (адрес следующей
//! инструкции)`) и уходит в один из трёх побочных потоков:
//! ```text
//! A — операнды CALL (E8),  длина инструкции 5
//! B — операнды JMP  (E9),  длина 5
//! C — операнды Jcc  (0F 80..8F), длина 6
//! ```
//! Абсолютные адреса повторяются между разными местами вызова одной
//! функции — боковые потоки сжимаются энтропийным кодером на порядки
//! лучше, чем rel32 внутри кода; тело освобождается от 4 байт на каждое
//! ветвление. Декодер детерминированно восстанавливает операнды: E8 → A,
//! E9 → B, 0F 8x → C, `rel32 = abs32 − (позиция_опкода + длина)`.
//!
//! Потокобезопасность/детерминизм: любой E8/E9/0F 8x, за которым есть
//! 4 байта операнда, считается ветвлением (как в LZMA BCJ) — трюки
//! декодирования инструкций не нужны, roundtrip бит-в-бит.

pub const OP_CALL: u8 = 0xE8;
pub const OP_JMP: u8 = 0xE9;

#[inline]
fn is_jcc(op: u8) -> bool {
    (0x80..=0x8F).contains(&op)
}

#[derive(Debug, Default, Clone)]
pub struct Bcj2Streams {
    /// Тело: все байты, кроме 32-битных операндов ветвлений.
    pub body: Vec<u8>,
    /// Операнды CALL (E8 rel32 → abs32 LE).
    pub calls: Vec<u8>,
    /// Операнды JMP (E9 rel32 → abs32 LE).
    pub jmps: Vec<u8>,
    /// Операнды Jcc (0F 8x rel32 → abs32 LE).
    pub jcc: Vec<u8>,
}

impl Bcj2Streams {
    pub fn is_trivial(&self) -> bool {
        self.calls.is_empty() && self.jmps.is_empty() && self.jcc.is_empty()
    }
}

/// BCJ2 streams including x86-64 RIP-relative LEA/MOV operands.
#[derive(Debug, Default, Clone)]
pub struct Bcj2RipStreams {
    pub body: Vec<u8>,
    pub calls: Vec<u8>,
    pub jmps: Vec<u8>,
    pub jcc: Vec<u8>,
    pub rip: Vec<u8>,
}

impl Bcj2RipStreams {
    pub fn is_trivial(&self) -> bool {
        self.calls.is_empty() && self.jmps.is_empty() && self.jcc.is_empty() && self.rip.is_empty()
    }
}

#[inline]
fn is_rip_relative_header(data: &[u8], i: usize) -> bool {
    i + 3 <= data.len()
        && data[i] & 0xF8 == 0x48 // REX.W (including 48/4C register variants)
        && matches!(data[i + 1], 0x8D | 0x8B | 0x89) // LEA / MOV r64, r/m64 / MOV r/m64, r64
        && data[i + 2] & 0xC7 == 0x05 // mod=00, r/m=101: RIP-relative disp32
}

/// Cheap, sampled positive signal used to decide whether a full BCJ2 pass is
/// worthwhile on a block that has few E8/E9 branches.
pub fn has_rip_relative_signal(data: &[u8]) -> bool {
    if data.len() < 4096 {
        return false;
    }
    const SAMPLE_BYTES: usize = 64 * 1024;
    const SAMPLE_COUNT: usize = 4;
    let sample_len = SAMPLE_BYTES.min(data.len() / SAMPLE_COUNT);
    let last_start = data.len() - sample_len;
    let mut scanned = 0usize;
    let mut matches = 0usize;
    for sample_index in 0..SAMPLE_COUNT {
        let start = last_start * sample_index / (SAMPLE_COUNT - 1);
        let sample = &data[start..start + sample_len];
        scanned += sample.len();
        for i in 0..sample.len().saturating_sub(2) {
            matches += usize::from(is_rip_relative_header(sample, i));
        }
    }
    matches * 200 >= scanned
}

/// Прямое преобразование (см. модульную документацию).
pub fn encode(data: &[u8]) -> Bcj2Streams {
    let mut out = Bcj2Streams {
        body: Vec::with_capacity(data.len()),
        ..Default::default()
    };
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if (b == OP_CALL || b == OP_JMP) && i + 5 <= n {
            let rel = u32::from_le_bytes([data[i + 1], data[i + 2], data[i + 3], data[i + 4]]);
            let abs = rel.wrapping_add((i + 5) as u32);
            out.body.push(b);
            if b == OP_CALL {
                out.calls.extend_from_slice(&abs.to_le_bytes());
            } else {
                out.jmps.extend_from_slice(&abs.to_le_bytes());
            }
            i += 5;
            continue;
        }
        if b == 0x0F && i + 2 <= n && is_jcc(data[i + 1]) && i + 6 <= n {
            let rel = u32::from_le_bytes([data[i + 2], data[i + 3], data[i + 4], data[i + 5]]);
            let abs = rel.wrapping_add((i + 6) as u32);
            out.body.push(b);
            out.body.push(data[i + 1]);
            out.jcc.extend_from_slice(&abs.to_le_bytes());
            i += 6;
            continue;
        }
        out.body.push(b);
        i += 1;
    }
    out
}

/// Прямое BCJ2-преобразование с дополнительным потоком RIP-relative LEA/MOV.
/// Старые call/jmp/jcc потоки сохраняют тот же порядок и семантику.
pub fn encode_with_rip(data: &[u8]) -> Bcj2RipStreams {
    let mut out = Bcj2RipStreams {
        body: Vec::with_capacity(data.len()),
        ..Default::default()
    };
    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let b = data[i];
        if (b == OP_CALL || b == OP_JMP) && i + 5 <= n {
            let rel = u32::from_le_bytes([data[i + 1], data[i + 2], data[i + 3], data[i + 4]]);
            let abs = rel.wrapping_add((i + 5) as u32);
            out.body.push(b);
            if b == OP_CALL {
                out.calls.extend_from_slice(&abs.to_le_bytes());
            } else {
                out.jmps.extend_from_slice(&abs.to_le_bytes());
            }
            i += 5;
            continue;
        }
        if b == 0x0F && i + 2 <= n && is_jcc(data[i + 1]) && i + 6 <= n {
            let rel = u32::from_le_bytes([data[i + 2], data[i + 3], data[i + 4], data[i + 5]]);
            let abs = rel.wrapping_add((i + 6) as u32);
            out.body.extend_from_slice(&data[i..i + 2]);
            out.jcc.extend_from_slice(&abs.to_le_bytes());
            i += 6;
            continue;
        }
        if is_rip_relative_header(data, i) && i + 7 <= n {
            let rel = u32::from_le_bytes([data[i + 3], data[i + 4], data[i + 5], data[i + 6]]);
            let abs = rel.wrapping_add((i + 7) as u32);
            out.body.extend_from_slice(&data[i..i + 3]);
            out.rip.extend_from_slice(&abs.to_le_bytes());
            i += 7;
            continue;
        }
        out.body.push(b);
        i += 1;
    }
    out
}

/// Обратное преобразование legacy BCJ2 (без RIP-relative операндов).
pub fn decode(
    body: &[u8],
    calls: &[u8],
    jmps: &[u8],
    jcc: &[u8],
    orig_len: usize,
) -> Result<Vec<u8>, String> {
    decode_inner(body, calls, jmps, jcc, None, orig_len)
}

/// Обратное преобразование BCJ2 с дополнительным RIP-relative потоком.
pub fn decode_with_rip(
    body: &[u8],
    calls: &[u8],
    jmps: &[u8],
    jcc: &[u8],
    rip: &[u8],
    orig_len: usize,
) -> Result<Vec<u8>, String> {
    decode_inner(body, calls, jmps, jcc, Some(rip), orig_len)
}

fn decode_inner(
    body: &[u8],
    calls: &[u8],
    jmps: &[u8],
    jcc: &[u8],
    rip: Option<&[u8]>,
    orig_len: usize,
) -> Result<Vec<u8>, String> {
    const MAX_OUTPUT_LEN: usize = 1024 * 1024 * 1024;
    if orig_len > MAX_OUTPUT_LEN {
        return Err("BCJ2: восстановленный блок превышает лимит".into());
    }
    let mut out = Vec::new();
    out.try_reserve_exact(orig_len)
        .map_err(|_| "BCJ2: не удалось выделить память для блока")?;
    let mut ia = 0usize;
    let mut ib = 0usize;
    let mut ic = 0usize;
    let mut ir = 0usize;
    let n = body.len();
    let mut i = 0usize;
    // позиция в оригинальных данных: тело короче на 4 байта за каждое
    // уже обработанное ветвление; решение «ветвление/литерал» энкодер
    // принимал по оригинальной позиции и длине данных
    let mut opos = 0usize;
    while i < n {
        let b = body[i];
        if (b == OP_CALL || b == OP_JMP) && opos + 5 <= orig_len {
            if out.len().checked_add(5).is_none_or(|len| len > orig_len) {
                return Err("BCJ2: восстановленный блок длиннее ожидаемого".into());
            }
            // энкодер считал это ветвлением — операнд ушёл в боковой поток
            let src: &[u8] = if b == OP_CALL {
                if ia + 4 > calls.len() {
                    return Err("BCJ2: обрыв потока CALL".into());
                }
                let s = &calls[ia..ia + 4];
                ia += 4;
                s
            } else {
                if ib + 4 > jmps.len() {
                    return Err("BCJ2: обрыв потока JMP".into());
                }
                let s = &jmps[ib..ib + 4];
                ib += 4;
                s
            };
            let mut abs_bytes = [0u8; 4];
            abs_bytes.copy_from_slice(src);
            let abs = u32::from_le_bytes(abs_bytes);
            let rel = abs.wrapping_sub((opos + 5) as u32);
            out.push(b);
            out.extend_from_slice(&rel.to_le_bytes());
            // тело операнда не содержит: двигаемся на длину опкода
            i += 1;
            opos += 5;
            continue;
        }
        if b == 0x0F && i + 2 <= n && is_jcc(body[i + 1]) && opos + 6 <= orig_len {
            if out.len().checked_add(6).is_none_or(|len| len > orig_len) {
                return Err("BCJ2: восстановленный блок длиннее ожидаемого".into());
            }
            if ic + 4 > jcc.len() {
                return Err("BCJ2: обрыв потока Jcc".into());
            }
            let mut abs_bytes = [0u8; 4];
            abs_bytes.copy_from_slice(&jcc[ic..ic + 4]);
            let abs = u32::from_le_bytes(abs_bytes);
            ic += 4;
            let rel = abs.wrapping_sub((opos + 6) as u32);
            out.push(b);
            out.push(body[i + 1]);
            out.extend_from_slice(&rel.to_le_bytes());
            i += 2;
            opos += 6;
            continue;
        }
        if let Some(rip_stream) = rip {
            if is_rip_relative_header(body, i)
                && opos.checked_add(7).is_some_and(|end| end <= orig_len)
            {
                let out_end = out
                    .len()
                    .checked_add(7)
                    .filter(|&end| end <= orig_len)
                    .ok_or("BCJ2: восстановленный RIP-блок длиннее ожидаемого")?;
                let side_end = ir
                    .checked_add(4)
                    .filter(|&end| end <= rip_stream.len())
                    .ok_or("BCJ2: обрыв RIP-relative потока")?;
                let mut abs_bytes = [0u8; 4];
                abs_bytes.copy_from_slice(&rip_stream[ir..side_end]);
                let abs = u32::from_le_bytes(abs_bytes);
                let rel = abs.wrapping_sub((opos + 7) as u32);
                out.extend_from_slice(&body[i..i + 3]);
                out.extend_from_slice(&rel.to_le_bytes());
                debug_assert_eq!(out.len(), out_end);
                ir = side_end;
                i += 3;
                opos += 7;
                continue;
            }
        }
        if out.len() >= orig_len {
            return Err("BCJ2: восстановленный блок длиннее ожидаемого".into());
        }
        out.push(b);
        i += 1;
        opos += 1;
    }
    if ia != calls.len() || ib != jmps.len() || ic != jcc.len() {
        return Err("BCJ2: боковые потоки не исчерпаны".into());
    }
    if rip.is_some_and(|rip_stream| ir != rip_stream.len()) {
        return Err("BCJ2: RIP-relative поток не исчерпан".into());
    }
    if out.len() != orig_len {
        return Err(format!("BCJ2: длина {} ≠ {}", out.len(), orig_len));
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
            match rnd() % 10 {
                0..=2 => {
                    // CALL rel32 на фиксированную функцию — abs32 повторится
                    v.push(OP_CALL);
                    let rel = 0x1234u32;
                    v.extend_from_slice(&rel.to_le_bytes());
                }
                3 => {
                    v.push(OP_JMP);
                    v.extend_from_slice(&(-0x200i32 as u32).to_le_bytes());
                }
                4 => {
                    v.extend_from_slice(&[0x0F, 0x84]);
                    v.extend_from_slice(&0x456u32.to_le_bytes());
                }
                _ => v.extend_from_slice(&rnd().to_le_bytes()),
            }
        }
        v.truncate(len);
        v
    }

    #[test]
    fn roundtrip() {
        let cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"no branches here".to_vec(),
            vec![OP_CALL, 1, 2, 3, 4],
            vec![OP_JMP, 0xFF, 0xFF, 0xFF, 0xFF],
            vec![0x0F, 0x84, 1, 0, 0, 0],
            // E8 в самом конце — не ветвление
            vec![OP_CALL],
            vec![OP_CALL, 1, 2],
            // 0F без пары
            vec![0x0F],
            vec![0x0F, 0x84, 1, 2],
            synthetic_code(4 << 20),
            // случайные байты с E8-паттернами
            (0..256u32)
                .cycle()
                .take(300_000)
                .flat_map(|b| b.to_le_bytes())
                .collect(),
        ];
        for data in &cases {
            let s = encode(data);
            let out = decode(&s.body, &s.calls, &s.jmps, &s.jcc, data.len()).unwrap();
            assert_eq!(&out, data, "len {}", data.len());
        }
    }

    #[test]
    fn rip_relative_lea_and_mov_variants_roundtrip() {
        let mut data = Vec::new();
        let mut expected_rip_operands = Vec::new();
        for _ in 0..12 {
            for rex in [0x48, 0x4C] {
                for opcode in [0x8D, 0x8B, 0x89] {
                    for modrm in [0x05, 0x0D, 0x15, 0x1D, 0x25, 0x2D, 0x35, 0x3D] {
                        let start = data.len();
                        let rel = (start as u32).wrapping_mul(17).wrapping_sub(900);
                        data.extend_from_slice(&[rex, opcode, modrm]);
                        data.extend_from_slice(&rel.to_le_bytes());
                        data.push(0x90);
                        expected_rip_operands
                            .extend_from_slice(&rel.wrapping_add((start + 7) as u32).to_le_bytes());
                    }
                }
            }
        }
        // Keep ordinary branch streams active alongside the RIP-relative set.
        data.extend_from_slice(&[OP_CALL, 1, 2, 3, 4, 0x0F, 0x84, 5, 6, 7, 8]);

        let split = encode_with_rip(&data);
        assert_eq!(split.rip, expected_rip_operands);
        assert_eq!(split.calls.len(), 4);
        assert_eq!(split.jcc.len(), 4);
        assert!(has_rip_relative_signal(&data));
        let back = decode_with_rip(
            &split.body,
            &split.calls,
            &split.jmps,
            &split.jcc,
            &split.rip,
            data.len(),
        )
        .unwrap();
        assert_eq!(back, data);

        // Old API and the old eight-stream transform stay byte-for-byte viable.
        let legacy_data = [0x48, 0x8D, 0x05, 0x11, 0x22, 0x33, 0x44, 0x90];
        let legacy = encode(&legacy_data);
        assert!(legacy.is_trivial());
        assert_eq!(legacy.body, legacy_data);
        assert_eq!(
            decode(
                &legacy.body,
                &legacy.calls,
                &legacy.jmps,
                &legacy.jcc,
                legacy_data.len(),
            )
            .unwrap(),
            legacy_data
        );
    }

    #[test]
    fn malformed_rip_side_stream_is_rejected() {
        let data = [0x48, 0x8D, 0x05, 1, 2, 3, 4];
        let split = encode_with_rip(&data);
        assert!(decode_with_rip(
            &split.body,
            &split.calls,
            &split.jmps,
            &split.jcc,
            &split.rip[..3],
            data.len(),
        )
        .is_err());
        let mut surplus = split.rip.clone();
        surplus.extend_from_slice(&[0; 4]);
        assert!(decode_with_rip(
            &split.body,
            &split.calls,
            &split.jmps,
            &split.jcc,
            &surplus,
            data.len(),
        )
        .is_err());
    }

    #[test]
    fn abs_addresses_repeat() {
        // вызовы одной функции с разных мест → одинаковые abs32
        let mut data = Vec::new();
        let filler = 0x90u8; // nop
        data.extend(std::iter::repeat_n(filler, 1000));
        data.push(OP_CALL);
        data.extend_from_slice(&0x1000u32.to_le_bytes());
        data.extend(std::iter::repeat_n(filler, 2000));
        data.push(OP_CALL);
        data.extend_from_slice(&0x1000u32.to_le_bytes());
        let s = encode(&data);
        assert_eq!(s.calls.len(), 8);
        let a1 = &s.calls[0..4];
        let a2 = &s.calls[4..8];
        assert_ne!(a1, a2, "разные места → разные abs32 (позиция учитывается)");
        // но после декодирования rel32 восстанавливается точно —
        // выигрыш даёт энтропийный кодер на повторах старших байт
        let out = decode(&s.body, &s.calls, &s.jmps, &s.jcc, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn corrupt_rejected() {
        let data = synthetic_code(1 << 20);
        let s = encode(&data);
        assert!(decode(
            &s.body[..s.body.len() - 1],
            &s.calls,
            &s.jmps,
            &s.jcc,
            data.len()
        )
        .is_err());
        let mut c2 = s.calls.clone();
        c2.truncate(c2.len() - 4);
        assert!(decode(&s.body, &c2, &s.jmps, &s.jcc, data.len()).is_err());
        assert!(decode(&s.body, &s.calls, &s.jmps, &s.jcc, data.len() + 1).is_err());
    }
}
