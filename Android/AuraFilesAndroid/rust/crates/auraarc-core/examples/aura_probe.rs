use auraarc_core::aura;
fn main() {
    let d = std::env::temp_dir().join("aura_probe_manual");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let src = d.join("src");
    std::fs::create_dir_all(&src).unwrap();
    let big: Vec<u8> = (0..40_000_000u64).map(|i| (i * 7 % 251) as u8).collect();
    std::fs::write(src.join("big1.bin"), &big).unwrap();
    std::fs::write(src.join("t.txt"), "привет\n").unwrap();
    let arc = d.join("t.aura");
    aura::compress_aura(&[src.clone()], &arc, 6).expect("compress");
    let flen = std::fs::metadata(&arc).unwrap().len();
    let tr = aura::read_trailer_file(&arc);
    println!("file_len={flen} trailer={tr:?}");
    let (idx, _, _) = aura::open_index(&arc).expect("index");
    println!("files={:?} chunks={}", idx.files.len(), idx.chunks.len());
    for f in &idx.files {
        println!("  file: {} size={} refs={:?}", f.name, f.size, f.refs);
    }
    for (i, c) in idx.chunks.iter().enumerate() {
        println!("  chunk{i}: comp={} orig={}", c.comp_len, c.orig_len);
    }
    let dst = d.join("out");
    std::fs::create_dir_all(&dst).unwrap();
    aura::extract_aura(&arc, &dst, &idx, None).expect("extract");
    let ok = std::fs::read(dst.join("src/big1.bin")).unwrap() == big;
    println!("bit-exact big1.bin: {ok}");
    let ok2 = std::fs::read(dst.join("src/t.txt")).unwrap() == "привет\n".as_bytes();
    println!("bit-exact t.txt: {ok2}");
}
