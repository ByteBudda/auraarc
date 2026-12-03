//! Диагностика плотности: наш HYBR vs zstd-19/22 на одном блоке.
use std::path::Path;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    for file in &args[1..] {
        let p = Path::new(file);
        let data = std::fs::read(p).unwrap_or_default();
        if data.is_empty() || data.len() > 32 * 1024 * 1024 {
            continue;
        }
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let hash = *blake3::hash(&data).as_bytes();
        let t = Instant::now();
        let ours = aura_codec::block::compress_block_hybr_if_smaller_with_hash(&data, 9, &hash)
            .unwrap_or(None);
        let dt = t.elapsed();
        let z22 = zstd::bulk::compress(&data, 22).unwrap().len();
        match ours {
            Some(pk) => println!(
                "{name}: наш {:.2}% ({:?}) | zstd-22 {:.2}% | наш к zstd-22 {:+.1}%",
                pk.len() as f64 * 100.0 / data.len() as f64,
                dt,
                z22 as f64 * 100.0 / data.len() as f64,
                (pk.len() as f64 / z22 as f64 - 1.0) * 100.0
            ),
            None => println!("{name}: RAW"),
        }
    }
}
