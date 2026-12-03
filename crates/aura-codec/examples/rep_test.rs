fn main() {
    // 100 повторов абзаца с небольшими вариациями → постоянные дистанции
    let para = "The quick brown fox jumps over the lazy dog near the river bank every morning. ";
    let mut data = String::new();
    for i in 0..2000 {
        data.push_str(&para);
        data.push_str(&format!("Line {}.\n", i));
    }
    let data = data.into_bytes();
    std::fs::write(
        std::env::args()
            .nth(1)
            .unwrap_or("D:/aura-test-corpus/rep Synthetic.bin".into()),
        &data,
    )
    .unwrap();
    println!("размер: {}", data.len());
}
