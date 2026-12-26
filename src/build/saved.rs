//! The diagnostics of the last build, in a file beside the engine's log. An
//! editor that did not start the build finds them there and has no need to
//! read the log.
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::generated;
use crate::TexeError;
use crate::diagnostics::Diagnostic;

const SCHEMA: &str = "texe.diagnostics/v1";
const SUCCESS: &str = "success";

#[derive(Serialize)]
struct Saved<'a> {
    schema: &'a str,
    /// The way from the directory of this file to the project, where the paths
    /// of the diagnostics begin.
    root: String,
    status: &'a str,
    diagnostics: &'a [Diagnostic],
}

#[derive(Deserialize)]
struct Head {
    schema: String,
    status: String,
}

pub(super) fn is_of_success(project_root: &Path, path: &Path) -> bool {
    let bytes = generated::read(project_root, project_root, path, generated::MAX_METADATA).ok();
    let head = bytes.and_then(|bytes| serde_json::from_slice::<Head>(&bytes).ok());
    head.is_some_and(|head| head.schema == SCHEMA && head.status == SUCCESS)
}

pub(super) fn write(
    project_root: &Path,
    path: &Path,
    status: &str,
    diagnostics: &[Diagnostic],
) -> Result<(), TexeError> {
    let inside = path.strip_prefix(project_root).unwrap_or(path);
    let depth = inside.components().count().saturating_sub(1);
    let saved = Saved {
        schema: SCHEMA,
        root: vec![".."; depth].join("/"),
        status,
        diagnostics,
    };
    let mut bytes = serde_json::to_vec_pretty(&saved).map_err(|source| TexeError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    bytes.push(b'\n');
    generated::write(project_root, path, &bytes)
}
