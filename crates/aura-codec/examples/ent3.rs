fn main() {
    let raw = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let s = &raw[..raw.len().min(1 << 20)];
    let ent = |d: &[u8]| { let mut h = [0u32; 256]; for &b in d { h[b as usize] += 1; } let n = d.len() as f64; h.iter().filter(|&&c| c>0).map(|&c| { let p = c as f64 / n; -p*p.log2() }).sum::<f64>() };
    let mut w4 = s.to_vec();
    let w = w4.len() / 4;
    for i in (1..w).rev() {
        let a = u32::from_le_bytes(w4[i*4..][..4].try_into().unwrap());
        let b = u32::from_le_bytes(s[(i-1)*4..][..4].try_into().unwrap());
        w4[i*4..][..4].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
    }
    let e0 = ent(s); let e = ent(&w4);
    println!("raw {e0:.3}  word4(true u32) {e:.3}  gain {:.2}", e0 - e);
}
