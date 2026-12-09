use crate::avi::AviWriter;
use crate::camera::{
    CameraCapabilities, CameraControlDescriptor, CameraControlValue, CameraDriverInfo,
    CameraSettings, CaptureStats, IntegerRange,
};
use crate::driver::{CameraDriver, CameraDriverStatistics, FrameSink};
use crate::fits::{FitsSequenceMetadata, FitsSequenceWriter};
use crate::frame::{Frame, FrameDescriptor, PixelFormat};
use crate::network_policy::{ReconnectPolicy, reconnect_delay};
use crate::raw_bayer_balance::{
    RawBayerBalance, apply_raw_bayer_balance, is_neutral_raw_bayer_balance,
    measure_raw_bayer_channels, recommend_raw_black_balance, recommend_raw_white_balance,
};
use crate::ser::{SerColorId, SerFormat, SerMetadata, SerWriter};
use crate::session::SessionManifest;
use crate::simulator::{SimulatorDriver, SimulatorSettings};
use crate::storage::inspect_capture_target;
use crate::summarize_capture_quality;
use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const SOURCE_QUEUE_CAPACITY: usize = 16;
const RECORDER_QUEUE_CAPACITY: usize = 120;
const MAX_PRE_RECORD_FRAMES: usize = RECORDER_QUEUE_CAPACITY - 1;
const TOUPTEK_RAW_WHITE_RED: i32 = 43;
const TOUPTEK_RAW_WHITE_GREEN: i32 = 44;
const TOUPTEK_RAW_WHITE_BLUE: i32 = 45;
const TOUPTEK_RAW_BLACK_RED: i32 = 46;
const TOUPTEK_RAW_BLACK_GREEN: i32 = 47;
const TOUPTEK_RAW_BLACK_BLUE: i32 = 48;
const TOUPTEK_RAW_AUTO_WHITE: i32 = 49;
const TOUPTEK_RAW_AUTO_BLACK: i32 = 50;

fn touptek_raw_balance_controls() -> Vec<CameraControlDescriptor> {
    let mut controls = Vec::with_capacity(8);
    for (id, key, name, description) in [
        (
            TOUPTEK_RAW_WHITE_RED,
            "raw_white_red",
            "RAW 白平衡·红",
            "Bayer 红像素软件增益，会改变保存的 RAW 样本",
        ),
        (
            TOUPTEK_RAW_WHITE_GREEN,
            "raw_white_green",
            "RAW 白平衡·绿",
            "Bayer 绿像素软件增益，会改变保存的 RAW 样本",
        ),
        (
            TOUPTEK_RAW_WHITE_BLUE,
            "raw_white_blue",
            "RAW 白平衡·蓝",
            "Bayer 蓝像素软件增益，会改变保存的 RAW 样本",
        ),
    ] {
        controls.push(CameraControlDescriptor {
            id,
            key: key.to_owned(),
            display_name: name.to_owned(),
            description: description.to_owned(),
            range: IntegerRange {
                minimum: 25,
                maximum: 400,
                step: 1,
                default_value: 100,
            },
            unit: "%".to_owned(),
            display_scale: 1.0,
            display_decimals: 0,
            automatic_supported: false,
            writable: true,
            visible_by_default: false,
            momentary: false,
        });
    }
    for (id, key, name) in [
        (TOUPTEK_RAW_BLACK_RED, "raw_black_red", "RAW 黑平衡·红"),
        (TOUPTEK_RAW_BLACK_GREEN, "raw_black_green", "RAW 黑平衡·绿"),
        (TOUPTEK_RAW_BLACK_BLUE, "raw_black_blue", "RAW 黑平衡·蓝"),
    ] {
        controls.push(CameraControlDescriptor {
            id,
            key: key.to_owned(),
            display_name: name.to_owned(),
            description: "Bayer 像素软件扣除量，16 位等效 DN；RAW8 实际扣除量为此值÷257".to_owned(),
            range: IntegerRange {
                minimum: 0,
                maximum: 65_535,
                step: 1,
                default_value: 0,
            },
            unit: "DN16".to_owned(),
            display_scale: 1.0,
            display_decimals: 0,
            automatic_supported: false,
            writable: true,
            visible_by_default: false,
            momentary: false,
        });
    }
    controls.push(CameraControlDescriptor {
        id: TOUPTEK_RAW_AUTO_WHITE,
        key: "raw_auto_white_once".to_owned(),
        display_name: "RAW 单次白平衡".to_owned(),
        description: "按当前 RAW 画面中间调估计 RGB 像素增益；会改变后续保存的 RAW 样本".to_owned(),
        range: IntegerRange {
            minimum: 0,
            maximum: 1,
            step: 1,
            default_value: 0,
        },
        unit: String::new(),
        display_scale: 1.0,
        display_decimals: 0,
        automatic_supported: false,
        writable: true,
        visible_by_default: true,
        momentary: true,
    });
    controls.push(CameraControlDescriptor {
        id: TOUPTEK_RAW_AUTO_BLACK,
        key: "raw_auto_black_once".to_owned(),
        display_name: "RAW 单次黑平衡".to_owned(),
        description: "遮光后按当前 RAW 暗场估计 RGB 像素扣除量；会改变后续保存的 RAW 样本"
            .to_owned(),
        range: IntegerRange {
            minimum: 0,
            maximum: 1,
            step: 1,
            default_value: 0,
        },
        unit: String::new(),
        display_scale: 1.0,
        display_decimals: 0,
        automatic_supported: false,
        writable: true,
        visible_by_default: true,
        momentary: true,
    });
    controls
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct CaptureLimits {
    #[serde(default)]
    pub maximum_duration_seconds: Option<f64>,
    #[serde(default)]
    pub maximum_frames: Option<u64>,
    #[serde(default)]
    pub maximum_bytes: Option<u64>,
}

impl CaptureLimits {
    pub fn validate(&self) -> Result<(), String> {
        if self
            .maximum_duration_seconds
            .is_some_and(|value| !value.is_finite() || value <= 0.0)
        {
            return Err("capture duration limit must be finite and positive".to_owned());
        }
        if self.maximum_frames == Some(0) {
            return Err("capture frame limit must be positive".to_owned());
        }
        if self.maximum_bytes == Some(0) {
            return Err("capture byte limit must be positive".to_owned());
        }
        Ok(())
    }

    fn duration_reached(&self, elapsed: Duration) -> bool {
        self.maximum_duration_seconds
            .is_some_and(|seconds| elapsed.as_secs_f64() >= seconds)
    }

    fn frame_limit_reached(&self, frames: u32) -> bool {
        self.maximum_frames
            .is_some_and(|limit| frames as u64 >= limit)
    }

    fn byte_limit_reached(&self, bytes: u64) -> bool {
        self.maximum_bytes.is_some_and(|limit| bytes >= limit)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordingStopReason {
    Manual,
    DurationLimit,
    FrameLimit,
    ByteLimit,
    InputClosed,
}

#[derive(Debug, Clone)]
pub struct RecordingSummary {
    pub path: std::path::PathBuf,
    pub manifest_path: Option<std::path::PathBuf>,
    pub frames_written: u32,
    pub frames_dropped: u64,
    pub stop_reason: RecordingStopReason,
    pub started_utc: String,
    pub ended_utc: String,
    pub markers: Vec<CaptureMarker>,
    pub quality_summary: CaptureQualityRecord,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureMarker {
    pub label: String,
    pub frame_index: u64,
    pub utc: String,
    pub relative_seconds: f64,
    pub quality_score: Option<f64>,
    pub saturated_fraction: Option<f64>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureQualityRecord {
    pub sample_count: u64,
    pub minimum: f64,
    pub mean: f64,
    pub median: f64,
    pub percentile90: f64,
    pub maximum: f64,
    pub standard_deviation: f64,
    pub trend_per_100_samples: f64,
    pub average_saturated_fraction: f64,
}

struct ActiveRecording {
    stop: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    join: JoinHandle<Result<RecordingSummary, String>>,
}

pub struct CaptureEngine {
    driver: Box<dyn CameraDriver>,
    latest: Arc<Mutex<Option<Arc<Frame>>>>,
    produced: Arc<AtomicU64>,
    recording_enabled: Arc<AtomicBool>,
    recorder_tx: crossbeam_channel::Sender<Arc<Frame>>,
    recorder_rx: crossbeam_channel::Receiver<Arc<Frame>>,
    recorder_dropped: Arc<AtomicU64>,
    recorder_depth: Arc<AtomicUsize>,
    recording_frames: Arc<AtomicU64>,
    source_tx: Option<FrameSink>,
    raw_bayer_balance: Arc<Mutex<RawBayerBalance>>,
    recording_markers: Arc<Mutex<Vec<CaptureMarker>>>,
    recording_quality: Arc<Mutex<Vec<(f64, f64)>>>,
    pre_record_seconds: Arc<AtomicU64>,
    pre_record_buffer: Arc<Mutex<VecDeque<Arc<Frame>>>>,
    active_recording: Option<ActiveRecording>,
    router_join: Option<JoinHandle<()>>,
    frames_per_second: f64,
    stream_requested: bool,
    reconnect_policy: ReconnectPolicy,
    reconnect_attempt: u32,
    next_reconnect_at: Instant,
    reconnect_count: u64,
    reconnect_message: String,
}

impl CaptureEngine {
    pub fn start(settings: SimulatorSettings) -> Result<Self, String> {
        let mut driver = SimulatorDriver::new(settings).map_err(|error| error.to_string())?;
        driver
            .connect("simulator:0")
            .map_err(|error| error.to_string())?;
        Self::from_driver(Box::new(driver))
    }

    pub fn from_driver(mut driver: Box<dyn CameraDriver>) -> Result<Self, String> {
        let settings = driver.settings();
        let latest = Arc::new(Mutex::new(None));
        let produced = Arc::new(AtomicU64::new(0));
        let recording_enabled = Arc::new(AtomicBool::new(false));
        let recorder_dropped = Arc::new(AtomicU64::new(0));
        let recorder_depth = Arc::new(AtomicUsize::new(0));
        let recording_frames = Arc::new(AtomicU64::new(0));
        let raw_bayer_balance = Arc::new(Mutex::new(RawBayerBalance::default()));
        let recording_markers = Arc::new(Mutex::new(Vec::new()));
        let recording_quality = Arc::new(Mutex::new(Vec::new()));
        let pre_record_seconds = Arc::new(AtomicU64::new(0));
        let pre_record_buffer = Arc::new(Mutex::new(VecDeque::new()));
        let (source_tx, source_rx) = crossbeam_channel::bounded(SOURCE_QUEUE_CAPACITY);
        let (recorder_tx, recorder_rx) = crossbeam_channel::bounded(RECORDER_QUEUE_CAPACITY);
        driver
            .start_streaming(FrameSink::clone(&source_tx))
            .map_err(|error| error.to_string())?;

        let router_latest = Arc::clone(&latest);
        let router_produced = Arc::clone(&produced);
        let router_enabled = Arc::clone(&recording_enabled);
        let router_dropped = Arc::clone(&recorder_dropped);
        let router_depth = Arc::clone(&recorder_depth);
        let router_balance = Arc::clone(&raw_bayer_balance);
        let router_pre_record_seconds = Arc::clone(&pre_record_seconds);
        let router_pre_record_buffer = Arc::clone(&pre_record_buffer);
        let router_tx = recorder_tx.clone();
        let router_join = thread::Builder::new()
            .name("planetcapture-frame-router".to_owned())
            .spawn(move || {
                route_frames(
                    source_rx,
                    router_latest,
                    router_produced,
                    router_enabled,
                    router_tx,
                    router_dropped,
                    router_depth,
                    router_balance,
                    router_pre_record_seconds,
                    router_pre_record_buffer,
                    settings.requested_frames_per_second,
                );
            })
            .map_err(|error| format!("failed to start frame router: {error}"))?;

        Ok(Self {
            driver,
            latest,
            produced,
            recording_enabled,
            recorder_tx,
            recorder_rx,
            recorder_dropped,
            recorder_depth,
            recording_frames,
            source_tx: Some(source_tx),
            raw_bayer_balance,
            recording_markers,
            recording_quality,
            pre_record_seconds,
            pre_record_buffer,
            active_recording: None,
            router_join: Some(router_join),
            frames_per_second: settings.requested_frames_per_second,
            stream_requested: true,
            reconnect_policy: ReconnectPolicy::default(),
            reconnect_attempt: 0,
            next_reconnect_at: Instant::now(),
            reconnect_count: 0,
            reconnect_message: "流运行中".to_owned(),
        })
    }

    pub fn driver_info(&self) -> CameraDriverInfo {
        self.driver.info()
    }

    pub fn latest_frame(&self) -> Option<Arc<Frame>> {
        self.latest
            .lock()
            .expect("latest-frame mutex poisoned")
            .clone()
    }

    pub fn stats(&self) -> CaptureStats {
        let driver = self.driver.statistics();
        CaptureStats {
            produced_frames: self.produced.load(Ordering::Relaxed),
            recorder_dropped_frames: self.recorder_dropped.load(Ordering::Relaxed),
            recorder_queue_depth: self.recorder_depth.load(Ordering::Relaxed),
            driver_dropped_frames: driver.frames_dropped_by_driver,
            sdk_dropped_frames: driver.frames_dropped_by_sdk,
        }
    }

    pub fn driver_statistics(&self) -> CameraDriverStatistics {
        self.driver.statistics()
    }

    pub fn maintain_stream(&mut self) -> Result<Option<String>, String> {
        if !self.stream_requested {
            return Ok(None);
        }
        if self.driver.is_streaming() {
            if self.reconnect_attempt > 0 {
                self.reconnect_attempt = 0;
                self.next_reconnect_at = Instant::now();
                self.reconnect_message = "相机取流中断后已恢复".to_owned();
                return Ok(Some(self.reconnect_message.clone()));
            }
            return Ok(None);
        }
        let now = Instant::now();
        if now < self.next_reconnect_at {
            return Ok(None);
        }
        if self.reconnect_attempt >= self.reconnect_policy.maximum_attempts {
            self.stream_requested = false;
            return Err(format!(
                "相机自动恢复已达到 {} 次上限：{}",
                self.reconnect_policy.maximum_attempts, self.reconnect_message
            ));
        }
        self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
        let camera_id = self.driver.info().id;
        let requested = self.driver.settings();
        self.driver.disconnect();
        let result = (|| -> Result<(), String> {
            self.driver
                .connect(&camera_id)
                .map_err(|error| error.to_string())?;
            let accepted = self
                .driver
                .apply_settings(&requested)
                .map_err(|error| error.to_string())?;
            let sink = self
                .source_tx
                .as_ref()
                .ok_or_else(|| "camera source channel is closed".to_owned())?;
            self.driver
                .start_streaming(FrameSink::clone(sink))
                .map_err(|error| error.to_string())?;
            self.frames_per_second = accepted.requested_frames_per_second;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.reconnect_count = self.reconnect_count.saturating_add(1);
                self.reconnect_message =
                    format!("相机已自动恢复，累计重连 {} 次", self.reconnect_count);
                self.next_reconnect_at = Instant::now();
                Ok(Some(self.reconnect_message.clone()))
            }
            Err(error) => {
                self.reconnect_message =
                    format!("自动恢复第 {} 次失败：{error}", self.reconnect_attempt);
                let delay = reconnect_delay(
                    &self.reconnect_policy,
                    self.reconnect_attempt.saturating_sub(1),
                    0.5,
                )
                .unwrap_or(Duration::from_secs(1));
                self.next_reconnect_at = Instant::now() + delay;
                Err(self.reconnect_message.clone())
            }
        }
    }

    pub fn reconnect_diagnostics(&self) -> serde_json::Value {
        serde_json::json!({
            "requested": self.stream_requested,
            "attempt": self.reconnect_attempt,
            "maximumAttempts": self.reconnect_policy.maximum_attempts,
            "nextAttemptInMs": self.next_reconnect_at.saturating_duration_since(Instant::now()).as_millis() as u64,
            "completedReconnects": self.reconnect_count,
            "message": self.reconnect_message
        })
    }

    pub fn set_reconnect_policy(&mut self, policy: ReconnectPolicy) {
        self.reconnect_policy = policy;
        self.reconnect_attempt = 0;
        self.next_reconnect_at = Instant::now();
    }

    pub fn capabilities(&self) -> CameraCapabilities {
        self.driver.capabilities()
    }

    pub fn camera_settings(&self) -> CameraSettings {
        self.driver.settings()
    }

    pub fn camera_controls(&self) -> Vec<CameraControlDescriptor> {
        let mut controls = self.driver.camera_controls();
        if self.driver.info().driver_name.contains("ToupTek")
            && self
                .capabilities()
                .pixel_formats
                .iter()
                .any(|format| matches!(format, PixelFormat::Raw8 | PixelFormat::Raw16))
        {
            controls.extend(touptek_raw_balance_controls());
        }
        controls
    }

    pub fn camera_control(&self, id: i32) -> Result<CameraControlValue, String> {
        if self.driver.info().driver_name.contains("ToupTek")
            && (TOUPTEK_RAW_WHITE_RED..=TOUPTEK_RAW_AUTO_BLACK).contains(&id)
        {
            let balance = self.raw_bayer_balance();
            let value = match id {
                TOUPTEK_RAW_WHITE_RED..=TOUPTEK_RAW_WHITE_BLUE => {
                    balance.white_percent[(id - TOUPTEK_RAW_WHITE_RED) as usize] as i64
                }
                TOUPTEK_RAW_BLACK_RED..=TOUPTEK_RAW_BLACK_BLUE => {
                    balance.black_digital_numbers[(id - TOUPTEK_RAW_BLACK_RED) as usize] as i64
                }
                TOUPTEK_RAW_AUTO_WHITE | TOUPTEK_RAW_AUTO_BLACK => 0,
                _ => unreachable!(),
            };
            return Ok(CameraControlValue {
                id,
                value,
                automatic: false,
            });
        }
        self.driver
            .camera_control(id)
            .map_err(|error| error.to_string())
    }

    pub fn set_camera_control(
        &mut self,
        id: i32,
        value: i64,
        automatic: bool,
    ) -> Result<CameraControlValue, String> {
        if self.driver.info().driver_name.contains("ToupTek")
            && (TOUPTEK_RAW_WHITE_RED..=TOUPTEK_RAW_AUTO_BLACK).contains(&id)
        {
            let control = touptek_raw_balance_controls()
                .into_iter()
                .find(|control| control.id == id)
                .ok_or_else(|| format!("unknown ToupTek RAW balance control {id}"))?;
            if !control.writable {
                return Err("ToupTek RAW balance control is read-only".to_owned());
            }
            let accepted = control.range.clamp(value);
            let mut balance = self.raw_bayer_balance();
            let result = match id {
                TOUPTEK_RAW_WHITE_RED..=TOUPTEK_RAW_WHITE_BLUE => {
                    balance.white_percent[(id - TOUPTEK_RAW_WHITE_RED) as usize] = accepted as i32;
                    accepted
                }
                TOUPTEK_RAW_BLACK_RED..=TOUPTEK_RAW_BLACK_BLUE => {
                    balance.black_digital_numbers[(id - TOUPTEK_RAW_BLACK_RED) as usize] =
                        accepted as i32;
                    accepted
                }
                TOUPTEK_RAW_AUTO_WHITE | TOUPTEK_RAW_AUTO_BLACK => {
                    if !self.driver.is_streaming() {
                        return Err(
                            "start RAW preview and wait for a camera frame before RAW balance"
                                .to_owned(),
                        );
                    }
                    if !matches!(
                        self.camera_settings().pixel_format,
                        PixelFormat::Raw8 | PixelFormat::Raw16
                    ) {
                        return Err("RAW balance is available only in RAW8/RAW16 mode".to_owned());
                    }
                    let frame = self.latest_frame().ok_or_else(|| {
                        "wait for a RAW camera frame before RAW balance".to_owned()
                    })?;
                    let statistics = measure_raw_bayer_channels(&frame).ok_or_else(|| {
                        "the current RAW frame is not valid Bayer data".to_owned()
                    })?;
                    let recommended = if id == TOUPTEK_RAW_AUTO_WHITE {
                        recommend_raw_white_balance(&statistics, balance)
                    } else {
                        recommend_raw_black_balance(&statistics, balance)
                    }
                    .ok_or({
                        if id == TOUPTEK_RAW_AUTO_WHITE {
                            "RAW white balance needs an illuminated, unsaturated midtone field"
                        } else {
                            "cover the sensor before RAW black balance; the current field is too bright"
                        }
                    })?;
                    balance = recommended;
                    0
                }
                _ => unreachable!(),
            };
            self.set_raw_bayer_balance(balance);
            return Ok(CameraControlValue {
                id,
                value: result,
                automatic: false,
            });
        }
        self.driver
            .set_camera_control(id, value, automatic)
            .map_err(|error| error.to_string())
    }

    pub fn apply_camera_settings(&mut self, settings: &CameraSettings) -> Result<(), String> {
        if self.is_recording() {
            return Err("camera settings cannot change during recording".to_owned());
        }
        let was_streaming = self.driver.is_streaming();
        if was_streaming {
            self.driver.stop_streaming();
        }
        match self.driver.apply_settings(settings) {
            Ok(accepted) => {
                self.frames_per_second = accepted.requested_frames_per_second;
                if was_streaming {
                    let source = self
                        .source_tx
                        .as_ref()
                        .ok_or_else(|| "camera source channel is closed".to_owned())?;
                    self.driver
                        .start_streaming(FrameSink::clone(source))
                        .map_err(|error| format!("unable to restart camera stream: {error}"))?;
                }
                Ok(())
            }
            Err(error) => {
                if was_streaming {
                    let source = self
                        .source_tx
                        .as_ref()
                        .ok_or_else(|| "camera source channel is closed".to_owned())?;
                    self.driver
                        .start_streaming(FrameSink::clone(source))
                        .map_err(|restart| {
                            format!(
                                "unable to apply camera settings: {error}; stream restart failed: {restart}"
                            )
                        })?;
                }
                Err(error.to_string())
            }
        }
    }

    pub fn set_raw_bayer_balance(&self, balance: RawBayerBalance) {
        *self
            .raw_bayer_balance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = balance;
    }

    pub fn raw_bayer_balance(&self) -> RawBayerBalance {
        *self
            .raw_bayer_balance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn is_recording(&self) -> bool {
        self.active_recording
            .as_ref()
            .is_some_and(|recording| !recording.finished.load(Ordering::Acquire))
    }

    pub fn recording_is_finishing(&self) -> bool {
        self.active_recording.is_some() && !self.is_recording()
    }

    pub fn start_recording(
        &mut self,
        path: impl AsRef<Path>,
        metadata: SerMetadata,
    ) -> Result<(), String> {
        self.start_recording_with_limits(path, metadata, CaptureLimits::default())
    }

    pub fn start_recording_with_limits(
        &mut self,
        path: impl AsRef<Path>,
        metadata: SerMetadata,
        limits: CaptureLimits,
    ) -> Result<(), String> {
        if self.active_recording.is_some() {
            return Err("a recording is already active".to_owned());
        }
        limits.validate()?;
        let path = path.as_ref().to_path_buf();
        let frame = self
            .latest_frame()
            .ok_or_else(|| "camera has not produced a frame yet".to_owned())?;
        let descriptor = frame.descriptor.clone();
        let bytes_per_frame = frame.data.len() as u64;
        let requested_seconds = limits
            .maximum_frames
            .map(|frames| frames as f64 / self.frames_per_second)
            .into_iter()
            .chain(limits.maximum_duration_seconds)
            .fold(60.0_f64, f64::min);
        let preflight = inspect_capture_target(
            &path,
            (bytes_per_frame as f64 * self.frames_per_second).ceil() as u64,
            512 * 1024 * 1024,
            requested_seconds,
        );
        if !preflight.ready {
            return Err(format!(
                "{} (available {}, required {})",
                preflight.message, preflight.available_bytes, preflight.required_bytes
            ));
        }

        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker_finished = Arc::clone(&finished);
        let worker_enabled = Arc::clone(&self.recording_enabled);
        let worker_dropped = Arc::clone(&self.recorder_dropped);
        let worker_recording_frames = Arc::clone(&self.recording_frames);
        let worker_rx = self.recorder_rx.clone();
        let worker_path = path.clone();
        let frames_per_second = self.frames_per_second;
        worker_dropped.store(0, Ordering::Relaxed);
        worker_recording_frames.store(0, Ordering::Relaxed);
        self.recording_markers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let worker_markers = Arc::clone(&self.recording_markers);
        self.recording_quality
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let worker_quality = Arc::clone(&self.recording_quality);
        let join = thread::Builder::new()
            .name("planetcapture-capture-writer".to_owned())
            .spawn(move || {
                let result = run_writer(
                    worker_path,
                    descriptor,
                    metadata,
                    frames_per_second,
                    limits,
                    ready_tx,
                    worker_stop,
                    worker_enabled,
                    worker_dropped,
                    worker_recording_frames,
                    worker_markers,
                    worker_quality,
                    worker_rx,
                );
                worker_finished.store(true, Ordering::Release);
                result
            })
            .map_err(|error| format!("failed to start capture writer: {error}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => {}
            Ok(Err(message)) => {
                let _ = join.join();
                return Err(message);
            }
            Err(error) => {
                stop.store(true, Ordering::Release);
                let _ = join.join();
                return Err(format!("capture writer did not become ready: {error}"));
            }
        }
        let buffered = self
            .pre_record_buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
            .collect::<Vec<_>>();
        for frame in buffered {
            self.recorder_tx
                .send(frame)
                .map_err(|_| "capture recorder is unavailable".to_owned())?;
        }
        self.recording_enabled.store(true, Ordering::Release);
        self.active_recording = Some(ActiveRecording {
            stop,
            finished,
            join,
        });
        Ok(())
    }

    pub fn poll_recording_completion(&mut self) -> Option<Result<RecordingSummary, String>> {
        let recording = self.active_recording.as_ref()?;
        if !recording.finished.load(Ordering::Acquire) {
            return None;
        }
        let recording = self.active_recording.take()?;
        self.recording_enabled.store(false, Ordering::Release);
        let joined = recording
            .join
            .join()
            .map_err(|_| "capture writer thread panicked".to_owned());
        Some(joined.and_then(|result| result))
    }

    pub fn stop_recording(&mut self) -> Result<RecordingSummary, String> {
        let Some(recording) = self.active_recording.take() else {
            return Err("no recording is active".to_owned());
        };
        self.recording_enabled.store(false, Ordering::Release);
        recording.stop.store(true, Ordering::Release);
        recording.join.thread().unpark();
        recording
            .join
            .join()
            .map_err(|_| "capture writer thread panicked".to_owned())?
    }

    pub fn current_recording_frames(&self) -> u64 {
        self.recording_frames.load(Ordering::Relaxed)
    }

    pub fn add_recording_marker(&self, label: impl Into<String>) -> Result<(), String> {
        if !self.is_recording() {
            return Err("no recording is active".to_owned());
        }
        let frame_index = self.recording_frames.load(Ordering::Relaxed);
        self.recording_markers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(CaptureMarker {
                label: label.into(),
                frame_index,
                utc: Utc::now().to_rfc3339(),
                relative_seconds: 0.0,
                quality_score: None,
                saturated_fraction: None,
            });
        Ok(())
    }

    pub fn record_quality_sample(&self, quality: f64, saturated_fraction: f64) {
        self.recording_quality
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((quality, saturated_fraction));
    }

    pub fn set_pre_record_seconds(&self, seconds: f64) {
        let milliseconds = if seconds.is_finite() && seconds > 0.0 {
            (seconds * 1000.0).round().clamp(0.0, 3_600_000.0) as u64
        } else {
            0
        };
        self.pre_record_seconds
            .store(milliseconds, Ordering::Relaxed);
    }

    pub fn pre_record_seconds(&self) -> f64 {
        self.pre_record_seconds.load(Ordering::Relaxed) as f64 / 1000.0
    }
}

impl Drop for CaptureEngine {
    fn drop(&mut self) {
        if self.active_recording.is_some() {
            let _ = self.stop_recording();
        }
        self.recording_enabled.store(false, Ordering::Release);
        self.driver.stop_streaming();
        self.source_tx.take();
        drop(self.recorder_tx.clone());
        if let Some(join) = self.router_join.take() {
            let _ = join.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn route_frames(
    source: crossbeam_channel::Receiver<Arc<Frame>>,
    latest: Arc<Mutex<Option<Arc<Frame>>>>,
    produced: Arc<AtomicU64>,
    recording_enabled: Arc<AtomicBool>,
    recorder: crossbeam_channel::Sender<Arc<Frame>>,
    dropped: Arc<AtomicU64>,
    depth: Arc<AtomicUsize>,
    balance: Arc<Mutex<RawBayerBalance>>,
    pre_record_seconds: Arc<AtomicU64>,
    pre_record_buffer: Arc<Mutex<VecDeque<Arc<Frame>>>>,
    frames_per_second: f64,
) {
    while let Ok(frame) = source.recv() {
        let frame = if matches!(
            frame.descriptor.pixel_format,
            PixelFormat::Raw8 | PixelFormat::Raw16
        ) {
            let balance = *balance
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if is_neutral_raw_bayer_balance(&balance) {
                frame
            } else {
                apply_raw_bayer_balance(&frame, &balance)
                    .map(Arc::new)
                    .unwrap_or(frame)
            }
        } else {
            frame
        };
        let pre_record_frames = (pre_record_seconds.load(Ordering::Relaxed) as f64 / 1000.0
            * frames_per_second.max(0.1))
        .round() as usize;
        if pre_record_frames > 0 && !recording_enabled.load(Ordering::Acquire) {
            let mut buffer = pre_record_buffer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            buffer.push_back(Arc::clone(&frame));
            while buffer.len() > pre_record_frames.min(MAX_PRE_RECORD_FRAMES) {
                buffer.pop_front();
            }
        }
        *latest.lock().expect("latest-frame mutex poisoned") = Some(Arc::clone(&frame));
        produced.fetch_add(1, Ordering::Relaxed);
        if recording_enabled.load(Ordering::Acquire) {
            depth.store(recorder.len(), Ordering::Relaxed);
            if recorder.try_send(frame).is_err() {
                dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_writer(
    path: std::path::PathBuf,
    descriptor: FrameDescriptor,
    metadata: SerMetadata,
    frames_per_second: f64,
    limits: CaptureLimits,
    ready_tx: mpsc::SyncSender<Result<(), String>>,
    stop: Arc<AtomicBool>,
    recording_enabled: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    recording_frames: Arc<AtomicU64>,
    markers: Arc<Mutex<Vec<CaptureMarker>>>,
    quality: Arc<Mutex<Vec<(f64, f64)>>>,
    receiver: crossbeam_channel::Receiver<Arc<Frame>>,
) -> Result<RecordingSummary, String> {
    let mut writer = match FrameWriter::open(&path, &descriptor, frames_per_second, &metadata) {
        Ok(writer) => {
            let _ = ready_tx.send(Ok(()));
            writer
        }
        Err(message) => {
            let _ = ready_tx.send(Err(message.clone()));
            return Err(message);
        }
    };
    let started = Instant::now();
    let started_utc = Utc::now();
    let mut bytes_written = 0_u64;
    let mut first_frame_utc = None;
    let stop_reason = loop {
        if stop.load(Ordering::Acquire) && receiver.is_empty() {
            break RecordingStopReason::Manual;
        }
        if limits.duration_reached(started.elapsed()) {
            break RecordingStopReason::DurationLimit;
        }
        match receiver.recv_timeout(Duration::from_millis(10)) {
            Ok(frame) => {
                first_frame_utc.get_or_insert(frame.descriptor.utc_received_at);
                let timestamp = system_time_to_ser_ticks(frame.descriptor.utc_received_at);
                writer
                    .append_frame(&frame, timestamp)
                    .map_err(|error| format!("unable to write capture frame: {error}"))?;
                recording_frames.fetch_add(1, Ordering::Relaxed);
                bytes_written = bytes_written.saturating_add(frame.data.len() as u64);
                if limits.frame_limit_reached(writer.frame_count()) {
                    break RecordingStopReason::FrameLimit;
                }
                if limits.byte_limit_reached(bytes_written) {
                    break RecordingStopReason::ByteLimit;
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                break RecordingStopReason::InputClosed;
            }
        }
    };
    recording_enabled.store(false, Ordering::Release);
    let ended_utc = Utc::now();
    let frames = writer.frame_count();
    writer
        .close()
        .map_err(|error| format!("unable to finalize capture output: {error}"))?;
    let quality_samples = quality
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let quality_values = quality_samples
        .iter()
        .map(|sample| sample.0)
        .collect::<Vec<_>>();
    let saturation_values = quality_samples
        .iter()
        .map(|sample| sample.1)
        .collect::<Vec<_>>();
    let quality = summarize_capture_quality(&quality_values, &saturation_values);
    let mut markers = markers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    for marker in &mut markers {
        marker.relative_seconds = chrono::DateTime::parse_from_rfc3339(&marker.utc)
            .map(|time| {
                (time.with_timezone(&Utc) - started_utc)
                    .num_milliseconds()
                    .max(0) as f64
                    / 1000.0
            })
            .unwrap_or_default();
    }
    let mut summary = RecordingSummary {
        path,
        manifest_path: None,
        frames_written: frames,
        frames_dropped: dropped.load(Ordering::Relaxed),
        stop_reason,
        started_utc: first_frame_utc
            .map(chrono::DateTime::<Utc>::from)
            .unwrap_or(started_utc)
            .to_rfc3339(),
        ended_utc: ended_utc.to_rfc3339(),
        markers,
        quality_summary: CaptureQualityRecord {
            sample_count: quality.sample_count,
            minimum: quality.minimum,
            mean: quality.mean,
            median: quality.median,
            percentile90: quality.percentile90,
            maximum: quality.maximum,
            standard_deviation: quality.standard_deviation,
            trend_per_100_samples: quality.trend_per_100_samples,
            average_saturated_fraction: quality.average_saturated_fraction,
        },
    };
    let manifest = SessionManifest::completed(
        &summary.path,
        &descriptor,
        &metadata,
        frames_per_second,
        limits,
        &summary,
    );
    summary.manifest_path = Some(
        manifest
            .write_sidecar(&summary.path)
            .map_err(|error| format!("unable to write session manifest: {error}"))?,
    );
    Ok(summary)
}

enum FrameWriter {
    Ser(SerWriter),
    Fits(FitsSequenceWriter),
    Avi(AviWriter),
}

impl FrameWriter {
    fn open(
        path: &Path,
        descriptor: &FrameDescriptor,
        frames_per_second: f64,
        metadata: &SerMetadata,
    ) -> Result<Self, String> {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "ser" => SerWriter::open(path, ser_format(descriptor), metadata.clone())
                .map(Self::Ser)
                .map_err(|error| format!("unable to open SER output: {error}")),
            "fits" => FitsSequenceWriter::open(
                path,
                descriptor.width,
                descriptor.height,
                descriptor.pixel_format,
                FitsSequenceMetadata {
                    observer: metadata.observer.clone(),
                    instrument: metadata.instrument.clone(),
                    telescope: metadata.telescope.clone(),
                },
            )
            .map(Self::Fits)
            .map_err(|error| format!("unable to open FITS sequence: {error}")),
            "avi" => AviWriter::open(
                path,
                descriptor.width,
                descriptor.height,
                descriptor.pixel_format,
                frames_per_second,
            )
            .map(Self::Avi)
            .map_err(|error| format!("unable to open AVI output: {error}")),
            _ => Err(format!(
                "unsupported capture output extension: {}",
                path.display()
            )),
        }
    }

    fn append_frame(&mut self, frame: &Frame, timestamp: u64) -> Result<(), String> {
        match self {
            Self::Ser(writer) => writer
                .append_frame(&frame.data, timestamp)
                .map_err(|error| error.to_string()),
            Self::Fits(writer) => writer
                .append_frame(&frame.data, frame.descriptor.utc_received_at)
                .map_err(|error| error.to_string()),
            Self::Avi(writer) => writer
                .append_frame(&frame.data)
                .map_err(|error| error.to_string()),
        }
    }

    fn frame_count(&self) -> u32 {
        match self {
            Self::Ser(writer) => writer.frame_count(),
            Self::Fits(writer) => writer.frame_count(),
            Self::Avi(writer) => writer.frame_count(),
        }
    }

    fn close(&mut self) -> Result<(), String> {
        match self {
            Self::Ser(writer) => writer.close().map_err(|error| error.to_string()),
            Self::Fits(writer) => {
                writer.close();
                Ok(())
            }
            Self::Avi(writer) => writer.close().map_err(|error| error.to_string()),
        }
    }
}

fn ser_format(descriptor: &FrameDescriptor) -> SerFormat {
    let (pixel_depth_per_plane, color_id) = match descriptor.pixel_format {
        PixelFormat::Mono8 | PixelFormat::Raw8 => (8, SerColorId::Mono),
        PixelFormat::Mono16 | PixelFormat::Raw16 => (16, SerColorId::Mono),
        PixelFormat::Rgb24 => (8, SerColorId::Rgb),
        PixelFormat::Bgr24 => (8, SerColorId::Bgr),
    };
    SerFormat {
        width: descriptor.width,
        height: descriptor.height,
        pixel_depth_per_plane,
        color_id,
        little_endian_pixels: true,
    }
}

pub fn recording_ticks_now() -> u64 {
    system_time_to_ser_ticks(SystemTime::now())
}

pub fn recording_start_time_ticks() -> (u64, u64) {
    const DOTNET_EPOCH_TICKS: u64 = 621_355_968_000_000_000;
    let local = Local::now();
    let utc = Utc::now();
    let local_seconds = local.timestamp() + local.offset().local_minus_utc() as i64;
    let local_ticks =
        DOTNET_EPOCH_TICKS.saturating_add((local_seconds.max(0) as u64).saturating_mul(10_000_000));
    let utc_ticks = DOTNET_EPOCH_TICKS
        .saturating_add((utc.timestamp().max(0) as u64).saturating_mul(10_000_000));
    (local_ticks, utc_ticks)
}

pub fn system_time_to_ser_ticks(time: SystemTime) -> u64 {
    const DOTNET_EPOCH_TICKS: u64 = 621_355_968_000_000_000;
    let since_unix = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    DOTNET_EPOCH_TICKS.saturating_add(since_unix.as_nanos() as u64 / 100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::CameraDriverError;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::time::Instant;

    struct ReconnectProbeDriver {
        connected: bool,
        streaming: Arc<AtomicBool>,
        connects: Arc<AtomicU64>,
        settings: CameraSettings,
    }

    impl CameraDriver for ReconnectProbeDriver {
        fn info(&self) -> CameraDriverInfo {
            CameraDriverInfo {
                id: "probe:0".to_owned(),
                display_name: "Reconnect probe".to_owned(),
                driver_name: "test".to_owned(),
            }
        }

        fn enumerate(&self) -> Vec<CameraDriverInfo> {
            vec![self.info()]
        }

        fn connect(&mut self, camera_id: &str) -> Result<(), CameraDriverError> {
            if camera_id != "probe:0" {
                return Err(CameraDriverError("wrong camera".to_owned()));
            }
            self.connects.fetch_add(1, Ordering::Relaxed);
            self.connected = true;
            Ok(())
        }

        fn disconnect(&mut self) {
            self.connected = false;
            self.streaming.store(false, Ordering::Release);
        }

        fn is_connected(&self) -> bool {
            self.connected
        }

        fn capabilities(&self) -> CameraCapabilities {
            CameraCapabilities::default()
        }

        fn settings(&self) -> CameraSettings {
            self.settings.clone()
        }

        fn apply_settings(
            &mut self,
            requested: &CameraSettings,
        ) -> Result<CameraSettings, CameraDriverError> {
            self.settings = requested.clone();
            Ok(self.settings.clone())
        }

        fn start_streaming(&mut self, _sink: FrameSink) -> Result<(), CameraDriverError> {
            self.streaming.store(true, Ordering::Release);
            Ok(())
        }

        fn stop_streaming(&mut self) {
            self.streaming.store(false, Ordering::Release);
        }

        fn is_streaming(&self) -> bool {
            self.streaming.load(Ordering::Acquire)
        }

        fn statistics(&self) -> CameraDriverStatistics {
            CameraDriverStatistics::default()
        }
    }

    fn wait_for_completion(engine: &mut CaptureEngine) -> RecordingSummary {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some(result) = engine.poll_recording_completion() {
                return result.unwrap();
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("recording did not finish before timeout");
    }

    fn engine_with_first_frame() -> CaptureEngine {
        let settings = SimulatorSettings {
            width: 64,
            height: 48,
            frames_per_second: 100.0,
        };
        let engine = CaptureEngine::start(settings).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while engine.latest_frame().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(engine.latest_frame().is_some());
        engine
    }

    #[test]
    fn restores_a_dropped_stream_with_saved_camera_settings() {
        let streaming = Arc::new(AtomicBool::new(true));
        let connects = Arc::new(AtomicU64::new(0));
        let mut engine = CaptureEngine::from_driver(Box::new(ReconnectProbeDriver {
            connected: true,
            streaming: Arc::clone(&streaming),
            connects: Arc::clone(&connects),
            settings: CameraSettings::default(),
        }))
        .unwrap();
        engine.set_reconnect_policy(ReconnectPolicy {
            initial_delay: Duration::from_millis(1),
            maximum_delay: Duration::from_millis(10),
            multiplier: 2.0,
            jitter_fraction: 0.0,
            maximum_attempts: 3,
        });
        streaming.store(false, Ordering::Release);
        thread::sleep(Duration::from_millis(2));
        let message = engine.maintain_stream().unwrap().unwrap();
        assert!(message.contains("自动恢复"));
        assert!(streaming.load(Ordering::Acquire));
        assert_eq!(connects.load(Ordering::Relaxed), 1);
        assert_eq!(
            engine
                .reconnect_diagnostics()
                .get("completedReconnects")
                .and_then(serde_json::Value::as_u64),
            Some(1)
        );
    }

    #[test]
    fn simulator_records_a_finalized_ser_file() {
        let mut engine = engine_with_first_frame();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("simulator.ser");
        engine
            .start_recording(&path, SerMetadata::default())
            .unwrap();
        thread::sleep(Duration::from_millis(120));
        let summary = engine.stop_recording().unwrap();
        assert!(summary.frames_written > 0);
        assert!(
            summary
                .manifest_path
                .as_ref()
                .is_some_and(|path| path.exists())
        );
        let bytes = std::fs::read(path).unwrap();
        assert!(bytes.len() > 178);
        assert_eq!(
            u32::from_le_bytes(bytes[38..42].try_into().unwrap()),
            summary.frames_written
        );
    }

    #[test]
    fn frame_limit_finishes_the_writer_automatically() {
        let mut engine = engine_with_first_frame();
        let directory = tempfile::tempdir().unwrap();
        engine
            .start_recording_with_limits(
                directory.path().join("frame-limit.ser"),
                SerMetadata::default(),
                CaptureLimits {
                    maximum_frames: Some(5),
                    ..Default::default()
                },
            )
            .unwrap();
        let summary = wait_for_completion(&mut engine);
        assert_eq!(summary.stop_reason, RecordingStopReason::FrameLimit);
        assert_eq!(summary.frames_written, 5);
    }

    #[test]
    fn duration_limit_finishes_the_writer_automatically() {
        let mut engine = engine_with_first_frame();
        let directory = tempfile::tempdir().unwrap();
        engine
            .start_recording_with_limits(
                directory.path().join("duration-limit.ser"),
                SerMetadata::default(),
                CaptureLimits {
                    maximum_duration_seconds: Some(0.1),
                    ..Default::default()
                },
            )
            .unwrap();
        let summary = wait_for_completion(&mut engine);
        assert_eq!(summary.stop_reason, RecordingStopReason::DurationLimit);
        assert!(summary.frames_written > 0);
    }

    #[test]
    fn byte_limit_finishes_the_writer_automatically() {
        let mut engine = engine_with_first_frame();
        let directory = tempfile::tempdir().unwrap();
        engine
            .start_recording_with_limits(
                directory.path().join("byte-limit.ser"),
                SerMetadata::default(),
                CaptureLimits {
                    maximum_bytes: Some(64 * 48 * 3),
                    ..Default::default()
                },
            )
            .unwrap();
        let summary = wait_for_completion(&mut engine);
        assert_eq!(summary.stop_reason, RecordingStopReason::ByteLimit);
        assert_eq!(summary.frames_written, 3);
    }

    #[test]
    fn pre_record_buffer_is_written_before_new_frames() {
        let mut engine = engine_with_first_frame();
        let directory = tempfile::tempdir().unwrap();
        engine.set_pre_record_seconds(0.1);
        thread::sleep(Duration::from_millis(150));
        engine
            .start_recording_with_limits(
                directory.path().join("pre-record.ser"),
                SerMetadata::default(),
                CaptureLimits {
                    maximum_frames: Some(3),
                    ..Default::default()
                },
            )
            .unwrap();
        let summary = wait_for_completion(&mut engine);
        assert_eq!(summary.stop_reason, RecordingStopReason::FrameLimit);
        assert_eq!(summary.frames_written, 3);
    }

    #[test]
    fn recording_summary_contains_markers_and_quality_samples() {
        let mut engine = engine_with_first_frame();
        let directory = tempfile::tempdir().unwrap();
        engine
            .start_recording(directory.path().join("marked.ser"), SerMetadata::default())
            .unwrap();
        engine.record_quality_sample(72.5, 0.01);
        engine.record_quality_sample(82.5, 0.02);
        engine.add_recording_marker("best seeing").unwrap();
        thread::sleep(Duration::from_millis(80));
        let summary = engine.stop_recording().unwrap();
        assert_eq!(summary.quality_summary.sample_count, 2);
        assert!((summary.quality_summary.mean - 77.5).abs() < 1e-9);
        assert_eq!(summary.markers.len(), 1);
        assert_eq!(summary.markers[0].label, "best seeing");
    }

    #[test]
    fn capture_engine_selects_fits_and_avi_from_the_path_extension() {
        let directory = tempfile::tempdir().unwrap();

        let mut fits_engine = engine_with_first_frame();
        let fits_base = directory.path().join("sequence.fits");
        fits_engine
            .start_recording_with_limits(
                &fits_base,
                SerMetadata::default(),
                CaptureLimits {
                    maximum_frames: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        let fits_summary = wait_for_completion(&mut fits_engine);
        assert_eq!(fits_summary.frames_written, 2);
        assert!(directory.path().join("sequence_000001.fits").exists());
        assert!(directory.path().join("sequence_000002.fits").exists());

        let mut avi_engine = engine_with_first_frame();
        let avi_path = directory.path().join("sequence.avi");
        avi_engine
            .start_recording_with_limits(
                &avi_path,
                SerMetadata::default(),
                CaptureLimits {
                    maximum_frames: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        let avi_summary = wait_for_completion(&mut avi_engine);
        assert_eq!(avi_summary.frames_written, 2);
        let bytes = std::fs::read(avi_path).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"AVI ");
    }
}
