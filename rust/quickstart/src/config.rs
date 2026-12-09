use crate::scanner::{read_json, save_json_atomic};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StepDescriptor {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub fields: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureActionStep {
    #[serde(default)]
    pub descriptor: StepDescriptor,
    #[serde(default)]
    pub parameters: Value,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub status: String,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoftwarePath {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub path: PathBuf,
    #[serde(default)]
    pub capture: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickStartConfig {
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default = "default_true", rename = "autoConnect")]
    pub auto_connect: bool,
    #[serde(default, rename = "captureRoot")]
    pub capture_root: PathBuf,
    #[serde(default = "default_solar_names", rename = "solarNames")]
    pub solar_names: String,
    #[serde(default = "default_transit_subfolder", rename = "transitSubfolder")]
    pub transit_subfolder: String,
    #[serde(default)]
    pub order: usize,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default, rename = "targetFilter")]
    pub target_filter: String,
    #[serde(default, rename = "processingProfiles")]
    pub processing_profiles: Vec<Value>,
    #[serde(default)]
    pub steps: Vec<CaptureActionStep>,
    #[serde(default)]
    pub software: Vec<SoftwarePath>,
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
}

fn default_solar_names() -> String {
    "太阳, Sun, Solar".to_owned()
}

fn default_transit_subfolder() -> String {
    "SE".to_owned()
}

const fn default_port() -> u16 {
    8637
}

const fn default_timeout() -> u64 {
    360
}

impl Default for QuickStartConfig {
    fn default() -> Self {
        Self {
            token: String::new(),
            profile: String::new(),
            auto_connect: true,
            capture_root: PathBuf::new(),
            solar_names: default_solar_names(),
            transit_subfolder: default_transit_subfolder(),
            order: 0,
            port: default_port(),
            target_filter: String::new(),
            processing_profiles: Vec::new(),
            steps: Vec::new(),
            software: vec![
                SoftwarePath {
                    key: "planetcapture".to_owned(),
                    name: "PlanetCapture".to_owned(),
                    path: default_planetcapture_path(),
                    capture: false,
                },
                SoftwarePath {
                    key: "as4".to_owned(),
                    name: "AutoStakkert! 4".to_owned(),
                    path: PathBuf::from(r"D:\AutoStakkert_4.0.13_x64\AutoStakkert.exe"),
                    capture: false,
                },
                SoftwarePath {
                    key: "transit".to_owned(),
                    name: "太阳凌日检测器".to_owned(),
                    path: PathBuf::from(
                        r"D:\SunTransitDetector_Windows64_Portable_20261009\SunTransitDetector\SunTransitDetector.exe",
                    ),
                    capture: false,
                },
            ],
            solar_preset: PathBuf::new(),
            moon_preset: PathBuf::new(),
            planet_preset: PathBuf::new(),
            transit_config: PathBuf::new(),
            timeout_minutes: default_timeout(),
        }
    }
}

fn default_planetcapture_path() -> PathBuf {
    if let Some(path) = std::env::var_os("PLANETCAPTURE_EXE").map(PathBuf::from)
        && path.is_file()
    {
        return path;
    }
    let Some(directory) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
    else {
        return PathBuf::new();
    };
    for name in ["planetcapture.exe", "planetcapture-app.exe"] {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    directory.join("planetcapture-app.exe")
}

impl QuickStartConfig {
    pub fn load(path: &Path) -> Self {
        let value = read_json(path);
        if value.as_object().is_some_and(|object| !object.is_empty()) {
            serde_json::from_value(value).unwrap_or_default()
        } else {
            Self::default()
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let value = serde_json::to_value(self).map_err(|error| error.to_string())?;
        save_json_atomic(path, &value)
    }

    pub fn executable(&self, key: &str) -> Option<&Path> {
        self.software
            .iter()
            .find(|software| software.key == key)
            .map(|software| software.path.as_path())
    }

    pub fn set_executable(&mut self, key: &str, path: PathBuf) {
        if let Some(item) = self.software.iter_mut().find(|item| item.key == key) {
            item.path = path;
        } else {
            self.software.push(SoftwarePath {
                key: key.to_owned(),
                name: key.to_owned(),
                path,
                capture: false,
            });
        }
    }
}

pub fn default_config_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("PlanetCapture")
        .join("PlanetCaptureQuickStart")
        .join("settings.json")
}

pub fn default_profile_library(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("processing-profiles")
}
