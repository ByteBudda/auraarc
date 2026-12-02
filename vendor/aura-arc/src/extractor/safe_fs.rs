//! Handle-relative extraction output helpers.
//!
//! Once the caller-selected root is anchored, every archive-relative
//! component is opened relative to an already-open parent directory. Unix uses
//! `O_NOFOLLOW | O_DIRECTORY`; Windows uses `FILE_OPEN_REPARSE_POINT` and
//! directory handles without `FILE_SHARE_DELETE` so they cannot be renamed
//! while in use. Output files are written to a temporary sibling and installed
//! with a handle-relative rename.

#[cfg(any(
    not(any(unix, windows)),
    target_os = "espidf",
    target_os = "horizon",
    target_os = "vita"
))]
compile_error!("secure extraction requires a supported Unix or Windows handle-relative backend");

#[cfg(windows)]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::collections::HashMap;
use std::sync::Mutex;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);
/// Раунд 58 (54), аудит K-15: бэкапы перезаписи (x.bak) включены по
/// умолчанию; приложение может отключить настройкой.
static OVERWRITE_BACKUPS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// Раунд 58 (54): включить/выключить бэкапы перезаписанных файлов.
pub fn set_overwrite_backups(enabled: bool) {
    OVERWRITE_BACKUPS.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

#[derive(Debug)]
struct IoContext {
    operation: String,
    source: io::Error,
}

impl std::fmt::Display for IoContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.operation, self.source)
    }
}

impl std::error::Error for IoContext {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

fn with_io_context(error: io::Error, operation: impl Into<String>) -> io::Error {
    let kind = error.kind();
    io::Error::new(
        kind,
        IoContext {
            operation: operation.into(),
            source: error,
        },
    )
}

#[derive(Clone, Debug)]
pub struct SafeDir {
    root: Arc<File>,
    /// Раунд 58: кэш открытых родительских каталогов для create_file.
    /// Тысячи мелких файлов в одних и тех же каталогах перестают повторять
    /// обход компонентов на каждый файл (на корпусе 2048 файлов это ~10%
    /// времени экстракции). Ручка закрепляет каталог — тот же уровень
    /// гарантии, что и открытие на каждый файл, но без окна между файлами.
    /// Mutex: извлечение последовательное, но SafeDir клонируется.
    parent_cache: Arc<Mutex<HashMap<Vec<OsString>, Arc<File>>>>,
}

impl SafeDir {
    /// Open an extraction root. The caller-selected path establishes the
    /// trust boundary, but a symlink/reparse point at its final component is
    /// rejected without following it or creating its target.
    pub fn open(path: &Path) -> io::Result<Self> {
        let absolute = std::path::absolute(path).map_err(|error| {
            with_io_context(
                error,
                format!("resolve extraction root {}", path.display()),
            )
        })?;

        let root = if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) {
            // The caller selects the destination root path. Resolve its
            // nearest existing parent once, then create every missing parent
            // and the final root component through held directory handles.
            let (anchor_path, mut components) = existing_directory_ancestor(parent).map_err(
                |error| {
                    with_io_context(
                        error,
                        format!("find parent for extraction root {}", absolute.display()),
                    )
                },
            )?;
            components.push(name.to_os_string());
            let anchor = platform::open_root(&anchor_path).map_err(|error| {
                with_io_context(
                    error,
                    format!("open extraction anchor {}", anchor_path.display()),
                )
            })?;
            platform::open_parent(&anchor, &components).map_err(|error| {
                with_io_context(
                    error,
                    format!("open extraction root {}", absolute.display()),
                )
            })?
        } else {
            platform::open_root(&absolute).map_err(|error| {
                with_io_context(
                    error,
                    format!("open extraction root {}", absolute.display()),
                )
            })?
        };
        Ok(Self {
            root: Arc::new(root),
            parent_cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Create a directory and its parents relative to the extraction root.
    pub fn create_dir_all(&self, relative: &Path) -> io::Result<()> {
        let components = relative_components(relative)?;

        platform::create_dir_all(&self.root, &components).map_err(|error| {
            with_io_context(
                error,
                format!("create extraction directory {}", relative.display()),
            )
        })
    }

    /// Return true if the final entry exists. Parent directories are created
    /// first; the final entry is inspected without following links.
    pub fn entry_exists(&self, relative: &Path) -> io::Result<bool> {
        let components = relative_components(relative)?;
        let Some((name, parents)) = components.split_last() else {
            return Err(invalid_path("empty extraction path"));
        };

        let parent = platform::open_parent(&self.root, parents).map_err(|error| {
            with_io_context(
                error,
                format!("open parent for archive entry {}", relative.display()),
            )
        })?;
        platform::entry_exists(&parent, name).map_err(|error| {
            with_io_context(
                error,
                format!("check archive entry {}", relative.display()),
            )
        })
    }

    /// Create a transactional output file relative to the extraction root.
    /// Call `commit` only after all bytes and metadata have been written.
    pub fn create_file(&self, relative: &Path) -> io::Result<SafeFile> {
        let components = relative_components(relative)?;
        let Some((name, parents)) = components.split_last() else {
            return Err(invalid_path("empty extraction path"));
        };

        let parent: Arc<File> = if parents.is_empty() {
            self.root.clone()
        } else {
            let mut cache = self.parent_cache.lock().unwrap();
            if let Some(parent) = cache.get(parents) {
                parent.clone()
            } else {
                let parent = Arc::new(
                    platform::open_parent(&self.root, parents).map_err(|error| {
                        with_io_context(
                            error,
                            format!("open parent for archive entry {}", relative.display()),
                        )
                    })?,
                );
                cache.insert(parents.to_vec(), parent.clone());
                parent
            }
        };
        platform::ensure_regular_or_absent(&parent, name).map_err(|error| {
            with_io_context(
                error,
                format!("validate extraction target {}", relative.display()),
            )
        })?;
        #[cfg(unix)]
        let (temp_name, file) = platform::create_temp_file(&parent).map_err(|error| {
            with_io_context(
                error,
                format!("create temporary output for {}", relative.display()),
            )
        })?;
        #[cfg(windows)]
        let (_temp_name, file) = platform::create_temp_file(&parent).map_err(|error| {
            with_io_context(
                error,
                format!("create temporary output for {}", relative.display()),
            )
        })?;
        Ok(SafeFile {
            file,
            parent,
            #[cfg(unix)]
            temp_name,
            destination_name: name.clone(),
            committed: false,
        })
    }
}

/// A temporary output file that replaces its target only after a successful
/// write. Dropping it without committing removes the temporary sibling.
pub struct SafeFile {
    file: File,
    parent: Arc<File>,
    #[cfg(unix)]
    temp_name: OsString,
    destination_name: OsString,
    committed: bool,
}

impl SafeFile {
    /// Set the modified time on the temporary file before committing it.
    pub fn set_modified(&self, time: std::time::SystemTime) -> io::Result<()> {
        self.file.set_modified(time)
    }

    /// Atomically install this file at its destination, revalidating the final
    /// entry without following it. Parent resolution stays handle-relative.
    pub fn commit(mut self) -> io::Result<()> {
        let destination = self.destination_name.to_string_lossy().into_owned();
        self.file.flush().map_err(|error| {
            with_io_context(error, format!("flush temporary output for {destination}"))
        })?;
        platform::ensure_regular_or_absent(&self.parent, &self.destination_name).map_err(
            |error| {
                with_io_context(error, format!("validate extraction target {destination}"))
            },
        )?;
        // Раунд 58 (50): аудит A-1 ч.2 — перезаписанный файл не теряется:
        // перед заменой переносится в `<имя>.bak` рядом (с суффиксом при
        // коллизии). Ошибка бэкапа НЕ срывает извлечение, только лог.
        // Раунд 58 (54), аудит K-15: бэкапы можно отключить (настройка
        // приложения); по умолчанию включены.
        if OVERWRITE_BACKUPS.load(std::sync::atomic::Ordering::Relaxed) {
            match platform::backup_existing(&self.parent, &self.destination_name) {
                Ok(Some(backup)) => {
                    eprintln!(
                        "[aura] перезаписан: {} → бэкап {}",
                        destination,
                        backup.to_string_lossy()
                    );
                }
                Ok(None) => {}
                Err(error) => {
                    eprintln!(
                        "[aura] бэкап {} не создан: {error} — файл будет перезаписан",
                        destination
                    );
                }
            }
        }
        #[cfg(unix)]
        platform::rename(
            &self.file,
            &self.parent,
            &self.temp_name,
            &self.destination_name,
        )
        .map_err(|error| {
            with_io_context(error, format!("install extraction output {destination}"))
        })?;
        #[cfg(windows)]
        platform::rename(&self.file, &self.parent, &self.destination_name).map_err(|error| {
            with_io_context(error, format!("install extraction output {destination}"))
        })?;
        self.committed = true;
        Ok(())
    }
}

impl Write for SafeFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Drop for SafeFile {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        #[cfg(unix)]
        platform::cleanup(&self.parent, &self.temp_name);
        #[cfg(windows)]
        platform::cleanup(&self.file);
    }
}

fn relative_components(path: &Path) -> io::Result<Vec<OsString>> {
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                #[cfg(windows)]
                if unsafe_windows_component(name) {
                    return Err(invalid_path("reserved or ambiguous Windows path component"));
                }
                components.push(name.to_os_string());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(invalid_path("path is not relative to extraction root"));
            }
        }
    }
    Ok(components)
}

#[cfg(windows)]
fn unsafe_windows_component(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    if name.contains(':') || name.ends_with('.') || name.ends_with(' ') {
        return true;
    }
    let stem = name.split('.').next().unwrap_or(&name).to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit())
}

/// Resolve the caller-selected root's nearest existing directory and return
/// missing suffix components in creation order. Metadata/canonicalize here are
/// only used to establish the trusted root location; all creation after that
/// happens relative to an opened directory handle.
fn existing_directory_ancestor(path: &Path) -> io::Result<(PathBuf, Vec<OsString>)> {
    let mut current = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match std::fs::metadata(&current) {
            Ok(metadata) if metadata.is_dir() => {
                let canonical = std::fs::canonicalize(&current)?;
                missing.reverse();
                return Ok((canonical, missing));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let Some(name) = current.file_name() else {
            return Err(invalid_path("no existing directory above extraction root"));
        };
        missing.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            return Err(invalid_path("no existing directory above extraction root"));
        };
        if parent == current {
            return Err(invalid_path("no existing directory above extraction root"));
        }
        current = parent.to_path_buf();
    }
}

fn invalid_path(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub(super) fn next_temp_name() -> OsString {
    let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    OsString::from(format!(".auraarc-{}-{id:016x}.tmp", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn safe_file_commit_installs_and_replaces_nested_file() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let output_dir = temp.path().join("extract");
        let relative = Path::new("nested/a");
        let root = SafeDir::open(&output_dir).expect("open extraction root");
        root.create_dir_all(Path::new("nested"))
            .expect("create nested directory");

        let mut output = root.create_file(relative).expect("create first output");
        output.write_all(b"first contents").unwrap();
        output.commit().expect("install first output");
        assert_eq!(
            std::fs::read(output_dir.join(relative)).unwrap(),
            b"first contents"
        );

        let mut output = root
            .create_file(relative)
            .expect("create replacement output");
        output.write_all(b"replacement").unwrap();
        output.commit().expect("replace existing output");
        assert_eq!(
            std::fs::read(output_dir.join(relative)).unwrap(),
            b"replacement"
        );
        // Раунд 58 (50): аудит A-1 ч.2 — прежнее содержимое не потеряно
        let backup = output_dir.join("nested/a.bak");
        assert!(backup.exists(), "бэкап перезаписанного файла создан");
        assert_eq!(std::fs::read(&backup).unwrap(), b"first contents");
    }

    /// Раунд 58 (50): повторная перезапись — коллизия имени бэкапа даёт
    /// суффикс, оба бэкапа сохраняются.
    #[test]
    fn safe_file_commit_backup_collision_gets_suffix() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let output_dir = temp.path().join("extract");
        let relative = Path::new("file");
        let root = SafeDir::open(&output_dir).expect("open extraction root");
        for (round, bytes) in [b"v1".as_slice(), b"v2", b"v3"].iter().enumerate() {
            let mut output = root.create_file(relative).expect("create output");
            output.write_all(bytes).unwrap();
            output.commit().expect("commit output");
            let _ = round;
        }
        assert_eq!(std::fs::read(output_dir.join("file")).unwrap(), b"v3");
        // номера — по возрасту: .bak хранит самую старую версию
        assert_eq!(std::fs::read(output_dir.join("file.bak")).unwrap(), b"v1");
        assert_eq!(
            std::fs::read(output_dir.join("file.bak (2)")).unwrap(),
            b"v2"
        );
    }

    #[cfg(windows)]
    #[test]
    fn safe_file_commit_handles_manifest_ufs_filename() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let output_dir = temp.path().join("extract");
        let relative = Path::new("Manifest_UFSFiles_Win64.txt");
        let root = SafeDir::open(&output_dir).expect("open extraction root");

        let mut output = root.create_file(relative).expect("create manifest");
        output.write_all(b"first manifest").unwrap();
        output.commit().expect("install manifest");

        let mut output = root
            .create_file(relative)
            .expect("create replacement manifest");
        output.write_all(b"replacement manifest").unwrap();
        output.commit().expect("replace manifest");
        assert_eq!(
            std::fs::read(output_dir.join(relative)).unwrap(),
            b"replacement manifest"
        );
    }
}
