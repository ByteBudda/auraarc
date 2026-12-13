use std::collections::HashSet;
use std::io::Read;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

use crate::{Error, Result};
use lzma_rust2::XzReader;
use tar::Archive;

use crate::extractor::selected::{decide, duplicate_entry, open_root, unsafe_entry};
use crate::extractor::{
    Entries, Entry as ToteEntry, EntryAction, EntrySelection, SafeDir, ToteExtractor, safe_relative,
};

/// TAR format extractor implementation.
pub(super) struct Extractor {}

/// TAR+GZIP format extractor implementation.
pub(super) struct GzExtractor {}

/// TAR+BZIP2 format extractor implementation.
pub(super) struct Bz2Extractor {}

/// TAR+XZ format extractor implementation.
pub(super) struct XzExtractor {}

/// TAR+ZSTD format extractor implementation.
pub(super) struct ZstdExtractor {}
impl ToteExtractor for Extractor {
    fn list(&self, archive_file: PathBuf, _password: Option<&str>) -> Result<Entries> {
        open_tar_file(&archive_file, Ok).and_then(|archive| list_tar(archive, archive_file))
    }

    fn perform(&self, archive_file: PathBuf, base: PathBuf, _password: Option<&str>) -> Result<()> {
        open_tar_file(&archive_file, Ok).and_then(|archive| extract_tar(archive, base))
    }

    fn on_entry(&self, path: &str, selection: &EntrySelection) -> EntryAction {
        decide(path, selection)
    }

    /// Поток читается последовательно (иначе нельзя), но на диск пишутся
    /// только выбранные записи; данные невыбранных записей не записываются.
    fn perform_selected(
        &self,
        archive_file: PathBuf,
        base: PathBuf,
        _password: Option<&str>,
        selection: &EntrySelection,
    ) -> Result<()> {
        open_tar_file(&archive_file, Ok)
            .and_then(|archive| extract_tar_selected(archive, base, selection))
    }
}

impl ToteExtractor for GzExtractor {
    fn list(&self, archive_file: PathBuf, _password: Option<&str>) -> Result<Entries> {
        open_tar_file(&archive_file, |f| Ok(flate2::read::GzDecoder::new(f)))
            .and_then(|archive| list_tar(archive, archive_file))
    }

    fn perform(&self, archive_file: PathBuf, base: PathBuf, _password: Option<&str>) -> Result<()> {
        open_tar_file(&archive_file, |f| Ok(flate2::read::GzDecoder::new(f)))
            .and_then(|archive| extract_tar(archive, base))
    }

    fn on_entry(&self, path: &str, selection: &EntrySelection) -> EntryAction {
        decide(path, selection)
    }

    /// Поток читается последовательно (иначе нельзя), но на диск пишутся
    /// только выбранные записи; данные невыбранных записей не записываются.
    fn perform_selected(
        &self,
        archive_file: PathBuf,
        base: PathBuf,
        _password: Option<&str>,
        selection: &EntrySelection,
    ) -> Result<()> {
        open_tar_file(&archive_file, |f| Ok(flate2::read::GzDecoder::new(f)))
            .and_then(|archive| extract_tar_selected(archive, base, selection))
    }
}

impl ToteExtractor for Bz2Extractor {
    fn list(&self, archive_file: PathBuf, _password: Option<&str>) -> Result<Entries> {
        open_tar_file(&archive_file, |f| Ok(bzip2::read::BzDecoder::new(f)))
            .and_then(|archive| list_tar(archive, archive_file))
    }

    fn perform(&self, archive_file: PathBuf, base: PathBuf, _password: Option<&str>) -> Result<()> {
        open_tar_file(&archive_file, |f| Ok(bzip2::read::BzDecoder::new(f)))
            .and_then(|archive| extract_tar(archive, base))
    }

    fn on_entry(&self, path: &str, selection: &EntrySelection) -> EntryAction {
        decide(path, selection)
    }

    /// Поток читается последовательно (иначе нельзя), но на диск пишутся
    /// только выбранные записи; данные невыбранных записей не записываются.
    fn perform_selected(
        &self,
        archive_file: PathBuf,
        base: PathBuf,
        _password: Option<&str>,
        selection: &EntrySelection,
    ) -> Result<()> {
        open_tar_file(&archive_file, |f| Ok(bzip2::read::BzDecoder::new(f)))
            .and_then(|archive| extract_tar_selected(archive, base, selection))
    }
}

impl ToteExtractor for XzExtractor {
    fn list(&self, archive_file: PathBuf, _password: Option<&str>) -> Result<Entries> {
        open_tar_file(&archive_file, new_xz_decoder)
            .and_then(|archive| list_tar(archive, archive_file))
    }

    fn perform(&self, archive_file: PathBuf, base: PathBuf, _password: Option<&str>) -> Result<()> {
        open_tar_file(&archive_file, new_xz_decoder).and_then(|archive| extract_tar(archive, base))
    }

    fn on_entry(&self, path: &str, selection: &EntrySelection) -> EntryAction {
        decide(path, selection)
    }

    /// Поток читается последовательно (иначе нельзя), но на диск пишутся
    /// только выбранные записи; данные невыбранных записей не записываются.
    fn perform_selected(
        &self,
        archive_file: PathBuf,
        base: PathBuf,
        _password: Option<&str>,
        selection: &EntrySelection,
    ) -> Result<()> {
        open_tar_file(&archive_file, new_xz_decoder)
            .and_then(|archive| extract_tar_selected(archive, base, selection))
    }
}

impl ToteExtractor for ZstdExtractor {
    fn list(&self, archive_file: PathBuf, _password: Option<&str>) -> Result<Entries> {
        open_tar_file(&archive_file, zstd::new_decoder)
            .and_then(|archive| list_tar(archive, archive_file))
    }

    fn perform(&self, archive_file: PathBuf, base: PathBuf, _password: Option<&str>) -> Result<()> {
        open_tar_file(&archive_file, zstd::new_decoder)
            .and_then(|archive| extract_tar(archive, base))
    }

    fn on_entry(&self, path: &str, selection: &EntrySelection) -> EntryAction {
        decide(path, selection)
    }

    /// Поток читается последовательно (иначе нельзя), но на диск пишутся
    /// только выбранные записи; данные невыбранных записей не записываются.
    fn perform_selected(
        &self,
        archive_file: PathBuf,
        base: PathBuf,
        _password: Option<&str>,
        selection: &EntrySelection,
    ) -> Result<()> {
        open_tar_file(&archive_file, zstd::new_decoder)
            .and_then(|archive| extract_tar_selected(archive, base, selection))
    }
}

/// `.tar.xz` files produced by `xz(1)` may hold several concatenated streams,
/// so multi-stream input is allowed.
fn new_xz_decoder(f: File) -> Result<XzReader<File>> {
    Ok(XzReader::new(f, true))
}

/// The zstd decoder backend. `ruzstd` implements the whole decompression side of
/// the specification, so the pure Rust path is used unless `zstd-native` asks for
/// the C library.
#[cfg(not(feature = "zstd-native"))]
mod zstd {
    use crate::{Error, Result};
    use std::fs::File;
    use std::io::BufReader;

    type Decoder =
        ruzstd::decoding::StreamingDecoder<BufReader<File>, ruzstd::decoding::FrameDecoder>;

    pub(super) fn new_decoder(f: File) -> Result<Decoder> {
        ruzstd::decoding::StreamingDecoder::new(BufReader::new(f))
            .map_err(|e| Error::Extractor(e.to_string()))
    }
}

#[cfg(feature = "zstd-native")]
mod zstd {
    use crate::{Error, Result};
    use std::fs::File;
    use std::io::BufReader;

    type Decoder = ::zstd::Decoder<'static, BufReader<File>>;

    pub(super) fn new_decoder(f: File) -> Result<Decoder> {
        ::zstd::Decoder::new(f).map_err(Error::IO)
    }
}

fn open_tar_file<F, R: Read>(file: &PathBuf, opener: F) -> Result<Archive<R>>
where
    F: FnOnce(File) -> Result<R>,
{
    let file = File::open(file).map_err(Error::IO)?;
    opener(file).map(Archive::new)
}

fn extract_tar<R: Read>(mut archive: tar::Archive<R>, base: PathBuf) -> Result<()> {
    let root = SafeDir::open(&base).map_err(Error::IO)?;
    for entry in archive.entries().map_err(Error::IO)? {
        let mut entry = entry.map_err(Error::IO)?;
        let path = entry.header().path().map_err(Error::IO)?.into_owned();
        if is_filename_mac_finder_file(&path) {
            continue;
        }
        let size = entry.header().size().map_err(Error::IO)?;
        log::info!("extracting {path:?} ({size} bytes)");
        let pdisplay = path.to_string_lossy().into_owned();
        crate::progress::report_progress(&pdisplay, "Извлечение", Some(size), false);

        let Some(relative) = safe_relative(&path.to_string_lossy()) else {
            continue;
        };
        if entry.header().entry_type().is_dir() {
            // каталог без потока (в т.ч. пустой): создаём, иначе пустые
            // папки пропадают при извлечении
            root.create_dir_all(&relative).map_err(Error::IO)?;
            crate::progress::report_progress(&pdisplay, "Извлечение", Some(size), true);
        } else if entry.header().entry_type().is_file() {
            let mut output = root.create_file(&relative).map_err(Error::IO)?;
            let mut progress_reader = crate::progress::ProgressReader::new(
                &mut entry,
                pdisplay.clone(),
                "Извлечение",
                Some(size),
            );
            std::io::copy(&mut progress_reader, &mut output).map_err(Error::IO)?;
            output.commit().map_err(Error::IO)?;
            crate::progress::report_progress(&pdisplay, "Извлечение", Some(size), true);
        }
    }
    Ok(())
}

/// Выборочное извлечение tar: поток читается последовательно (иначе нельзя),
/// но на диск попадают только выбранные записи. Невыбранные записи
/// целиком пропускаются вместе с их данными.
fn extract_tar_selected<R: Read>(
    mut archive: tar::Archive<R>,
    base: PathBuf,
    selection: &EntrySelection,
) -> Result<()> {
    let root = open_root(&base)?;
    let mut written: HashSet<String> = HashSet::new();
    for entry in archive.entries().map_err(Error::IO)? {
        let mut entry = entry.map_err(Error::IO)?;
        let pdisplay = entry
            .header()
            .path()
            .map_err(Error::IO)?
            .to_string_lossy()
            .into_owned();
        let Some(relative) = safe_relative(&pdisplay) else {
            if selection.contains(&pdisplay) {
                return Err(unsafe_entry(&pdisplay));
            }
            continue;
        };
        match decide(&pdisplay, selection) {
            EntryAction::Skip => {
                // данные записи не читаются вовсе
                continue;
            }
            EntryAction::Unsafe => return Err(unsafe_entry(&pdisplay)),
            EntryAction::Extract => {}
        }
        // Две записи с одним именем пишутся в один путь: выборочно их не
        // разнести, а последняя бы молча заменила первую.
        let key = relative.to_string_lossy().to_lowercase();
        if !written.insert(key) {
            return Err(duplicate_entry(&pdisplay));
        }
        let size = entry.header().size().map_err(Error::IO)?;
        log::info!("extracting {pdisplay} ({size} bytes)");
        crate::progress::report_progress(&pdisplay, "Извлечение", Some(size), false);
        if entry.header().entry_type().is_dir() {
            root.create_dir_all(&relative).map_err(Error::IO)?;
            crate::progress::report_progress(&pdisplay, "Извлечение", Some(size), true);
        } else if entry.header().entry_type().is_file() {
            let mut output = root.create_file(&relative).map_err(Error::IO)?;
            let mut progress_reader = crate::progress::ProgressReader::new(
                &mut entry,
                pdisplay.clone(),
                "Извлечение",
                Some(size),
            );
            std::io::copy(&mut progress_reader, &mut output).map_err(Error::IO)?;
            output.commit().map_err(Error::IO)?;
            crate::progress::report_progress(&pdisplay, "Извлечение", Some(size), true);
        }
    }
    Ok(())
}

fn is_filename_mac_finder_file(path: &Path) -> bool {
    match path.file_name().and_then(|n| n.to_str()) {
        Some(name) => name == ".DS_Store" || name.starts_with("._"),
        None => false,
    }
}

fn list_tar<R: Read>(mut archive: tar::Archive<R>, path: PathBuf) -> Result<Entries> {
    let mut result = vec![];
    for entry in archive.entries().map_err(Error::IO)? {
        let entry = entry.map_err(Error::IO)?;
        result.push(tar_entry_to_entry(entry));
    }
    Ok(Entries::new(path, result))
}

fn tar_entry_to_entry<R: Read>(e: tar::Entry<R>) -> ToteEntry {
    let header = e.header();
    let mut name = header
        .path()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Каталог в tar определяется типом записи заголовка: имя может быть
    // сохранено без хвостового «/» — без slash порталы UI и extract не отличат
    // папку от пустого файла
    if header.entry_type().is_dir() && !name.ends_with('/') {
        name.push('/');
    }
    // The tar header records mtime in *seconds* since the epoch.
    let datetime = header
        .mtime()
        .ok()
        .and_then(|secs| chrono::DateTime::from_timestamp(secs as i64, 0));
    ToteEntry::builder()
        .name(name)
        .original_size(header.size().unwrap_or(0))
        .unix_mode(header.mode().unwrap_or(0o644))
        .date(datetime.map(|dt| dt.naive_local()))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_list_tar_file() {
        let file = PathBuf::from("../testdata/test.tar");
        let extractor = Extractor {};
        match extractor.list(file, None) {
            Ok(r) => {
                let r = r.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
                assert_eq!(r.len(), 16);
                assert_eq!(r.first(), Some("Cargo.toml".to_string()).as_ref());
                assert_eq!(r.get(1), Some("build.rs".to_string()).as_ref());
                assert_eq!(r.get(2), Some("LICENSE".to_string()).as_ref());
                assert_eq!(r.get(3), Some("README.md".to_string()).as_ref());
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_list_tarbz2_file() {
        let file = PathBuf::from("../testdata/test.tar.bz2");
        let extractor = Bz2Extractor {};
        match extractor.list(file, None) {
            Ok(r) => {
                let r = r.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
                assert_eq!(r.len(), 16);
                assert_eq!(r.first(), Some("Cargo.toml".to_string()).as_ref());
                assert_eq!(r.get(1), Some("build.rs".to_string()).as_ref());
                assert_eq!(r.get(2), Some("LICENSE".to_string()).as_ref());
                assert_eq!(r.get(3), Some("README.md".to_string()).as_ref());
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_list_targz_file() {
        let file = PathBuf::from("../testdata/test.tar.gz");
        let extractor = GzExtractor {};
        match extractor.list(file, None) {
            Ok(r) => {
                let r = r.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
                assert_eq!(r.len(), 16);
                assert_eq!(r.first(), Some("Cargo.toml".to_string()).as_ref());
                assert_eq!(r.get(1), Some("build.rs".to_string()).as_ref());
                assert_eq!(r.get(2), Some("LICENSE".to_string()).as_ref());
                assert_eq!(r.get(3), Some("README.md".to_string()).as_ref());
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_list_tarzstd_file() {
        let file = PathBuf::from("../testdata/test.tar.zst");
        let extractor = ZstdExtractor {};
        match extractor.list(file, None) {
            Ok(r) => {
                let r = r.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
                assert_eq!(r.len(), 16);
                assert_eq!(r.first(), Some("Cargo.toml".to_string()).as_ref());
                assert_eq!(r.get(1), Some("build.rs".to_string()).as_ref());
                assert_eq!(r.get(2), Some("LICENSE".to_string()).as_ref());
                assert_eq!(r.get(3), Some("README.md".to_string()).as_ref());
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_list_tar_xz_file() {
        let file = PathBuf::from("../testdata/test.tar.xz");
        let extractor = XzExtractor {};
        match extractor.list(file, None) {
            Ok(r) => {
                let r = r.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
                assert_eq!(r.len(), 16);
                assert_eq!(r.first(), Some("Cargo.toml".to_string()).as_ref());
                assert_eq!(r.get(1), Some("build.rs".to_string()).as_ref());
                assert_eq!(r.get(2), Some("LICENSE".to_string()).as_ref());
                assert_eq!(r.get(3), Some("README.md".to_string()).as_ref());
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_extract_tar_archive() {
        let archive_file = PathBuf::from("../testdata/test.tar");
        let opts = crate::ExtractConfig::builder().dest("results/tar").build();
        match crate::extract(archive_file, &opts) {
            Ok(_) => {
                assert!(PathBuf::from("results/tar/Cargo.toml").exists());
                std::fs::remove_dir_all(PathBuf::from("results/tar")).unwrap();
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        };
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_extract_targz_archive() {
        let archive_file = PathBuf::from("../testdata/test.tar.gz");
        let opts = crate::ExtractConfig::builder()
            .dest("results/targz")
            .build();
        match crate::extract(archive_file, &opts) {
            Ok(_) => {
                assert!(PathBuf::from("results/targz/Cargo.toml").exists());
                std::fs::remove_dir_all(PathBuf::from("results/targz")).unwrap();
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        };
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_extract_tarbz2_archive() {
        let archive_file = PathBuf::from("../testdata/test.tar.bz2");
        let opts = crate::ExtractConfig::builder()
            .dest("results/tarbz2")
            .build();
        match crate::extract(archive_file, &opts) {
            Ok(_) => {
                assert!(PathBuf::from("results/tarbz2/Cargo.toml").exists());
                std::fs::remove_dir_all(PathBuf::from("results/tarbz2")).unwrap();
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        };
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_extract_tarxz_archive() {
        let archive_file = PathBuf::from("../testdata/test.tar.xz");
        let opts = crate::ExtractConfig::builder()
            .dest("results/tarxz")
            .build();
        match crate::extract(archive_file, &opts) {
            Ok(_) => {
                assert!(PathBuf::from("results/tarxz/Cargo.toml").exists());
                std::fs::remove_dir_all(PathBuf::from("results/tarxz")).unwrap();
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        };
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_extract_tarzstd_archive() {
        let archive_file = PathBuf::from("../testdata/test.tar.zst");
        let opts = crate::ExtractConfig::builder()
            .dest("results/tarzstd")
            .build();
        match crate::extract(archive_file, &opts) {
            Ok(_) => {
                assert!(PathBuf::from("results/tarzstd/Cargo.toml").exists());
                std::fs::remove_dir_all(PathBuf::from("results/tarzstd")).unwrap();
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        };
    }
}
