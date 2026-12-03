//! extract_probe.exe <архив> <каталог> [пароль] — распаковать и показать результат
use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("extract_probe.exe <архив> <каталог> [пароль]");
        std::process::exit(2);
    }
    let (path, dir) = (Path::new(&a[0]), Path::new(&a[1]));
    let res = match a.get(2) {
        Some(p) => auraarc_core::archives::extract_with_password(path, dir, Some(p)),
        None => auraarc_core::archives::extract(path, dir),
    };
    match res {
        Ok(_) => {
            let n = std::fs::read_dir(dir)
                .map(|d| d.count())
                .unwrap_or(usize::MAX);
            println!("OK, записей в каталоге: {n}");
        }
        Err(e) => {
            println!("ОШИБКА: {e}");
            std::process::exit(1);
        }
    }
}
