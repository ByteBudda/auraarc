//! Сборка ресурсов Windows (иконка + версия) через windres.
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

    let windres = match windres::find_windres() {
        Some(path) => path,
        None => {
            eprintln!(
                "не найден windres: установите llvm-mingw, добавьте его bin в PATH, задайте LLVM_MINGW или WINDRES"
            );
            std::process::exit(1);
        }
    };

    let out_dir = match std::env::var("OUT_DIR") {
        Ok(value) => PathBuf::from(value),
        Err(error) => {
            eprintln!("build script: OUT_DIR не задан: {error}");
            std::process::exit(1);
        }
    };
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let (format, extension) = windres::output_format_and_extension(&target_env);
    let resource = out_dir.join(format!("auraarc_res.{extension}"));
    let status = match Command::new(&windres)
        .arg("-O")
        .arg(format)
        .arg("app.rc")
        .arg(&resource)
        .status()
    {
        Ok(status) => status,
        Err(error) => {
            eprintln!("build script: не удалось запустить windres: {error}");
            std::process::exit(1);
        }
    };
    assert!(status.success(), "windres вернул ошибку при сборке app.rc");

    // Attach resources only to the main GUI executable, not any additional
    // binary targets built with `--all-targets`.
    println!("cargo:rustc-link-arg-bin=AuraArc={}", resource.display());
}
