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
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/auraarc.ico");

    windres::emit_rerun_if_env_changed();

    let windres = windres::find_windres().expect(
        "не найден windres: установите llvm-mingw, добавьте его bin в PATH, задайте LLVM_MINGW или WINDRES",
    );

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let obj = out_dir.join("auraarc_res.o");
    let status = Command::new(&windres)
        .arg("-O")
        .arg("coff")
        .arg("app.rc")
        .arg(&obj)
        .status()
        .expect("не удалось запустить windres");
    assert!(status.success(), "windres вернул ошибку при сборке app.rc");

    // Attach the resource object only to the main GUI executable, not any
    // additional binary targets built with `--all-targets`.
    println!("cargo:rustc-link-arg-bin=AuraArc={}", obj.display());
}
