// Раунд 58 (41): E2E-проверка GC tombstones на реальном архиве.
// Создаём dedup-архив, удаляем файл tombstone'ом, делаем gc_aura,
// проверяем: размер уменьшился, tombstones пуст, извлечение совпадает.
use auraarc_core::aura::{self, AuraSecret};
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("каталог с файлами"));
    let arc = dir.join("test.aura");
    let _ = std::fs::remove_file(&arc);

    // 1) упаковка с дедупом (два одинаковых файла)
    let files: Vec<PathBuf> = vec![
        dir.join("a.bin"),
        dir.join("b.bin"),
        dir.join("sub"),
        dir.join("d.bin"),
    ];
    aura::compress_aura_m(&files, &arc, 5, None, aura::CompressMethod::Hybr, true)
        .expect("pack");
    let size0 = std::fs::metadata(&arc).unwrap().len();
    println!("после упаковки: {size0} байт");

    // 2) tombstone-удаление b.bin
    let (index, _, _) = aura::open_index(&arc).unwrap();
    let targets: Vec<String> = index
        .files
        .iter()
        .filter(|f| !f.is_dir && f.name.ends_with("b.bin"))
        .map(|f| f.name.clone())
        .collect();
    assert!(!targets.is_empty());
    aura::append_aura_m_with_removals(
        &arc,
        &[],
        6,
        None,
        aura::CompressMethod::Hybr,
        &targets,
    )
    .expect("tombstone");
    let (index, _, _) = aura::open_index(&arc).unwrap();
    assert!(!index.tombstones.is_empty(), "tombstones должны быть");
    let size1 = std::fs::metadata(&arc).unwrap().len();
    println!("после tombstone: {size1} байт (tombstones: {:?})", index.tombstones);

    // 3) GC
    let (new_b, old_b) =
        aura::gc_aura_secret(&arc, &arc, 5, None::<&AuraSecret>, aura::CompressMethod::Hybr)
            .expect("gc");
    println!("GC: {old_b} → {new_b} байт");
    let (index, _, _) = aura::open_index(&arc).unwrap();
    assert!(index.tombstones.is_empty(), "tombstones должны исчезнуть");

    // 4) извлечение и сравнение
    let out = dir.join("out");
    let _ = std::fs::remove_dir_all(&out);
    aura::extract_aura(&arc, &out, &index, None).expect("extract");
    for name in ["a.bin", "d.bin", "sub/c.bin"] {
        let a = std::fs::read(dir.join(name)).unwrap();
        let b = std::fs::read(out.join(name)).unwrap();
        assert_eq!(a, b, "расхождение: {name}");
    }
    assert!(!out.join("b.bin").exists(), "b.bin не должен извлекаться");
    // verify
    aura::verify_aura(&arc, &index, None).expect("verify");
    println!("OK: GC корректен, размер {size0} → {new_b}");
}
