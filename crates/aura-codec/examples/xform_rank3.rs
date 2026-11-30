//! Честное ранжирование: byte-2 против true-u32-word-4 по уровням zstd.
fn main() {
    let raw = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let sample = &raw[..raw.len().min(1 << 20)];
    let n = sample.len();
    let mut b2 = sample.to_vec();
    for i in 2..n { b2[i] = b2[i].wrapping_sub(sample[i - 2]); }
    let mut w4 = sample.to_vec();
    let words = w4.len() / 4;
    for i in (1..words).rev() {
        let a = u32::from_le_bytes(w4[i*4..][..4].try_into().unwrap());
        let b = u32::from_le_bytes(sample[(i-1)*4..][..4].try_into().unwrap());
        w4[i*4..][..4].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
    }
    for lvl in [1i32, 3, 6, 9, 12, 19] {
        let z = |v: &Vec<u8>| zstd::bulk::compress(v, lvl).unwrap().len();
        println!("lvl{:>2}: b2 {:7}  w4 {:7}  -> {}", lvl, z(&b2), z(&w4), if w4 < b2 {"word"} else {"byte"});
    }
}
