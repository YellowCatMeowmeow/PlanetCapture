use crate::capture::{
    CaptureLimits, CaptureMarker, CaptureQualityRecord, RecordingStopReason, RecordingSummary,
};
use crate::frame::FrameDescriptor;
use crate::ser::SerMetadata;
use atomicwrites::{AllowOverwrite, AtomicFile};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const SESSION_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionManifest {
    pub schema_version: u32,
    pub application: &'static str,
    pub application_version: &'static str,
    pub status: &'static str,
    pub capture_file: String,
    pub output_format: String,
    pub camera: String,
    pub target: String,
    pub filter: String,
    pub session_note: String,
    pub started_utc: String,
    pub ended_utc: String,
    pub width: u32,
    pub height: u32,
    pub binning: u32,
    pub pixel_format: String,
    pub exposure_microseconds: i64,
    pub gain: i64,
    pub requested_fps: f64,
    pub recorded_frames: u32,
    pub recorder_dropped_frames: u64,
    pub stop_reason: RecordingStopReason,
    pub capture_limits: CaptureLimits,
    pub markers: Vec<CaptureMarker>,
    pub quality_summary: CaptureQualityRecord,
}

impl SessionManifest {
    #[allow(clippy::too_many_arguments)]
    pub fn completed(
        output_path: &Path,
        descriptor: &FrameDescriptor,
        metadata: &SerMetadata,
        frames_per_second: f64,
        limits: CaptureLimits,
        summary: &RecordingSummary,
    ) -> Self {
        Self {
            schema_version: SESSION_SCHEMA_VERSION,
            application: "PlanetCapture Rust",
            application_version: env!("CARGO_PKG_VERSION"),
            status: "completed",
            capture_file: output_path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_owned(),
            output_format: output_path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_ascii_uppercase(),
            camera: metadata.camera.clone(),
            target: metadata.target.clone(),
            filter: metadata.filter.clone(),
            session_note: metadata.session_note.clone(),
            started_utc: ser_ticks_to_iso8601(metadata.start_time_utc),
            ended_utc: summary.ended_utc.clone(),
            width: descriptor.width,
            height: descriptor.height,
            binning: metadata.binning,
            pixel_format: format!("{:?}", descriptor.pixel_format),
            exposure_microseconds: metadata.exposure_microseconds,
            gain: metadata.gain,
            requested_fps: frames_per_second,
            recorded_frames: summary.frames_written,
            recorder_dropped_frames: summary.frames_dropped,
            stop_reason: summary.stop_reason,
            capture_limits: limits,
            markers: summary.markers.clone(),
            quality_summary: summary.quality_summary.clone(),
        }
    }

    pub fn write_sidecar(&self, output_path: &Path) -> Result<PathBuf, SessionManifestError> {
        let mut path = output_path.with_extension("json");
        let mut suffix = 2_u32;
        while path.exists() {
            path = output_path.with_file_name(format!(
                "{}_{suffix}.json",
                output_path
                    .file_stem()
                    .and_then(|value| value.to_str())
                    .unwrap_or("capture")
            ));
            suffix += 1;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| SessionManifestError::Write {
                path: path.clone(),
                message: error.to_string(),
            })?;
        }
        let bytes =
            serde_json::to_vec_pretty(self).map_err(|error| SessionManifestError::Serialize {
                message: error.to_string(),
            })?;
        AtomicFile::new(&path, AllowOverwrite)
            .write(|file| file.write_all(&bytes))
            .map_err(|error| SessionManifestError::Write {
                path: path.clone(),
                message: error.to_string(),
            })?;
        Ok(path)
    }
}

fn ser_ticks_to_iso8601(ticks: u64) -> String {
    const DOTNET_EPOCH_TICKS: u64 = 621_355_968_000_000_000;
    let unix_100ns = ticks.saturating_sub(DOTNET_EPOCH_TICKS);
    let seconds = unix_100ns / 10_000_000;
    let nanos = (unix_100ns % 10_000_000) * 100;
    DateTime::<Utc>::from_timestamp(seconds as i64, nanos as u32)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

#[derive(Debug, thiserror::Error)]
pub enum SessionManifestError {
    #[error("unable to serialize session manifest: {message}")]
    Serialize { message: String },
    #[error("unable to write session manifest {path}: {message}")]
    Write { path: PathBuf, message: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::PixelFormat;
    use std::time::{Instant, SystemTime};

    #[test]
    fn writes_a_complete_sidecar_manifest() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("capture_000001.ser");
        let descriptor = FrameDescriptor {
            sequence: 1,
            width: 64,
            height: 48,
            stride_bytes: 64,
            pixel_format: PixelFormat::Mono8,
            bayer_pattern: Default::default(),
            received_at: Instant::now(),
            utc_received_at: SystemTime::now(),
        };
        let metadata = SerMetadata {
            observer: "tester".to_owned(),
            instrument: "simulator".to_owned(),
            telescope: "scope".to_owned(),
            camera: "simulator".to_owned(),
            target: "Jupiter".to_owned(),
            filter: "L".to_owned(),
            session_note: "note".to_owned(),
            exposure_microseconds: 10_000,
            gain: 100,
            binning: 1,
            start_time_local: 0,
            start_time_utc: 638_000_000_000_000_000,
        };
        let summary = RecordingSummary {
            path: output.clone(),
            manifest_path: None,
            frames_written: 12,
            frames_dropped: 0,
            stop_reason: RecordingStopReason::FrameLimit,
            started_utc: "2026-01-01T00:00:00Z".to_owned(),
            ended_utc: "2026-01-01T00:00:01Z".to_owned(),
            markers: Vec::new(),
            quality_summary: CaptureQualityRecord::default(),
        };
        let manifest = SessionManifest::completed(
            &output,
            &descriptor,
            &metadata,
            30.0,
            CaptureLimits {
                maximum_frames: Some(12),
                ..Default::default()
            },
            &summary,
        );
        let path = manifest.write_sidecar(&output).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(value["schemaVersion"], 2);
        assert_eq!(value["recordedFrames"], 12);
        assert_eq!(value["stopReason"], "frame-limit");
        assert_eq!(value["camera"], "simulator");
    }
}
