use std::fs::create_dir_all;
use std::path::PathBuf;

use chrono::DateTime;
use unrar::FileHeader;
use unrar::error::{Code as UnrarCode, UnrarError};

use crate::{Error, Result};

use crate::extractor::{Entries, Entry, ToteExtractor};

/// Маппинг ошибок unrar в ошибки aura-arc (totebag fork)
/// (MissingPassword/BadPassword → PasswordRequired).
fn map_rar(e: UnrarError) -> Error {
    match e.code {
        UnrarCode::MissingPassword | UnrarCode::BadPassword => Error::PasswordRequired,
        _ => Error::Extractor(format!("{e}")),
    }
}

fn open_listing<'a>(
    archive_file: &'a PathBuf,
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
            let dest = base.join(&name);
            let unpacked = header.entry().unpacked_size as u64;
            file = if header.entry().is_file() {
                log::info!(
                    "extracting {} ({} bytes)",
                    name,
                    unpacked
                );
                crate::progress::report_progress(&name, "Извлечение", Some(unpacked), false);
                if let Err(e) = create_dir_all(dest.parent().unwrap()) {
                    return Err(Error::IO(e));
                }
                let next = header.extract_to(&dest).map_err(map_rar)?;
                crate::progress::report_progress(&name, "Извлечение", Some(unpacked), true);
                next
            } else {
                header.skip().map_err(map_rar)?
            }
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
    let name = fh.filename.to_str().unwrap_or("unknown");
    let uncompressed_size = fh.unpacked_size;
    let mtime = fh.file_time as i64;
    let dt = DateTime::from_timestamp(mtime, 0).map(|d| d.naive_utc());
    Entry::builder()
        .name(name)
        .original_size(uncompressed_size)
        .date(dt)
        .build()
}
