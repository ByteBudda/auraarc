//! Диагностика: доходит ли история до compress_chunk_owned.
fn main() {
    // симулируем два чанка через публичный API? Нет — проверяем сам блок:
    // комбинированный буфер + history_len, как делает пакер.
    let block: Vec<u8> = (0..65536u32).map(|i| (i as u8).wrapping_mul(31)).collect();
    let mut combined = Vec::new();
    for _ in 0..4 {
        combined.extend_from_slice(&block);
    }
    let tail_len = combined.len() / 2;
    combined.extend_from_slice(&block);
    let hash = *blake3::hash(&block).as_bytes();
    let packed =
        aura_codec::block::compress_block_hybr_history_if_smaller(&combined, tail_len, 9, &hash)
            .unwrap();
    match packed {
        Some(p) => println!(
            "контейнер {} байт, history_len={} (ожидалось {})",
            p.len(),
            aura_codec::block::container_history_len(&p).unwrap(),
            tail_len
        ),
        None => println!("None (bypass)"),
    }
}
