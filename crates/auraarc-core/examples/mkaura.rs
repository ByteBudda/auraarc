//! Создать тестовый .aura на рабочем столе из каталога bin/.
use auraarc_core::aura;
use std::path::PathBuf;
fn main() {
    let out = PathBuf::from(r"C:\Users\ByteBudda\Desktop\AuraTest.aura");
    let src = PathBuf::from(r"C:\Users\ByteBudda\Desktop\AuraArc\bin");
    // только небольшой поднабор: exe + dll не нужны — возьмём пару файлов
    let files = vec![PathBuf::from(
        r"C:\Users\ByteBudda\Desktop\AuraArc\bin\AuraArc.exe",
    )];
    let _ = src;
    aura::compress_aura(&files, &out, 6).expect("сжатие");
    let (idx, _, _) = aura::open_index(&out).expect("индекс");
    println!(
        "{} файлов, {} байт, чанков {}",
        idx.files.len(),
        idx.total_orig,
        idx.chunks.len()
    );
}
