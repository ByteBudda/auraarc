//! Какой уровень zstd корректно ранжирует варианты дельты на x-ray?
fn main() {
    let raw = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let n = raw.len();
    let mk = |mode: u8, stride: usize| -> Vec<u8> {
        let mut d = raw.clone();
        if mode == 0 { for i in stride..n { d[i] = d[i].wrapping_sub(d[i - stride]); } }
        else { let w = n / stride; for i in (1..w).rev() { let o = i*stride; for k in 0..stride { d[o+k] = d[o+k].wrapping_sub(d[o+k-stride]); } } }
        d
    };
    let b2 = mk(0, 2); let w4 = mk(1, 4);
    for lvl in [1i32, 3, 6, 9, 12, 19] {
        let z = |v: &Vec<u8>| zstd::bulk::compress(v, lvl).unwrap().len();
        println!("lvl{:>2}: raw {:8}  b2 {:8}  w4 {:8}  (b2 {} w4 {})", lvl,
            z(&raw), z(&b2), z(&w4), if z(&b2) <= z(&w4) {"<"} else {">"}, if z(&w4) < z(&b2) {"лучше"} else {"хуже"});
    }
}
