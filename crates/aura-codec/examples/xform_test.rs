//! Эксперимент: zstd-19 на raw / delta(stride) / xor(stride) / delta2(u32) данных.
use std::time::Instant;
fn main() {
    let paths = [
        "D:/aura-test-corpus/silesia/sao",
        "D:/aura-test-corpus/silesia/x-ray",
        "D:/aura-test-corpus/silesia/mr",
        "D:/aura-test-corpus/silesia/osdb",
    ];
    let raw = std::fs::read(std::env::args().nth(1).unwrap_or_else(|| paths[0].into())).unwrap();
    let n = raw.len();
    println!("файл {} байт", n);
    let mut c = zstd::bulk::Compressor::new(19).unwrap();
    let mut bench = |name: &str, d: &[u8]| {
        let t = Instant::now();
        let z = c.compress(d).unwrap();
        println!("{:14} {:8} байт {:5.1}%  {} мс", name, z.len(), z.len() as f64 * 100.0 / n as f64, t.elapsed().as_millis());
    };
    bench("raw", &raw);
    for stride in [2usize, 3, 4] {
        let mut d = raw.clone();
        for i in (stride..n).rev() { d[i] = d[i].wrapping_sub(d[i - stride]); }
        bench(&format!("delta-{}", stride), &d);
    }
    for stride in [2usize, 3, 4, 8] {
        let mut d = raw.clone();
        for i in stride..n { d[i] ^= d[i - stride]; }
        bench(&format!("xor-{}", stride), &d);
    }
    // u32-delta (word-level)
    let words = n / 4;
    let mut u = raw.clone();
    for i in (1..words).rev() {
        let a = u32::from_le_bytes(u[i*4..i*4+4].try_into().unwrap());
        let b = u32::from_le_bytes(u[(i-1)*4..(i-1)*4+4].try_into().unwrap());
        u[i*4..i*4+4].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
    }
    bench("delta2-u32", &u);
    // xor предыдущего слова
    let mut u = raw.clone();
    for i in (4..n).rev() { u[i] ^= u[i - 4]; }
    bench("xor4-alt", &u);
}
