use std::fs::File;
use std::path::{Path, PathBuf};

use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod};

use crate::archiver::{ArchiveEntry as ToteArchiveEntry, ToteArchiver};
use crate::{Error, Result};

/// 7-Zip format archiver implementation.
///
/// This archiver creates 7z archive files.
pub(super) struct Archiver {}

impl ToteArchiver for Archiver {
    fn perform(
        &self,
        file: File,
        targets: &[PathBuf],
        config: &crate::ArchiveConfig,
    ) -> Result<Vec<ToteArchiveEntry>> {
        let mut w = match ArchiveWriter::new(file) {
            Ok(writer) => writer,
            Err(e) => return Err(Error::Archiver(e.to_string())),
        };
        set_compression_level(&mut w, config.level, config.password.as_deref());
        let mut errs = vec![];
        let mut entries = vec![];
        for tp in targets {
            for path in config.iter(&tp) {
                entries.push(ToteArchiveEntry::from(&path));
                if path.is_file()
                    && let Err(e) = process_file(&mut w, &path, &config.path_in_archive(&path))
                {
                    errs.push(e);
                } else if path.is_dir()
                    && let Err(e) = process_dir(&mut w, &config.path_in_archive(&path))
                {
                    errs.push(e);
                }
            }
        }
        if let Err(e) = w.finish() {
            errs.push(Error::Archiver(e.to_string()));
        }
        Error::error_or(entries, errs)
    }

    fn enable(&self) -> bool {
        true
    }
}

fn set_compression_level(szw: &mut ArchiveWriter<File>, level: u8, password: Option<&str>) {
    let method = match level {
        0..=4 => EncoderMethod::LZMA,
        _ => EncoderMethod::LZMA2,
    };
    // цепочка: сжатие, затем AES-256 (7z). AES в content_methods также
    // шифрует заголовок архива (encrypt_header по умолчанию включён)
    let mut methods = vec![EncoderConfiguration::new(method)];
    if let Some(pass) = password {
        // Аудит 2026-12-13 (К-1): дефолт sevenz-rust2 — всего 2^8 раундов
        // SHA-256 на производный ключ. Поднимаем до 2^19, как 7-Zip по
        // умолчанию (читатель ограничивает приём сверху 2^24).
        let mut aes = sevenz_rust2::encoder_options::AesEncoderOptions::new(
            sevenz_rust2::Password::from(pass),
        );
        aes.num_cycles_power = 19;
        methods.push(EncoderConfiguration::from(aes));
    }
    szw.set_content_methods(methods);
}

fn process_dir(szw: &mut ArchiveWriter<File>, dest_path: &Path) -> Result<()> {
    let name = dest_path.to_string_lossy().into_owned();
    szw.push_archive_entry::<std::io::Empty>(ArchiveEntry::new_directory(&name), None)
        .map(|_| ())
        .map_err(|e| Error::Archiver(e.to_string()))
}

fn process_file(szw: &mut ArchiveWriter<File>, target: &Path, dest_path: &Path) -> Result<()> {
    let name = dest_path.to_string_lossy().into_owned();
    let size = std::fs::metadata(target).map(|m| m.len()).unwrap_or(0);
    crate::progress::report_progress(&name, "Упаковка", Some(size), false);
    let source = File::open(target).map_err(Error::IO)?;
    let source = crate::progress::ProgressReader::new(source, name.clone(), "Упаковка", Some(size));
    let res = szw
        .push_archive_entry(
            ArchiveEntry::from_path(dest_path, name.clone()),
            Some(source),
        )
        .map(|_| ())
        .map_err(|e| Error::Archiver(e.to_string()));
    if res.is_ok() {
        crate::progress::report_progress(&name, "Упаковка", Some(size), true);
    }
    res
}

#[cfg(test)]
mod tests {
    use crate::archiver::test_support::targets;

    fn run_test<F>(f: F)
    where
        F: FnOnce(),
    {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        teardown();

        if let Err(err) = result {
            std::panic::resume_unwind(err);
        }
    }

    #[test]
    fn test_sevenz() {
        run_test(|| {
            let config = crate::ArchiveConfig::builder()
                .dest("results/test.7z")
                .overwrite(true)
                .build();
            let v = targets();
            if let Err(e) = crate::archive(&v, &config) {
                panic!("{e:?}");
            }
        });
    }

    fn teardown() {
        let _ = std::fs::remove_file("results/test.7z");
    }
}
