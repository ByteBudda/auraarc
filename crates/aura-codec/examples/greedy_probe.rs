//! Диагностика: время opt vs greedy на повторяющихся данных.
use std::time::Instant;
fn main() {
    let mut data = Vec::new();
    for i in 0..200_000u32 {
        data.extend_from_slice(
            format!("строка данных {} с повторяющимся текстом\n", i % 1000).as_bytes(),
        );
    }
    for i in 0..500_000 {
        data.push((i as u64).wrapping_mul(0x9E37_79B9).to_le_bytes()[0]);
    }
    let t = Instant::now();
    let mut ws = aura_codec::lz_split::LzWorkspace::new();
    let a = aura_codec::lz_split::split_into(&data, 9, &mut ws);
    println!("opt L9: {:?}", t.elapsed());
    let mut ws2 = aura_codec::lz_split::LzWorkspace::new();
    std::env::set_var("AURA_NO_OPT", "1");
    let t = Instant::now();
    let b = aura_codec::lz_split::split_into(&data, 9, &mut ws2);
    std::env::remove_var("AURA_NO_OPT");
    println!("greedy L9: {:?}", t.elapsed());
    println!(
        "opt tok={} lit={} | gre tok={} lit={}",
        a.tokens.len(),
        a.literals.len(),
        b.tokens.len(),
        b.literals.len()
    );
}
