//! A toy single-file container (`*.pak`: a JSON object of path -> text),
//! plugged into discovery through the kit's `ContainerFormat` seam.

use reborn_kit::{
    ContainerFormat, MemorySource, PackSource, RelPath, SourceError, SourceErrorKind,
};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

/// Why a `.pak` cannot be opened.
#[derive(Debug)]
pub enum PakError {
    /// Not a JSON object of strings.
    Format(serde_json::Error),
    /// An entry path is not a safe relative path.
    BadPath(String),
}

impl fmt::Display for PakError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PakError {}

/// The `.pak` format.
#[derive(Debug, Clone, Copy)]
pub struct Pak;

impl ContainerFormat for Pak {
    fn claims(&self, file_name: &str) -> bool {
        Path::new(file_name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pak"))
    }

    fn open(&self, path: &Path) -> Result<Box<dyn PackSource>, SourceError> {
        let label = path.display().to_string();
        let fail = |kind| SourceError {
            source_label: label.clone(),
            path: None,
            kind,
        };
        let bytes = std::fs::read(path).map_err(|e| fail(SourceErrorKind::Io(e.kind())))?;
        let entries: BTreeMap<String, String> = serde_json::from_slice(&bytes)
            .map_err(|e| fail(SourceErrorKind::Container(Arc::new(PakError::Format(e)))))?;
        let mut source = MemorySource::new(label.clone());
        for (name, text) in entries {
            if RelPath::parse(&name).is_err() {
                return Err(fail(SourceErrorKind::Container(Arc::new(
                    PakError::BadPath(name),
                ))));
            }
            source.insert(&name, text);
        }
        Ok(Box::new(source))
    }
}
