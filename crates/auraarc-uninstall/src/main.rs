//! Лёгкий деинсталлятор AuraArc.
//!
//! Запускается с аргументом /UNINSTALL из каталога установки.
//! Читает manifest.json, удаляет файлы/ярлыки, чистит реестр, удаляет себя.
//! Без тяжёлых зависимостей — размер ~100-800 KB.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let args: Vec<String> = env::args().collect();
    let silent = args.iter().any(|a| a.eq_ignore_ascii_case("/S"));

    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("uninstall.exe"));
    let install_dir = exe.parent().unwrap_or(Path::new(".")).to_path_buf();

    // Parse manifest.json
    let manifest_path = install_dir.join("manifest.json");
    let manifest_content = fs::read_to_string(&manifest_path).unwrap_or_default();

    // Extract title from manifest (best-effort)
    let title = extract_field(&manifest_content, "title").unwrap_or_else(|| "AuraArc".to_string());

    // 1. Remove shortcuts
    let shortcuts = parse_shortcuts(&manifest_content);
    for (loc, name) in &shortcuts {
        let dir = shortcut_dir(loc);
        let lnk = dir.join(format!("{}.lnk", name));
        let _ = fs::remove_file(&lnk);
    }

    // 2. Remove files listed in manifest (except uninstall.exe and manifest.json)
    let files = parse_files(&manifest_content);
    for f in &files {
        let path = install_dir.join(f);
        let _ = fs::remove_file(&path);
    }

    // 3. Remove registry entries via reg.exe
    // Uninstall key
    let _ = Command::new("reg")
        .args(["delete", "HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AuraArc", "/f"])
        .output();
    let _ = Command::new("reg")
        .args(["delete", "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AuraArc", "/f"])
        .output();
    // App registration
    let _ = Command::new("reg")
        .args(["delete", "HKLM\\Software\\AuraArc", "/f"])
        .output();
    let _ = Command::new("reg")
        .args(["delete", "HKCU\\Software\\AuraArc", "/f"])
        .output();
    // .aura association
    let _ = Command::new("reg")
        .args(["delete", "HKCR\\.aura", "/f"])
        .output();
    let _ = Command::new("reg")
        .args(["delete", "HKCR\\AuraArc.Archive", "/f"])
        .output();
    // Context menu
    let _ = Command::new("reg")
        .args(["delete", "HKCR\\*\\shell\\AuraArc", "/f"])
        .output();
    let _ = Command::new("reg")
        .args(["delete", "HKCR\\Directory\\shell\\AuraArc", "/f"])
        .output();

    // 4. Remove manifest.json
    let _ = fs::remove_file(&manifest_path);

    // 5. Remove runtime-created subdirectories (icons, logs, etc.)
    for sub in &["icons", "logs", "temp", "cache"] {
        let sub_path = install_dir.join(sub);
        if sub_path.exists() {
            let _ = fs::remove_dir_all(&sub_path);
        }
    }

    // 6. Remove remaining files in install_dir (best-effort, skip locked)
    if let Ok(entries) = fs::read_dir(&install_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let _ = fs::remove_file(&path);
            } else if path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }

    // 7. Try to remove install_dir itself (will fail if not empty, that's ok)
    let _ = fs::remove_dir(&install_dir);

    // 8. Самоуничтожение: запускаем отдельный процесс, который дождётся
    //    завершения текущего exe и удалит его (и каталог, если пуст).
    let exe_path = exe.to_string_lossy().to_string();
    let dir_path = install_dir.to_string_lossy().to_string();
    // Самоуничтожение: создаём .bat файл, который подождёт завершения
    // процесса и удалит exe + каталог. .bat удалит сам себя.
    // Самоуничтожение через PowerShell — более надёжный метод
    let ps_script = format!(
        "Start-Sleep -Seconds 2; Remove-Item -Force -ErrorAction SilentlyContinue '{}'; \
         Remove-Item -Recurse -Force -ErrorAction SilentlyContinue '{}'; \
         Remove-Item -Force -ErrorAction SilentlyContinue $MyInvocation.MyCommand.Path",
        exe_path.replace('\'', "''"),
        dir_path.replace('\'', "''")
    );
    let ps_path = std::env::temp_dir().join("_auraarc_cleanup.ps1");
    let _ = fs::write(&ps_path, &ps_script);
    let _ = Command::new("powershell")
        .args([
            "-WindowStyle", "Hidden",
            "-ExecutionPolicy", "Bypass",
            "-File", &ps_path.to_string_lossy(),
        ])
        .spawn();

    if !silent {
        // Show completion message via msg.exe or just print
        let _ = Command::new("msg")
            .args(["*", &format!("{} деинсталлирован.", title)])
            .output();
    }
}

fn extract_field(content: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{}\": \"", key);
    if let Some(start) = content.find(&pattern) {
        let after = &content[start + pattern.len()..];
        if let Some(end) = after.find('"') {
            return Some(after[..end].to_string());
        }
    }
    None
}

fn parse_shortcuts(content: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    let marker = "\"shortcuts\": [";
    if let Some(start) = content.find(marker) {
        if let Some(end) = content[start..].find(']') {
            let section = &content[start + marker.len()..start + end];
            for line in section.lines() {
                let line = line.trim();
                if line.is_empty() || line == "{" || line == "}" {
                    continue;
                }
                let loc = extract_field(line, "loc").unwrap_or_default();
                let name = extract_field(line, "name").unwrap_or_default();
                if !loc.is_empty() && !name.is_empty() {
                    result.push((loc, name));
                }
            }
        }
    }
    result
}

fn parse_files(content: &str) -> Vec<String> {
    let mut result = Vec::new();
    let marker = "\"files\": [";
    if let Some(start) = content.find(marker) {
        if let Some(end) = content[start..].find(']') {
            let section = &content[start + marker.len()..start + end];
            for line in section.lines() {
                let line = line.trim().trim_matches('"').trim_end_matches(',').trim();
                if !line.is_empty() && !line.starts_with('[') && !line.starts_with(']') {
                    result.push(line.to_string());
                }
            }
        }
    }
    result
}

fn shortcut_dir(loc: &str) -> PathBuf {
    // loc like "desktop" or "startmenu"
    let base = if loc.eq_ignore_ascii_case("desktop") {
        // %USERPROFILE%\Desktop
        env::var("USERPROFILE").unwrap_or_default() + "\\Desktop"
    } else if loc.eq_ignore_ascii_case("startmenu") {
        env::var("APPDATA").unwrap_or_default() + "\\Microsoft\\Windows\\Start Menu\\Programs"
    } else {
        loc.to_string()
    };
    PathBuf::from(base)
}
