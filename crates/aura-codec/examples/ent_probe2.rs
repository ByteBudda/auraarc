//! Энтропии word-дельты на первых 1 МиБ файлов.
use std::collections::HashMap;
fn byte_entropy(d: &[u8]) -> f64 {
    let mut h = [0u32; 256];
    for &b in d { h[b as usize] += 1; }
    let n = d.len() as f64;
    h.iter().filter(|&&c| c > 0).map(|&c| { let p = c as f64 / n; -p * p.log2() }).sum()
}
fn main() {
    let f = std::env::args().nth(1).unwrap();
    let raw = std::fs::read(f).unwrap();
    let s = &raw[..raw.len().min(1 << 20)];
    let e = byte_entropy(s);
    let d = |stride: usize| -> f64 {
        let mut dd = s.to_vec();
        let w = dd.len() / stride;
        for i in (1..w).rev() { let o = i*stride; for k in 0..stride { dd[o+k] = dd[o+k].wrapping_sub(s[o+k-stride]); } }
        byte_entropy(&dd)
    };
    let b = |stride: usize| -> f64 {
        let mut dd = s.to_vec();
        for i in stride..dd.len() { dd[i] = dd[i].wrapping_sub(s[i - stride]); }
        byte_entropy(&dd)
    };
    println!("raw {e:.3}");
    for st in [2usize, 4, 8] { println!("word-{st}: {:.3} (gain {:.2})", d(st), e - d(st)); }
    for st in [2usize, 4] { println!("byte-{st}: {:.3} (gain {:.2})", b(st), e - b(st)); }
}
