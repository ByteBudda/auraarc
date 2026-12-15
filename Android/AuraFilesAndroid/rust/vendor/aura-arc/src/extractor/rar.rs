use std::fs::File;
use std::path::PathBuf;

use chrono::DateTime;
use unrar::FileHeader;
use unrar::error::{Code as UnrarCode, UnrarError};

use crate::{Error, Result};

use crate::extractor::{Entries, Entry, SafeDir, ToteExtractor, safe_relative};

/// Маппинг ошибок unrar в ошибки aura-arc
/// (MissingPassword/BadPassword → PasswordRequired).
fn map_rar(e: UnrarError) -> Error {
    match e.code {
        UnrarCode::MissingPassword | UnrarCode::BadPassword => Error::PasswordRequired,
        _ => Error::Extractor(format!("{e}")),
    }
}

fn open_listing(
    archive_file: &PathBuf,
    password: Option<&str>,
) -> unrar::error::UnrarResult<unrar::OpenArchive<unrar::List, unrar::CursorBeforeHeader>> {
    match password {
        Some(p) => unrar::Archive::with_password(archive_file, p).open_for_listing(),
        None => unrar::Archive::new(archive_file).open_for_listing(),
    }
}

/// RAR format extractor implementation.
///
/// This extractor handles RAR archive files (RAR3/RAR5, включая AES-шифрование).
pub(super) struct Extractor {}

impl ToteExtractor for Extractor {
    fn list(&self, archive_file: PathBuf, password: Option<&str>) -> Result<Entries> {
        let mut r = vec![];
        let listing = open_listing(&archive_file, password).map_err(map_rar)?;
        for entry in listing {
            let header = entry.map_err(map_rar)?;
            r.push(convert(header));
        }
        Ok(Entries::new(archive_file, r))
    }

    fn perform(&self, archive_file: PathBuf, base: PathBuf, password: Option<&str>) -> Result<()> {
        let root = SafeDir::open(&base).map_err(Error::IO)?;
        let staging = tempfile::tempdir().map_err(Error::IO)?;
        let mut staged_index = 0u64;
        let archive = match password {
            Some(p) => unrar::Archive::with_password(&archive_file, p),
            None => unrar::Archive::new(&archive_file),
        };
        let mut file = archive.open_for_processing().map_err(map_rar)?;
        while let Some(header) = file.read_header().map_err(map_rar)? {
            let name = header
                .entry()
                .filename
                .to_str()
                .unwrap_or("unknown")
                .to_string();
            let unpacked = header.entry().unpacked_size;
            file = if let Some(relative) = safe_relative(&name).filter(|_| header.entry().is_file())
            {
                log::info!("extracting {} ({} bytes)", name, unpacked);
                crate::progress::report_progress(&name, "Извлечение", Some(unpacked), false);
                // unrar's extract_to API accepts a path rather than an open
                // handle. Decode into a private, freshly-created temp root, then
                // copy through SafeDir so a destination link is never followed.
                let staged = staging.path().join(format!("entry-{staged_index}"));
                staged_index += 1;
                let next = header.extract_to(&staged).map_err(map_rar)?;
                let mut source = File::open(staged).map_err(Error::IO)?;
                let mut output = root.create_file(&relative).map_err(Error::IO)?;
                let mut progress_reader = crate::progress::ProgressReader::new(
                    &mut source,
                    name.clone(),
                    "Извлечение",
                    Some(unpacked),
                );
                std::io::copy(&mut progress_reader, &mut output).map_err(Error::IO)?;
                output.commit().map_err(Error::IO)?;
                crate::progress::report_progress(&name, "Извлечение", Some(unpacked), true);
                next
            } else {
                header.skip().map_err(map_rar)?
            };
        }
        Ok(())
    }

    fn requires_password(&self, archive_file: PathBuf) -> bool {
        // Сначала смотрим записи: у зашифрованных файлов is_encrypted.
        let listing = match open_listing(&archive_file, None) {
            Ok(l) => l,
            Err(_) => {
                // Заголовки могут быть шифрованы целиком — пароль обязателен.
                return true;
            }
        };
        for entry in listing {
            match entry {
                Ok(header) => {
                    if header.is_encrypted() {
                        return true;
                    }
                }
                Err(e) => match e.code {
                    UnrarCode::MissingPassword | UnrarCode::BadPassword => return true,
                    _ => {}
                },
            }
        }
        false
    }
}

fn convert(fh: FileHeader) -> Entry {
    let raw = fh.filename.to_str().unwrap_or("unknown");
    // Каталоги RAR хранятся без завершающего слеша — дорисовываем его
    // (как экстрактор 7z), иначе листинг ядра видит папку 0-байтным
    // файлом и синтезирует рядом настоящий каталог (дубль).
    let name = if !fh.is_file() && !raw.ends_with('/') && !raw.ends_with('\\') {
        format!("{raw}/")
    } else {
        raw.to_string()
    };
    let uncompressed_size = fh.unpacked_size;
    let mtime = fh.file_time as i64;
    let dt = DateTime::from_timestamp(mtime, 0).map(|d| d.naive_utc());
    Entry::builder()
        .name(name)
        .original_size(uncompressed_size)
        .date(dt)
        .build()
}
