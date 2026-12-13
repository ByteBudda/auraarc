use std::fs::File;
use std::path::PathBuf;

use crate::archiver::{ArchiveEntry, ToteArchiver};
use crate::{Error, Result};

/// CPIO archiver stub.
///
/// Патч AuraArc: крейт `kpea` (cpio) unix-only и не собирается под Windows,
/// поэтому создание CPIO недоступно (вместо зависимости — заглушка).
pub(super) struct Archiver {}

impl ToteArchiver for Archiver {
    fn perform(
        &self,
        _file: File,
        _targets: &[PathBuf],
        _config: &crate::ArchiveConfig,
    ) -> Result<Vec<ArchiveEntry>> {
        Err(Error::unsupported_for_archiving("Cpio"))
    }

    fn enable(&self) -> bool {
        false
    }
}
