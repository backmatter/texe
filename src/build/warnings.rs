use std::fs;
use std::path::Path;

use crate::TexeError;

pub(super) fn remove_if_file(path: &Path) -> Result<(), TexeError> {
    if fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() || metadata.file_type().is_symlink())
    {
        let absolute = std::path::absolute(path).map_err(|source| TexeError::Io {
            path: path.into(),
            source,
        })?;
        let anchor = absolute
            .ancestors()
            .last()
            .ok_or_else(|| TexeError::Build("Invalid compiler output path".into()))?;
        super::generated::remove(anchor, &absolute)?;
    }
    Ok(())
}

pub(super) trait ErrorContext {
    fn context(self, message: &str) -> Self;
}

impl ErrorContext for TexeError {
    fn context(self, message: &str) -> Self {
        TexeError::Build(format!("{message}: {self}"))
    }
}
