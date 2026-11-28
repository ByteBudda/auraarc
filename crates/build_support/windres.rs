use std::env;
use std::path::PathBuf;

const WINDRES_NAMES: &[&str] = &[
    "x86_64-w64-mingw32-windres",
    "x86_64-w64-mingw32-windres.exe",
    "llvm-windres",
    "llvm-windres.exe",
    "windres",
    "windres.exe",
];

/// Track every environment variable used by the resource-tool discovery.
pub fn emit_rerun_if_env_changed() {
    for variable in [
        "WINDRES",
        "LLVM_MINGW",
        "LLVM_MINGW_HOME",
        "PATH",
        "USERPROFILE",
        "HOME",
        "CC",
        "CC_x86_64_pc_windows_gnu",
        "CC_x86_64-pc-windows-gnu",
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
    }

    if let Ok(target) = env::var("TARGET") {
        let target_linker = format!(
            "CARGO_TARGET_{}_LINKER",
            target.to_ascii_uppercase().replace('-', "_")
        );
        println!("cargo:rerun-if-env-changed={target_linker}");
    }
}

/// Find windres in explicit configuration, PATH, or conventional llvm-mingw
/// locations. Keep this shared by the SFX and app resource build scripts.
pub fn find_windres() -> Option<PathBuf> {
    if let Some(path) = env::var_os("WINDRES").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(path));
    }

    if let Some(path) = find_in_path() {
        return Some(path);
    }

    for bin_dir in candidate_bin_dirs() {
        for name in WINDRES_NAMES {
            let candidate = bin_dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_in_path() -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        for name in WINDRES_NAMES {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn candidate_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    for variable in ["LLVM_MINGW", "LLVM_MINGW_HOME"] {
        if let Some(root) = env::var_os(variable) {
            let root = PathBuf::from(root);
            dirs.push(root.join("bin"));
            dirs.push(root);
        }
    }

    for variable in ["USERPROFILE", "HOME"] {
        if let Some(home) = env::var_os(variable) {
            let root = PathBuf::from(home).join(".toolchain").join("llvm-mingw");
            dirs.push(root.join("bin"));
            dirs.push(root);
        }
    }

    // Support project-local toolchains installed by scripts/dl_toolchain.sh.
    if let Some(manifest_dir) = env::var_os("CARGO_MANIFEST_DIR") {
        let manifest_dir = PathBuf::from(manifest_dir);
        if let Some(workspace_root) = manifest_dir.ancestors().nth(2) {
            let root = workspace_root.join(".toolchain").join("llvm-mingw");
            dirs.push(root.join("bin"));
            dirs.push(root);
        }
    }

    // Cargo/cc users may configure the MinGW compiler directly in the
    // environment. windres is usually installed beside that executable.
    let target = env::var("TARGET").unwrap_or_default();
    let target_linker = format!(
        "CARGO_TARGET_{}_LINKER",
        target.to_ascii_uppercase().replace('-', "_")
    );
    for variable in [
        target_linker.as_str(),
        "CC_x86_64_pc_windows_gnu",
        "CC_x86_64-pc-windows-gnu",
        "CC",
    ] {
        if let Some(linker) = env::var_os(variable) {
            let linker = PathBuf::from(linker);
            if let Some(parent) = linker.parent() {
                dirs.push(parent.to_path_buf());
            }
        }
    }

    dirs
}
