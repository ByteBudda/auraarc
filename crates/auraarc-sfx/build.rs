//! Сборка ресурсов Windows (иконка + версия) через windres из llvm-mingw.
//! Кросс-компиляция из Linux для target x86_64-pc-windows-gnu.
#[path = "../build_support/windres.rs"]
mod windres;

use std::path::PathBuf;
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=sfx.rc");
    println!("cargo:rerun-if-changed=assets/sfx.ico");

    windres::emit_rerun_if_env_changed();

    let windres = windres::find_windres().expect(
        "не найден windres: установите llvm-mingw, добавьте его bin в PATH, задайте LLVM_MINGW или WINDRES",
    );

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
