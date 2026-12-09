use atomicwrites::{AllowOverwrite, AtomicFile};
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn redacted_path(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map_or_else(|| "<path>".to_owned(), ToOwned::to_owned)
}

pub fn write_diagnostics_json(
    path: impl AsRef<Path>,
    value: &serde_json::Value,
) -> Result<PathBuf, DiagnosticsError> {
    let path = path.as_ref().to_path_buf();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| DiagnosticsError::Write {
            path: path.clone(),
            message: error.to_string(),
        })?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| DiagnosticsError::Serialize {
        message: error.to_string(),
    })?;
    AtomicFile::new(&path, AllowOverwrite)
        .write(|file| file.write_all(&bytes))
        .map_err(|error| DiagnosticsError::Write {
            path: path.clone(),
            message: error.to_string(),
        })?;
    Ok(path)
}

#[derive(Debug, thiserror::Error)]
pub enum DiagnosticsError {
    #[error("unable to serialize diagnostics: {message}")]
    Serialize { message: String },
    #[error("unable to write diagnostics {path}: {message}")]
    Write { path: PathBuf, message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_directories_and_writes_atomically() {
        assert_eq!(
            redacted_path(r"C:\Users\observer\Pictures\capture.ser"),
            "capture.ser"
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("diagnostics.json");
        write_diagnostics_json(&path, &serde_json::json!({"ok": true})).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap(),
            serde_json::json!({"ok": true})
        );
    }
}
