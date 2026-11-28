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
mod sevenz;
mod tar;
mod zip;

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

/// Безопасный путь назначения для записи архива (защита от path traversal / zip-slip).
pub(super) fn safe_dest(base: &Path, name: &str) -> Option<PathBuf> {
    safe_relative(name).map(|relative| base.join(relative))
}

/// Checked output root. Existing path components are inspected with
/// `symlink_metadata` (including the Windows reparse-point attribute), and
/// files are written to a sibling temporary file before an atomic replacement,
/// so an existing final symlink or hard link is never opened for writing.
///
/// This is a path-based check, not a race-proof capability boundary: a process
/// able to mutate the destination concurrently may replace a checked parent
/// before the next filesystem operation. Extraction into attacker-writable
/// destinations must use a handle-relative implementation instead.
#[derive(Clone, Debug)]
pub struct SafeDir {
    root: PathBuf,
}

impl SafeDir {
    /// Open an extraction root. The root itself is treated as trusted caller
    /// input; a symlink/reparse point used as the root is rejected.
    pub fn open(path: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(path)?;
        let metadata = std::fs::symlink_metadata(path)?;
        if is_reparse_point(&metadata) || !metadata.is_dir() {
            return Err(invalid_path("extraction root is not a plain directory"));
        }
        Ok(Self {
            root: std::fs::canonicalize(path)?,
        })
    }

    /// Create a directory and its parents relative to the extraction root.
    pub fn create_dir_all(&self, relative: &Path) -> std::io::Result<()> {
        let components = relative_components(relative)?;
        let mut current = self.root.clone();
        for component in components {
            current.push(component);
            ensure_plain_directory(&current)?;
        }
        Ok(())
    }

    /// Returns true if the final entry exists. Parent components are validated
    /// and created first, while the final component is inspected without following it.
    pub fn entry_exists(&self, relative: &Path) -> std::io::Result<bool> {
        let components = relative_components(relative)?;
        let Some((name, parents)) = components.split_last() else {
            return Err(invalid_path("empty extraction path"));
        };
        let parent = components_to_path(parents);
        self.create_dir_all(&parent)?;
        match std::fs::symlink_metadata(self.root.join(parent).join(name)) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Create a transactional output file relative to the extraction root.
    /// Call `commit` only after all bytes and metadata have been written.
    pub fn create_file(&self, relative: &Path) -> std::io::Result<SafeFile> {
        let destination = self.prepare_file_target(relative)?;
        let parent = destination
            .parent()
            .ok_or_else(|| invalid_path("file has no parent directory"))?;
        let temporary = tempfile::NamedTempFile::new_in(parent)?;
        Ok(SafeFile {
            temporary,
            root: self.clone(),
            relative: relative.to_path_buf(),
            destination,
        })
    }

    fn prepare_file_target(&self, relative: &Path) -> std::io::Result<PathBuf> {
        let components = relative_components(relative)?;
        let Some((name, parents)) = components.split_last() else {
            return Err(invalid_path("empty extraction path"));
        };
        let parent = components_to_path(parents);
        self.create_dir_all(&parent)?;
        let destination = self.root.join(parent).join(name);
        match std::fs::symlink_metadata(&destination) {
            Ok(metadata) => {
                if is_reparse_point(&metadata) || !metadata.is_file() {
                    return Err(invalid_path("output target is not a regular file"));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(destination)
    }
}

/// A temporary output file that replaces its target only after a successful
/// write. Dropping it without committing leaves the previous target untouched.
pub struct SafeFile {
    temporary: tempfile::NamedTempFile,
    root: SafeDir,
    relative: PathBuf,
    destination: PathBuf,
}

impl SafeFile {
    /// Set the modified time on the temporary file before committing it.
    pub fn set_modified(&self, time: std::time::SystemTime) -> std::io::Result<()> {
        self.temporary.as_file().set_modified(time)
    }

    /// Atomically install this file at its destination, revalidating the path.
    pub fn commit(self) -> std::io::Result<()> {
        self.root.prepare_file_target(&self.relative)?;
        self.temporary
            .persist(&self.destination)
            .map(|_| ())
            .map_err(|error| error.error)
    }
}

impl std::io::Write for SafeFile {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        std::io::Write::write(self.temporary.as_file_mut(), bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::Write::flush(self.temporary.as_file_mut())
    }
}

fn relative_components(path: &Path) -> std::io::Result<Vec<std::ffi::OsString>> {
    use std::path::Component;

    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => components.push(name.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(invalid_path("path is not relative to extraction root"));
            }
        }
    }
    Ok(components)
}

fn components_to_path(components: &[std::ffi::OsString]) -> PathBuf {
    components.iter().collect()
}

fn ensure_plain_directory(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => verify_plain_directory(&metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::create_dir(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            verify_plain_directory(&std::fs::symlink_metadata(path)?)
        }
        Err(error) => Err(error),
    }
}

fn verify_plain_directory(metadata: &std::fs::Metadata) -> std::io::Result<()> {
    if is_reparse_point(metadata) || !metadata.is_dir() {
        Err(invalid_path("path component is not a plain directory"))
    } else {
        Ok(())
    }
}

fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT; use the stable Win32 bit value so this
        // check also catches junctions and non-symlink reparse tags.
        metadata.file_attributes() & 0x0000_0400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn invalid_path(message: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message)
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
    fn make_test_file_link(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn make_test_file_link(link: &Path, target: &Path) -> bool {
        match std::os::windows::fs::symlink_file(target, link) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => false,
            Err(error) => panic!("unable to create test symlink: {error}"),
        }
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
