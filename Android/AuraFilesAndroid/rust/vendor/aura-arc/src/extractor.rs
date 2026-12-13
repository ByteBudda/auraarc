//! This module provides the extractor for the archive file.
//! The supported formats are `ar`, `cab`, `cpio`, `lha`, `7z`, `tar`, `tar.gz`,
//! `tar.bz2`, `tar.xz`, `tar.zst`, and `zip`, plus `rar` when the `rar` feature
//! is enabled.
//!
//! # Example: listing the entries in the archive file
//!
//! ```rust
//! use std::path::PathBuf;
//!
//! let file = PathBuf::from("../testdata/test.zip");
//! let config = aura_arc::ListConfig::new(
//!     aura_arc::OutputFormat::Default,
//!     aura_arc::format::default_format_detector(),
//! );
//! match aura_arc::list(file, &config) {
//!     Ok(entries) => println!("{:?}", entries),
//!     Err(e) => println!("error: {:?}", e),
//! }
//! ```
//!
//! # Example: extracting the archive file
//!
//! The destination for extraction is the current directory in the following example.
//!
//! ```
//! use std::path::PathBuf;
//!
//! let config = aura_arc::ExtractConfig::builder()
//!     .dest("results")
//!     .build();
//! match aura_arc::extract("../testdata/test.zip", &config) {
//!     Ok(r) => println!("{:?}", r),
//!     Err(e) => println!("error: {:?}", e),
//! }
//! ```

use chrono::NaiveDateTime;
use std::collections::HashSet;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use typed_builder::TypedBuilder;

use crate::format::Format;
use crate::{Error, Result};

mod ar;
mod cab;
mod cpio;
mod lha;
#[cfg(feature = "rar")]
mod rar;
pub mod safe_fs;
mod selected;
mod sevenz;
mod tar;
mod zip;

pub use safe_fs::{SafeDir, SafeFile};

/// This struct represents an entry in the archive file.
/// To build an instance of this struct, use [`Entry::new`] or [`Entry::builder`] methods in each [`ToteExtractor`].
///
/// # Example of builder
///
/// The required field is only [`name`](Entry::name), other fields are optional.
///
/// ```
/// use aura_arc::extractor::Entry;
///
/// let entry = Entry::builder()
///     .name("entry_name_extracted_from_archive_file")
///     .build();
/// ```
#[derive(Debug, TypedBuilder)]
pub struct Entry {
    /// The path of the entry.
    #[builder(setter(into))]
    pub name: String,

    /// The compressed size of this entry.
    #[builder(setter(into, strip_option), default = None)]
    pub compressed_size: Option<u64>,

    /// The original size of this entry.
    #[builder(setter(into, strip_option), default = None)]
    pub original_size: Option<u64>,

    /// The unix mode.
    #[builder(setter(into, strip_option), default = Some(0o644))]
    pub unix_mode: Option<u32>,

    /// The date of this entry.
    #[builder(setter(into), default = None)]
    pub date: Option<NaiveDateTime>,
}

impl Display for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

/// Возвращает безопасный относительный путь, очищая traversal и префиксы диска.
/// Пустые пути пропускаются. Файловые операции всё равно обязаны проходить через
/// [`SafeDir`]: лексическая нормализация сама по себе не защищает от symlink,
/// junction и других reparse points.
pub fn safe_relative(name: &str) -> Option<PathBuf> {
    let normalized = name.replace('\\', "/");
    let mut comps = PathBuf::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                // не поднимаемся выше каталога извлечения
                comps.clear();
            }
            _ => {
                // отсекаем букву диска ("C:") и прочие двоеточия
                let cleaned: String = part.chars().filter(|&c| c != ':').collect();
                if !cleaned.is_empty() {
                    comps.push(cleaned);
                }
            }
        }
    }
    (!comps.as_os_str().is_empty()).then_some(comps)
}

impl Entry {
    pub fn new(
        name: String,
        compressed_size: Option<u64>,
        original_size: Option<u64>,
        unix_mode: Option<u32>,
        date: Option<NaiveDateTime>,
    ) -> Self {
        Self {
            name,
            compressed_size,
            original_size,
            unix_mode,
            date,
        }
    }
}

#[derive(Debug)]
pub struct Entries {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
}

impl Entries {
    pub fn new(path: PathBuf, entries: Vec<Entry>) -> Self {
        Self { path, entries }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Приводит имя записи к виду, в котором его сравнивает самая либеральная
/// ветка извлечения: обратные слеши — прямые, без ведущих «./» и «/», без
/// повторных «/». Хвостовой «/» каталога сохраняется. В отличие от
/// [`safe_relative`] имя не переписывается (важно для «..»: такая запись
/// считается небезопасной, а не «схлопнутой» в другой файл).
pub fn normalize_entry_name(name: &str) -> String {
    let mut normalized = name.replace('\\', "/");
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_string();
    }
    while normalized.contains("//") {
        normalized = normalized.replace("//", "/");
    }
    normalized.trim_start_matches('/').to_string()
}

/// Значение, которым запись отвечает [`ToteExtractor::on_entry`] при
/// выборочном извлечении.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryAction {
    /// Запись нужно извлечь.
    Extract,
    /// Запись не выбрана: её данные не читаются и не пишутся.
    Skip,
    /// Имя записи опасно (traversal, диск, зарезервированное имя Windows):
    /// извлечение останавливается, а не пропускается молча.
    Unsafe,
}

/// Набор выбранных записей для выборочного извлечения ([`perform_selected`]).
///
/// Имена сравниваются после [`normalize_entry_name`], целиком, с учётом
/// регистра. Записи с одинаковым именем пишутся в один файл, поэтому
/// извлекаются либо все, либо ни одна.
///
/// # Пример
///
/// ```
/// use aura_arc::extractor::{Entry, EntrySelection};
///
/// let entries = vec![
///     Entry::builder().name("docs/").build(),
///     Entry::builder().name("docs/a.txt").build(),
///     Entry::builder().name("docs/b.txt").build(),
///     Entry::builder().name("root.txt").build(),
/// ];
/// // выбран каталог целиком и один файл
/// let selection = EntrySelection::from_entries(&entries, ["docs/", "root.txt"]).unwrap();
/// assert!(selection.contains("docs/a.txt"));
/// assert!(!selection.contains("readme.txt"));
/// ```
///
/// [`perform_selected`]: ToteExtractor::perform_selected
#[derive(Clone, Debug, Default)]
pub struct EntrySelection {
    /// Нормализованные имена выбранных записей.
    names: HashSet<String>,
}

impl EntrySelection {
    /// Пустой выбор: ни одна запись не извлекается.
    pub fn new() -> Self {
        Self::default()
    }

    /// Выбор по именам записей без разворачивания каталогов: извлекается
    /// ровно то, что перечислено (каталог — только как каталог).
    pub fn from_names<I, S>(names: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut selection = Self::new();
        for name in names {
            selection.names.insert(normalize_entry_name(name.as_ref()));
        }
        Ok(selection)
    }

    /// Выбор по текущему списку записей архива: выбранное имя каталога
    /// («docs» или «docs/») разворачивается во всех его потомков, остальные
    /// имена берутся как есть. Так выбор папки не «теряет» содержимое и
    /// не зависит от того, хранит ли формат записи каталогов.
    pub fn from_entries<I, S>(entries: &[Entry], selectors: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut wanted: HashSet<String> = HashSet::new();
        for selector in selectors {
            let normalized = normalize_entry_name(selector.as_ref());
            if normalized.is_empty() {
                continue;
            }
            // каталог может быть записан и с хвостовым «/», и без него
            let dir = normalized.trim_end_matches('/');
            if !dir.is_empty() {
                wanted.insert(dir.to_string());
            }
            wanted.insert(normalized);
        }
        let mut selection = Self::new();
        for entry in entries {
            let name = normalize_entry_name(&entry.name);
            let body = name.trim_end_matches('/');
            let covered = wanted.contains(&name)
                || wanted.contains(body)
                || wanted.iter().any(|dir| {
                    !dir.ends_with('/')
                        && body.starts_with(dir.as_str())
                        && body[dir.len()..].starts_with('/')
                });
            if covered {
                // запись каталога может прийти с «/» и без него —
                // сохраняем оба вида, contains() понимает любой
                let body = body.to_string();
                selection.names.insert(name);
                selection.names.insert(body);
            }
        }
        Ok(selection)
    }

    /// Добавить запись (имя нормализуется).
    pub fn insert<S: AsRef<str>>(&mut self, name: S) {
        self.names.insert(normalize_entry_name(name.as_ref()));
    }

    /// Выбрана ли запись с этим именем (каталог — и с «/», и без него).
    pub fn contains(&self, name: &str) -> bool {
        let normalized = normalize_entry_name(name);
        self.names.contains(&normalized)
            || (!normalized.ends_with('/') && self.names.contains(&format!("{normalized}/")))
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// Нормализованные имена выбранных записей (в произвольном порядке).
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }
}

/// The trait for extracting the archive file.
/// If you want to support a new format for extraction, you need to implement the `ToteExtractor` trait.
/// Then, the call [`perform`](ToteExtractor::perform) and/or [`list`](ToteExtractor::list) method of [`ToteExtractor`].
pub trait ToteExtractor {
    /// returns the entry list of the given archive file.
    fn list(&self, archive_file: PathBuf, password: Option<&str>) -> Result<Entries>;
    /// extract the given archive file into the specified directory with the given options.
    fn perform(&self, archive_file: PathBuf, opts: PathBuf, password: Option<&str>) -> Result<()>;
    /// Does the archive require a password (encrypted header or entries)?
    fn requires_password(&self, _archive_file: PathBuf) -> bool {
        false
    }
    /// Какое действие выполнить с записью при выборочном извлечении.
    ///
    /// По умолчанию запись выбранного имени извлекается, остальные
    /// пропускаются. Backend-ы, которые извлекают выборочно, переопределяют
    /// это, чтобы отдельно отвергать опасные имена.
    fn on_entry(&self, path: &str, selection: &EntrySelection) -> EntryAction {
        if selection.contains(path) {
            EntryAction::Extract
        } else {
            EntryAction::Skip
        }
    }
    /// Extract only the entries of the given archive file that `selection`
    /// picks out, into the specified directory.
    ///
    /// Backends that cannot honour a selection keep the default, which reports
    /// [`Error::UnsupportedFormat`] *before* touching the destination, so the
    /// caller can fall back to [`perform`](ToteExtractor::perform).
    ///
    /// Implementations must write nothing but selected entries, must still route
    /// every output through [`SafeDir`], and must return an error — never a
    /// partial success — when a selected entry is unsafe or missing.
    fn perform_selected(
        &self,
        _archive_file: PathBuf,
        _opts: PathBuf,
        _password: Option<&str>,
        _selection: &EntrySelection,
    ) -> Result<()> {
        Err(Error::UnsupportedFormat(
            "selected extraction is not supported by this format".to_string(),
        ))
    }
}

/// Returns the extractor for the given archive file.
#[allow(dead_code)]
pub(super) fn create<P: AsRef<Path>>(file: P) -> Result<Box<dyn ToteExtractor>> {
    let file = file.as_ref();
    let binding = crate::format::default_format_detector();
    let format = binding.detect(file);
    create_with(file, format)
}

/// Returns the extractor for the given archive file.
/// See the module documentation for the list of supported formats.
pub(super) fn create_with<P: AsRef<Path>>(
    file: P,
    format: Option<&Format>,
) -> Result<Box<dyn ToteExtractor>> {
    let file = file.as_ref();
    match format {
        Some(format) => match format.name.as_str() {
            "Ar" => Ok(Box::new(ar::Extractor {})),
            "Cab" => Ok(Box::new(cab::Extractor {})),
            "Cpio" => Ok(Box::new(cpio::Extractor {})),
            "Lha" => Ok(Box::new(lha::Extractor {})),
            #[cfg(feature = "rar")]
            "Rar" => Ok(Box::new(rar::Extractor {})),
            #[cfg(not(feature = "rar"))]
            "Rar" => Err(Error::FeatureDisabled {
                format: "Rar".to_string(),
                feature: "rar",
            }),
            "SevenZ" => Ok(Box::new(sevenz::Extractor {})),
            "Tar" => Ok(Box::new(tar::Extractor {})),
            "TarBz2" => Ok(Box::new(tar::Bz2Extractor {})),
            "TarGz" => Ok(Box::new(tar::GzExtractor {})),
            "TarXz" => Ok(Box::new(tar::XzExtractor {})),
            "TarZstd" => Ok(Box::new(tar::ZstdExtractor {})),
            "Zip" => Ok(Box::new(zip::Extractor {})),
            s => Err(Error::UnknownFormat(format!("{s}: unknown format"))),
        },
        None => Err(Error::Extractor(format!("{file:?} no suitable extractor"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_with() {
        let r = create_with(PathBuf::from("../testdata/test.zip"), None);
        assert!(r.is_err());
    }

    #[test]
    fn test_create_with_unknown_format() {
        let format = Format::new("Hoge", vec![".hoge"]);
        let r = create_with(PathBuf::from("../testdata/test.zip"), Some(&format));
        assert!(r.is_err());
    }

    /// Создаёт zip с тремя файлами (arg 2 — каталог).
    fn make_zip(path: &Path, files: &[(&str, &[u8])]) {
        use std::io::Write;
        let file = std::fs::File::create(path).unwrap();
        let mut zip = ::zip::ZipWriter::new(file);
        let options = ::zip::write::SimpleFileOptions::default()
            .compression_method(::zip::CompressionMethod::Deflated);
        for (name, body) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap();
    }

    /// Создаёт tar.pax с тремя файлами; каталог «docs/» записывается явной
    /// записью каталога.
    fn make_tar(path: &Path, files: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).unwrap();
        let mut builder = ::tar::Builder::new(file);
        for (name, body) in files {
            let mut header = ::tar::Header::new_ustar();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_cksum();
            builder.append_data(&mut header, name, *body).unwrap();
        }
        builder.into_inner().unwrap();
    }

    fn files_under(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(current) = stack.pop() {
            for entry in std::fs::read_dir(&current).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push(path.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn test_destination1() {
        let archive_file = PathBuf::from("/tmp/archive.zip");
        let opts1 = crate::ExtractConfig::builder()
            .use_archive_name_dir(true)
            .build();
        let dest = opts1.dest(&archive_file).unwrap();
        assert_eq!(dest, PathBuf::from("./archive"));
    }

    #[test]
    fn test_destination2() {
        let archive_file = PathBuf::from("/tmp/archive.zip");
        let opts2 = crate::ExtractConfig::builder().build();
        let dest = opts2.dest(&archive_file).unwrap();
        assert_eq!(dest, PathBuf::from("."));
    }

    #[cfg(unix)]
    fn make_test_dir_link(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn make_test_dir_link(link: &Path, target: &Path) -> bool {
        let output = std::process::Command::new("cmd.exe")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .unwrap_or_else(|error| panic!("unable to run mklink /J for test: {error}"));
        assert!(
            output.status.success(),
            "unable to create test junction: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        true
    }

    #[cfg(unix)]
    pub(super) fn make_test_file_link(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    pub(super) fn make_test_file_link(link: &Path, target: &Path) -> bool {
        match std::os::windows::fs::symlink_file(target, link) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => false,
            Err(error) => panic!("unable to create test symlink: {error}"),
        }
    }

    #[test]
    fn safe_dir_rejects_a_reparse_point_at_the_root_without_following_it() {
        let temp = tempfile::tempdir().unwrap();
        let outside = temp.path().join("outside");
        let root_link = temp.path().join("root");
        std::fs::create_dir(&outside).unwrap();
        let sentinel = outside.join("sentinel.txt");
        std::fs::write(&sentinel, b"keep me").unwrap();

        if !make_test_dir_link(&root_link, &outside) {
            eprintln!("skipping reparse-point test: symlink privilege unavailable");
            return;
        }

        assert!(SafeDir::open(&root_link).is_err());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep me");
        assert!(!outside.join(".auraarc-root-probe").exists());
    }

    #[cfg(unix)]
    #[test]
    fn safe_dir_does_not_create_a_dangling_root_symlink_target() {
        let temp = tempfile::tempdir().unwrap();
        let outside = temp.path().join("not-created");
        let root_link = temp.path().join("root");
        std::os::unix::fs::symlink(&outside, &root_link).unwrap();

        assert!(SafeDir::open(&root_link).is_err());
        assert!(!outside.exists());
    }

    #[test]
    fn safe_dir_rejects_preexisting_symlink_components() {
        let temp = tempfile::tempdir().unwrap();
        let root_path = temp.path().join("root");
        let outside = temp.path().join("outside");
        std::fs::create_dir(&root_path).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let sentinel = outside.join("sentinel.txt");
        std::fs::write(&sentinel, b"keep me").unwrap();
        let link = root_path.join("linked");

        if !make_test_dir_link(&link, &outside) {
            eprintln!("skipping reparse-point test: symlink privilege unavailable");
            return;
        }

        let root = SafeDir::open(&root_path).unwrap();
        assert!(root.create_file(Path::new("linked/payload.txt")).is_err());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep me");
        assert!(!outside.join("payload.txt").exists());
    }

    #[test]
    fn safe_file_commits_from_a_temporary_sibling() {
        let temp = tempfile::tempdir().unwrap();
        let root_path = temp.path().join("new-parent/child/new-root");
        let root = SafeDir::open(&root_path).unwrap();
        let mut output = root.create_file(Path::new("nested/output.txt")).unwrap();
        std::io::Write::write_all(&mut output, b"extracted data").unwrap();
        output.commit().unwrap();

        assert_eq!(
            std::fs::read(root_path.join("nested/output.txt")).unwrap(),
            b"extracted data"
        );
    }

    #[test]
    fn selected_zip_writes_only_the_chosen_file() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("three.zip");
        // из трёх файлов выбираем средний
        make_zip(
            &archive,
            &[("a.txt", b"AAA"), ("b.txt", b"BBB"), ("c.txt", b"CCC")],
        );
        let dest = temp.path().join("out");
        let selection = EntrySelection::from_names(["b.txt"]).unwrap();
        let config = crate::ExtractConfig::builder().dest(&dest).build();
        crate::extract_selected(&archive, &config, &selection).unwrap();

        let got = files_under(&dest);
        assert_eq!(got.len(), 1, "должен извлечься только b.txt: {got:?}");
        assert!(got[0].ends_with("/b.txt"));
        assert_eq!(std::fs::read(&got[0]).unwrap(), b"BBB");
    }

    #[test]
    fn selected_tar_directory_pulls_in_its_subtree() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("dirs.tar");
        make_tar(
            &archive,
            &[
                ("root.txt", b"ROOT"),
                ("docs/a.txt", b"A"),
                ("docs/sub/b.txt", b"B"),
                ("docsish/c.txt", b"NOT-A-CHILD"),
            ],
        );
        let entries = Entries {
            path: archive.clone(),
            entries: vec![
                Entry::builder().name("root.txt").build(),
                Entry::builder().name("docs/").build(),
                Entry::builder().name("docs/a.txt").build(),
                Entry::builder().name("docs/sub/b.txt").build(),
                Entry::builder().name("docsish/c.txt").build(),
            ],
        };
        // выбран каталог без «/» — его потомки тоже
        let selection = EntrySelection::from_entries(&entries.entries, ["docs"]).unwrap();
        let dest = temp.path().join("out");
        let config = crate::ExtractConfig::builder().dest(&dest).build();
        crate::extract_selected(&archive, &config, &selection).unwrap();

        let got = files_under(&dest);
        assert_eq!(got.len(), 2, "только docs/: {got:?}");
        assert!(got.iter().any(|p| p.ends_with("/docs/a.txt")));
        assert!(got.iter().any(|p| p.ends_with("/docs/sub/b.txt")));
        assert!(dest.join("docs").is_dir());
        assert!(!dest.join("root.txt").exists());
        assert!(!dest.join("docsish").exists());
    }

    #[test]
    fn selected_tar_gz_and_zst_paths_are_supported() {
        // tar.gz/tar.xz/tar.bz2/tar.zst идут через тот же backend
        let temp = tempfile::tempdir().unwrap();
        for (ext, compress) in [
            ("tar.gz", 0u8),
            ("tar.zst", 1u8),
            ("tar.bz2", 2u8),
            ("tar.xz", 3u8),
        ] {
            let plain = temp.path().join(format!("src-{ext}.tar"));
            make_tar(&plain, &[("one.txt", b"1"), ("two.txt", b"2")]);
            let archive = temp.path().join(format!("packed.{ext}"));
            let raw = std::fs::read(&plain).unwrap();
            let packed = match compress {
                0 => {
                    use std::io::Write;
                    let mut encoder =
                        flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                    encoder.write_all(&raw).unwrap();
                    encoder.finish().unwrap()
                }
                1 => ruzstd::encoding::compress_to_vec(
                    raw.as_slice(),
                    ruzstd::encoding::CompressionLevel::Fastest,
                ),
                2 => {
                    use std::io::Write;
                    let mut encoder =
                        bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::default());
                    encoder.write_all(&raw).unwrap();
                    encoder.finish().unwrap()
                }
                _ => {
                    use std::io::Write;
                    let mut encoder =
                        lzma_rust2::XzWriter::new(Vec::new(), Default::default()).unwrap();
                    encoder.write_all(&raw).unwrap();
                    encoder.finish().unwrap()
                }
            };
            std::fs::write(&archive, packed).unwrap();

            let dest = temp.path().join(format!("out-{ext}"));
            let selection = EntrySelection::from_names(["two.txt"]).unwrap();
            let config = crate::ExtractConfig::builder().dest(&dest).build();
            crate::extract_selected(&archive, &config, &selection)
                .unwrap_or_else(|e| panic!("{ext}: {e}"));
            let got = files_under(&dest);
            assert_eq!(got.len(), 1, "{ext}: {got:?}");
            assert!(got[0].ends_with("/two.txt"), "{ext}: {got:?}");
        }
    }

    #[test]
    fn selected_missing_entry_writes_nothing_and_does_not_panic() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("three.zip");
        make_zip(&archive, &[("a.txt", b"A"), ("b.txt", b"B")]);
        let dest = temp.path().join("out");
        let selection = EntrySelection::from_names(["nope.txt"]).unwrap();
        let config = crate::ExtractConfig::builder().dest(&dest).build();
        crate::extract_selected(&archive, &config, &selection).unwrap();
        assert!(files_under(&dest).is_empty());
    }

    #[test]
    fn selected_tar_symlink_is_not_created() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("link.tar");
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, b"outside").unwrap();
        {
            let file = std::fs::File::create(&archive).unwrap();
            let mut builder = ::tar::Builder::new(file);
            let mut header = ::tar::Header::new_ustar();
            header.set_entry_type(::tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            header.set_link_name(&outside).unwrap();
            header.set_cksum();
            builder
                .append_data(&mut header, "made-link", std::io::empty())
                .unwrap();
            builder.into_inner().unwrap();
        }
        let dest = temp.path().join("out");
        let selection = EntrySelection::from_names(["made-link"]).unwrap();
        let config = crate::ExtractConfig::builder().dest(&dest).build();
        crate::extract_selected(&archive, &config, &selection).unwrap();
        assert!(files_under(&dest).is_empty());
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
    }

    /// Раунд 58 (82): даже если fast-path (FILE_CREATE) пробуется первым,
    /// существующая ссылка — не цель: create_file возвращает ошибку, файл по
    /// ссылке не создаётся, цель ссылки не меняется.
    #[test]
    fn safe_file_replaces_regular_file_without_following_final_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let root_path = temp.path().join("root");
        let outside = temp.path().join("victim.txt");
        std::fs::create_dir(&root_path).unwrap();
        std::fs::write(&outside, b"original").unwrap();
        let link = root_path.join("output.txt");

        if !make_test_file_link(&link, &outside) {
            eprintln!("skipping final-link test: symlink privilege unavailable");
            return;
        }

        let root = SafeDir::open(&root_path).unwrap();
        assert!(root.create_file(Path::new("output.txt")).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"original");
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream"]
    fn test_list_entries() {
        let archive_file = PathBuf::from("../testdata/test.zip");
        let extractor = create(&archive_file).unwrap();
        let entries = extractor.list(archive_file, None).unwrap();
        assert_eq!(entries.len(), 19);
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream"]
    fn test_list_entries_for_camouflaged_archive() {
        let archive_file = PathBuf::from("../testdata/camouflage_of_zip.rar");
        let format = crate::format::find_format_by_ext(".zip");
        let extractor = create_with(&archive_file, format).unwrap();
        let entries = extractor.list(archive_file, None).unwrap();
        assert_eq!(entries.len(), 19);
    }
}
