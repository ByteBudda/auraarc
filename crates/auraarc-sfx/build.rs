//! Сборка ресурсов Windows (иконка + версия) через windres из llvm-mingw.
//! Кросс-компиляция из Linux для target x86_64-pc-windows-gnu.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=sfx.rc");
    println!("cargo:rerun-if-changed=assets/sfx.ico");

    let windres = match std::env::var("WINDRES") {
        Ok(v) if !v.is_empty() => v,
        _ => find_windres().expect(
            "не найден windres: установите llvm-mingw или задайте переменную WINDRES",
        ),
    };

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let obj = out_dir.join("auraarc_sfx_res.o");
    let status = Command::new(&windres)
        .arg("-O")
        .arg("coff")
        .arg("sfx.rc")
        .arg(&obj)
        .status()
        .expect("не удалось запустить windres");
    assert!(status.success(), "windres вернул ошибку при сборке sfx.rc");

    println!("cargo:rustc-link-arg-bins={}", obj.display());
}

fn find_windres() -> Option<String> {
    for name in ["x86_64-w64-mingw32-windres", "llvm-windres"] {
        if which(name) {
            return Some(name.to_string());
        }
    }
    let p = "/home/z/my-project/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-windres";
    if std::path::Path::new(p).exists() {
        return Some(p.to_string());
    }
    None
}

fn which(name: &str) -> bool {
    let Ok(path) = std::env::var("PATH") else { return false };
    std::env::split_paths(&path).any(|d| d.join(name).exists())
}
