//! Проверка: какие чанки в архиве имеют history_len > 0 (v5-заголовки).
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let blob = std::fs::read(&path).unwrap();
    let mut found = 0;
    for i in 0..blob.len().saturating_sub(12) {
        if &blob[i..i + 4] == *b"HYBR" {
            let v = blob[i + 4];
            let cnt = u16::from_le_bytes([blob[i + 6], blob[i + 7]]);
            let hist = if v >= 5 {
                u32::from_le_bytes(blob[i + 8..i + 12].try_into().unwrap())
            } else {
                0
            };
            println!("off={i} ver={v} cnt={cnt} history_len={hist}");
            found += 1;
        }
    }
    println!("контейнеров: {found}");
}
