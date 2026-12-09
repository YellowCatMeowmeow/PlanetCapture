use crate::capture::CaptureLimits;
use chrono::{DateTime, Duration, Local, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputCaptureFormat {
    Ser,
    Fits,
    Avi,
}

impl OutputCaptureFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Ser => ".ser",
            Self::Fits => ".fits",
            Self::Avi => ".avi",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileNamingSettings {
    pub root_directory: PathBuf,
    pub subfolder_pattern: String,
    pub filename_pattern: String,
    pub output_format: OutputCaptureFormat,
    #[serde(default)]
    pub limits: CaptureLimits,
}

impl Default for FileNamingSettings {
    fn default() -> Self {
        Self {
            root_directory: default_capture_directory(),
            subfolder_pattern: "$$TARGETNAME$$/$$DATE$$".to_owned(),
            filename_pattern:
                "$$DATETIME$$_$$IMAGETYPE$$_$$FILTER$$_$$CAMERA$$_$$EXPOSUREMS$$ms_$$GAIN$$"
                    .to_owned(),
            output_format: OutputCaptureFormat::Ser,
            limits: CaptureLimits::default(),
        }
    }
}

impl FileNamingSettings {
    pub fn preview_path(&self, context: &NamingContext, local_time: DateTime<Local>) -> PathBuf {
        let subfolder = expand_capture_template(&self.subfolder_pattern, context, local_time, true);
        let filename = expand_capture_template(&self.filename_pattern, context, local_time, false);
        let filename = strip_capture_extension(&filename);
        let filename = if filename.is_empty() {
            "PlanetCapture".to_owned()
        } else {
            filename
        };
        let mut path = self.root_directory.clone();
        if !subfolder.is_empty() {
            path.push(subfolder);
        }
        path.push(format!("{filename}{}", self.output_format.extension()));
        path
    }

    pub fn planned_path(
        &self,
        context: &NamingContext,
        local_time: DateTime<Local>,
    ) -> Result<PlannedCapture, String> {
        let subfolder = expand_capture_template(&self.subfolder_pattern, context, local_time, true);
        let filename = expand_capture_template(&self.filename_pattern, context, local_time, false);
        let filename = strip_capture_extension(&filename);
        let filename = if filename.is_empty() {
            "PlanetCapture".to_owned()
        } else {
            filename
        };
        let relative = PathBuf::from(format!("{filename}{}", self.output_format.extension()));
        let mut directory = self.root_directory.clone();
        if !subfolder.is_empty() {
            directory.push(subfolder);
        }
        fs::create_dir_all(&directory)
            .map_err(|error| format!("unable to create capture directory: {error}"))?;
        let path = unique_capture_path(&directory, &relative, self.output_format);
        Ok(PlannedCapture {
            path,
            directory,
            relative_path: relative,
        })
    }
}

#[derive(Debug, Clone)]
pub struct PlannedCapture {
    pub path: PathBuf,
    pub directory: PathBuf,
    pub relative_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct NamingContext {
    pub application_start_date: String,
    pub target_name: String,
    pub image_type: String,
    pub filter_name: String,
    pub camera_name: String,
    pub telescope_name: String,
    pub app_version: String,
    pub binning: u32,
    pub exposure_microseconds: i64,
    pub gain: i64,
    pub target_fps: f64,
    pub pixel_format: String,
    pub roi_x: u32,
    pub roi_y: u32,
    pub roi_width: u32,
    pub roi_height: u32,
    pub frame_number: u64,
    pub lucky_run: u64,
    pub offset: Option<f64>,
    pub sensor_temperature: Option<f64>,
    pub temperature_setpoint: Option<f64>,
    pub usb_limit: Option<f64>,
    pub eccentricity: Option<f64>,
    pub fwhm: Option<f64>,
    pub hfr: Option<f64>,
    pub star_count: Option<u64>,
    pub focuser_position: Option<i64>,
    pub focuser_temperature: Option<f64>,
    pub peak_ra: Option<f64>,
    pub peak_dec: Option<f64>,
    pub rms: Option<f64>,
    pub peak_ra_arcseconds: Option<f64>,
    pub peak_dec_arcseconds: Option<f64>,
    pub rms_arcseconds: Option<f64>,
    pub rotator_angle: Option<f64>,
    pub sqm: Option<f64>,
}

impl Default for NamingContext {
    fn default() -> Self {
        Self {
            application_start_date: Local::now().format("%Y-%m-%d").to_string(),
            target_name: "未命名目标".to_owned(),
            image_type: "行星".to_owned(),
            filter_name: "当前滤镜".to_owned(),
            camera_name: "未连接相机".to_owned(),
            telescope_name: "NA".to_owned(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            binning: 1,
            exposure_microseconds: 10_000,
            gain: 0,
            target_fps: 30.0,
            pixel_format: "Mono8".to_owned(),
            roi_x: 0,
            roi_y: 0,
            roi_width: 640,
            roi_height: 480,
            frame_number: 1,
            lucky_run: 1,
            offset: None,
            sensor_temperature: None,
            temperature_setpoint: None,
            usb_limit: None,
            eccentricity: None,
            fwhm: None,
            hfr: None,
            star_count: None,
            focuser_position: None,
            focuser_temperature: None,
            peak_ra: None,
            peak_dec: None,
            rms: None,
            peak_ra_arcseconds: None,
            peak_dec_arcseconds: None,
            rms_arcseconds: None,
            rotator_angle: None,
            sqm: None,
        }
    }
}

pub fn expand_capture_template(
    pattern: &str,
    context: &NamingContext,
    local_time: DateTime<Local>,
    allow_subdirectories: bool,
) -> String {
    let utc = local_time.with_timezone(&Utc);
    let na = || "NA".to_owned();
    let replacements = [
        (
            "$$APPLICATIONSTARTDATE$$",
            context.application_start_date.clone(),
        ),
        (
            "$$DATEMINUS12$$",
            (local_time - Duration::hours(12))
                .format("%Y-%m-%d")
                .to_string(),
        ),
        (
            "$$DATETIME12$$",
            local_time.format("%Y-%m-%d_%I-%M-%S_%p").to_string(),
        ),
        (
            "$$DATETIME$$",
            local_time.format("%Y-%m-%d_%H-%M-%S").to_string(),
        ),
        ("$$DATEUTC$$", utc.format("%Y-%m-%d").to_string()),
        ("$$DATE$$", local_time.format("%Y-%m-%d").to_string()),
        ("$$TIMEUTC$$", utc.format("%H-%M-%S").to_string()),
        ("$$TIME$$", local_time.format("%H-%M-%S").to_string()),
        ("$$BINNING$$", context.binning.to_string()),
        ("$$CAMERA$$", safe_capture_name(&context.camera_name)),
        ("$$GAIN$$", context.gain.to_string()),
        (
            "$$OFFSET$$",
            optional_number(context.offset, 3).unwrap_or_else(na),
        ),
        ("$$READOUTMODE$$", safe_capture_name(&context.pixel_format)),
        (
            "$$SENSORTEMP$$",
            optional_number(context.sensor_temperature, 2).unwrap_or_else(na),
        ),
        (
            "$$TEMPERATURESETPOINT$$",
            optional_number(context.temperature_setpoint, 2).unwrap_or_else(na),
        ),
        (
            "$$USBLIMIT$$",
            optional_number(context.usb_limit, 2).unwrap_or_else(na),
        ),
        ("$$EXPOSUREUS$$", context.exposure_microseconds.to_string()),
        (
            "$$EXPOSUREMS$$",
            format_decimal(context.exposure_microseconds as f64 / 1_000.0, 3),
        ),
        ("$$FPS$$", format_decimal(context.target_fps, 2)),
        (
            "$$ECCENTRICITY$$",
            optional_number(context.eccentricity, 4).unwrap_or_else(na),
        ),
        (
            "$$FWHM$$",
            optional_number(context.fwhm, 2).unwrap_or_else(na),
        ),
        ("$$EXAMPLEPATTERN$$", "PlanetCapture".to_owned()),
        (
            "$$EXPOSURETIME$$",
            format_decimal(context.exposure_microseconds as f64 / 1_000_000.0, 6),
        ),
        ("$$FRAMENR$$", format!("{:04}", context.frame_number)),
        (
            "$$HFR$$",
            optional_number(context.hfr, 2).unwrap_or_else(na),
        ),
        ("$$IMAGETYPE$$", safe_capture_name(&context.image_type)),
        ("$$SEQUENCETITLE$$", safe_capture_name(&context.target_name)),
        (
            "$$STARCOUNT$$",
            context
                .star_count
                .map_or_else(na, |value| value.to_string()),
        ),
        ("$$TARGETNAME$$", safe_capture_name(&context.target_name)),
        ("$$PIXELFORMAT$$", safe_capture_name(&context.pixel_format)),
        ("$$ROIWIDTH$$", context.roi_width.to_string()),
        ("$$ROIHEIGHT$$", context.roi_height.to_string()),
        ("$$FILTER$$", safe_capture_name(&context.filter_name)),
        (
            "$$FOCUSERPOSITION$$",
            context
                .focuser_position
                .map_or_else(na, |value| value.to_string()),
        ),
        (
            "$$FOCUSERTEMP$$",
            optional_number(context.focuser_temperature, 2).unwrap_or_else(na),
        ),
        ("$$LUCKYRUN$$", context.lucky_run.to_string()),
        ("$$ROIX$$", context.roi_x.to_string()),
        ("$$ROIY$$", context.roi_y.to_string()),
        (
            "$$PEAKDEC$$",
            optional_number(context.peak_dec, 3).unwrap_or_else(na),
        ),
        (
            "$$PEAKDECARCSEC$$",
            optional_number(context.peak_dec_arcseconds, 3).unwrap_or_else(na),
        ),
        (
            "$$PEAKRA$$",
            optional_number(context.peak_ra, 3).unwrap_or_else(na),
        ),
        (
            "$$PEAKRAARCSEC$$",
            optional_number(context.peak_ra_arcseconds, 3).unwrap_or_else(na),
        ),
        (
            "$$RMS$$",
            optional_number(context.rms, 3).unwrap_or_else(na),
        ),
        (
            "$$RMSARCSEC$$",
            optional_number(context.rms_arcseconds, 3).unwrap_or_else(na),
        ),
        (
            "$$ROTATORANGLE$$",
            optional_number(context.rotator_angle, 3).unwrap_or_else(na),
        ),
        (
            "$$SQM$$",
            optional_number(context.sqm, 2).unwrap_or_else(na),
        ),
        ("$$TELESCOPE$$", safe_capture_name(&context.telescope_name)),
        ("$$APPVERSION$$", safe_capture_name(&context.app_version)),
    ];

    let mut expanded = pattern.to_owned();
    for (token, value) in replacements {
        expanded = expanded.replace(token, &value);
    }
    if allow_subdirectories {
        expanded = expanded.replace('\\', "/");
    } else {
        expanded = expanded.replace(['\\', '/'], "_");
    }

    let parts = expanded
        .split('/')
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .filter_map(sanitize_path_part)
        .collect::<Vec<_>>();
    let mut result = parts.join("/");
    if !allow_subdirectories {
        result = strip_capture_extension(&result);
        if result.is_empty() {
            result = "PlanetCapture".to_owned();
        }
    }
    result
}

pub fn safe_capture_name(value: &str) -> String {
    let mut result = String::new();
    let mut separator_pending = false;
    for character in value.trim().chars() {
        if character.is_alphanumeric() || character == '_' || character == '-' {
            if separator_pending && !result.is_empty() {
                result.push('_');
            }
            separator_pending = false;
            result.push(character);
        } else {
            separator_pending = true;
        }
    }
    result = result.trim_matches('_').to_owned();
    if result.is_empty() {
        "未命名目标".to_owned()
    } else {
        result
    }
}

fn sanitize_path_part(part: &str) -> Option<String> {
    let mut sanitized = String::new();
    let mut invalid_pending = false;
    for character in part.chars() {
        let invalid = matches!(
            character,
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\0'..='\u{1f}'
        );
        if invalid {
            invalid_pending = true;
        } else {
            if invalid_pending && !sanitized.is_empty() {
                sanitized.push('_');
            }
            invalid_pending = false;
            sanitized.push(character);
        }
    }
    let sanitized = sanitized.trim().trim_end_matches('.').trim();
    if sanitized.is_empty() {
        None
    } else {
        Some(sanitized.to_owned())
    }
}

fn strip_capture_extension(value: &str) -> String {
    let lower = value.to_lowercase();
    for extension in [".ser", ".fits", ".avi"] {
        if lower.ends_with(extension) {
            return value[..value.len() - extension.len()].to_owned();
        }
    }
    value.to_owned()
}

fn format_decimal(value: f64, precision: usize) -> String {
    let mut text = format!("{value:.precision$}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    text
}

fn optional_number(value: Option<f64>, precision: usize) -> Option<String> {
    value
        .filter(|number| number.is_finite())
        .map(|number| format_decimal(number, precision))
}

fn unique_capture_path(directory: &Path, relative: &Path, format: OutputCaptureFormat) -> PathBuf {
    let stem = relative
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("PlanetCapture");
    let extension = relative
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or(format.extension().trim_start_matches('.'));
    let mut candidate = directory.join(relative);
    let mut suffix = 2_u32;
    while candidate.exists()
        || (matches!(format, OutputCaptureFormat::Fits)
            && directory
                .join(format!("{stem}_000001.{extension}"))
                .exists())
    {
        candidate = directory.join(format!("{stem}_{suffix}.{extension}"));
        suffix += 1;
    }
    candidate
}

fn default_capture_directory() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|home| home.join("Videos"))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[derive(Debug, Clone, Copy)]
pub struct TokenInfo {
    pub category: &'static str,
    pub token: &'static str,
    pub description: &'static str,
}

pub const FILE_NAME_TOKENS: [TokenInfo; 48] = [
    TokenInfo {
        category: "时间",
        token: "$$APPLICATIONSTARTDATE$$",
        description: "软件本次启动日期，yyyy-MM-dd",
    },
    TokenInfo {
        category: "时间",
        token: "$$DATE$$",
        description: "本地日期，yyyy-MM-dd",
    },
    TokenInfo {
        category: "时间",
        token: "$$DATEMINUS12$$",
        description: "当前时间减去 12 小时后的日期",
    },
    TokenInfo {
        category: "时间",
        token: "$$DATETIME$$",
        description: "本地日期时间，yyyy-MM-dd_HH-mm-ss",
    },
    TokenInfo {
        category: "时间",
        token: "$$DATETIME12$$",
        description: "本地 12 小时制日期时间",
    },
    TokenInfo {
        category: "时间",
        token: "$$DATEUTC$$",
        description: "UTC 日期，yyyy-MM-dd",
    },
    TokenInfo {
        category: "时间",
        token: "$$TIME$$",
        description: "本地时间，HH-mm-ss",
    },
    TokenInfo {
        category: "时间",
        token: "$$TIMEUTC$$",
        description: "UTC 时间，HH-mm-ss",
    },
    TokenInfo {
        category: "相机",
        token: "$$BINNING$$",
        description: "像素合并值",
    },
    TokenInfo {
        category: "相机",
        token: "$$CAMERA$$",
        description: "当前相机名称",
    },
    TokenInfo {
        category: "相机",
        token: "$$GAIN$$",
        description: "相机增益",
    },
    TokenInfo {
        category: "相机",
        token: "$$OFFSET$$",
        description: "相机黑电平偏移；不可用时为 NA",
    },
    TokenInfo {
        category: "相机",
        token: "$$READOUTMODE$$",
        description: "相机读出模式",
    },
    TokenInfo {
        category: "相机",
        token: "$$SENSORTEMP$$",
        description: "传感器温度；不可用时为 NA",
    },
    TokenInfo {
        category: "相机",
        token: "$$TEMPERATURESETPOINT$$",
        description: "制冷目标温度；不可用时为 NA",
    },
    TokenInfo {
        category: "相机",
        token: "$$USBLIMIT$$",
        description: "USB 带宽限制；不可用时为 NA",
    },
    TokenInfo {
        category: "相机",
        token: "$$EXPOSUREUS$$",
        description: "曝光时间，微秒",
    },
    TokenInfo {
        category: "相机",
        token: "$$EXPOSUREMS$$",
        description: "曝光时间，毫秒",
    },
    TokenInfo {
        category: "相机",
        token: "$$FPS$$",
        description: "目标帧率",
    },
    TokenInfo {
        category: "Hocus Focus",
        token: "$$ECCENTRICITY$$",
        description: "星点偏心率；不可用时为 NA",
    },
    TokenInfo {
        category: "Hocus Focus",
        token: "$$FWHM$$",
        description: "半高全宽；不可用时为 NA",
    },
    TokenInfo {
        category: "Smart Filters",
        token: "$$EXAMPLEPATTERN$$",
        description: "文件名规则示例占位符",
    },
    TokenInfo {
        category: "图像",
        token: "$$EXPOSURETIME$$",
        description: "曝光时间，秒",
    },
    TokenInfo {
        category: "图像",
        token: "$$FRAMENR$$",
        description: "当前拍摄帧号，四位补零",
    },
    TokenInfo {
        category: "图像",
        token: "$$HFR$$",
        description: "半通量半径；不可用时为 NA",
    },
    TokenInfo {
        category: "图像",
        token: "$$IMAGETYPE$$",
        description: "当前目标类型",
    },
    TokenInfo {
        category: "图像",
        token: "$$SEQUENCETITLE$$",
        description: "当前序列或目标标题",
    },
    TokenInfo {
        category: "图像",
        token: "$$STARCOUNT$$",
        description: "检测星点数量；不可用时为 NA",
    },
    TokenInfo {
        category: "图像",
        token: "$$TARGETNAME$$",
        description: "当前拍摄目标名称",
    },
    TokenInfo {
        category: "图像",
        token: "$$PIXELFORMAT$$",
        description: "像素格式",
    },
    TokenInfo {
        category: "图像",
        token: "$$ROIWIDTH$$",
        description: "ROI 宽度",
    },
    TokenInfo {
        category: "图像",
        token: "$$ROIHEIGHT$$",
        description: "ROI 高度",
    },
    TokenInfo {
        category: "滤镜",
        token: "$$FILTER$$",
        description: "当前选择的滤镜名称",
    },
    TokenInfo {
        category: "电调",
        token: "$$FOCUSERPOSITION$$",
        description: "当前电调位置；不可用时为 NA",
    },
    TokenInfo {
        category: "电调",
        token: "$$FOCUSERTEMP$$",
        description: "当前电调温度；不可用时为 NA",
    },
    TokenInfo {
        category: "Lucky Imaging",
        token: "$$LUCKYRUN$$",
        description: "当前幸运成像/自动拍摄轮次",
    },
    TokenInfo {
        category: "Lucky Imaging",
        token: "$$ROIX$$",
        description: "ROI 左上角 X",
    },
    TokenInfo {
        category: "Lucky Imaging",
        token: "$$ROIY$$",
        description: "ROI 左上角 Y",
    },
    TokenInfo {
        category: "导星",
        token: "$$PEAKDEC$$",
        description: "DEC 峰值误差（像素）",
    },
    TokenInfo {
        category: "导星",
        token: "$$PEAKDECARCSEC$$",
        description: "DEC 峰值误差（角秒）",
    },
    TokenInfo {
        category: "导星",
        token: "$$PEAKRA$$",
        description: "RA 峰值误差（像素）",
    },
    TokenInfo {
        category: "导星",
        token: "$$PEAKRAARCSEC$$",
        description: "RA 峰值误差（角秒）",
    },
    TokenInfo {
        category: "导星",
        token: "$$RMS$$",
        description: "导星综合 RMS（像素）",
    },
    TokenInfo {
        category: "导星",
        token: "$$RMSARCSEC$$",
        description: "导星综合 RMS（角秒）",
    },
    TokenInfo {
        category: "旋转器",
        token: "$$ROTATORANGLE$$",
        description: "旋转器角度；不可用时为 NA",
    },
    TokenInfo {
        category: "气象",
        token: "$$SQM$$",
        description: "SQM 天空质量；不可用时为 NA",
    },
    TokenInfo {
        category: "望远镜",
        token: "$$TELESCOPE$$",
        description: "已连接望远镜/赤道仪名称",
    },
    TokenInfo {
        category: "软件",
        token: "$$APPVERSION$$",
        description: "PlanetCapture 版本",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn exposes_all_documented_tokens() {
        assert_eq!(FILE_NAME_TOKENS.len(), 48);
        let mut tokens = FILE_NAME_TOKENS
            .iter()
            .map(|token| token.token)
            .collect::<Vec<_>>();
        tokens.sort_unstable();
        tokens.dedup();
        assert_eq!(tokens.len(), 48);
    }

    #[test]
    fn expands_naming_templates_and_builds_a_safe_relative_path() {
        let settings = FileNamingSettings {
            root_directory: std::env::temp_dir().join("planetcapture-naming-test"),
            subfolder_pattern: "$$TARGETNAME$$/../$$DATE$$/$$FILTER$$".to_owned(),
            filename_pattern: "$$DATETIME$$_$$IMAGETYPE$$/$$CAMERA$$_$$EXPOSUREMS$$ms_$$GAIN$$.ser"
                .to_owned(),
            output_format: OutputCaptureFormat::Ser,
            limits: CaptureLimits::default(),
        };
        let context = NamingContext {
            target_name: "M 42/Orion".to_owned(),
            image_type: "行星".to_owned(),
            filter_name: "Hα".to_owned(),
            camera_name: "ASI 2600:MC".to_owned(),
            gain: 250,
            exposure_microseconds: 12_500,
            ..Default::default()
        };
        let time = Local
            .with_ymd_and_hms(2026, 12, 8, 19, 45, 12)
            .single()
            .unwrap();
        let planned = settings.planned_path(&context, time).unwrap();
        assert!(planned.path.starts_with(&settings.root_directory));
        assert_eq!(
            planned
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap(),
            "2026-12-08_19-45-12_行星_ASI_2600_MC_12.5ms_250.ser"
        );
        assert_eq!(
            planned
                .path
                .parent()
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str())
                .unwrap(),
            "Hα"
        );
        fs::remove_dir_all(&settings.root_directory).ok();
    }

    #[test]
    fn duplicate_names_are_suffixed_without_overwrite() {
        let directory = tempfile::tempdir().unwrap();
        let relative = PathBuf::from("capture.ser");
        fs::write(directory.path().join(&relative), []).unwrap();
        let path = unique_capture_path(directory.path(), &relative, OutputCaptureFormat::Ser);
        assert_eq!(
            path.file_name().and_then(|value| value.to_str()).unwrap(),
            "capture_2.ser"
        );
    }
}
