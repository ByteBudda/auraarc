use std::io::{Read, Write};
use std::time::Instant;

use aura_codec::block::{compress_block_hybr_with_hint, decompress_block_limited, BlockHint};

fn mbps(bytes: usize, secs: f64) -> f64 {
    if secs <= 0.0 {
        0.0
    } else {
        bytes as f64 / 1048576.0 / secs
    }
}

fn bench_hybr(name: &str, data: &[u8], level: u32, hint: BlockHint) {
    let t = Instant::now();
    let packed = match compress_block_hybr_with_hint(data, level, hint) {
        Ok(p) => p,
        Err(e) => {
            println!("{name}: ошибка {e}");
            return;
        }
    };
    let enc = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let back = match decompress_block_limited(&packed, data.len()) {
        Ok(v) => v,
        Err(e) => {
            println!("{name}: декод ошибка {e}");
            return;
        }
    };
    let dec = t.elapsed().as_secs_f64();
    assert_eq!(back, data);
    println!(
        "{:<28} {:>9} B  {:>6.2}%  enc {:>7.1} МБ/с  dec {:>7.1} МБ/с  t={}",
        name,
        packed.len(),
        packed.len() as f64 * 100.0 / data.len() as f64,
        mbps(data.len(), enc),
        mbps(data.len(), dec),
        packed[5]
    );
}

fn bench_zstd(name: &str, data: &[u8], level: i32) {
    let t = Instant::now();
    let packed = zstd::bulk::compress(data, level).unwrap();
    let enc = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let back = zstd::bulk::decompress(&packed, data.len()).unwrap();
    let dec = t.elapsed().as_secs_f64();
    assert_eq!(back, data);
    println!(
        "{:<28} {:>9} B  {:>6.2}%  enc {:>7.1} МБ/с  dec {:>7.1} МБ/с",
        name,
        packed.len(),
        packed.len() as f64 * 100.0 / data.len() as f64,
        mbps(data.len(), enc),
        mbps(data.len(), dec)
    );
}

fn bench_lzma2(name: &str, data: &[u8], preset: u32) {
    let t = Instant::now();
    let mut w =
        lzma_rust2::Lzma2Writer::new(Vec::new(), lzma_rust2::Lzma2Options::with_preset(preset));
    w.write_all(data).unwrap();
    let packed = w.finish().unwrap();
    let enc = t.elapsed().as_secs_f64();
    println!(
        "{:<28} {:>9} B  {:>6.2}%  enc {:>7.1} МБ/с  dec {:>7} ",
        name,
        packed.len(),
        packed.len() as f64 * 100.0 / data.len() as f64,
        mbps(data.len(), enc),
        "—"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = &args[1];
    let limit_mb: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(16);
    let kind = args.get(3).cloned().unwrap_or_else(|| "generic".into());
    let all = std::fs::read(path).unwrap();
    let data = &all[..all.len().min(limit_mb * 1048576)];
    println!("корпус {} · {} МиБ", path, data.len() / 1048576);
    bench_zstd("zstd -3", data, 3);
    bench_zstd("zstd -19", data, 19);
    bench_hybr("HYBR L1", data, 1, BlockHint::Generic);
    bench_hybr("HYBR L5", data, 5, BlockHint::Generic);
    let hint = if kind == "code" {
        BlockHint::Code
    } else {
        BlockHint::Generic
    };
    bench_hybr(
        if kind == "code" {
            "HYBR L9 + BCJ2"
        } else {
            "HYBR L9"
        },
        data,
        9,
        hint,
    );
    bench_lzma2("LZMA2 preset 9 (7z mx9)", data, 9);
    println!("in={} B", data.len());
    let _ = Read::read(&mut std::io::empty(), &mut []);
}
