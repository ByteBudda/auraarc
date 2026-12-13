use std::fs::File;
use std::path::PathBuf;

use crate::{Error, Result};
use chrono::DateTime;
use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, Password};

use crate::extractor::{Entries, Entry, SafeDir, ToteExtractor, safe_relative};

/// Number of threads `BlockDecoder` may use. Kept at 1 so that extraction stays
/// deterministic and does not spawn threads behind the caller's back.
const THREAD_COUNT: u32 = 1;

/// 7-Zip format extractor implementation.
///
/// This extractor handles 7z archive files.
pub(super) struct Extractor {}

impl ToteExtractor for Extractor {
    fn list(&self, archive_file: PathBuf, password: Option<&str>) -> Result<Entries> {
        let mut reader = File::open(&archive_file).map_err(Error::IO)?;
        let pass = to_password(password);
        match Archive::read(&mut reader, &pass) {
            Ok(archive) => {
                let r = archive.files.iter().map(convert).collect();
                Ok(Entries::new(archive_file, r))
            }
            Err(sevenz_rust2::Error::PasswordRequired) => Err(Error::PasswordRequired),
            Err(e) => Err(Error::Extractor(e.to_string())),
        }
    }

    fn perform(&self, archive_file: PathBuf, base: PathBuf, password: Option<&str>) -> Result<()> {
        let file = File::open(archive_file).map_err(Error::IO)?;
        extract(&file, base, password)
    }

    fn requires_password(&self, archive_file: PathBuf) -> bool {
        let Ok(mut reader) = File::open(&archive_file) else {
            return false;
        };
        // зашифрованный заголовок или AES-кодер в любом блоке
        match Archive::read(&mut reader, &Password::empty()) {
            Err(sevenz_rust2::Error::PasswordRequired) => true,
            Ok(archive) => archive.blocks.iter().any(|b| {
                b.coders
                    .iter()
                    .any(|c| c.encoder_method_id() == sevenz_rust2::EncoderMethod::ID_AES256_SHA256)
            }),
            _ => false,
        }
    }
}

fn to_password(password: Option<&str>) -> Password {
    password.map(Password::from).unwrap_or_else(Password::empty)
}

fn convert(e: &ArchiveEntry) -> Entry {
    let mtime = std::time::SystemTime::from(e.last_modified_date)
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| DateTime::from_timestamp(d.as_secs() as i64, 0));
    // 7z хранит признак каталога флагом is_directory, имя может быть без
    // хвостового «/» — приводим к конвенции aura-arc («папка/»)
    let name = if e.is_directory && !e.name.ends_with('/') {
        format!("{}/", e.name)
    } else {
        e.name.clone()
    };
    Entry::builder()
        .name(name)
        .compressed_size(e.compressed_size)
        .original_size(e.size)
        .date(mtime.map(|dt| dt.naive_local()))
        .build()
}

fn extract(mut file: &File, base: PathBuf, password: Option<&str>) -> Result<()> {
    let root = SafeDir::open(&base).map_err(Error::IO)?;
    let password = to_password(password);
    let archive = match Archive::read(&mut file, &password) {
        Ok(reader) => reader,
        Err(sevenz_rust2::Error::PasswordRequired) => return Err(Error::PasswordRequired),
        Err(e) => return Err(Error::Fatal(Box::new(e))),
    };
    for block_index in 0..archive.blocks.len() {
        let block_decoder =
            BlockDecoder::new(THREAD_COUNT, block_index, &archive, &password, &mut file);
        if let Err(e) = block_decoder.for_each_entries(&mut |entry, reader| {
            let Some(relative) = safe_relative(&entry.name) else {
                return Ok(true);
            };
            let name = entry.name.clone();
            crate::progress::report_progress(&name, "Извлечение", Some(entry.size), false);
            if entry.is_directory() {
                root.create_dir_all(&relative)?;
            } else {
                let mut output = root.create_file(&relative)?;
                let mut progress_reader = crate::progress::ProgressReader::new(
                    reader,
                    name.clone(),
                    "Извлечение",
                    Some(entry.size),
                );
                std::io::copy(&mut progress_reader, &mut output)?;
                output.commit()?;
            }
            crate::progress::report_progress(&name, "Извлечение", Some(entry.size), true);
            Ok(true)
        }) {
            return Err(match e {
                sevenz_rust2::Error::MaybeBadPassword(_) => Error::PasswordRequired,
                other => Error::Fatal(Box::new(other)),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_list() {
        let file = PathBuf::from("../testdata/test.7z");
        let extractor = Extractor {};
        match extractor.list(file, None) {
            Ok(r) => {
                let r = r.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
                assert_eq!(r.len(), 21);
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
    fn test_extract_archive() {
        let archive_file = PathBuf::from("../testdata/test.7z");
        let opts = crate::ExtractConfig::builder()
            .dest("results/sevenz")
            .build();
        match crate::extract(archive_file, &opts) {
            Ok(_) => {
                assert!(PathBuf::from("results/sevenz/Cargo.toml").exists());
                std::fs::remove_dir_all(PathBuf::from("results/sevenz")).unwrap();
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        };
    }
}
