use crate::naming::OutputCaptureFormat;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureLimitKind {
    Manual,
    Seconds,
    Frames,
    Megabytes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureProfile {
    pub schema_version: u32,
    pub name: String,
    pub target: String,
    pub filter: String,
    pub exposure_microseconds: i64,
    pub gain: i64,
    pub binning: u32,
    pub requested_frames_per_second: f64,
    pub output_format: OutputCaptureFormat,
    pub output_directory: PathBuf,
    pub subfolder_pattern: String,
    pub filename_pattern: String,
    pub limit_kind: CaptureLimitKind,
    pub limit_value: u64,
}

impl CaptureProfile {
    pub fn validate(&self) -> CaptureProfileValidation {
        if !matches!(self.schema_version, 2 | 3) {
            return CaptureProfileValidation::invalid("unsupported capture profile schema");
        }
        if self.name.trim().is_empty() {
            return CaptureProfileValidation::invalid("capture profile name is empty");
        }
        if self.output_directory.as_os_str().is_empty() {
            return CaptureProfileValidation::invalid("capture output directory is empty");
        }
        if self.filename_pattern.trim().is_empty() {
            return CaptureProfileValidation::invalid("capture filename pattern is empty");
        }
        if self.exposure_microseconds <= 0
            || self.binning == 0
            || !self.requested_frames_per_second.is_finite()
            || self.requested_frames_per_second <= 0.0
        {
            return CaptureProfileValidation::invalid("capture camera settings are invalid");
        }
        if self.limit_kind != CaptureLimitKind::Manual && self.limit_value == 0 {
            return CaptureProfileValidation::invalid("capture limit is zero");
        }
        CaptureProfileValidation::valid()
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, CaptureProfileError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|source| CaptureProfileError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let profile =
            serde_json::from_slice(&bytes).map_err(|source| CaptureProfileError::Parse {
                path: path.to_path_buf(),
                source,
            })?;
        Ok(profile)
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), CaptureProfileError> {
        let validation = self.validate();
        if !validation.valid {
            return Err(CaptureProfileError::Invalid(validation.message));
        }
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| CaptureProfileError::Write {
                path: path.to_path_buf(),
                source,
            })?;
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|source| CaptureProfileError::Serialize(source.to_string()))?;
        std::fs::write(path, bytes).map_err(|source| CaptureProfileError::Write {
            path: path.to_path_buf(),
            source,
        })
    }
}

impl Default for CaptureProfile {
    fn default() -> Self {
        Self {
            schema_version: 3,
            name: "Jupiter L".to_owned(),
            target: "Jupiter".to_owned(),
            filter: "L".to_owned(),
            exposure_microseconds: 10_000,
            gain: 0,
            binning: 1,
            requested_frames_per_second: 30.0,
            output_format: OutputCaptureFormat::Ser,
            output_directory: std::env::temp_dir(),
            subfolder_pattern: "$$TARGETNAME$$/$$DATE$$".to_owned(),
            filename_pattern:
                "$$DATETIME$$_$$IMAGETYPE$$_$$FILTER$$_$$CAMERA$$_$$EXPOSUREMS$$ms_$$GAIN$$"
                    .to_owned(),
            limit_kind: CaptureLimitKind::Manual,
            limit_value: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CaptureProfileValidation {
    pub valid: bool,
    pub message: String,
}

impl CaptureProfileValidation {
    fn valid() -> Self {
        Self {
            valid: true,
            message: "capture profile is valid".to_owned(),
        }
    }

    fn invalid(message: &str) -> Self {
        Self {
            valid: false,
            message: message.to_owned(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureProfileError {
    #[error("unable to read capture profile {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("unable to parse capture profile {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("invalid capture profile: {0}")]
    Invalid(String),
    #[error("unable to serialize capture profile: {0}")]
    Serialize(String),
    #[error("unable to write capture profile {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_v2_and_v3_profiles() {
        let mut profile = CaptureProfile {
            limit_kind: CaptureLimitKind::Frames,
            limit_value: 3000,
            ..Default::default()
        };
        assert!(profile.validate().valid);
        profile.schema_version = 2;
        assert!(profile.validate().valid);
        profile.schema_version = 1;
        assert!(!profile.validate().valid);
        profile.schema_version = 3;
        profile.filename_pattern.clear();
        assert!(!profile.validate().valid);
    }

    #[test]
    fn profile_round_trips_as_json() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("jupiter-l.json");
        let profile = CaptureProfile::default();
        profile.save(&path).unwrap();
        let loaded = CaptureProfile::load(path).unwrap();
        assert_eq!(loaded, profile);
    }
}
