use crate::camera::CameraSettings;
use crate::display_tone::DisplayTone;
use crate::naming::FileNamingSettings;
use crate::profile::CaptureProfile;
use crate::scheduler::ObservationScheduleSettings;
use crate::simulator::SimulatorSettings;
use atomicwrites::{AllowOverwrite, AtomicFile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(windows)]
use std::ffi::OsString;
#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt, OsStringExt};
#[cfg(windows)]
use std::ptr;
#[cfg(windows)]
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
#[cfg(windows)]
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_BINARY, REG_DWORD,
    REG_EXPAND_SZ, REG_QWORD, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};

const CURRENT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub schema_version: u32,
    pub file_naming: FileNamingSettings,
    pub simulator: SimulatorSettings,
    #[serde(default)]
    pub capture_defaults: CaptureDefaults,
    #[serde(default)]
    pub capture_profiles: Vec<CaptureProfile>,
    #[serde(default)]
    pub observation_schedule: ObservationScheduleSettings,
    #[serde(default)]
    pub network_camera_urls: Vec<String>,
    #[serde(default)]
    pub device_profiles: Vec<DeviceProfile>,
    #[serde(default)]
    pub preview_tone: DisplayTone,
    #[serde(default)]
    pub preview_stream: PreviewStreamSettings,
    #[serde(default)]
    pub camera_settings: BTreeMap<String, CameraSettings>,
    #[serde(default)]
    pub telescope_profiles: Vec<TelescopeProfile>,
    #[serde(default)]
    pub selected_telescope_id: String,
    #[serde(default)]
    pub dock_layout_json: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            file_naming: FileNamingSettings::default(),
            simulator: SimulatorSettings::default(),
            capture_defaults: CaptureDefaults::default(),
            capture_profiles: vec![CaptureProfile::default()],
            observation_schedule: ObservationScheduleSettings::default(),
            network_camera_urls: Vec::new(),
            device_profiles: Vec::new(),
            preview_tone: DisplayTone::default(),
            preview_stream: PreviewStreamSettings::default(),
            camera_settings: BTreeMap::new(),
            telescope_profiles: vec![TelescopeProfile::default()],
            selected_telescope_id: "main-telescope".to_owned(),
            dock_layout_json: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelescopeProfile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_telescope_focal_length")]
    pub focal_length_millimeters: f64,
    #[serde(default = "default_telescope_aperture")]
    pub aperture_millimeters: f64,
}

impl Default for TelescopeProfile {
    fn default() -> Self {
        Self {
            id: "main-telescope".to_owned(),
            name: "主望远镜".to_owned(),
            focal_length_millimeters: default_telescope_focal_length(),
            aperture_millimeters: default_telescope_aperture(),
        }
    }
}

impl TelescopeProfile {
    pub fn focal_ratio(&self) -> f64 {
        if self.aperture_millimeters > 0.0 {
            self.focal_length_millimeters / self.aperture_millimeters
        } else {
            0.0
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("望远镜配置 ID 为空".to_owned());
        }
        if self.name.trim().is_empty() {
            return Err("望远镜名称不能为空".to_owned());
        }
        if !self.focal_length_millimeters.is_finite()
            || !(1.0..=100_000.0).contains(&self.focal_length_millimeters)
        {
            return Err("有效焦距必须在 1–100000 mm".to_owned());
        }
        if !self.aperture_millimeters.is_finite()
            || !(1.0..=10_000.0).contains(&self.aperture_millimeters)
        {
            return Err("有效口径必须在 1–10000 mm".to_owned());
        }
        Ok(())
    }
}

const fn default_telescope_focal_length() -> f64 {
    2_000.0
}

const fn default_telescope_aperture() -> f64 {
    200.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewStreamSettings {
    pub port: u16,
    #[serde(default = "default_preview_stream_fps")]
    pub frames_per_second: f64,
    #[serde(default = "default_preview_stream_resolution")]
    pub resolution: String,
    pub allow_lan: bool,
    pub tls_enabled: bool,
    pub certificate_mode: String,
    pub acme_environment: String,
    pub acme_host: String,
    pub acme_validation_port: u16,
    pub acme_auto_renew: bool,
    pub acme_terms_accepted: bool,
}

impl Default for PreviewStreamSettings {
    fn default() -> Self {
        Self {
            port: 8767,
            frames_per_second: default_preview_stream_fps(),
            resolution: default_preview_stream_resolution(),
            allow_lan: false,
            tls_enabled: false,
            certificate_mode: "selfSigned".to_owned(),
            acme_environment: "production".to_owned(),
            acme_host: String::new(),
            acme_validation_port: 8768,
            acme_auto_renew: true,
            acme_terms_accepted: false,
        }
    }
}

const fn default_preview_stream_fps() -> f64 {
    10.0
}

fn default_preview_stream_resolution() -> String {
    "1280".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceProfile {
    pub name: String,
    pub camera_id: String,
    #[serde(default)]
    pub network_camera_urls: Vec<String>,
    #[serde(default)]
    pub ascom_instances: Vec<AscomInstanceSelection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AscomInstanceSelection {
    pub device_type: String,
    pub instance_index: u32,
    pub prog_id: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CaptureDefaults {
    pub target_name: String,
    pub image_type: String,
    pub filter_name: String,
    pub exposure_microseconds: i64,
    pub gain: i64,
    pub binning: u32,
}

impl Default for CaptureDefaults {
    fn default() -> Self {
        Self {
            target_name: "Jupiter".to_owned(),
            image_type: "行星".to_owned(),
            filter_name: "当前滤镜".to_owned(),
            exposure_microseconds: 10_000,
            gain: 0,
            binning: 1,
        }
    }
}

impl AppSettings {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, SettingsError> {
        let path = path.as_ref();
        let bytes = fs::read(path).map_err(|error| SettingsError::Read {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        let mut settings: Self =
            serde_json::from_slice(&bytes).map_err(|error| SettingsError::Parse {
                path: path.to_path_buf(),
                message: error.to_string(),
            })?;
        if settings.schema_version == 0 {
            settings.schema_version = CURRENT_SCHEMA_VERSION;
        }
        if settings.telescope_profiles.is_empty() {
            settings.telescope_profiles = vec![TelescopeProfile::default()];
        }
        if settings.selected_telescope_id.trim().is_empty()
            || !settings
                .telescope_profiles
                .iter()
                .any(|profile| profile.id == settings.selected_telescope_id)
        {
            settings.selected_telescope_id = settings.telescope_profiles[0].id.clone();
        }
        if settings.schema_version > CURRENT_SCHEMA_VERSION {
            return Err(SettingsError::UnsupportedSchema {
                found: settings.schema_version,
                supported: CURRENT_SCHEMA_VERSION,
            });
        }
        Ok(settings)
    }

    pub fn load_or_default(path: impl AsRef<Path>) -> Result<(Self, bool), SettingsError> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok((Self::default(), true));
        }
        Self::load(path).map(|settings| (settings, false))
    }

    pub fn save(&mut self, path: impl AsRef<Path>) -> Result<(), SettingsError> {
        let path = path.as_ref();
        self.schema_version = CURRENT_SCHEMA_VERSION;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| SettingsError::Write {
                path: path.to_path_buf(),
                message: error.to_string(),
            })?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| SettingsError::Serialize {
            message: error.to_string(),
        })?;
        AtomicFile::new(path, AllowOverwrite)
            .write(|file| file.write_all(&bytes))
            .map_err(|error| SettingsError::Write {
                path: path.to_path_buf(),
                message: error.to_string(),
            })?;
        Ok(())
    }

    pub fn migrate_legacy_qsettings(&mut self) -> bool {
        #[cfg(windows)]
        {
            migrate_legacy_qsettings(self)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

#[cfg(windows)]
fn migrate_legacy_qsettings(settings: &mut AppSettings) -> bool {
    let Some(registry) = LegacyQSettings::open() else {
        return false;
    };
    let mut changed = false;
    if let Some(value) = registry.string("capture", "outputDirectory") {
        settings.file_naming.root_directory = PathBuf::from(value);
        changed = true;
    }
    if let Some(value) = registry.string("capture", "filenamePattern") {
        settings.file_naming.filename_pattern = value;
        changed = true;
    }
    if let Some(value) = registry.string("capture", "subfolderPattern") {
        settings.file_naming.subfolder_pattern = value;
        changed = true;
    }
    if let Some(value) = registry.integer("capture", "outputFormat") {
        settings.file_naming.output_format = match value {
            1 => crate::naming::OutputCaptureFormat::Fits,
            2 => crate::naming::OutputCaptureFormat::Avi,
            _ => crate::naming::OutputCaptureFormat::Ser,
        };
        changed = true;
    }
    if let Some(value) = registry.string("target", "currentName") {
        settings.capture_defaults.target_name = value;
        changed = true;
    }
    if let Some(value) = registry.string("capture", "imageType") {
        settings.capture_defaults.image_type = value;
        changed = true;
    }
    if let Some(value) = registry.string("capture", "filterName") {
        settings.capture_defaults.filter_name = value;
        changed = true;
    }
    if let Some(value) = registry.integer("plateSolve", "focal") {
        settings.telescope_profiles[0].focal_length_millimeters = value as f64;
        changed = true;
    }
    if let Some(value) = registry.number("plateSolve", "focal") {
        settings.telescope_profiles[0].focal_length_millimeters = value;
        changed = true;
    }
    if let Some(value) = registry.number("science", "aperture") {
        settings.telescope_profiles[0].aperture_millimeters = value;
        changed = true;
    }
    if let Some(value) = registry.number("preview", "stfShadows") {
        settings.preview_tone.shadows = value;
        changed = true;
    }
    if let Some(value) = registry.number("preview", "stfMidtones") {
        settings.preview_tone.midtones = value;
        changed = true;
    }
    if let Some(value) = registry.number("preview", "stfHighlights") {
        settings.preview_tone.highlights = value;
        changed = true;
    }
    if let Some(value) = registry.bool_value("preview", "stfEnabled") {
        settings.preview_tone.stf_enabled = value;
        changed = true;
    }
    if let Some(value) = registry.integer("preview", "colorMap") {
        settings.preview_tone.color_mode = match value {
            1 => crate::display_tone::DisplayColorMode::SolarHAlpha,
            2 => crate::display_tone::DisplayColorMode::CalciumK,
            3 => crate::display_tone::DisplayColorMode::LunarWarm,
            4 => crate::display_tone::DisplayColorMode::Thermal,
            5 => crate::display_tone::DisplayColorMode::Inverted,
            6 => crate::display_tone::DisplayColorMode::NightVision,
            _ => crate::display_tone::DisplayColorMode::Natural,
        };
        changed = true;
    }
    if let Some(value) = registry.integer("previewStream", "port") {
        settings.preview_stream.port = value.clamp(1024, 65_535) as u16;
        changed = true;
    }
    if let Some(value) = registry.integer("previewStream", "fps") {
        settings.preview_stream.frames_per_second = value.clamp(1, 30) as f64;
        changed = true;
    }
    if let Some(value) = registry.integer("previewStream", "resolution") {
        settings.preview_stream.resolution = match value {
            0 => "source",
            1 => "640",
            3 => "1920",
            4 => "2560",
            5 => "3840",
            _ => "1280",
        }
        .to_owned();
        changed = true;
    }
    if let Some(value) = registry.bool_value("previewStream", "lan") {
        settings.preview_stream.allow_lan = value;
        changed = true;
    }
    if let Some(value) = registry.bool_value("previewStream/acme", "useTrusted") {
        settings.preview_stream.certificate_mode =
            if value { "managed" } else { "selfSigned" }.to_owned();
        settings.preview_stream.tls_enabled = value;
        changed = true;
    }
    if let Some(value) = registry.string("previewStream", "publicHost") {
        settings.preview_stream.acme_host = value;
        changed = true;
    }
    if let Some(value) = registry.integer("previewStream/acme", "validationPort") {
        settings.preview_stream.acme_validation_port = value.clamp(1024, 65_535) as u16;
        changed = true;
    }
    if let Some(value) = registry.bool_value("previewStream/acme", "autoRenew") {
        settings.preview_stream.acme_auto_renew = value;
        changed = true;
    }
    if let Some(value) = registry.bool_value("previewStream/acme", "termsConsent") {
        settings.preview_stream.acme_terms_accepted = value;
        changed = true;
    }
    changed
}

#[cfg(windows)]
struct LegacyQSettings {
    root: HKEY,
}

#[cfg(windows)]
impl LegacyQSettings {
    fn open() -> Option<Self> {
        let path = wide("Software\\PlanetCapture\\PlanetCapture");
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let mut root = ptr::null_mut();
            // SAFETY: The path is NUL-terminated and `root` is writable.
            if unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    path.as_ptr(),
                    0,
                    KEY_READ | view,
                    &mut root,
                )
            } == ERROR_SUCCESS
            {
                return Some(Self { root });
            }
        }
        None
    }

    fn raw(&self, group: &str, name: &str) -> Option<LegacyValue> {
        let mut key = ptr::null_mut();
        let group = wide(&group.replace('/', "\\"));
        // SAFETY: The group path and output pointer are valid.
        if unsafe { RegOpenKeyExW(self.root, group.as_ptr(), 0, KEY_READ, &mut key) }
            != ERROR_SUCCESS
        {
            return None;
        }
        let key = LegacyKey(key);
        let name = wide(name);
        let mut value_type: REG_VALUE_TYPE = 0;
        let mut bytes = 0_u32;
        // SAFETY: The key is open and size query pointers are valid.
        if unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                ptr::null(),
                &mut value_type,
                ptr::null_mut(),
                &mut bytes,
            )
        } != ERROR_SUCCESS
        {
            return None;
        }
        let mut data = vec![0_u8; bytes as usize];
        let mut actual = bytes;
        // SAFETY: The allocated byte buffer is writable for `actual` bytes.
        if unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                ptr::null(),
                &mut value_type,
                data.as_mut_ptr(),
                &mut actual,
            )
        } != ERROR_SUCCESS
        {
            return None;
        }
        data.truncate(actual as usize);
        Some(LegacyValue { value_type, data })
    }

    fn string(&self, group: &str, name: &str) -> Option<String> {
        self.raw(group, name)?.string()
    }

    fn integer(&self, group: &str, name: &str) -> Option<i64> {
        self.raw(group, name)?.integer()
    }

    fn number(&self, group: &str, name: &str) -> Option<f64> {
        self.raw(group, name)?.number()
    }

    fn bool_value(&self, group: &str, name: &str) -> Option<bool> {
        self.raw(group, name)?.boolean()
    }
}

#[cfg(windows)]
impl Drop for LegacyQSettings {
    fn drop(&mut self) {
        // SAFETY: This wrapper owns the opened root key.
        unsafe {
            RegCloseKey(self.root);
        }
    }
}

#[cfg(windows)]
struct LegacyKey(HKEY);

#[cfg(windows)]
impl Drop for LegacyKey {
    fn drop(&mut self) {
        // SAFETY: This wrapper owns the opened child key.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

#[cfg(windows)]
struct LegacyValue {
    value_type: REG_VALUE_TYPE,
    data: Vec<u8>,
}

#[cfg(windows)]
impl LegacyValue {
    fn string(&self) -> Option<String> {
        if matches!(self.value_type, REG_SZ | REG_EXPAND_SZ) {
            let words = self
                .data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|value| *value != 0)
                .collect::<Vec<_>>();
            return Some(OsString::from_wide(&words).to_string_lossy().into_owned());
        }
        if self.value_type == REG_BINARY {
            let value = String::from_utf8_lossy(&self.data)
                .trim_end_matches('\0')
                .to_owned();
            return (!value.is_empty()).then_some(value);
        }
        None
    }

    fn integer(&self) -> Option<i64> {
        match self.value_type {
            REG_DWORD if self.data.len() >= 4 => Some(i64::from(u32::from_le_bytes(
                self.data[..4].try_into().ok()?,
            ))),
            REG_QWORD if self.data.len() >= 8 => {
                i64::try_from(u64::from_le_bytes(self.data[..8].try_into().ok()?)).ok()
            }
            _ => self.string()?.parse().ok(),
        }
    }

    fn number(&self) -> Option<f64> {
        if self.value_type == REG_BINARY && self.data.len() == 8 {
            return Some(f64::from_le_bytes(self.data.as_slice().try_into().ok()?));
        }
        self.string()?.parse().ok()
    }

    fn boolean(&self) -> Option<bool> {
        if let Some(value) = self.integer() {
            return Some(value != 0);
        }
        match self.string()?.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Some(true),
            "false" | "no" | "off" | "0" => Some(false),
            _ => None,
        }
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    OsString::from(value).encode_wide().chain(Some(0)).collect()
}

pub fn default_settings_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("PlanetCapture")
        .join("Rust")
        .join("settings.json")
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("unable to read settings file {path}: {message}")]
    Read { path: PathBuf, message: String },
    #[error("unable to parse settings file {path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("unable to write settings file {path}: {message}")]
    Write { path: PathBuf, message: String },
    #[error("unable to serialize settings: {message}")]
    Serialize { message: String },
    #[error("settings schema {found} is newer than supported schema {supported}")]
    UnsupportedSchema { found: u32, supported: u32 },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_atomically() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.file_naming.root_directory = directory.path().join("captures");
        settings.file_naming.subfolder_pattern = "$$TARGETNAME$$".to_owned();
        settings.simulator.width = 320;
        settings.save(&path).unwrap();
        let loaded = AppSettings::load(&path).unwrap();
        assert_eq!(loaded.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(loaded.simulator.width, 320);
        assert_eq!(loaded.file_naming.subfolder_pattern, "$$TARGETNAME$$");
    }

    #[test]
    fn missing_settings_return_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let (settings, created) =
            AppSettings::load_or_default(directory.path().join("missing.json")).unwrap();
        assert!(created);
        assert_eq!(settings.schema_version, CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn older_settings_without_telescope_profiles_are_normalized() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("legacy.json");
        let mut value = serde_json::to_value(AppSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("telescope_profiles");
        value
            .as_object_mut()
            .unwrap()
            .remove("selected_telescope_id");
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let settings = AppSettings::load(&path).unwrap();
        assert_eq!(settings.telescope_profiles.len(), 1);
        assert_eq!(
            settings.selected_telescope_id,
            settings.telescope_profiles[0].id
        );
    }

    #[cfg(windows)]
    #[test]
    fn legacy_qsettings_value_decoder_handles_common_qt_types() {
        let text = "captures\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let string = LegacyValue {
            value_type: REG_SZ,
            data: text,
        };
        assert_eq!(string.string().as_deref(), Some("captures"));
        let integer = LegacyValue {
            value_type: REG_DWORD,
            data: 8767_u32.to_le_bytes().to_vec(),
        };
        assert_eq!(integer.integer(), Some(8767));
        let number = LegacyValue {
            value_type: REG_BINARY,
            data: 0.25_f64.to_le_bytes().to_vec(),
        };
        assert_eq!(number.number(), Some(0.25));
    }
}
