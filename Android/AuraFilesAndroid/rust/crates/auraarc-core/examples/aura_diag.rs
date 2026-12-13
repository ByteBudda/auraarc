use auraarc_core::aura;
fn main() {
    for p in std::env::args().skip(1) {
        let path = std::path::PathBuf::from(&p);
        let tr = aura::read_trailer_file(&path);
        println!("{p}\n  трейлер: {tr:?}");
        if let Some(_) = tr {
            match aura::open_index(&path) {
                Ok((i, _, _)) => println!("  файлов {} чанков {}", i.files.len(), i.chunks.len()),
                Err(e) => println!("  ОШИБКА индекса: {e}"),
            }
        }
    }
}
