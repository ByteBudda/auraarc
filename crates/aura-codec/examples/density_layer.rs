use std::path::Path;
use aura_codec::lz_split;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(Path::new(&args[1])).unwrap();
    let data = &data[..data.len().min(32 * 1024 * 1024)];
    let mut ws = lz_split::LzWorkspace::new();
    let s = lz_split::split_into(data, 9, &mut ws);
    println!("эмиты={} slots[0..12]={:?}", s.tokens.len(), &s.offset_slots[..s.offset_slots.len().min(12)]);
    let mut counts = [0usize; 256];
    for &v in &s.offset_slots { counts[v as usize] += 1; }
    let mut top: Vec<_> = counts.iter().enumerate().filter(|(_, c)| **c > 0).collect();
    top.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
    println!("топ слоты: {:?}", &top[..top.len().min(8)]);
    println!("bits={}", s.offset_bits.len());
}
