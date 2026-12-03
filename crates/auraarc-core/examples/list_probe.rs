//! Список записей архива: list_probe архив [пароль]
fn main() {
    let p = std::env::args().nth(1).expect("архив");
    let pw = std::env::args().nth(2);
    let es =
        auraarc_core::archives::list_entries_with_password(std::path::Path::new(&p), pw.as_deref())
            .unwrap();
    for e in &es {
        println!(
            "{:3} dir={:5} size={:6} {}",
            e.index, e.is_dir, e.size, e.path
        );
    }
}
