//! Диагностика плотности: состав потоков Split-LZ vs zstd.
use std::path::Path;
use std::time::Instant;

fn coded(data: &[u8], o1: bool) -> usize {
    if data.is_empty() { 0 } else { aura_codec::rans::encode(data, o1).len().min(data.len()) }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    for file in &args[1..] {
        let p = Path::new(file);
        let data = std::fs::read(p).unwrap_or_default();
        if data.is_empty() || data.len() > 32 * 1024 * 1024 { continue; }
        let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let mut ws = aura_codec::lz_split::LzWorkspace::new();
        let t = Instant::now();
        let s = aura_codec::lz_split::split_into(&data, 9, &mut ws);
        let n = data.len();
        let lit = coded(&s.literals, true);
        let tok = coded(&s.tokens, false);
        let off = coded(&s.offset_slots, false);
        let ex = coded(&s.extra_lens, false);
        let bits = coded(&s.offset_bits, false);
        let total = lit + tok + off + ex + bits;
        let z22 = zstd::bulk::compress(&data, 22).unwrap().len();
        let emits = s.tokens.len();
        let litp = s.literals.len() as f64 * 100.0 / n as f64;
        println!(
            "{name}: n={n} эмиты={emits} литералы={litp:.1}%n | rANS lit={lit} tok={tok} off={off} ex={ex} bits={bits} | сумма={total} ({:.2}%) | zstd-22={z22} ({:.2}%) | {:?}",
            total as f64 * 100.0 / n as f64,
            z22 as f64 * 100.0 / n as f64,
            t.elapsed(),
        );
    }
}
