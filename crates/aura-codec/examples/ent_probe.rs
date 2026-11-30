//! Проба: byte_entropy и delta_byte_entropy на сэмпле файлов.
use std::collections::HashMap;
fn byte_entropy(d: &[u8]) -> f64 {
    let mut h = [0u32; 256];
    for &b in d { h[b as usize] += 1; }
    let n = d.len() as f64;
    h.iter().filter(|&&c| c > 0).map(|&c| { let p = c as f64 / n; -p * p.log2() }).sum()
}
fn delta_byte_entropy(d: &[u8], stride: usize) -> f64 {
    let mut dd = Vec::with_capacity(d.len());
    for i in stride..d.len() { dd.push(d[i].wrapping_sub(d[i - stride])); }
    byte_entropy(&dd)
}
fn main() {
    let f = std::env::args().nth(1).unwrap();
    let raw = std::fs::read(f).unwrap();
    let s = &raw[..raw.len().min(1 << 20)];
    let e = byte_entropy(s);
    println!("{e:.3} raw");
    for stride in 1..=4usize {
        let al = s.len() - s.len() % stride;
        println!("  delta-{stride}: {:.3} (gain {:.2})", delta_byte_entropy(&s[..al], stride), e - delta_byte_entropy(&s[..al], stride));
    }
}
