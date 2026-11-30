//! Ранжирование параллельных дельт (как в проде) по уровням zstd на сэмпле.
fn main() {
    let raw = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let sample = &raw[..raw.len().min(1 << 20)];
    let n = sample.len();
    let mk = |mode: u8, stride: usize| -> Vec<u8> {
        let mut d = sample.to_vec();
        if mode == 0 { for i in stride..n { d[i] = d[i].wrapping_sub(sample[i - stride]); } }
        else { let w = n / stride; for i in (1..w).rev() { let o = i*stride; for k in 0..stride { d[o+k] = d[o+k].wrapping_sub(sample[o+k-stride]); } } }
        d
    };
    let b2 = mk(0, 2); let b4 = mk(0, 4); let w2 = mk(1, 2); let w4 = mk(1, 4);
    for lvl in [1i32, 3, 6, 9, 12] {
        let z = |v: &Vec<u8>| zstd::bulk::compress(v, lvl).unwrap().len();
        println!("lvl{:>2}: raw {:7}  b2 {:7}  b4 {:7}  w2 {:7}  w4 {:7}", lvl, z(&raw), z(&b2), z(&b4), z(&w2), z(&w4));
    }
}
