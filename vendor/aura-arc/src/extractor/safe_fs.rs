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

use std::collections::HashMap;
#[cfg(windows)]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{ERROR_NOT_SUPPORTED, STATUS_TRANSACTIONAL_CONFLICT};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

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
static OVERWRITE_BACKUPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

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
            with_io_context(error, format!("resolve extraction root {}", path.display()))
        })?;

        let root = if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) {
            // The caller selects the destination root path. Resolve its
            // nearest existing parent once, then create every missing parent
            // and the final root component through held directory handles.
            let (anchor_path, mut components) =
                existing_directory_ancestor(parent).map_err(|error| {
                    with_io_context(
                        error,
                        format!("find parent for extraction root {}", absolute.display()),
                    )
                })?;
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
            with_io_context(error, format!("check archive entry {}", relative.display()))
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
                let parent =
                    Arc::new(platform::open_parent(&self.root, parents).map_err(|error| {
                        with_io_context(
                            error,
                            format!("open parent for archive entry {}", relative.display()),
                        )
                    })?);
                cache.insert(parents.to_vec(), parent.clone());
                parent
            }
        };
        // Раунд 58 (82): на Windows новый файл создаётся сразу по конечному
        // имени — NtCreateFile с FILE_CREATE (без FILE_OPEN_IF) и
        // FILE_OPEN_REPARSE_POINT. Это одна операция вместо предварительного
        // open+metadata (ensure_regular_or_absent) и temp+rename: именно она
        // составляет прирост на распаковке тысяч мелких файлов.
        // Безопасность держится на самом вызове, а не на проверке перед ним:
        // * объект не существует — иначе STATUS_OBJECT_NAME_COLLISION
        //   (FILE_CREATE никогда не перезаписывает);
        // * существующая ссылка/каталог не открываются и не следуются:
        //   FILE_OPEN_REPARSE_POINT открыл бы сам репарсер (его отвергает
        //   try_direct_output), а каталог даёт STATUS_FILE_IS_A_DIRECTORY;
        // * последний компонент никогда не резолвится в чужую цель: открыть
        //   цель по ссылке с FILE_CREATE нельзя — там нет пустого места,
        //   вызов даёт коллизию.
        // любой сбой — прежний путь ниже: проверка цели, при её отсутствии
        // повтор FILE_CREATE (закрывает гонку), иначе temp + бэкап + atomic
        // rename, либо ошибка политики (symlink/каталог — тест
        // safe_file_replaces_regular_file_without_following_final_symlink).
        #[cfg(windows)]
        if let Some(file) = try_direct_output(&parent, name)? {
            return Ok(SafeFile {
                file,
                parent,
                destination_name: name.clone(),
                direct: true,
                committed: false,
            });
        }
        platform::ensure_regular_or_absent(&parent, name).map_err(|error| {
            with_io_context(
                error,
                format!("validate extraction target {}", relative.display()),
            )
        })?;
        // Цели нет. Повторяем FILE_CREATE: если между проверкой и этим
        // вызовом файл появился (гонка), получаем коллизию и уходим в
        // атомарный путь — существующий файл не перезаписываем вслепую.
        #[cfg(windows)]
        if let Ok(file) = platform::create_new_file(&parent, name) {
            return Ok(SafeFile {
                file,
                parent,
                destination_name: name.clone(),
                direct: true,
                committed: false,
            });
        }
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
            #[cfg(windows)]
            direct: false,
            committed: false,
        })
    }
}

/// Windows fast path (раунд 58, 82): попытаться создать новый выходной
/// файл сразу по конечному имени. `Err` — ошибка, после которой создавать
/// выход нельзя (повторится в атомарном пути, так что лучше показать
/// сразу); `Ok(None)` — имя занято или FILE_CREATE недоступен, вызывающий
/// идёт прежним путём с проверкой цели. Смысл FILE_CREATE здесь не
/// ослабляет защиту — см. комментарий в `SafeDir::create_file`.
#[cfg(windows)]
fn try_direct_output(parent: &File, name: &OsStr) -> io::Result<Option<File>> {
    match platform::create_new_file(parent, name) {
        Ok(file) => match recheck_new_output(&file) {
            Ok(()) => Ok(Some(file)),
            // Диск/ФС капризничает: прежний путь даст тот же отказ, но с
            // учётом политики; вызывающий закроет этот handle откатом (не
            // commit — файл оборван).
            Err(error) if direct_retry_fallback(&error) => Ok(None),
            Err(error) => Err(error),
        },
        // Имя занято (обычный файл / symlink / каталог) или FILE_CREATE
        // недоступен (отказ доступа, свойства ФС): прежний путь ниже сам
        // решает — бэкап+rename или ошибка политики.
        Err(_) => Ok(None),
    }
}

/// Отказ после успешного FILE_CREATE (проверка handle): капкан по пути
/// (NOT_SUPPORTED) и сырой `STATUS_TRANSACTIONAL_CONFLICT` у ФС — повод
/// идти прежним путём. Остальные ошибки (отказ ввода-вывода, недоступный
/// каталог) повторятся ниже, так что возвращаем их сразу.
#[cfg(windows)]
fn direct_retry_fallback(error: &io::Error) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    for _ in 0..8 {
        let Some(link) = current else {
            return false;
        };
        if let Some(inner) = link.downcast_ref::<io::Error>() {
            if let Some(code) = inner.raw_os_error() {
                let code = code as u32;
                return code == ERROR_NOT_SUPPORTED as u32
                    || code == STATUS_TRANSACTIONAL_CONFLICT as u32;
            }
        }
        current = link.source();
    }
    false
}

/// Проверка успешного FILE_CREATE по самому handle, без открытия пути
/// повторно: файл обязан быть обычным и не репарсером. FILE_OPEN_REPARSE_POINT
/// делает проверку настоящей даже при замене имени на ссылку в тот же
/// момент — handle всегда указывает на сам объект, а не на его цель.
#[cfg(windows)]
fn recheck_new_output(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !metadata.is_file() {
        return Err(with_io_context(
            platform::invalid_target(),
            "validate new extraction target",
        ));
    }
    Ok(())
}

/// A temporary output file that replaces its target only after a successful
/// write. Dropping it without committing removes the temporary sibling.
/// (Windows: для нового файла `direct` — имя уже конечное, Drop закрывает
/// handle, а оборванная запись удаляется диспозицией, как и temp.)
pub struct SafeFile {
    file: File,
    parent: Arc<File>,
    #[cfg(unix)]
    temp_name: OsString,
    destination_name: OsString,
    /// Windows: файл создан сразу по конечному имени, commit не переименовывает.
    #[cfg(windows)]
    direct: bool,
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
        #[cfg(windows)]
        if self.direct {
            // Имя уже конечное; замены и бэкапа нет.
            self.committed = true;
            return Ok(());
        }
        // Раунд 58 (81): на Windows backup_existing уже открывает конечную
        // запись и проверяет, что это обычный файл. Повторный
        // ensure_regular_or_absent — лишний open+metadata+close на каждый файл.
        // Оставляем его только когда бэкап отключён или не удался.
        #[cfg(windows)]
        let mut target_checked = false;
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
                    #[cfg(windows)]
                    {
                        target_checked = true;
                    }
                }
                Ok(None) => {
                    #[cfg(windows)]
                    {
                        target_checked = true;
                    }
                }
                Err(error) => {
                    eprintln!(
                        "[aura] бэкап {} не создан: {error} — файл будет перезаписан",
                        destination
                    );
                }
            }
        }
        #[cfg(windows)]
        if !target_checked {
            platform::ensure_regular_or_absent(&self.parent, &self.destination_name).map_err(
                |error| with_io_context(error, format!("validate extraction target {destination}")),
            )?;
        }
        #[cfg(not(windows))]
        platform::ensure_regular_or_absent(&self.parent, &self.destination_name).map_err(
            |error| with_io_context(error, format!("validate extraction target {destination}")),
        )?;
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

    /// Имена обычных записей каталога — чтобы убедиться, что временные
    /// файлы (`.auraarc-<pid>-<n>.tmp`) за собой убраны.
    fn visible_entries(dir: &Path) -> Vec<String> {
        let mut names = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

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
        assert_eq!(std::fs::read(&backup).unwrap(), b"first contents");
    }

    /// Раунд 58 (82): Windows создаёт новый файл сразу по конечному имени
    /// (FILE_CREATE), без temp-соседа и без rename. Проверяем два следствия:
    /// до commit конечное имя уже занято (temp не виден) и откат без commit
    /// убирает оборванную запись.
    #[cfg(windows)]
    #[test]
    fn safe_file_new_target_lands_directly_without_temp_sibling() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let output_dir = temp.path().join("extract");
        let root = SafeDir::open(&output_dir).expect("open extraction root");

        let mut output = root
            .create_file(Path::new("fresh.txt"))
            .expect("create output");
        output.write_all(b"fresh").unwrap();
        assert_eq!(visible_entries(&output_dir), ["fresh.txt"]);
        output.commit().expect("install output");
        assert_eq!(
            std::fs::read(output_dir.join("fresh.txt")).unwrap(),
            b"fresh"
        );

        // откат без commit: оборванная запись не остаётся
        let mut dropped = root
            .create_file(Path::new("aborted.txt"))
            .expect("create output");
        dropped.write_all(b"partial").unwrap();
        drop(dropped);
        assert_eq!(visible_entries(&output_dir), ["fresh.txt"]);
    }

    /// Раунд 58 (82): fast-path не открывает цель по ссылке. FILE_CREATE
    /// видит занятое имя (STATUS_OBJECT_NAME_COLLISION), проверка цели
    /// отвергает репарсер — файл не создаётся, ссылка не трогается.
    #[test]
    fn safe_file_rejects_a_symlink_target_on_create() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let output_dir = temp.path().join("extract");
        std::fs::create_dir(&output_dir).expect("create output directory");
        let outside = temp.path().join("victim.txt");
        std::fs::write(&outside, b"original").expect("write victim");
        if !super::super::tests::make_test_file_link(&output_dir.join("link.txt"), &outside) {
            eprintln!("skipping symlink-target test: symlink privilege unavailable");
            return;
        }

        let root = SafeDir::open(&output_dir).expect("open extraction root");
        let error = match root.create_file(Path::new("link.txt")) {
            Ok(_) => panic!("create through a symlink target must fail"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        assert_eq!(std::fs::read(&outside).unwrap(), b"original");
        // ссылка осталась ссылкой, а не превратилась в файл
        assert!(
            std::fs::symlink_metadata(output_dir.join("link.txt"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(visible_entries(&output_dir), ["link.txt"]);
    }

    /// Раунд 58 (82): каталог с тем же именем — не цель для файла. Выход не
    /// создаётся, содержимое каталога не трогается (без temp/rename внутрь).
    #[test]
    fn safe_file_rejects_a_directory_target() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let output_dir = temp.path().join("extract");
        let target = output_dir.join("entry");
        std::fs::create_dir_all(&target).expect("create directory target");
        std::fs::write(target.join("inner.txt"), b"inner").expect("write inner");

        let root = SafeDir::open(&output_dir).expect("open extraction root");
        assert!(root.create_file(Path::new("entry")).is_err());
        assert_eq!(visible_entries(&output_dir), ["entry"]);
        assert_eq!(visible_entries(&target), ["inner.txt"]);
        assert!(!target.join("entry.bak").exists());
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
