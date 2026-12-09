use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use atomicwrites::{AllowOverwrite, AtomicFile};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::sequence::{
    SequenceAction, SequenceCheckpoint, SequencePlan, SequenceResult, SequenceResumePoint,
    normalize_sequence_resume_point, parse_sequence_script,
};

pub const SEQUENCE_RUN_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceRunManifest {
    pub schema_version: u32,
    pub application: String,
    pub application_version: String,
    pub status: String,
    pub started_utc: String,
    pub updated_utc: String,
    pub ended_utc: Option<String>,
    pub cycles: u32,
    pub steps_per_cycle: usize,
    pub current_cycle: u32,
    pub current_step: usize,
    pub completed_steps: u64,
    pub estimated_capture_bytes: u64,
    pub output_directory: String,
    pub script_sha256: String,
    pub script_text: String,
    pub capture_part: u32,
    #[serde(default)]
    pub trigger_counts: BTreeMap<i64, i64>,
    #[serde(default)]
    pub resumed_from: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

impl SequenceRunManifest {
    pub fn new(
        script_text: &str,
        plan: &SequencePlan,
        output_directory: &Path,
        estimated_capture_bytes: u64,
        resumed_from: Option<&Path>,
        capture_part: u32,
        trigger_counts: BTreeMap<i64, i64>,
    ) -> Result<Self, SequenceRunError> {
        if plan.cycles == 0 || plan.steps.is_empty() {
            return Err(SequenceRunError::Invalid(
                "cannot create a run manifest for an empty sequence".to_owned(),
            ));
        }
        if output_directory.as_os_str().is_empty() || !output_directory.is_dir() {
            return Err(SequenceRunError::Invalid(
                "sequence output directory is unavailable".to_owned(),
            ));
        }
        let now = utc_now();
        Ok(Self {
            schema_version: SEQUENCE_RUN_SCHEMA_VERSION,
            application: "PlanetCapture".to_owned(),
            application_version: env!("CARGO_PKG_VERSION").to_owned(),
            status: "running".to_owned(),
            started_utc: now.clone(),
            updated_utc: now,
            ended_utc: None,
            cycles: plan.cycles,
            steps_per_cycle: plan.steps.len(),
            current_cycle: 1,
            current_step: 1,
            completed_steps: 0,
            estimated_capture_bytes,
            output_directory: output_directory.display().to_string(),
            script_sha256: sequence_script_sha256(script_text),
            script_text: script_text.to_owned(),
            capture_part: capture_part.max(1),
            trigger_counts,
            resumed_from: resumed_from.map(|path| path.display().to_string()),
            error: None,
        })
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, SequenceRunError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|error| SequenceRunError::Read {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        serde_json::from_slice(&bytes).map_err(|error| SequenceRunError::Parse {
            path: path.to_path_buf(),
            message: error.to_string(),
        })
    }

    pub fn write(&self, path: impl AsRef<Path>) -> Result<(), SequenceRunError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| SequenceRunError::Write {
                path: path.to_path_buf(),
                message: error.to_string(),
            })?;
        }
        let bytes =
            serde_json::to_vec_pretty(self).map_err(|error| SequenceRunError::Serialize {
                message: error.to_string(),
            })?;
        AtomicFile::new(path, AllowOverwrite)
            .write(|file| file.write_all(&bytes))
            .map_err(|error| SequenceRunError::Write {
                path: path.to_path_buf(),
                message: error.to_string(),
            })
    }

    pub fn create_manifest_path(
        output_directory: &Path,
        resumed: bool,
    ) -> Result<PathBuf, SequenceRunError> {
        if output_directory.as_os_str().is_empty() || !output_directory.is_dir() {
            return Err(SequenceRunError::Invalid(
                "sequence output directory is unavailable".to_owned(),
            ));
        }
        let timestamp = Utc::now().format("%Y%m%d_%H%M%S_%3f");
        let suffix = if resumed { "_resumed" } else { "" };
        Ok(output_directory.join(format!("PlanetCapture_script_run_{timestamp}{suffix}.json")))
    }

    pub fn update_checkpoint(&mut self, checkpoint: &SequenceCheckpoint) {
        self.updated_utc = utc_now();
        self.current_cycle = (checkpoint.cycle + 1).min(self.cycles.max(1));
        self.current_step = (checkpoint.step + 1).min(self.steps_per_cycle.max(1));
        self.completed_steps = checkpoint.completed_steps;
        self.trigger_counts = checkpoint
            .trigger_counts
            .iter()
            .map(|(id, count)| (*id, *count))
            .collect();
    }

    pub fn finish(&mut self, result: &SequenceResult) {
        let now = utc_now();
        self.updated_utc = now.clone();
        self.ended_utc = Some(now);
        if result.completed {
            self.status = "completed".to_owned();
            self.current_cycle = self.cycles;
            self.current_step = self.steps_per_cycle;
            self.completed_steps = u64::from(self.cycles) * self.steps_per_cycle as u64;
            self.error = None;
        } else if result.cancelled {
            self.status = "cancelled".to_owned();
            self.error = Some(result.message.clone());
        } else {
            self.status = "failed".to_owned();
            self.error = Some(result.message.clone());
        }
    }

    pub fn resume_spec(
        &self,
    ) -> Result<(SequencePlan, SequenceResumePoint, BTreeMap<i64, i64>), SequenceRunError> {
        if self.schema_version != SEQUENCE_RUN_SCHEMA_VERSION {
            return Err(SequenceRunError::Invalid(format!(
                "unsupported run manifest schema {}",
                self.schema_version
            )));
        }
        if self.status == "completed" {
            return Err(SequenceRunError::Invalid(
                "the selected sequence is already complete".to_owned(),
            ));
        }
        if self.script_text.is_empty() {
            return Err(SequenceRunError::Invalid(
                "the run manifest does not contain resumable script text".to_owned(),
            ));
        }
        if sequence_script_sha256(&self.script_text) != self.script_sha256 {
            return Err(SequenceRunError::Invalid(
                "sequence script hash does not match the run manifest".to_owned(),
            ));
        }
        let output_directory = PathBuf::from(&self.output_directory);
        if !output_directory.is_dir() {
            return Err(SequenceRunError::Invalid(
                "the sequence output directory is unavailable".to_owned(),
            ));
        }
        let plan = parse_sequence_script(&self.script_text).map_err(SequenceRunError::Invalid)?;
        let point =
            normalize_sequence_resume_point(&plan, self.completed_steps, self.capture_part + 1)
                .map_err(SequenceRunError::Invalid)?;
        if point.cycle >= plan.cycles {
            return Err(SequenceRunError::Invalid(
                "the selected sequence has no remaining steps".to_owned(),
            ));
        }
        let capture_part = if plan.steps.get(point.step).is_some_and(|step| {
            matches!(
                step.action,
                SequenceAction::Capture
                    | SequenceAction::CaptureFrames
                    | SequenceAction::CaptureMegabytes
            )
        }) {
            self.capture_part.saturating_add(1).max(2)
        } else {
            1
        };
        Ok((
            plan,
            SequenceResumePoint {
                capture_part,
                ..point
            },
            self.trigger_counts.clone(),
        ))
    }
}

pub fn sequence_script_sha256(script: &str) -> String {
    format!("{:x}", Sha256::digest(script.as_bytes()))
}

fn utc_now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Debug, thiserror::Error)]
pub enum SequenceRunError {
    #[error("unable to read sequence run manifest {path}: {message}")]
    Read { path: PathBuf, message: String },
    #[error("unable to parse sequence run manifest {path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("invalid sequence run manifest: {0}")]
    Invalid(String),
    #[error("unable to serialize sequence run manifest: {message}")]
    Serialize { message: String },
    #[error("unable to write sequence run manifest {path}: {message}")]
    Write { path: PathBuf, message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_resumes_a_validated_run_manifest() {
        let directory = tempfile::tempdir().unwrap();
        let script = "CYCLES 2\nWAIT_SECONDS 1\nCAPTURE_FRAMES 4\n";
        let plan = parse_sequence_script(script).unwrap();
        let mut manifest = SequenceRunManifest::new(
            script,
            &plan,
            directory.path(),
            4 * 64 * 48,
            None,
            1,
            BTreeMap::new(),
        )
        .unwrap();
        manifest.completed_steps = 1;
        manifest.trigger_counts.insert(7, 2);
        let path = SequenceRunManifest::create_manifest_path(directory.path(), false).unwrap();
        manifest.write(&path).unwrap();
        let loaded = SequenceRunManifest::load(path).unwrap();
        let (resumed_plan, point, triggers) = loaded.resume_spec().unwrap();
        assert_eq!(resumed_plan.steps.len(), 2);
        assert_eq!(point.completed_steps, 1);
        assert_eq!(point.step, 1);
        assert_eq!(point.capture_part, 2);
        assert_eq!(triggers.get(&7), Some(&2));
    }

    #[test]
    fn rejects_a_manifest_with_tampered_script_text() {
        let directory = tempfile::tempdir().unwrap();
        let script = "WAIT_SECONDS 1\n";
        let plan = parse_sequence_script(script).unwrap();
        let mut manifest =
            SequenceRunManifest::new(script, &plan, directory.path(), 0, None, 1, BTreeMap::new())
                .unwrap();
        manifest.script_text.push_str("WAIT_SECONDS 2\n");
        assert!(manifest.resume_spec().is_err());
    }
}
