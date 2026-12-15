use std::collections::HashSet;
use std::fs::File;
use std::io::copy;
use std::path::PathBuf;

use chrono::NaiveDateTime;
use zip::read::ZipFile;

use crate::extractor::selected::{decide, duplicate_entry, open_root, unsafe_entry};
use crate::extractor::{
    Entries, Entry, EntryAction, EntrySelection, SafeDir, ToteExtractor, safe_relative,
};
use crate::{Error, Result};

/// The unix mode recorded for entries whose archive does not carry one
/// (a zip written on Windows, for example).
const DEFAULT_UNIX_MODE: u32 = 0o644;

/// ZIP format extractor implementation.
///
/// This extractor handles ZIP archive files.
pub(super) struct Extractor {}

fn open(archive_file: &PathBuf) -> Result<zip::ZipArchive<File>> {
    let zip_file = File::open(archive_file).map_err(Error::IO)?;
    zip::ZipArchive::new(zip_file).map_err(|e| Error::Extractor(e.to_string()))
}

impl ToteExtractor for Extractor {
    fn list(&self, archive_file: PathBuf, _password: Option<&str>) -> Result<Entries> {
        let mut zip = open(&archive_file)?;
        let mut result = vec![];
        for i in 0..zip.len() {
            // Метаданные — без расшифровки: by_index на зашифрованной записи
            // падает («Password required to decrypt file»), а список нужен
            // и до ввода пароля (центральный каталог открыт). convert()
            // читает только имя/размеры/дату — raw-доступ это даёт.
            let file = zip
                .by_index_raw(i)
                .map_err(|e| Error::Extractor(e.to_string()))?;
            result.push(convert(file));
        }
        Ok(Entries::new(archive_file, result))
    }

    fn perform(&self, archive_file: PathBuf, base: PathBuf, password: Option<&str>) -> Result<()> {
        let root = SafeDir::open(&base).map_err(Error::IO)?;
        let mut zip = open(&archive_file)?;
        for i in 0..zip.len() {
            let pass = password.map(|p| p.as_bytes().to_vec());
            let mut file = match &pass {
                Some(p) => match zip.by_index_decrypt(i, p) {
                    Ok(f) => f,
                    Err(e) => return Err(zip_err(e)),
                },
                None => {
                    let f = zip
                        .by_index(i)
                        .map_err(|e| Error::Extractor(e.to_string()))?;
                    if f.encrypted() {
                        return Err(Error::PasswordRequired);
                    }
                    f
                }
            };
            // zip 9: name() fallible (невалидная кодировка имени записи) —
            // такую запись пропускаем, как и небезопасный путь ниже.
            let Ok(entry_name) = file.name() else {
                continue;
            };
            let Some(relative) = safe_relative(&entry_name) else {
                continue;
            };
            if !file.is_file() {
                // каталог без потока (в т.ч. пустой): создаём, иначе пустые
                // папки пропадают при извлечении
                root.create_dir_all(&relative).map_err(Error::IO)?;
                continue;
            }
            let name = entry_name.into_owned();
            let size = file.size();
            log::info!("extracting {} ({} bytes)", name, size);
            crate::progress::report_progress(&name, "Извлечение", Some(size), false);
            let mut out = root.create_file(&relative).map_err(Error::IO)?;
            let mut progress_reader = crate::progress::ProgressReader::new(
                &mut file,
                name.clone(),
                "Извлечение",
                Some(size),
            );
            copy(&mut progress_reader, &mut out).map_err(Error::IO)?;
            out.commit().map_err(Error::IO)?;
            crate::progress::report_progress(&name, "Извлечение", Some(size), true);
        }
        Ok(())
    }

    fn on_entry(&self, path: &str, selection: &EntrySelection) -> EntryAction {
        decide(path, selection)
    }

    /// Выборочное извлечение zip: невыбранные записи пропускаются ДО
    /// чтения их данных (by_index_decrypt не вызывается), выбранные пишутся
    /// через SafeDir — как в `perform`.
    fn perform_selected(
        &self,
        archive_file: PathBuf,
        base: PathBuf,
        password: Option<&str>,
        selection: &EntrySelection,
    ) -> Result<()> {
        let root = open_root(&base)?;
        let mut zip = open(&archive_file)?;
        let mut written: HashSet<String> = HashSet::new();
        for i in 0..zip.len() {
            // имя доступно без расшифровки данных записи
            let (raw_name, is_dir) = {
                let entry = zip
                    .by_index_raw(i)
                    .map_err(|e| Error::Extractor(e.to_string()))?;
                // zip 9: невалидное имя нельзя сопоставить с выбором —
                // пропускаем запись (как perform пропускает небезопасные).
                match entry.name() {
                    Ok(n) => (n.into_owned(), entry.is_dir()),
                    Err(_) => continue,
                }
            };
            let Some(relative) = safe_relative(&raw_name) else {
                // ветка perform такую запись молча пропускает; выбранную —
                // извлечь безопасно нельзя, поэтому ошибка, а не тишина
                if selection.contains(&raw_name) {
                    return Err(unsafe_entry(&raw_name));
                }
                continue;
            };
            match decide(&raw_name, selection) {
                EntryAction::Skip => {}
                EntryAction::Unsafe => return Err(unsafe_entry(&raw_name)),
                EntryAction::Extract => {
                    // Два каталога не сливаются: повтор имени — дубликат,
                    // который `perform` перезаписал бы в тот же файл
                    let key = relative.to_string_lossy().to_lowercase();
                    if !written.insert(key) {
                        return Err(duplicate_entry(&raw_name));
                    }
                    if is_dir {
                        // каталог без потока (в т.ч. пустой)
                        root.create_dir_all(&relative).map_err(Error::IO)?;
                        continue;
                    }
                    let pass = password.map(|p| p.as_bytes().to_vec());
                    let mut file = match &pass {
                        Some(p) => zip.by_index_decrypt(i, p).map_err(zip_err)?,
                        None => {
                            let f = zip
                                .by_index(i)
                                .map_err(|e| Error::Extractor(e.to_string()))?;
                            if f.encrypted() {
                                return Err(Error::PasswordRequired);
                            }
                            f
                        }
                    };
                    let name = file
                        .name()
                        .map(|n| n.into_owned())
                        .unwrap_or_else(|_| raw_name.clone());
                    let size = file.size();
                    log::info!("extracting {name} ({size} bytes)");
                    crate::progress::report_progress(&name, "Извлечение", Some(size), false);
                    let mut out = root.create_file(&relative).map_err(Error::IO)?;
                    let mut progress_reader = crate::progress::ProgressReader::new(
                        &mut file,
                        name.clone(),
                        "Извлечение",
                        Some(size),
                    );
                    copy(&mut progress_reader, &mut out).map_err(Error::IO)?;
                    out.commit().map_err(Error::IO)?;
                    crate::progress::report_progress(&name, "Извлечение", Some(size), true);
                }
            }
        }
        Ok(())
    }

    fn requires_password(&self, archive_file: PathBuf) -> bool {
        let Ok(mut zip) = open(&archive_file) else {
            return false;
        };
        (0..zip.len()).any(|i| {
            let r = zip
                .by_index(i)
                .map(|f| f.encrypted() || matches!(f.compression(), zip::CompressionMethod::Aes));
            // zip 8.6: by_index без пароля на зашифрованной записи возвращает ошибку
            // («Password required to decrypt file») — это и есть признак шифрования
            r.unwrap_or(true)
        })
    }
}

fn zip_err(e: zip::result::ZipError) -> Error {
    use zip::result::ZipError;
    match &e {
        ZipError::InvalidPassword => Error::PasswordRequired,
        _ => Error::Extractor(e.to_string()),
    }
}

fn convert<R: std::io::Read>(zfile: ZipFile<R>) -> Entry {
    Entry::builder()
        // zip 9: name() fallible — в листинге показываем заглушку, а не
        // падаем всем архивом из-за одной записи с невалидным именем.
        .name(
            zfile
                .name()
                .map(|n| n.into_owned())
                .unwrap_or_else(|_| "<invalid UTF-8 name>".to_string()),
        )
        .compressed_size(zfile.compressed_size())
        .original_size(zfile.size())
        .unix_mode(zfile.unix_mode().unwrap_or(DEFAULT_UNIX_MODE))
        .date(zfile.last_modified().and_then(convert_to_datetime))
        .build()
}

fn convert_to_datetime(t: zip::DateTime) -> Option<NaiveDateTime> {
    use chrono::NaiveDate;

    NaiveDate::from_ymd_opt(
        i32::from(t.year()),
        u32::from(t.month()),
        u32::from(t.day()),
    )?
    .and_hms_opt(
        u32::from(t.hour()),
        u32::from(t.minute()),
        u32::from(t.second()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_list_archives() {
        let file = PathBuf::from("../testdata/test.zip");
        let extractor = Extractor {};
        match extractor.list(file, None) {
            Ok(r) => {
                assert_eq!(r.len(), 19);
                let mut i = r.iter();
                assert_eq!(
                    i.next().map(|t| &t.name),
                    Some("Cargo.toml".to_string()).as_ref()
                );
                assert_eq!(
                    i.next().map(|t| &t.name),
                    Some("build.rs".to_string()).as_ref()
                );
                assert_eq!(
                    i.next().map(|t| &t.name),
                    Some("LICENSE".to_string()).as_ref()
                );
                assert_eq!(
                    i.next().map(|t| &t.name),
                    Some("README.md".to_string()).as_ref()
                );
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }

    #[test]
    #[ignore = "нужен testdata из репозитория upstream (в crates.io-тарболле отсутствует)"]
    fn test_extract_archive() {
        let archive_file = PathBuf::from("../testdata/test.zip");
        let opts = crate::ExtractConfig::builder().dest("results/zip").build();
        match crate::extract(archive_file, &opts) {
            Ok(_) => {
                assert!(PathBuf::from("results/zip/Cargo.toml").exists());
                std::fs::remove_dir_all(PathBuf::from("results/zip")).unwrap();
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        };
    }
}
