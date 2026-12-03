use std::path::Path;
use std::time::Instant;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = Path::new(&args[1]);
    let mut f = std::fs::File::open(path).unwrap();
    use std::io::{Read, Seek, SeekFrom};
    let mut f2 = std::fs::File::open(path).unwrap();
    for &off in &[
        0u64,
        100 << 20,
        200 << 20,
        300 << 20,
        400 << 20,
        500 << 20,
        600 << 20,
    ] {
        if f.seek(SeekFrom::Start(off)).is_err() {
            break;
        }
        let mut buf = vec![0u8; 32 * 1024 * 1024];
        let n = f.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        let d = &buf[..n];
        let stats = aura_codec::block::debug_probe_stats(d, aura_codec::block::BlockHint::Text);
        // образец расширенного сэмпла: 16 КБ × 4 как в raw_probe_sample
        if f2.seek(SeekFrom::Start(off)).is_ok() {
            let mut b2 = vec![0u8; 16 * 1024];
            let _ = f2.read(&mut b2);
            let r2 = zstd::bulk::compress(&b2, 1).map(|c| c.len() as f64 / b2.len() as f64);
            if let Ok(r) = r2 {
                println!("off={off}МБ first16k_zstd1={r:.4}");
            }
        }
        let t = Instant::now();
        let res = aura_codec::block::compress_block_hybr_with_hint(
            d,
            9,
            aura_codec::block::BlockHint::Text,
        )
        .unwrap_or_default();
        println!(
            "off={off}МБ {stats} full={:?} -> {}",
            t.elapsed(),
            res.len()
                .checked_sub(0)
                .map(|l| format!("{:.2}%", l as f64 * 100.0 / d.len() as f64))
                .unwrap_or_default()
        );
    }
}
