use std::path::PathBuf;

use crate::Result;
use crate::extractor::{Entries, ToteExtractor};

/// CPIO extractor stub.
///
/// Патч AuraArc: крейт `kpea` (cpio) unix-only и не собирается под Windows,
/// поэтому чтение CPIO недоступно (вместо зависимости — заглушка).
pub(super) struct Extractor {}

impl ToteExtractor for Extractor {
    fn list(&self, _target: PathBuf, _password: Option<&str>) -> Result<Entries> {
        Err(crate::Error::UnsupportedFormat("Cpio".into()))
    }

    fn perform(
        &self,
        _archive_file: PathBuf,
        _base: PathBuf,
        _password: Option<&str>,
    ) -> Result<()> {
        Err(crate::Error::UnsupportedFormat("Cpio".into()))
    }
}
