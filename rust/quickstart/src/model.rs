use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcessingStage {
    Stack,
    Transit,
}

impl ProcessingStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stack => "AS4 叠加",
            Self::Transit => "太阳凌日检测",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObjectKind {
    Solar,
    Lunar,
    #[default]
    Planet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessingInput {
    pub id: String,
    pub source: PathBuf,
    pub size: u64,
    pub modified: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessingJob {
    pub id: String,
    pub source: PathBuf,
    pub stage: ProcessingStage,
    pub target: String,
    #[serde(default, rename = "objectKind")]
    pub object_kind: ObjectKind,
    #[serde(default = "default_pending_state")]
    pub state: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub result: String,
    #[serde(default, rename = "profileId")]
    pub profile_id: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub modified: i64,
    #[serde(default)]
    pub inputs: Vec<ProcessingInput>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

fn default_pending_state() -> String {
    "pending".to_owned()
}

impl ProcessingJob {
    pub fn inputs_or_self(&self) -> Vec<ProcessingInput> {
        if self.inputs.is_empty() {
            vec![ProcessingInput {
                id: self.id.clone(),
                source: self.source.clone(),
                size: self.size,
                modified: self.modified,
                alias: None,
                staged: None,
            }]
        } else {
            self.inputs.clone()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScanResult {
    #[serde(default)]
    pub jobs: Vec<ProcessingJob>,
    #[serde(default)]
    pub sources: usize,
    #[serde(default)]
    pub stacked: usize,
    #[serde(default, rename = "transitDone")]
    pub transit_done: usize,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSettings {
    #[serde(default, rename = "as4")]
    pub as4: PathBuf,
    #[serde(default)]
    pub transit: PathBuf,
    #[serde(default, rename = "solarPreset")]
    pub solar_preset: PathBuf,
    #[serde(default, rename = "moonPreset")]
    pub moon_preset: PathBuf,
    #[serde(default, rename = "planetPreset")]
    pub planet_preset: PathBuf,
    #[serde(default, rename = "transitConfig")]
    pub transit_config: PathBuf,
    #[serde(default = "default_timeout", rename = "timeoutMinutes")]
    pub timeout_minutes: u64,
    #[serde(default, rename = "as4ExplicitPreset")]
    pub as4_explicit_preset: bool,
}

const fn default_timeout() -> u64 {
    360
}

impl Default for RunSettings {
    fn default() -> Self {
        Self {
            as4: PathBuf::new(),
            transit: PathBuf::new(),
            solar_preset: PathBuf::new(),
            moon_preset: PathBuf::new(),
            planet_preset: PathBuf::new(),
            transit_config: PathBuf::new(),
            timeout_minutes: default_timeout(),
            as4_explicit_preset: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunOutcome {
    pub ok: bool,
    pub message: String,
    pub result: PathBuf,
    #[serde(default)]
    pub logs: Vec<String>,
    #[serde(default, rename = "completedUtc")]
    pub completed_utc: Option<DateTime<Utc>>,
}
