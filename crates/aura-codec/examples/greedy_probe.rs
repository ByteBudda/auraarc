//! Временная диагностика раунда 58 (8): почему greedy на структурированных
//! чанках телестрима медленный. Считаем эмиты, среднюю длину матча, время.
use std::path::Path;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = Path::new(&args[1]);
    let off: u64 = args.get(2).map(|v| v.parse().unwrap_or(300)).unwrap_or(300);
    let mut f = std::fs::File::open(path).unwrap();
    use std::io::{Read, Seek, SeekFrom};
    f.seek(SeekFrom::Start(off << 20)).unwrap();
    let mut buf = vec![0u8; 32 * 1024 * 1024];
    let n = f.read(&mut buf).unwrap();
    let data = &buf[..n];
    for level in [5u32, 9u32] {
        let cfg = aura_codec::lz_split::hybr_level_cfg(level);
        let mut ws = aura_codec::lz_split::LzWorkspace::new();
        let t = Instant::now();
        let streams = aura_codec::lz_split::split_into(data, level, &mut ws);
        let dt = t.elapsed();
        let emits = streams.tokens.len();
        let lits = streams.literals.len();
        // покрытая match-ами длина ≈ n - литералы (приближение)
        println!(
            "L{level}: {:?} эмиты={} литералы={:.1}%/raw_streams≈{} KiB ratio_streams≈{:.2}%",
            dt,
            emits,
            lits as f64 * 100.0 / data.len() as f64,
            (streams.tokens.len() + streams.offset_slots.len() * 2 + streams.extra_lens.len() + streams.offset_bits.len()) / 1024,
            (lits + emits + emits * 2) as f64 * 100.0 / data.len() as f64,
        );
    }
}
