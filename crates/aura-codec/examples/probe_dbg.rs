//! Что решает best_delta_transform (через публичный путь compress_block)?
fn main() {
    let raw = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let out = aura_codec::block::compress_block_hybr_with_hint(&raw, 22, aura_codec::block::BlockHint::Generic).unwrap();
    println!("compress_block(Generic,22): {} байт ({:.1}%)", out.len(), out.len() as f64 * 100.0 / raw.len() as f64);
}
