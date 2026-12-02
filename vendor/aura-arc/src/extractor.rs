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
pub mod safe_fs;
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
