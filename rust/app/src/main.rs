#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod acme;
mod analysis_workspace;
mod ascom_devices;
mod automation_safety;
mod body_overlay_workspace;
mod built_in_guiding;
mod calibration_workspace;
mod focus_workspace;
mod guiding;
mod lunar_reference;
mod mosaic_workspace;
mod multi_camera_workspace;
mod playback_workspace;
mod playerone_filter_wheel;
mod preview_stream;
mod recovery_workspace;
mod remote_api;
mod science_workspace;
mod sequence_workspace;
mod solar_observing;
mod target_planner_workspace;
mod telescope_workspace;

use analysis_workspace::AnalysisWorkspace;
use ascom_devices::AscomDeviceWorkspace;
use automation_safety::{AutomationSafetyPanel, ScheduleAction};
use body_overlay_workspace::{BodyOverlayWorkspace, OverlayDrawContext};
use built_in_guiding::BuiltInGuidingPanel;
use calibration_workspace::CalibrationWorkspace;
use chrono::{DateTime, Local};
use eframe::egui;
use egui::{
    Color32, ColorImage, FontData, FontDefinitions, FontFamily, TextureHandle, TextureOptions,
};
use egui_dock::{DockArea, DockState, NodeIndex, Style};
use focus_workspace::FocusWorkspace;
use guiding::GuidingWorkspace;
use lunar_reference::LunarReferencePanel;
use mosaic_workspace::{MosaicCommand, MosaicObjectGeometry, MosaicUiContext, MosaicWorkspace};
use multi_camera_workspace::MultiCameraWorkspace;
use planetcapture_core::{
    AppSettings, AscomAxisRateSnapshot, AscomDeviceType, AutoExposureSettings, CameraDriver,
    CameraDriverInfo, CameraSettings, CaptureEngine, CaptureLimitKind, CaptureLimits,
    CaptureProfile, CaptureStats, ComValue, DeviceProfile, FILE_NAME_TOKENS, FfmpegCameraDriver,
    FileNamingSettings, Frame, FrameAnalysis, MosaicAxisObservation, MosaicPulseAxis,
    MosaicRateRange, NamingContext, OutputCaptureFormat, PlayerOneDriver, QhyDriver,
    RecordingStopReason, RecordingSummary, SafetyAction, SequenceAction, SerMetadata,
    StorageBenchmarkResult, StoragePreflightResult, ToupTekDriver, ZwoDriver, analyze_frame,
    benchmark_capture_storage, calculate_auto_exposure, default_settings_path, frame_to_rgb_image,
    inspect_capture_target, mosaic_may_use_axis_motion, mosaic_supported_axis_rate,
    recording_start_time_ticks, redacted_path, write_diagnostics_json,
};
use playback_workspace::PlaybackWorkspace;
use playerone_filter_wheel::PlayerOneFilterWheelPanel;
use preview_stream::PreviewStreamUi;
use recovery_workspace::RecoveryWorkspace;
use remote_api::{ApiCommand, CommandResponse, RemoteApiUi};
use science_workspace::ScienceWorkspace;
use sequence_workspace::{SequenceActionRequest, SequenceWorkspace};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use solar_observing::SolarObservingPanel;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use target_planner_workspace::TargetPlannerWorkspace;
use telescope_workspace::TelescopeWorkspace;

fn main() -> eframe::Result<()> {
    let automation_port = automation_port_from_args();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "PlanetCapture Rust",
        options,
        Box::new(|creation_context| {
            configure_fonts(&creation_context.egui_ctx);
            Ok(Box::new(PlanetCaptureApp::new(automation_port)))
        }),
    )
}

fn automation_port_from_args() -> Option<u16> {
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == "--automation-port" {
            return arguments
                .next()
                .and_then(|value| value.parse::<u16>().ok())
                .filter(|port| *port >= 1024);
        }
    }
    None
}

fn configure_fonts(context: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
    ];
    let Some(font_bytes) = candidates.iter().find_map(|path| std::fs::read(path).ok()) else {
        return;
    };

    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "planetcapture-ui".to_owned(),
        FontData::from_owned(font_bytes).into(),
    );
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, "planetcapture-ui".to_owned());
    }
    context.set_fonts(fonts);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum AppTab {
    Capture,
    FileSettings,
    TelescopeProfiles,
    Devices,
    PlayerOneWheel,
    Guiding,
    BuiltInGuiding,
    BodyOverlay,
    SolarObserving,
    LunarReference,
    RemoteApi,
    PreviewStream,
    Sequence,
    Safety,
    Focus,
    Playback,
    Recovery,
    Science,
    Analysis,
    MultiCamera,
    Mosaic,
    TargetPlanner,
    Preview,
    Calibration,
    Statistics,
}

impl AppTab {
    fn title(self) -> &'static str {
        match self {
            Self::Capture => "拍摄",
            Self::FileSettings => "文件设置",
            Self::TelescopeProfiles => "望远镜配置",
            Self::Devices => "外设",
            Self::PlayerOneWheel => "头号玩家滤镜轮",
            Self::Guiding => "PHD2",
            Self::BuiltInGuiding => "内置导星",
            Self::BodyOverlay => "天体标注",
            Self::SolarObserving => "太阳观测",
            Self::LunarReference => "月球参考",
            Self::RemoteApi => "远程 API",
            Self::PreviewStream => "预览外显",
            Self::Sequence => "序列",
            Self::Safety => "安全调度",
            Self::Focus => "自动调焦",
            Self::Playback => "AVI 回放",
            Self::Recovery => "诊断与恢复",
            Self::Science => "观测与科学",
            Self::Analysis => "科学分析",
            Self::MultiCamera => "多相机",
            Self::Mosaic => "马赛克",
            Self::TargetPlanner => "目标与解析",
            Self::Preview => "实时预览",
            Self::Calibration => "校准与叠加",
            Self::Statistics => "状态",
        }
    }

    fn id(self) -> egui::Id {
        egui::Id::unique(match self {
            Self::Capture => "capture",
            Self::FileSettings => "file-settings",
            Self::TelescopeProfiles => "telescope-profiles",
            Self::Devices => "devices",
            Self::PlayerOneWheel => "playerone-filter-wheel",
            Self::Guiding => "guiding",
            Self::BuiltInGuiding => "built-in-guiding",
            Self::BodyOverlay => "body-overlay",
            Self::SolarObserving => "solar-observing",
            Self::LunarReference => "lunar-reference",
            Self::RemoteApi => "remote-api",
            Self::PreviewStream => "preview-stream",
            Self::Sequence => "sequence",
            Self::Safety => "safety",
            Self::Focus => "focus",
            Self::Playback => "playback",
            Self::Recovery => "recovery",
            Self::Science => "science",
            Self::Analysis => "analysis",
            Self::MultiCamera => "multi-camera",
            Self::Mosaic => "mosaic",
            Self::TargetPlanner => "target-planner",
            Self::Preview => "preview",
            Self::Calibration => "calibration",
            Self::Statistics => "statistics",
        })
    }
}

struct PreviewState {
    texture: Option<TextureHandle>,
    sequence: u64,
    width: u32,
    height: u32,
    fit_to_window: bool,
    zoom: f32,
    pan: egui::Vec2,
    flip_horizontal: bool,
    flip_vertical: bool,
    show_crosshair: bool,
    show_rings: bool,
    show_clipping: bool,
    sharpening_enabled: bool,
    sharpening_amount: f32,
    sharpening_radius: u32,
    rgb_alignment_enabled: bool,
    red_shift: egui::Vec2,
    blue_shift: egui::Vec2,
    focus_peaking: bool,
    focus_peaking_threshold: u8,
    marker: Option<egui::Vec2>,
    place_marker: bool,
    roi_drag_start: Option<egui::Pos2>,
    pending_roi: Option<[f32; 4]>,
}

impl PreviewState {
    fn new() -> Self {
        Self {
            texture: None,
            sequence: 0,
            width: 0,
            height: 0,
            fit_to_window: true,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            flip_horizontal: false,
            flip_vertical: false,
            show_crosshair: false,
            show_rings: false,
            show_clipping: false,
            sharpening_enabled: false,
            sharpening_amount: 0.75,
            sharpening_radius: 1,
            rgb_alignment_enabled: false,
            red_shift: egui::Vec2::ZERO,
            blue_shift: egui::Vec2::ZERO,
            focus_peaking: false,
            focus_peaking_threshold: 45,
            marker: None,
            place_marker: false,
            roi_drag_start: None,
            pending_roi: None,
        }
    }

    fn update(
        &mut self,
        context: &egui::Context,
        frame: Option<Arc<Frame>>,
        tone: &planetcapture_core::DisplayTone,
    ) {
        let Some(frame) = frame else {
            return;
        };
        if self.sequence == frame.descriptor.sequence && self.texture.is_some() {
            return;
        }
        let width = frame.descriptor.width as usize;
        let height = frame.descriptor.height as usize;
        let Ok(mut rgb) = frame_to_rgb_image(&frame) else {
            return;
        };
        if let Err(error) = tone.apply(&mut rgb) {
            eprintln!("desktop preview tone failed: {error}");
        }
        let mut pixels = rgb.into_raw();
        if self.rgb_alignment_enabled {
            apply_rgb_alignment(&mut pixels, width, height, self.red_shift, self.blue_shift);
        }
        if self.sharpening_enabled {
            apply_unsharp_mask(
                &mut pixels,
                width,
                height,
                self.sharpening_radius,
                self.sharpening_amount,
            );
        }
        if self.focus_peaking {
            apply_focus_peaking(&mut pixels, width, height, self.focus_peaking_threshold);
        }
        if self.show_clipping {
            for pixel in pixels.as_chunks_mut::<3>().0 {
                if pixel.iter().all(|channel| *channel >= 245) {
                    *pixel = [255, 40, 40];
                }
            }
        }
        let image = ColorImage::from_rgb([width, height], &pixels);
        let options = TextureOptions {
            magnification: egui::TextureFilter::Nearest,
            minification: egui::TextureFilter::Linear,
            ..Default::default()
        };
        if let Some(texture) = &mut self.texture {
            texture.set(image, options);
        } else {
            self.texture = Some(context.load_texture("planetcapture-preview", image, options));
        }
        self.sequence = frame.descriptor.sequence;
        self.width = frame.descriptor.width;
        self.height = frame.descriptor.height;
    }
}

fn apply_rgb_alignment(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    red_shift: egui::Vec2,
    blue_shift: egui::Vec2,
) {
    if width == 0 || height == 0 || pixels.len() < width * height * 3 {
        return;
    }
    let original = pixels.to_vec();
    let shift_channel = |channel: usize, shift: egui::Vec2| {
        let dx = shift.x.round() as i32;
        let dy = shift.y.round() as i32;
        let mut output = vec![0_u8; width * height];
        for y in 0..height {
            for x in 0..width {
                let source_x = (x as i32 - dx).clamp(0, width as i32 - 1) as usize;
                let source_y = (y as i32 - dy).clamp(0, height as i32 - 1) as usize;
                output[y * width + x] = original[(source_y * width + source_x) * 3 + channel];
            }
        }
        output
    };
    let red = shift_channel(0, red_shift);
    let blue = shift_channel(2, blue_shift);
    for index in 0..width * height {
        pixels[index * 3] = red[index];
        pixels[index * 3 + 2] = blue[index];
    }
}

fn apply_unsharp_mask(pixels: &mut [u8], width: usize, height: usize, radius: u32, amount: f32) {
    if width == 0 || height == 0 || pixels.len() < width * height * 3 || amount <= 0.0 {
        return;
    }
    let radius = radius.clamp(1, 8) as usize;
    let mut luminance = vec![0.0_f32; width * height];
    for index in 0..width * height {
        luminance[index] = 0.2126 * f32::from(pixels[index * 3])
            + 0.7152 * f32::from(pixels[index * 3 + 1])
            + 0.0722 * f32::from(pixels[index * 3 + 2]);
    }
    let mut horizontal = vec![0.0_f32; width * height];
    for y in 0..height {
        for x in 0..width {
            let start = x.saturating_sub(radius);
            let end = (x + radius).min(width - 1);
            let mut sum = 0.0;
            for sample in start..=end {
                sum += luminance[y * width + sample];
            }
            horizontal[y * width + x] = sum / (end - start + 1) as f32;
        }
    }
    let mut blurred = vec![0.0_f32; width * height];
    for y in 0..height {
        let start = y.saturating_sub(radius);
        let end = (y + radius).min(height - 1);
        for x in 0..width {
            let mut sum = 0.0;
            for sample in start..=end {
                sum += horizontal[sample * width + x];
            }
            blurred[y * width + x] = sum / (end - start + 1) as f32;
        }
    }
    for index in 0..width * height {
        let delta = (luminance[index] - blurred[index]) * amount;
        for channel in 0..3 {
            pixels[index * 3 + channel] =
                (f32::from(pixels[index * 3 + channel]) + delta).clamp(0.0, 255.0) as u8;
        }
    }
}

fn apply_focus_peaking(pixels: &mut [u8], width: usize, height: usize, threshold: u8) {
    if width < 3 || height < 3 || pixels.len() < width * height * 3 {
        return;
    }
    let original = pixels.to_vec();
    let luminance = |x: usize, y: usize| {
        let index = (y * width + x) * 3;
        0.2126 * f32::from(original[index])
            + 0.7152 * f32::from(original[index + 1])
            + 0.0722 * f32::from(original[index + 2])
    };
    let threshold = f32::from(threshold);
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            let center = luminance(x, y);
            let gradient = (luminance(x + 1, y) - center).abs()
                + (luminance(x, y + 1) - center).abs()
                + (center - luminance(x - 1, y)).abs()
                + (center - luminance(x, y - 1)).abs();
            if gradient < threshold {
                continue;
            }
            let index = (y * width + x) * 3;
            pixels[index] = (u16::from(original[index]) / 3) as u8;
            pixels[index + 1] = ((u16::from(original[index + 1]) + 2 * 255) / 3) as u8;
            pixels[index + 2] = (u16::from(original[index + 2]) / 3) as u8;
        }
    }
}

enum PendingSequenceAction {
    Capture {
        reply: mpsc::SyncSender<Result<(), String>>,
    },
    Condition {
        reply: mpsc::SyncSender<Result<(), String>>,
        condition: PendingSequenceCondition,
        deadline: Instant,
    },
}

enum PendingSequenceCondition {
    Guiding,
    Safety,
    Altitude(i64),
    Device {
        device_type: AscomDeviceType,
        member: String,
        expected: String,
    },
    Time(i64),
}

struct MosaicGuideMotion {
    target_ra_hours: f64,
    target_dec_degrees: f64,
    allow_axis_motion: bool,
    deadline: Instant,
    next_step_at: Instant,
    attempts: u32,
    waiting_for_axis: bool,
    last_ra_hours: Option<f64>,
    last_dec_degrees: Option<f64>,
    last_error_degrees: f64,
    last_expected_degrees: f64,
    last_axis_motion: bool,
    last_primary_axis: bool,
    last_direction: i32,
    primary_axis: MosaicPulseAxis,
    secondary_axis: MosaicPulseAxis,
    primary_axis_disabled: bool,
    secondary_axis_disabled: bool,
    stalled_pulses: u32,
}

impl MosaicGuideMotion {
    fn new(target_ra_hours: f64, target_dec_degrees: f64, allow_axis_motion: bool) -> Self {
        Self {
            target_ra_hours,
            target_dec_degrees,
            allow_axis_motion,
            deadline: Instant::now() + Duration::from_secs(90),
            next_step_at: Instant::now(),
            attempts: 0,
            waiting_for_axis: false,
            last_ra_hours: None,
            last_dec_degrees: None,
            last_error_degrees: f64::INFINITY,
            last_expected_degrees: 0.0,
            last_axis_motion: false,
            last_primary_axis: true,
            last_direction: 1,
            primary_axis: MosaicPulseAxis::default(),
            secondary_axis: MosaicPulseAxis::default(),
            primary_axis_disabled: false,
            secondary_axis_disabled: false,
            stalled_pulses: 0,
        }
    }
}

struct AppState {
    engine: Option<CaptureEngine>,
    preview: PreviewState,
    processed_preview_frame: Option<Arc<Frame>>,
    settings: AppSettings,
    settings_path: PathBuf,
    telescope_workspace: TelescopeWorkspace,
    application_start_date: String,
    stats: CaptureStats,
    measured_fps: f64,
    last_stats_at: Instant,
    last_produced_frames: u64,
    last_recording: Option<RecordingSummary>,
    marker_label: String,
    analysis: Option<FrameAnalysis>,
    last_analysis_at: Instant,
    last_analysis_sequence: u64,
    auto_exposure: bool,
    profile_name: String,
    selected_profile: String,
    available_cameras: Vec<CameraDriverInfo>,
    selected_camera_id: String,
    camera_detection_message: String,
    network_camera_url: String,
    network_camera_sources: HashMap<String, String>,
    device_profile_name: String,
    storage_preflight: Option<StoragePreflightResult>,
    storage_preflight_at: Instant,
    storage_benchmark: Option<StorageBenchmarkResult>,
    storage_benchmark_rx: Option<mpsc::Receiver<StorageBenchmarkResult>>,
    storage_benchmark_cancel: Arc<AtomicBool>,
    ascom_devices: AscomDeviceWorkspace,
    playerone_filter_wheel: PlayerOneFilterWheelPanel,
    guiding: GuidingWorkspace,
    built_in_guiding: BuiltInGuidingPanel,
    body_overlay: BodyOverlayWorkspace,
    solar_observing: SolarObservingPanel,
    lunar_reference: LunarReferencePanel,
    remote_api: RemoteApiUi,
    preview_stream: PreviewStreamUi,
    last_preview_overlay_at: Instant,
    sequence: SequenceWorkspace,
    automation_safety: AutomationSafetyPanel,
    focus_workspace: FocusWorkspace,
    playback_workspace: PlaybackWorkspace,
    recovery_workspace: RecoveryWorkspace,
    science_workspace: ScienceWorkspace,
    analysis_workspace: AnalysisWorkspace,
    multi_camera_workspace: MultiCameraWorkspace,
    mosaic_workspace: MosaicWorkspace,
    mosaic_move_pending: bool,
    mosaic_guide_motion: Option<MosaicGuideMotion>,
    mosaic_capture_expected_path: Option<PathBuf>,
    calibration_workspace: CalibrationWorkspace,
    target_planner_workspace: TargetPlannerWorkspace,
    pending_sequence: Option<PendingSequenceAction>,
    automation_job: serde_json::Value,
    automation_wait_until: Option<Instant>,
    profile_connect_targets: Vec<(AscomDeviceType, u32)>,
    profile_connect_deadline: Option<Instant>,
    status: String,
}

impl AppState {
    fn new(automation_port: Option<u16>) -> Self {
        let settings_path = default_settings_path();
        let (mut settings, created, mut status) = match AppSettings::load_or_default(&settings_path)
        {
            Ok((settings, created)) => (
                settings,
                created,
                if created {
                    "已创建默认设置".to_owned()
                } else {
                    "设置已载入".to_owned()
                },
            ),
            Err(error) => (
                AppSettings::default(),
                false,
                format!("读取设置失败，使用默认值：{error}"),
            ),
        };
        if created && settings.migrate_legacy_qsettings() {
            status.push_str("；已迁移旧版 QSettings");
        }
        if let Err(error) = settings.save(&settings_path) {
            status.push_str(&format!("；保存默认设置失败：{error}"));
        }
        let mut engine = match CaptureEngine::start(settings.simulator.clone()) {
            Ok(engine) => {
                status.push_str("；模拟相机已启动");
                Some(engine)
            }
            Err(error) => {
                status.push_str(&format!("；模拟相机启动失败：{error}"));
                None
            }
        };
        if let Some(engine) = &mut engine {
            let camera = CameraSettings {
                exposure_microseconds: settings.capture_defaults.exposure_microseconds,
                gain: settings.capture_defaults.gain,
                binning: settings.capture_defaults.binning,
                requested_frames_per_second: settings.simulator.frames_per_second,
                ..Default::default()
            };
            if let Err(error) = engine.apply_camera_settings(&camera) {
                status.push_str(&format!("；无法应用相机设置：{error}"));
            }
        }
        let simulator_info = settings.simulator.driver_info();
        let selected_camera_id = simulator_info.id.clone();
        let mut available_cameras = vec![simulator_info];
        let mut network_camera_sources = HashMap::new();
        for url in &settings.network_camera_urls {
            if let Ok(driver) = FfmpegCameraDriver::network(url.clone()) {
                let info = driver.info();
                network_camera_sources.insert(info.id.clone(), url.clone());
                available_cameras.push(info);
            }
        }
        let profile_name = settings
            .capture_profiles
            .first()
            .map_or_else(|| "Jupiter L".to_owned(), |profile| profile.name.clone());
        let selected_profile = profile_name.clone();
        let recovery_root = settings.file_naming.root_directory.clone();
        let sequence_root = settings.file_naming.root_directory.clone();
        let observation_schedule = settings.observation_schedule.clone();
        let preview_tone = settings.preview_tone.clone();
        let preview_settings = settings.preview_stream.clone();
        let device_profile_name = settings
            .device_profiles
            .first()
            .map_or_else(String::new, |profile| profile.name.clone());
        let telescope_workspace = TelescopeWorkspace::new(
            settings.telescope_profiles.clone(),
            settings.selected_telescope_id.clone(),
        );
        Self {
            engine,
            preview: PreviewState::new(),
            processed_preview_frame: None,
            settings,
            settings_path,
            telescope_workspace,
            application_start_date: Local::now().format("%Y-%m-%d").to_string(),
            stats: CaptureStats::default(),
            measured_fps: 0.0,
            last_stats_at: Instant::now(),
            last_produced_frames: 0,
            last_recording: None,
            marker_label: String::new(),
            analysis: None,
            last_analysis_at: Instant::now(),
            last_analysis_sequence: 0,
            auto_exposure: false,
            profile_name,
            selected_profile,
            available_cameras,
            selected_camera_id,
            camera_detection_message: String::new(),
            network_camera_url: String::new(),
            network_camera_sources,
            device_profile_name,
            storage_preflight: None,
            storage_preflight_at: Instant::now() - Duration::from_secs(10),
            storage_benchmark: None,
            storage_benchmark_rx: None,
            storage_benchmark_cancel: Arc::new(AtomicBool::new(false)),
            ascom_devices: AscomDeviceWorkspace::new(),
            playerone_filter_wheel: PlayerOneFilterWheelPanel::default(),
            guiding: GuidingWorkspace::new(),
            built_in_guiding: BuiltInGuidingPanel::default(),
            body_overlay: BodyOverlayWorkspace::default(),
            solar_observing: SolarObservingPanel::default(),
            lunar_reference: LunarReferencePanel::default(),
            remote_api: automation_port
                .map_or_else(RemoteApiUi::default, |port| RemoteApiUi::new(port, true)),
            preview_stream: PreviewStreamUi::new(preview_tone, preview_settings),
            last_preview_overlay_at: Instant::now() - Duration::from_secs(1),
            sequence: SequenceWorkspace::new(sequence_root),
            automation_safety: AutomationSafetyPanel::new(observation_schedule),
            focus_workspace: FocusWorkspace::default(),
            playback_workspace: PlaybackWorkspace::default(),
            recovery_workspace: RecoveryWorkspace::new(recovery_root),
            science_workspace: ScienceWorkspace::default(),
            analysis_workspace: AnalysisWorkspace::default(),
            multi_camera_workspace: MultiCameraWorkspace::default(),
            mosaic_workspace: MosaicWorkspace::default(),
            mosaic_move_pending: false,
            mosaic_guide_motion: None,
            mosaic_capture_expected_path: None,
            calibration_workspace: CalibrationWorkspace::default(),
            target_planner_workspace: TargetPlannerWorkspace::default(),
            pending_sequence: None,
            automation_job: json!({"id": "", "action": "", "phase": "idle", "message": ""}),
            automation_wait_until: None,
            profile_connect_targets: Vec::new(),
            profile_connect_deadline: None,
            status,
        }
    }

    fn refresh(&mut self) {
        if let Some(profile) = self.telescope_workspace.selected_profile() {
            self.target_planner_workspace.set_optics(
                profile.focal_length_millimeters,
                profile.aperture_millimeters,
            );
            self.science_workspace.set_optics(
                profile.focal_length_millimeters,
                profile.aperture_millimeters,
            );
        }
        let mut latest_frame = None;
        if let Some(engine) = &mut self.engine {
            if let Some(result) = engine.poll_recording_completion() {
                match result {
                    Ok(summary) => {
                        self.status = summarize_recording(&summary);
                        self.last_recording = Some(summary);
                    }
                    Err(error) => self.status = format!("自动停止录制失败：{error}"),
                }
            }
            match engine.maintain_stream() {
                Ok(Some(message)) => self.status = message,
                Ok(None) => {}
                Err(error) => self.status = error,
            }
            self.stats = engine.stats();
            latest_frame = engine.latest_frame();
        }
        self.processed_preview_frame = self.calibration_workspace.process(latest_frame.clone());
        if let Some(frame) = &self.processed_preview_frame {
            self.preview_stream.update_frame(frame);
        }
        if let Some(engine) = &self.engine {
            engine.set_pre_record_seconds(self.science_workspace.pre_record_seconds());
        }
        self.ascom_devices.poll_background();
        let focus_analysis = self.analysis.clone();
        self.focus_workspace
            .tick(&mut self.ascom_devices, focus_analysis.as_ref());
        let devices = &self.ascom_devices;
        self.automation_safety.observe_ascom(|device_type, member| {
            devices.device_value(device_type, member).cloned()
        });
        let mount_altitude = self
            .ascom_devices
            .device_value(AscomDeviceType::Telescope, "Altitude")
            .and_then(planetcapture_core::ComValue::as_f64);
        let safety_actions = self.automation_safety.take_shutdown_actions();
        if !safety_actions.is_empty() {
            self.execute_safety_actions(safety_actions);
        }
        self.automation_safety
            .set_automation_busy(self.sequence.is_active() || self.recording());
        if self.automation_safety.tick(mount_altitude) == Some(ScheduleAction::StartSequence) {
            let script = self.sequence.script().to_owned();
            if let Err(error) = self.sequence.start_script(script) {
                self.status = format!("观测计划启动序列失败：{error}");
            }
        }
        self.sequence
            .set_output_directory(self.settings.file_naming.root_directory.clone());
        self.sequence.poll_background();
        self.process_sequence_actions();
        self.process_remote_commands();
        if self.last_analysis_at.elapsed() >= Duration::from_millis(250) {
            if let Some(frame) = latest_frame.as_ref()
                && frame.descriptor.sequence != self.last_analysis_sequence
            {
                match analyze_frame(frame) {
                    Ok(analysis) => {
                        self.last_analysis_sequence = analysis.sequence;
                        self.built_in_guiding.observe_frame(frame, &analysis);
                        self.dispatch_built_in_guiding_pulses();
                        if self.recording()
                            && let Some(engine) = &self.engine
                        {
                            engine.record_quality_sample(
                                analysis.quality_score,
                                analysis.saturated_fraction,
                            );
                        }
                        self.analysis = Some(analysis);
                    }
                    Err(error) => {
                        self.status = format!("帧分析失败：{error}");
                    }
                }
            }
            self.last_analysis_at = Instant::now();
        }
        self.analysis_workspace
            .observe_transient(latest_frame.as_deref());
        let seeing_quality = self
            .analysis
            .as_ref()
            .map(|analysis| (analysis.sequence, analysis.quality_score));
        let capture_available =
            !self.recording() && !self.sequence.is_active() && self.engine.is_some();
        if self
            .science_workspace
            .tick_seeing(seeing_quality, capture_available, self.recording())
        {
            self.start_recording();
            if !self.recording() {
                self.science_workspace.seeing_capture_start_failed();
            }
        }
        if self.auto_exposure {
            self.apply_auto_exposure();
        }
        if self.storage_preflight_at.elapsed() >= Duration::from_secs(2) {
            let bytes_per_frame = latest_frame
                .as_ref()
                .map_or(640_u64 * 480, |frame| frame.data.len() as u64);
            let requested_seconds = self
                .settings
                .file_naming
                .limits
                .maximum_frames
                .map(|frames| frames as f64 / self.settings.simulator.frames_per_second)
                .into_iter()
                .chain(self.settings.file_naming.limits.maximum_duration_seconds)
                .fold(60.0_f64, f64::min);
            self.storage_preflight = Some(inspect_capture_target(
                self.planned_path(),
                (bytes_per_frame as f64 * self.settings.simulator.frames_per_second).ceil() as u64,
                512 * 1024 * 1024,
                requested_seconds,
            ));
            self.storage_preflight_at = Instant::now();
        }
        if let Some(receiver) = &self.storage_benchmark_rx
            && let Ok(result) = receiver.try_recv()
        {
            self.storage_benchmark = Some(result);
            self.storage_benchmark_rx = None;
        }
        let elapsed = self.last_stats_at.elapsed();
        if elapsed >= Duration::from_millis(500) {
            let delta = self
                .stats
                .produced_frames
                .saturating_sub(self.last_produced_frames);
            self.measured_fps = delta as f64 / elapsed.as_secs_f64();
            self.last_produced_frames = self.stats.produced_frames;
            self.last_stats_at = Instant::now();
        }
        self.refresh_preview_overlay(latest_frame.as_ref());
        self.poll_mosaic(latest_frame.as_ref());
        self.poll_automation_job();
        self.refresh_remote_status();
    }

    fn refresh_preview_overlay(&mut self, frame: Option<&Arc<Frame>>) {
        if self.last_preview_overlay_at.elapsed() < Duration::from_millis(500) {
            return;
        }
        let Some(frame) = frame else {
            return;
        };
        let selected_target = self.target_planner_workspace.selected_target();
        let selected_text = selected_target
            .as_ref()
            .map(|target| format!("{} {}", target.id, target.display_name).to_ascii_lowercase())
            .unwrap_or_default();
        let solar_selected = selected_text.contains("sun") || selected_text.contains("太阳");
        let lunar_selected = selected_text.contains("moon") || selected_text.contains("月球");
        if (self.body_overlay.is_solar_active() || solar_selected)
            && let Some(registration) = self.solar_observing.registration().cloned()
        {
            self.body_overlay.apply_solar_registration(
                registration.north_clockwise_degrees,
                registration.mirrored,
            );
        } else if (self.body_overlay.is_lunar_active() || lunar_selected)
            && let Some(registration) = self.lunar_reference.registration().cloned()
        {
            self.body_overlay.apply_lunar_registration(
                registration.north_clockwise_degrees,
                registration.mirrored,
            );
        } else if self.body_overlay.is_solar_active() && solar_selected {
            let (north, mirrored) = self.solar_observing.projection_settings();
            self.body_overlay.apply_solar_registration(north, mirrored);
        }
        self.body_overlay
            .set_satellite_targets(self.target_planner_workspace.satellites().to_vec());
        let plate_solution = self.target_planner_workspace.plate_solution();
        if let Some(solution) = plate_solution {
            self.body_overlay.observe_plate_solution(
                solution,
                frame.descriptor.width,
                frame.descriptor.height,
            );
        }
        let mut overlay = self.body_overlay.browser_overlay(
            self.analysis.as_ref(),
            plate_solution,
            selected_target.as_ref(),
        );
        let solar = self.solar_observing.browser_overlay(self.analysis.as_ref());
        let solar_active = self.body_overlay.is_solar_active();
        let lunar_active = self.body_overlay.is_lunar_active();
        let solar_reference = self.solar_observing.reference_image_bytes();
        self.preview_stream
            .update_reference_image(solar_active.then_some(solar_reference.clone()).flatten());
        let lunar_reference = self.lunar_reference.reference_image_bytes();
        self.preview_stream.update_lunar_reference_image(
            lunar_active.then_some(lunar_reference.clone()).flatten(),
        );
        if solar_active
            && let Some(features) = solar.get("solarFeatures").and_then(Value::as_array)
            && let Some(body) = overlay.get_mut("body").and_then(Value::as_object_mut)
        {
            let target = body.entry("solarFeatures").or_insert_with(|| json!([]));
            if let Some(target) = target.as_array_mut() {
                target.extend(features.iter().cloned());
            }
            if let Some(brightest) = solar.get("brightest").filter(|value| !value.is_null()) {
                body.insert("brightest".to_owned(), brightest.clone());
            }
            if let Some(goes) = solar.get("goes").filter(|value| !value.is_null()) {
                body.insert("goes".to_owned(), goes.clone());
            }
        }
        overlay["latestFlare"] = if solar_active {
            solar.get("latestFlare").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        if solar_active
            && solar_reference.is_some()
            && let Some(analysis) = self
                .analysis
                .as_ref()
                .filter(|analysis| analysis.object_detected)
        {
            overlay["referenceImage"] = json!({
                "url": "/reference.png",
                "x": analysis.centroid_x,
                "y": analysis.centroid_y,
                "radius": analysis.equivalent_diameter * 0.5,
                "opacity": solar.get("opacity").and_then(Value::as_u64).unwrap_or(38)
            });
        }
        if lunar_active && lunar_reference.is_some() {
            overlay["lunarReferenceImage"] =
                self.lunar_reference.browser_overlay(self.analysis.as_ref());
        }
        let timestamp = DateTime::<chrono::Utc>::from(frame.descriptor.utc_received_at)
            .format("%Y-%m-%d %H:%M:%S.%3f UTC")
            .to_string();
        let mut lines = vec![
            format!(
                "{} · {}×{} · 帧 {}",
                timestamp,
                frame.descriptor.width,
                frame.descriptor.height,
                frame.descriptor.sequence
            ),
            format!(
                "设备 {} · 实测 {:.1} FPS · 队列 {} · 丢失 {}",
                self.selected_camera_id,
                self.measured_fps,
                self.stats.recorder_queue_depth,
                self.stats.recorder_dropped_frames
                    + self.stats.driver_dropped_frames
                    + self.stats.sdk_dropped_frames
            ),
        ];
        if let Some(analysis) = &self.analysis {
            lines.push(format!(
                "均值 {:.1} ADU · P1/P50/P99 {:.0}/{:.0}/{:.0} · 质量 {:.1}",
                analysis.mean_luma,
                analysis.percentile_01,
                analysis.percentile_50,
                analysis.percentile_99,
                analysis.quality_score
            ));
        }
        overlay["frame"] = json!({
            "sequence": frame.descriptor.sequence,
            "lines": lines
        });
        overlay["source"] = json!({
            "width": frame.descriptor.width,
            "height": frame.descriptor.height
        });
        overlay["scale"] = json!({
            "label": format!("{} px · {:.1} FPS", frame.descriptor.width, self.measured_fps)
        });
        overlay["guiding"] = self.built_in_guiding.browser_overlay();
        let mut markers = Vec::new();
        if let Some(analysis) = &self.analysis {
            if analysis.feature_detected {
                markers.push(json!({
                    "name": format!("特征 {:.2}", analysis.feature_score),
                    "x": analysis.feature_x,
                    "y": analysis.feature_y,
                    "color": [115, 235, 255]
                }));
            }
            if analysis.saturated_fraction > 0.001 {
                markers.push(json!({
                    "name": format!("饱和 {:.2}%", analysis.saturated_fraction * 100.0),
                    "x": analysis.width as f64 * 0.02,
                    "y": analysis.height as f64 * 0.08,
                    "color": [255, 105, 95]
                }));
            }
        }
        let scientific = self
            .analysis_workspace
            .browser_overlay(frame.descriptor.width, frame.descriptor.height);
        if let Some(values) = scientific.get("markers").and_then(Value::as_array) {
            markers.extend(values.iter().cloned());
        }
        overlay["analysis"] = json!({ "markers": markers });
        overlay["measurements"] = scientific
            .get("measurements")
            .cloned()
            .unwrap_or_else(|| json!([]));
        overlay["tuning"] = scientific.get("tuning").cloned().unwrap_or(Value::Null);
        let mosaic = self
            .mosaic_workspace
            .browser_overlay(frame.descriptor.width, frame.descriptor.height);
        overlay["fields"] = mosaic.get("fields").cloned().unwrap_or_else(|| json!([]));
        overlay["matchLines"] = mosaic
            .get("matchLines")
            .cloned()
            .unwrap_or_else(|| json!([]));
        overlay["matchPoints"] = mosaic
            .get("matchPoints")
            .cloned()
            .unwrap_or_else(|| json!([]));
        self.preview_stream.update_overlay_state(overlay);
        self.last_preview_overlay_at = Instant::now();
    }

    fn poll_mosaic(&mut self, latest_frame: Option<&Arc<Frame>>) {
        if let Some(result) = self.ascom_devices.poll_bounded_axis_motion() {
            let Some(mut motion) = self.mosaic_guide_motion.take() else {
                return;
            };
            motion.waiting_for_axis = false;
            match result {
                Ok(()) => {
                    if let Err(error) = self.ascom_devices.request_telescope_state() {
                        self.mosaic_workspace.move_completed(false, &error);
                        self.status = error;
                        return;
                    }
                    motion.next_step_at = Instant::now() + Duration::from_millis(120);
                    self.mosaic_guide_motion = Some(motion);
                }
                Err(error) => {
                    self.mosaic_workspace.move_completed(false, &error);
                    self.status = format!("马赛克轴移动失败：{error}");
                    return;
                }
            }
        }
        self.poll_mosaic_guide_motion();
        if self.mosaic_move_pending {
            match self.ascom_devices.poll_automation_completion() {
                Some(Ok(message)) => {
                    self.mosaic_move_pending = false;
                    self.mosaic_workspace.move_completed(true, &message);
                }
                Some(Err(error)) => {
                    self.mosaic_move_pending = false;
                    self.mosaic_workspace.move_completed(false, &error);
                }
                None => {}
            }
        }
        let Some(expected_path) = self.mosaic_capture_expected_path.clone() else {
            return;
        };
        if self.recording() {
            return;
        }
        if let Some(summary) = &self.last_recording
            && summary.path == expected_path
        {
            self.mosaic_capture_expected_path = None;
            self.mosaic_workspace.capture_completed(
                true,
                &format!("{} 帧", summary.frames_written),
                latest_frame,
                Some(summary.path.clone()),
            );
        }
    }

    fn poll_mosaic_guide_motion(&mut self) {
        let Some(mut motion) = self.mosaic_guide_motion.take() else {
            return;
        };
        if Instant::now() >= motion.deadline {
            self.finish_mosaic_guide_motion(motion, Err("小步移动超时".to_owned()));
            return;
        }
        if motion.waiting_for_axis || Instant::now() < motion.next_step_at {
            self.mosaic_guide_motion = Some(motion);
            return;
        }
        if !self.ascom_devices.telescope_idle() {
            motion.next_step_at = Instant::now() + Duration::from_millis(30);
            self.mosaic_guide_motion = Some(motion);
            return;
        }
        let Some((ra_hours, dec_degrees)) = self.ascom_devices.telescope_position() else {
            if let Err(error) = self.ascom_devices.request_telescope_state() {
                self.finish_mosaic_guide_motion(motion, Err(error));
                return;
            }
            motion.next_step_at = Instant::now() + Duration::from_millis(100);
            self.mosaic_guide_motion = Some(motion);
            return;
        };
        if self.ascom_devices.telescope_tracking() == Some(false)
            || self.ascom_devices.telescope_slewing() == Some(true)
        {
            self.finish_mosaic_guide_motion(
                motion,
                Err("小步马赛克需要赤道仪保持跟踪且没有其他转动命令".to_owned()),
            );
            return;
        }
        let ra_error = signed_hours_difference(motion.target_ra_hours, ra_hours) * 15.0;
        let dec_error = motion.target_dec_degrees - dec_degrees;
        let sky_error = (ra_error * dec_degrees.to_radians().cos()).hypot(dec_error);

        if let (Some(last_ra), Some(last_dec)) = (motion.last_ra_hours, motion.last_dec_degrees) {
            let ra_delta = signed_hours_difference(ra_hours, last_ra) * 15.0;
            let dec_delta = dec_degrees - last_dec;
            let actual_move = (ra_delta * dec_degrees.to_radians().cos()).hypot(dec_delta);
            let axis = if motion.last_primary_axis {
                &mut motion.primary_axis
            } else {
                &mut motion.secondary_axis
            };
            let observation = axis.observe(
                if motion.last_primary_axis {
                    ra_delta
                } else {
                    dec_delta
                },
                motion.last_direction,
                motion.last_expected_degrees,
            );
            if observation == MosaicAxisObservation::Unsafe
                || actual_move > (motion.last_expected_degrees * 4.0).max(0.01)
                || (observation != MosaicAxisObservation::Reversed
                    && sky_error > 3.0 / 3600.0
                    && sky_error
                        > motion.last_error_degrees
                            + (motion.last_expected_degrees * 0.5).max(3.0 / 3600.0))
            {
                self.finish_mosaic_guide_motion(
                    motion,
                    Err(format!(
                        "导星移动后赤道仪位移异常（{:.2}′），已停止",
                        actual_move * 60.0
                    )),
                );
                return;
            }
            if actual_move < (motion.last_expected_degrees * 0.08).max(0.00005) {
                motion.stalled_pulses += 1;
            } else {
                motion.stalled_pulses = 0;
            }
            if motion.stalled_pulses >= 4 {
                self.finish_mosaic_guide_motion(
                    motion,
                    Err("连续 4 次移动后赤道仪坐标未变化，已停止".to_owned()),
                );
                return;
            }
            if motion.last_axis_motion && observation == MosaicAxisObservation::Unresolved {
                if motion.last_primary_axis {
                    motion.primary_axis_disabled = true;
                } else {
                    motion.secondary_axis_disabled = true;
                }
                motion.stalled_pulses = 0;
            }
        }

        if sky_error <= 3.0 / 3600.0 {
            self.finish_mosaic_guide_motion(motion, Ok(()));
            return;
        }
        if motion.attempts >= 64 {
            self.finish_mosaic_guide_motion(
                motion,
                Err("小步移动超过 64 次仍未到位，请检查导星速度".to_owned()),
            );
            return;
        }

        let primary = ra_error * dec_degrees.to_radians().cos().abs() >= dec_error.abs();
        let axis_error = if primary { ra_error } else { dec_error };
        let axis_rates = self
            .ascom_devices
            .telescope_axis_rates()
            .unwrap_or_default();
        let axis_rate = if motion.allow_axis_motion
            && !(primary && motion.primary_axis_disabled)
            && !(!primary && motion.secondary_axis_disabled)
        {
            mosaic_axis_rate(&axis_rates, primary)
        } else {
            0.0
        };
        let axis_motion = mosaic_may_use_axis_motion(
            self.ascom_devices.telescope_alignment().unwrap_or(0) as i32,
            self.ascom_devices.telescope_tracking().unwrap_or(false),
            axis_rate,
            axis_error,
        );
        let axis = if primary {
            &mut motion.primary_axis
        } else {
            &mut motion.secondary_axis
        };
        let direction = axis.direction_sign(axis_error);
        let (rate, duration, use_axis) = if axis_motion {
            (
                axis_rate,
                axis.axis_duration_milliseconds(axis_error, axis_rate),
                true,
            )
        } else {
            if self.ascom_devices.telescope_can_pulse_guide() == Some(false) {
                self.finish_mosaic_guide_motion(
                    motion,
                    Err("赤道仪不支持导星精调，已停止".to_owned()),
                );
                return;
            }
            let Some(rate) = self.ascom_devices.telescope_guide_rate(primary) else {
                self.finish_mosaic_guide_motion(
                    motion,
                    Err("赤道仪未报告可信的导星速度".to_owned()),
                );
                return;
            };
            (rate, axis.duration_milliseconds(axis_error, rate), false)
        };

        motion.last_ra_hours = Some(ra_hours);
        motion.last_dec_degrees = Some(dec_degrees);
        motion.last_error_degrees = sky_error;
        motion.last_expected_degrees = rate * f64::from(duration) / 1000.0;
        motion.last_axis_motion = use_axis;
        motion.last_primary_axis = primary;
        motion.last_direction = direction;
        motion.attempts += 1;

        let result = if use_axis {
            self.ascom_devices.request_bounded_axis_move(
                if primary { 0 } else { 1 },
                f64::from(direction) * rate,
                duration as u32,
            )
        } else {
            let direction_code = if primary {
                if direction > 0 { 2 } else { 3 }
            } else if direction > 0 {
                0
            } else {
                1
            };
            self.ascom_devices
                .request_pulse_guide(direction_code, duration as u32)
        };
        match result {
            Ok(()) => {
                motion.waiting_for_axis = use_axis;
                motion.next_step_at = if use_axis {
                    Instant::now()
                } else {
                    Instant::now() + Duration::from_millis(u64::from(duration as u32) + 120)
                };
                self.status = format!(
                    "马赛克小步 {}：{} {:.5}°/s · {} ms · 剩余 {:.1}″",
                    if use_axis { "MoveAxis" } else { "PulseGuide" },
                    if primary { "RA" } else { "Dec" },
                    rate,
                    duration,
                    sky_error * 3600.0
                );
                self.mosaic_guide_motion = Some(motion);
                if !use_axis {
                    let _ = self.ascom_devices.request_telescope_state();
                }
            }
            Err(error) => self.finish_mosaic_guide_motion(motion, Err(error)),
        }
    }

    fn finish_mosaic_guide_motion(
        &mut self,
        motion: MosaicGuideMotion,
        result: Result<(), String>,
    ) {
        match result {
            Ok(()) => {
                self.mosaic_workspace.move_completed(true, "赤道仪小步到位");
                self.status = format!("马赛克小步移动完成，共 {} 次反馈", motion.attempts);
            }
            Err(error) => {
                self.mosaic_workspace.move_completed(false, &error);
                let _ = self.ascom_devices.telescope_abort();
                self.status = format!("马赛克移动失败：{error}");
            }
        }
    }

    fn handle_mosaic_command(&mut self, command: MosaicCommand) {
        match command {
            MosaicCommand::MoveToSkyOffset {
                east_degrees,
                north_degrees,
                allow_axis_motion,
            } => {
                let Some((ra_hours, dec_degrees)) = self.ascom_devices.telescope_position() else {
                    self.mosaic_workspace
                        .move_completed(false, "没有可用的赤道仪坐标");
                    return;
                };
                let cosine_dec = dec_degrees.to_radians().cos().abs().max(0.05);
                let delta_ra_hours = east_degrees / (15.0 * cosine_dec);
                let target_ra = (ra_hours + delta_ra_hours).rem_euclid(24.0);
                let target_dec = (dec_degrees + north_degrees).clamp(-89.9, 89.9);
                self.mosaic_move_pending = false;
                self.mosaic_guide_motion = Some(MosaicGuideMotion::new(
                    target_ra,
                    target_dec,
                    allow_axis_motion,
                ));
                if let Err(error) = self.ascom_devices.request_telescope_state() {
                    self.mosaic_guide_motion = None;
                    self.mosaic_workspace.move_completed(false, &error);
                    self.status = error;
                } else {
                    self.status = format!(
                        "马赛克闭环移动：东 {:+.4}° / 北 {:+.4}°",
                        east_degrees, north_degrees
                    );
                }
            }
            MosaicCommand::CaptureFrames { tile_index, frames } => {
                if self.recording() {
                    self.mosaic_workspace
                        .capture_completed(false, "已有录像正在进行", None, None);
                    return;
                }
                let limits = CaptureLimits {
                    maximum_frames: Some(u64::from(frames.max(1))),
                    ..Default::default()
                };
                match self.begin_recording_with_limits_and_suffix(
                    limits,
                    Some(&format!("_tile_{:03}", tile_index + 1)),
                ) {
                    Ok(path) => self.mosaic_capture_expected_path = Some(path),
                    Err(error) => self
                        .mosaic_workspace
                        .capture_completed(false, &error, None, None),
                }
            }
            MosaicCommand::AbortMotion => {
                self.ascom_devices.cancel_bounded_axis_move();
                let _ = self.ascom_devices.telescope_abort();
                self.mosaic_move_pending = false;
                self.mosaic_guide_motion = None;
                self.mosaic_workspace
                    .move_completed(false, "用户已停止马赛克移动");
            }
            MosaicCommand::StopCapture => {
                if self.recording()
                    && let Err(error) = self.stop_recording()
                {
                    self.status = format!("停止马赛克录像失败：{error}");
                }
                self.mosaic_capture_expected_path = None;
            }
            MosaicCommand::RestoreCenter {
                ra_hours,
                dec_degrees,
            } => match self.ascom_devices.telescope_slew_to(ra_hours, dec_degrees) {
                Ok(()) => self.mosaic_move_pending = true,
                Err(error) => self.mosaic_workspace.move_completed(false, &error),
            },
        }
    }

    fn dispatch_built_in_guiding_pulses(&mut self) {
        let pulses = self.built_in_guiding.take_pulses();
        if pulses.is_empty() {
            return;
        }
        let mut accepted = 0;
        for pulse in pulses {
            match self
                .ascom_devices
                .request_pulse_guide(pulse.direction.as_ascom_code(), pulse.milliseconds)
            {
                Ok(()) => accepted += 1,
                Err(error) => {
                    self.built_in_guiding
                        .set_output_status(format!("脉冲输出不可用：{error}"));
                    return;
                }
            }
        }
        self.built_in_guiding
            .set_output_status(format!("已向 ASCOM 输出设备发送 {accepted} 个导星脉冲"));
    }

    fn recording(&self) -> bool {
        self.engine
            .as_ref()
            .is_some_and(CaptureEngine::is_recording)
    }

    fn start_recording(&mut self) {
        let limits = self.settings.file_naming.limits;
        if let Err(error) = self.begin_recording_with_limits(limits) {
            self.status = format!("无法开始录制：{error}");
        }
    }

    fn begin_recording_with_limits(&mut self, limits: CaptureLimits) -> Result<PathBuf, String> {
        self.begin_recording_with_limits_and_suffix(limits, None)
    }

    fn begin_recording_with_limits_and_suffix(
        &mut self,
        limits: CaptureLimits,
        naming_suffix: Option<&str>,
    ) -> Result<PathBuf, String> {
        if let Some(engine) = &mut self.engine
            && let Some(result) = engine.poll_recording_completion()
        {
            match result {
                Ok(summary) => self.last_recording = Some(summary),
                Err(error) => {
                    return Err(format!("读取上次录制结果失败：{error}"));
                }
            }
        }
        let context = self.naming_context();
        let mut planned = self
            .settings
            .file_naming
            .planned_path(&context, Local::now())
            .map_err(|error| format!("无法生成输出路径：{error}"))?;
        if let Some(suffix) = naming_suffix.filter(|suffix| !suffix.is_empty()) {
            planned.path = append_path_suffix(&planned.path, suffix)?;
        }
        let Some(engine) = &mut self.engine else {
            return Err("相机未运行".to_owned());
        };
        let (start_time_local, start_time_utc) = recording_start_time_ticks();
        let metadata = SerMetadata {
            observer: "PlanetCapture Rust".to_owned(),
            instrument: context.camera_name.clone(),
            telescope: context.telescope_name.clone(),
            camera: context.camera_name.clone(),
            target: context.target_name.clone(),
            filter: context.filter_name.clone(),
            session_note: String::new(),
            exposure_microseconds: context.exposure_microseconds,
            gain: context.gain,
            binning: context.binning,
            start_time_local,
            start_time_utc,
        };
        match engine.start_recording_with_limits(&planned.path, metadata, limits) {
            Ok(()) => {
                self.status = format!("SER 录制中：{}", planned.path.display());
                self.last_recording = None;
                self.save_settings_silent();
                Ok(planned.path)
            }
            Err(error) => Err(error),
        }
    }

    fn process_sequence_actions(&mut self) {
        self.poll_pending_sequence_action();
        if self.pending_sequence.is_some() {
            return;
        }
        let Some(request) = self.sequence.try_recv_action() else {
            return;
        };
        self.handle_sequence_request(request);
    }

    fn execute_safety_actions(&mut self, actions: Vec<SafetyAction>) {
        self.sequence.cancel();
        self.multi_camera_workspace.stop_all();
        let mut messages = Vec::new();
        for action in actions {
            let result = match action {
                SafetyAction::StopRecording => {
                    if self.recording() {
                        self.stop_recording().map(|_| ())
                    } else {
                        Ok(())
                    }
                }
                SafetyAction::StopGuiding => {
                    self.guiding.stop_guiding();
                    Ok(())
                }
                SafetyAction::ParkMount => self.ascom_devices.invoke_on_device(
                    AscomDeviceType::Telescope,
                    "Park",
                    Vec::new(),
                ),
                SafetyAction::CloseCover => self.ascom_devices.invoke_on_device(
                    AscomDeviceType::CoverCalibrator,
                    "CloseCover",
                    Vec::new(),
                ),
                SafetyAction::PowerOff => self.ascom_devices.invoke_on_device(
                    AscomDeviceType::Switch,
                    "SetSwitch",
                    vec![ComValue::I32(0), ComValue::Bool(false)],
                ),
            };
            if let Err(error) = result {
                messages.push(format!("{action:?}: {error}"));
            }
        }
        self.status = if messages.is_empty() {
            "安全联锁动作已执行".to_owned()
        } else {
            format!("安全联锁部分动作失败：{}", messages.join("；"))
        };
    }

    fn poll_pending_sequence_action(&mut self) {
        let Some(pending) = self.pending_sequence.take() else {
            return;
        };
        if self.sequence.is_cancelled() {
            if self.recording() {
                let _ = self.stop_recording();
            }
            match pending {
                PendingSequenceAction::Capture { reply }
                | PendingSequenceAction::Condition { reply, .. } => {
                    let _ = reply.send(Err("Sequence cancelled".to_owned()));
                }
            }
            return;
        }
        match pending {
            PendingSequenceAction::Capture { reply } => {
                if self.recording() {
                    self.pending_sequence = Some(PendingSequenceAction::Capture { reply });
                } else {
                    let _ = reply.send(Ok(()));
                }
            }
            PendingSequenceAction::Condition {
                reply,
                condition,
                deadline,
            } => {
                if self.sequence_condition_met(&condition) {
                    let _ = reply.send(Ok(()));
                } else if Instant::now() >= deadline {
                    let _ = reply.send(Err("Sequence condition timed out".to_owned()));
                } else {
                    self.pending_sequence = Some(PendingSequenceAction::Condition {
                        reply,
                        condition,
                        deadline,
                    });
                }
            }
        }
    }

    fn sequence_condition_met(&self, condition: &PendingSequenceCondition) -> bool {
        match condition {
            PendingSequenceCondition::Guiding => {
                self.built_in_guiding.is_active() || self.guiding.snapshot().app_state == "Guiding"
            }
            PendingSequenceCondition::Safety => self
                .ascom_devices
                .device_value(AscomDeviceType::SafetyMonitor, "IsSafe")
                .and_then(planetcapture_core::ComValue::as_bool)
                .unwrap_or(false),
            PendingSequenceCondition::Altitude(minimum_millidegrees) => self
                .ascom_devices
                .device_value(AscomDeviceType::Telescope, "Altitude")
                .and_then(planetcapture_core::ComValue::as_f64)
                .is_some_and(|altitude| altitude >= *minimum_millidegrees as f64 / 1000.0),
            PendingSequenceCondition::Device {
                device_type,
                member,
                expected,
            } => self
                .ascom_devices
                .device_value(*device_type, member)
                .is_some_and(|actual| com_value_matches(actual, expected)),
            PendingSequenceCondition::Time(target) => unix_seconds() >= *target,
        }
    }

    fn handle_sequence_request(&mut self, request: SequenceActionRequest) {
        let SequenceActionRequest {
            step,
            capture_suffix,
            reply,
        } = request;
        let immediate = match step.action {
            SequenceAction::Capture
            | SequenceAction::CaptureFrames
            | SequenceAction::CaptureMegabytes => {
                if self.recording() {
                    let _ = reply.send(Err("A capture is already running".to_owned()));
                    return;
                }
                let limits = match step.action {
                    SequenceAction::Capture => CaptureLimits {
                        maximum_duration_seconds: Some(step.duration.as_secs_f64()),
                        maximum_frames: None,
                        maximum_bytes: None,
                    },
                    SequenceAction::CaptureFrames => CaptureLimits {
                        maximum_duration_seconds: None,
                        maximum_frames: Some(step.value.max(1) as u64),
                        maximum_bytes: None,
                    },
                    SequenceAction::CaptureMegabytes => CaptureLimits {
                        maximum_duration_seconds: None,
                        maximum_frames: None,
                        maximum_bytes: Some(step.value.max(1) as u64 * 1024 * 1024),
                    },
                    _ => unreachable!(),
                };
                match self.begin_recording_with_limits_and_suffix(limits, Some(&capture_suffix)) {
                    Ok(_) => {
                        self.pending_sequence = Some(PendingSequenceAction::Capture { reply });
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
                return;
            }
            SequenceAction::WaitGuiding => {
                self.set_sequence_condition(
                    reply,
                    PendingSequenceCondition::Guiding,
                    Instant::now() + step.duration,
                );
                return;
            }
            SequenceAction::RequireSafe => {
                self.set_sequence_condition(
                    reply,
                    PendingSequenceCondition::Safety,
                    Instant::now() + step.duration,
                );
                return;
            }
            SequenceAction::WaitAltitude => {
                self.set_sequence_condition(
                    reply,
                    PendingSequenceCondition::Altitude(step.value),
                    Instant::now() + step.duration,
                );
                return;
            }
            SequenceAction::WaitUntilTime => {
                let target =
                    DateTime::parse_from_str(&step.text_arguments[0], "%Y-%m-%dT%H:%M:%SZ")
                        .map(|value| value.timestamp())
                        .unwrap_or(i64::MAX);
                self.set_sequence_condition(
                    reply,
                    PendingSequenceCondition::Time(target),
                    Instant::now() + Duration::from_secs(24 * 60 * 60),
                );
                return;
            }
            SequenceAction::WaitDevice => {
                let Some(device_type) = ascom_device_type(&step.text_arguments[0]) else {
                    let _ = reply.send(Err(format!(
                        "Unknown sequence device {}",
                        step.text_arguments[0]
                    )));
                    return;
                };
                self.set_sequence_condition(
                    reply,
                    PendingSequenceCondition::Device {
                        device_type,
                        member: step.text_arguments[1].clone(),
                        expected: step.text_arguments[2].clone(),
                    },
                    Instant::now() + step.duration,
                );
                return;
            }
            SequenceAction::SelectFilter => self.execute_ascom_sequence_step(
                AscomDeviceType::FilterWheel,
                "write",
                "Position",
                vec![planetcapture_core::ComValue::I32(step.value as i32)],
            ),
            SequenceAction::MoveFocuser => self.execute_ascom_sequence_step(
                AscomDeviceType::Focuser,
                "invoke",
                "Move",
                vec![planetcapture_core::ComValue::I32(step.value as i32)],
            ),
            SequenceAction::SlewCoordinates => self.execute_ascom_sequence_step(
                AscomDeviceType::Telescope,
                "invoke",
                "SlewToCoordinatesAsync",
                vec![
                    planetcapture_core::ComValue::F64(step.arguments[0] as f64 / 1_000_000.0),
                    planetcapture_core::ComValue::F64(step.arguments[1] as f64 / 1_000_000.0),
                ],
            ),
            SequenceAction::SetTracking => self.execute_ascom_sequence_step(
                AscomDeviceType::Telescope,
                "write",
                "Tracking",
                vec![planetcapture_core::ComValue::Bool(step.value != 0)],
            ),
            SequenceAction::SetTrackingRate => self.execute_ascom_sequence_step(
                AscomDeviceType::Telescope,
                "write",
                "TrackingRate",
                vec![planetcapture_core::ComValue::I32(step.value as i32)],
            ),
            SequenceAction::ParkMount => self.execute_ascom_sequence_step(
                AscomDeviceType::Telescope,
                "invoke",
                "Park",
                Vec::new(),
            ),
            SequenceAction::UnparkMount => self.execute_ascom_sequence_step(
                AscomDeviceType::Telescope,
                "invoke",
                "Unpark",
                Vec::new(),
            ),
            SequenceAction::AbortMountSlew => self.execute_ascom_sequence_step(
                AscomDeviceType::Telescope,
                "invoke",
                "AbortSlew",
                Vec::new(),
            ),
            SequenceAction::SetExposure
            | SequenceAction::SetGain
            | SequenceAction::SetFrameRate
            | SequenceAction::SetBinning
            | SequenceAction::SetRoi
            | SequenceAction::SetMaximumRoi => self.execute_camera_sequence_step(&step),
            SequenceAction::Dither => {
                if self.guiding.is_connected() {
                    self.guiding.dither(step.value as f64 / 1000.0);
                    Ok(())
                } else {
                    Err("PHD2 is not connected for dither".to_owned())
                }
            }
            SequenceAction::Accessory => self.execute_accessory_sequence_step(&step),
            SequenceAction::CenterTarget => Err("CenterTarget is not configured".to_owned()),
            SequenceAction::SlewTarget => self
                .target_planner_workspace
                .target_for_sequence(&step.text_arguments[0])
                .map_or_else(
                    || Err(format!("未知目标 {}", step.text_arguments[0])),
                    |target| {
                        self.ascom_devices.invoke_on_device(
                            AscomDeviceType::Telescope,
                            "SlewToCoordinatesAsync",
                            vec![
                                ComValue::F64(target.right_ascension_hours),
                                ComValue::F64(target.declination_degrees),
                            ],
                        )
                    },
                ),
            SequenceAction::Wait => Ok(()),
            other => Err(format!("Unsupported sequence action {other:?}")),
        };
        let _ = reply.send(immediate);
    }

    fn set_sequence_condition(
        &mut self,
        reply: mpsc::SyncSender<Result<(), String>>,
        condition: PendingSequenceCondition,
        deadline: Instant,
    ) {
        if self.sequence_condition_met(&condition) {
            let _ = reply.send(Ok(()));
        } else {
            self.pending_sequence = Some(PendingSequenceAction::Condition {
                reply,
                condition,
                deadline,
            });
        }
    }

    fn execute_ascom_sequence_step(
        &mut self,
        device_type: AscomDeviceType,
        operation: &str,
        member: &str,
        arguments: Vec<planetcapture_core::ComValue>,
    ) -> Result<(), String> {
        if operation == "write" {
            let value = arguments
                .into_iter()
                .next()
                .ok_or_else(|| "ASCOM write requires one value".to_owned())?;
            self.ascom_devices
                .write_on_device(device_type, member, value)
        } else {
            self.ascom_devices
                .invoke_on_device(device_type, member, arguments)
        }
    }

    fn execute_camera_sequence_step(
        &mut self,
        step: &planetcapture_core::SequenceStep,
    ) -> Result<(), String> {
        let engine = self
            .engine
            .as_mut()
            .ok_or_else(|| "Camera is not running".to_owned())?;
        let mut requested = engine.camera_settings();
        match step.action {
            SequenceAction::SetExposure => requested.exposure_microseconds = step.value,
            SequenceAction::SetGain => requested.gain = step.value,
            SequenceAction::SetFrameRate => {
                requested.requested_frames_per_second = step.value as f64 / 1000.0;
                self.settings.simulator.frames_per_second = requested.requested_frames_per_second;
            }
            SequenceAction::SetBinning => requested.binning = step.value as u32,
            SequenceAction::SetRoi => {
                requested.roi = planetcapture_core::Roi {
                    x: step.arguments[0] as u32,
                    y: step.arguments[1] as u32,
                    width: step.arguments[2] as u32,
                    height: step.arguments[3] as u32,
                };
            }
            SequenceAction::SetMaximumRoi => {
                requested.roi = planetcapture_core::Roi {
                    x: 0,
                    y: 0,
                    width: engine.capabilities().roi.width,
                    height: engine.capabilities().roi.height,
                };
            }
            _ => {}
        }
        engine.apply_camera_settings(&requested)?;
        let accepted = requested;
        self.settings.capture_defaults.exposure_microseconds = accepted.exposure_microseconds;
        self.settings.capture_defaults.gain = accepted.gain;
        self.settings.capture_defaults.binning = accepted.binning;
        Ok(())
    }

    fn execute_accessory_sequence_step(
        &mut self,
        step: &planetcapture_core::SequenceStep,
    ) -> Result<(), String> {
        let device_type = ascom_device_type(&step.text_arguments[0])
            .ok_or_else(|| format!("Unknown accessory {}", step.text_arguments[0]))?;
        let arguments = step.text_arguments[2..]
            .iter()
            .filter(|value| !value.is_empty())
            .map(|value| {
                value
                    .parse::<f64>()
                    .map(planetcapture_core::ComValue::F64)
                    .map_err(|_| format!("Invalid accessory argument {value}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.ascom_devices
            .invoke_on_device(device_type, &step.text_arguments[1], arguments)
    }

    fn stop_recording(&mut self) -> Result<RecordingSummary, String> {
        let Some(engine) = &mut self.engine else {
            return Err("相机未运行".to_owned());
        };
        match engine.stop_recording() {
            Ok(summary) => {
                self.status = summarize_recording(&summary);
                self.last_recording = Some(summary.clone());
                Ok(summary)
            }
            Err(error) => {
                self.status = format!("停止录制失败：{error}");
                Err(error)
            }
        }
    }

    fn add_recording_marker(&mut self) {
        let Some(engine) = &self.engine else {
            self.status = "相机未运行".to_owned();
            return;
        };
        let label = if self.marker_label.trim().is_empty() {
            format!("现场标记 {}", engine.current_recording_frames())
        } else {
            self.marker_label.trim().to_owned()
        };
        match engine.add_recording_marker(label.clone()) {
            Ok(()) => {
                self.status = format!("已添加标记：{label}");
                self.marker_label.clear();
            }
            Err(error) => self.status = format!("无法添加标记：{error}"),
        }
    }

    fn process_remote_commands(&mut self) {
        while let Some(command) = self.remote_api.try_recv_command() {
            match command {
                ApiCommand::StartCapture { reply } => {
                    if self.recording() {
                        let _ =
                            reply.send(CommandResponse::failure("A capture is already running"));
                        continue;
                    }
                    self.start_recording();
                    let result = if self.recording() {
                        CommandResponse::success("Capture started")
                    } else {
                        CommandResponse::failure(self.status.clone())
                    };
                    let _ = reply.send(result);
                }
                ApiCommand::StopCapture { reply } => {
                    if !self.recording() {
                        let _ = reply.send(CommandResponse::failure("No capture is running"));
                        continue;
                    }
                    let result = match self.stop_recording() {
                        Ok(_) => CommandResponse::success("Capture stopped safely"),
                        Err(error) => CommandResponse::failure(error),
                    };
                    let _ = reply.send(result);
                }
                ApiCommand::Automation { route, body, reply } => {
                    let response = self.handle_automation_request(&route, &body);
                    let _ = reply.send(response);
                }
            }
        }
    }

    fn handle_automation_request(
        &mut self,
        route: &str,
        body: &serde_json::Value,
    ) -> CommandResponse {
        match route {
            "catalog" => {
                let mut response = CommandResponse::success("Automation catalog");
                let mut actions = vec![
                    json!({
                        "id": "camera/connect",
                        "label": "主相机 · 连接",
                        "fields": [],
                        "available": self.engine.is_none()
                    }),
                    json!({
                        "id": "camera/preview",
                        "label": "主相机 · 开始预览",
                        "fields": [],
                        "available": self.engine.is_none()
                    }),
                    json!({
                        "id": "camera/stopPreview",
                        "label": "主相机 · 停止预览",
                        "fields": [],
                        "available": self.engine.is_some()
                    }),
                    json!({
                        "id": "camera/disconnect",
                        "label": "主相机 · 断开",
                        "fields": [],
                        "available": self.engine.is_some()
                    }),
                ];
                let profile_names = self
                    .settings
                    .device_profiles
                    .iter()
                    .map(|profile| profile.name.clone())
                    .collect::<Vec<_>>();
                if !profile_names.is_empty() {
                    actions.push(json!({
                        "id": "profile/connect",
                        "label": "设备预设 · 一键连接",
                        "fields": [
                            catalog_choice_field(
                                "profile",
                                "设备预设",
                                profile_names.clone(),
                                profile_names
                                    .iter()
                                    .position(|name| name == &self.device_profile_name)
                                    .unwrap_or(0)
                            )
                        ],
                        "available": true
                    }));
                }
                if let Some(engine) = &self.engine {
                    let current = engine.camera_settings();
                    let capabilities = engine.capabilities();
                    let pixel_formats = capabilities
                        .pixel_formats
                        .iter()
                        .map(|format| format!("{format:?}"))
                        .collect::<Vec<_>>();
                    let binning_modes = capabilities
                        .binning_modes
                        .iter()
                        .map(|value| value.to_string())
                        .collect::<Vec<_>>();
                    let current_format = pixel_formats
                        .iter()
                        .position(|name| name == &format!("{:?}", current.pixel_format))
                        .unwrap_or(0);
                    let current_binning = binning_modes
                        .iter()
                        .position(|value| *value == current.binning.to_string())
                        .unwrap_or(0);
                    actions.push(json!({
                        "id": "camera-settings/main/image",
                        "label": "主相机 · 应用格式 / ROI / 帧率",
                        "fields": [
                            catalog_choice_field("imageFormat", "像素格式", pixel_formats, current_format),
                            catalog_choice_field("binning", "像素合并", binning_modes, current_binning),
                            catalog_number_field("roiX", "ROI 起点 X", f64::from(current.roi.x), 0.0, f64::from(capabilities.roi.width.saturating_sub(1)), 0),
                            catalog_number_field("roiY", "ROI 起点 Y", f64::from(current.roi.y), 0.0, f64::from(capabilities.roi.height.saturating_sub(1)), 0),
                            catalog_number_field("roiWidth", "ROI 宽度", f64::from(current.roi.width), 1.0, f64::from(capabilities.roi.width), 0),
                            catalog_number_field("roiHeight", "ROI 高度", f64::from(current.roi.height), 1.0, f64::from(capabilities.roi.height), 0),
                            catalog_number_field("fps", "目标帧率", current.requested_frames_per_second, 0.1, 1_000.0, 3)
                        ],
                        "available": !engine.is_recording()
                    }));
                    actions.push(json!({
                        "id": "camera-settings/main/fullFrame",
                        "label": "主相机 · 最大分辨率",
                        "fields": [],
                        "available": !engine.is_recording()
                    }));
                    for control in engine.camera_controls() {
                        let fields = if control.momentary {
                            Vec::new()
                        } else {
                            vec![
                                catalog_number_field(
                                    "value",
                                    &control.display_name,
                                    control.range.default_value as f64 * control.display_scale,
                                    control.range.minimum as f64 * control.display_scale,
                                    control.range.maximum as f64 * control.display_scale,
                                    control.display_decimals,
                                ),
                                json!({
                                    "name": "automatic",
                                    "label": "SDK 自动模式",
                                    "type": "bool",
                                    "value": false
                                }),
                            ]
                        };
                        actions.push(json!({
                            "id": format!(
                                "camera-settings/main/control/{}",
                                control.key
                            ),
                            "label": format!("主相机 · {}", control.display_name),
                            "fields": fields,
                            "available": !engine.is_recording() || !control.momentary
                        }));
                    }
                }
                actions.extend([
                    json!({
                        "id": "sun/slew",
                        "label": "指向页 · 指向太阳并跟踪",
                        "fields": [],
                        "available": self.ascom_devices.is_connected(AscomDeviceType::Telescope)
                    }),
                    json!({
                        "id": "sun/center",
                        "label": "太阳位置居中（等待 PlanetCapture 实现）",
                        "fields": [],
                        "available": false
                    }),
                    json!({
                        "id": "capture",
                        "label": "主控台 · 拍摄一段（使用当前设置）",
                        "fields": [],
                        "available": true
                    }),
                    json!({
                        "id": "autorun",
                        "label": "运行当前序列",
                        "fields": [],
                        "available": true
                    }),
                    json!({
                        "id": "script",
                        "label": "运行指定序列脚本",
                        "fields": [{
                            "name": "script",
                            "label": "脚本正文",
                            "type": "text",
                            "value": ""
                        }],
                        "available": true
                    }),
                    json!({
                        "id": "autofocus",
                        "label": "主控台 · 自动调焦",
                        "fields": [
                            catalog_choice_field("focuser", "电调焦实例", vec!["自动选择已连接设备".to_owned()], 0),
                            catalog_number_field("step", "扫描步长", 100.0, 1.0, 100_000.0, 0),
                            catalog_number_field("settleMs", "停稳等待 ms", 800.0, 0.0, 60_000.0, 0)
                        ],
                        "available": !self.focus_workspace.is_active()
                    }),
                    json!({
                        "id": "tuning",
                        "label": "主控台 · 自动调谐",
                        "fields": [
                            catalog_choice_field("focuser", "电调焦实例", vec!["自动选择已连接设备".to_owned()], 0),
                            catalog_number_field("step", "扫描步长", 100.0, 1.0, 100_000.0, 0),
                            catalog_number_field("settleMs", "停稳等待 ms", 800.0, 0.0, 60_000.0, 0)
                        ],
                        "available": !self.focus_workspace.is_active()
                    }),
                    json!({
                        "id": "multi-camera/start",
                        "label": "多相机 · 同步开始录像",
                        "fields": [],
                        "available": !self.multi_camera_workspace.is_recording()
                    }),
                    json!({
                        "id": "multi-camera/stop",
                        "label": "多相机 · 安全停止",
                        "fields": [],
                        "available": self.multi_camera_workspace.is_recording()
                    }),
                    json!({
                        "id": "wait",
                        "label": "等待",
                        "fields": [{
                            "name": "seconds",
                            "label": "秒",
                            "type": "number",
                            "minimum": 0,
                            "maximum": 86400,
                            "decimals": 0,
                            "value": 5
                        }],
                        "available": true
                    }),
                ]);
                actions.extend(self.ascom_devices.automation_actions());
                response.result = json!({
                    "version": 1,
                    "profiles": profile_names,
                    "selectedProfile": self.device_profile_name,
                    "actions": actions
                });
                response
            }
            "job" => {
                let mut response = CommandResponse::success("Automation job");
                response.result = json!({"job": self.automation_job});
                response
            }
            "run" => self.start_automation_job(body),
            _ => CommandResponse::failure("Unknown automation endpoint"),
        }
    }

    fn apply_camera_automation(&mut self, parameters: &Value) -> Result<(), String> {
        let engine = self
            .engine
            .as_mut()
            .ok_or_else(|| "主相机未连接".to_owned())?;
        let capabilities = engine.capabilities();
        let mut requested = engine.camera_settings();
        if parameters
            .get("useFullFrame")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            requested.roi = planetcapture_core::Roi {
                x: 0,
                y: 0,
                width: capabilities.roi.width,
                height: capabilities.roi.height,
            };
        } else {
            if let Some(index) = parameters
                .get("imageFormat")
                .and_then(Value::as_u64)
                .and_then(|index| usize::try_from(index).ok())
            {
                requested.pixel_format = *capabilities
                    .pixel_formats
                    .get(index)
                    .ok_or_else(|| "像素格式选项超出范围".to_owned())?;
            }
            if let Some(index) = parameters
                .get("binning")
                .and_then(Value::as_u64)
                .and_then(|index| usize::try_from(index).ok())
            {
                requested.binning = *capabilities
                    .binning_modes
                    .get(index)
                    .ok_or_else(|| "Binning 选项超出范围".to_owned())?;
            }
            requested.roi.x = parameter_u32(parameters, "roiX").unwrap_or(requested.roi.x);
            requested.roi.y = parameter_u32(parameters, "roiY").unwrap_or(requested.roi.y);
            requested.roi.width =
                parameter_u32(parameters, "roiWidth").unwrap_or(requested.roi.width);
            requested.roi.height =
                parameter_u32(parameters, "roiHeight").unwrap_or(requested.roi.height);
            if let Some(fps) = parameters.get("fps").and_then(Value::as_f64) {
                requested.requested_frames_per_second = fps;
            }
        }
        if requested.roi.x.saturating_add(requested.roi.width) > capabilities.roi.width
            || requested.roi.y.saturating_add(requested.roi.height) > capabilities.roi.height
            || requested.roi.width == 0
            || requested.roi.height == 0
            || !requested.requested_frames_per_second.is_finite()
            || requested.requested_frames_per_second <= 0.0
        {
            return Err("相机 ROI 或帧率无效".to_owned());
        }
        engine
            .apply_camera_settings(&requested)
            .map_err(|error| error.to_string())?;
        self.settings.capture_defaults.exposure_microseconds = requested.exposure_microseconds;
        self.settings.capture_defaults.gain = requested.gain;
        self.settings.capture_defaults.binning = requested.binning;
        self.save_settings_silent();
        Ok(())
    }

    fn apply_camera_control_automation(
        &mut self,
        action: &str,
        parameters: &Value,
    ) -> Result<(), String> {
        let key = action
            .strip_prefix("camera-settings/main/control/")
            .ok_or_else(|| "invalid camera control action".to_owned())?;
        let engine = self
            .engine
            .as_mut()
            .ok_or_else(|| "主相机未连接".to_owned())?;
        let control = engine
            .camera_controls()
            .into_iter()
            .find(|control| control.key == key)
            .ok_or_else(|| format!("相机参数不存在：{key}"))?;
        let value = if control.momentary {
            1
        } else {
            let display = parameters
                .get("value")
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("缺少相机参数值：{key}"))?;
            let scale = if control.display_scale.abs() < 1e-12 {
                1.0
            } else {
                control.display_scale
            };
            (display / scale).round() as i64
        };
        let automatic = parameters
            .get("automatic")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let result = engine
            .set_camera_control(control.id, value, automatic)
            .map(|_| ())
            .map_err(|error| format!("{} 失败：{error}", control.display_name));
        if result.is_ok() {
            self.remember_camera_settings();
        }
        result
    }

    fn start_automation_job(&mut self, body: &serde_json::Value) -> CommandResponse {
        let phase = self
            .automation_job
            .get("phase")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("idle");
        if phase == "running" {
            return CommandResponse::failure("上一动作尚未完成");
        }
        let action = body
            .get("action")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let stop_override = matches!(
            action,
            "camera/disconnect"
                | "camera/stopPreview"
                | "multi-camera/stop"
                | "device/Telescope/1/mountAbortButton"
                | "device/CoverCalibrator/1/coverStopButton"
                | "device/Dome/1/domeAbortButton"
        );
        if (self.sequence.is_active() || self.recording()) && !stop_override {
            return CommandResponse::failure("PlanetCapture 正在执行其他任务");
        }
        let parameters = body.get("parameters").cloned().unwrap_or_else(|| json!({}));
        let job_id = format!("{}-{}", unix_milliseconds(), self.stats.produced_frames);
        let started = match action {
            "capture" => {
                self.start_recording();
                if self.recording() {
                    Ok(())
                } else {
                    Err(self.status.clone())
                }
            }
            "autorun" => {
                let script = self.sequence.script().to_owned();
                self.sequence.start_script(script)
            }
            "script" => parameters
                .get("script")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "缺少脚本正文".to_owned())
                .and_then(|script| self.sequence.start_script(script.to_owned())),
            "wait" => {
                let seconds = parameters
                    .get("seconds")
                    .and_then(serde_json::Value::as_u64)
                    .filter(|seconds| *seconds <= 86_400);
                if let Some(seconds) = seconds {
                    self.automation_wait_until =
                        Some(Instant::now() + Duration::from_secs(seconds));
                    Ok(())
                } else {
                    Err("等待秒数无效".to_owned())
                }
            }
            "sun/slew" => {
                if !parameters
                    .get("solarSafetyConfirmed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    Err("请先确认太阳滤镜与光路安全".to_owned())
                } else if let Some(target) =
                    self.target_planner_workspace.target_for_sequence("SUN")
                {
                    self.ascom_devices
                        .telescope_slew_to(target.right_ascension_hours, target.declination_degrees)
                } else {
                    Err("无法取得当前太阳坐标".to_owned())
                }
            }
            "sun/center" => Err("太阳居中尚未实现".to_owned()),
            "profile/connect" => {
                let name = parameters
                    .get("profile")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        parameters
                            .get("profile")
                            .and_then(Value::as_u64)
                            .and_then(|index| usize::try_from(index).ok())
                            .and_then(|index| self.settings.device_profiles.get(index))
                            .map(|profile| profile.name.clone())
                    });
                name.ok_or_else(|| "缺少设备预设".to_owned())
                    .and_then(|name| self.apply_device_profile(&name, true))
            }
            "camera/connect" | "camera/preview" => {
                if self.engine.is_none() {
                    self.switch_selected_camera();
                }
                if self.engine.is_some() {
                    Ok(())
                } else {
                    Err(self.status.clone())
                }
            }
            "camera/disconnect" | "camera/stopPreview" => {
                if self.recording() {
                    return CommandResponse::failure("录制中不能断开相机");
                }
                self.engine = None;
                self.preview = PreviewState::new();
                self.analysis = None;
                self.last_analysis_sequence = 0;
                Ok(())
            }
            "camera-settings/main/image" => self.apply_camera_automation(&parameters),
            "camera-settings/main/fullFrame" => self.apply_camera_automation(&json!({
                "useFullFrame": true
            })),
            action if action.starts_with("camera-settings/main/control/") => {
                self.apply_camera_control_automation(action, &parameters)
            }
            "autofocus" | "tuning" => {
                if !self.ascom_devices.is_connected(AscomDeviceType::Focuser) {
                    return CommandResponse::failure("电调焦尚未连接");
                }
                let step = parameter_i64(&parameters, "step").unwrap_or(100) as i32;
                let settle = parameter_i64(&parameters, "settleMs").unwrap_or(800) as u64;
                self.focus_workspace
                    .start_automation(action == "tuning", step, settle)
            }
            "multi-camera/start" => self
                .multi_camera_workspace
                .start_synchronized(&self.settings.file_naming, &self.naming_context()),
            "multi-camera/stop" => {
                self.multi_camera_workspace.stop_all();
                Ok(())
            }
            action if action.starts_with("device/") => self
                .ascom_devices
                .run_automation_action(action, &parameters),
            _ => Err(format!("Automation action {action} was rejected")),
        };
        if let Err(error) = started {
            return CommandResponse::failure(if action.is_empty() {
                "Missing automation action".to_owned()
            } else {
                error
            });
        }
        self.automation_job = json!({
            "id": job_id,
            "action": action,
            "phase": "running",
            "message": "执行中"
        });
        let mut response = CommandResponse::success("Automation action accepted");
        response.result = json!({"job": self.automation_job});
        response
    }

    fn poll_automation_job(&mut self) {
        if self
            .automation_job
            .get("phase")
            .and_then(serde_json::Value::as_str)
            != Some("running")
        {
            return;
        }
        let action = self
            .automation_job
            .get("action")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let mut forced_failed = false;
        let mut completion_message = "动作完成".to_owned();
        let finished = match action.as_str() {
            "capture" => !self.recording(),
            "autorun" | "script" => !self.sequence.is_active(),
            "wait" => self
                .automation_wait_until
                .is_some_and(|deadline| Instant::now() >= deadline),
            "profile/connect" => {
                let connected = self.engine.is_some()
                    && self
                        .profile_connect_targets
                        .iter()
                        .all(|(device_type, instance)| {
                            self.ascom_devices
                                .is_instance_connected(*device_type, *instance)
                        });
                if connected {
                    self.profile_connect_targets.clear();
                    self.profile_connect_deadline = None;
                    completion_message = "设备预设已连接".to_owned();
                    true
                } else if self
                    .profile_connect_deadline
                    .is_some_and(|deadline| Instant::now() >= deadline)
                {
                    forced_failed = true;
                    completion_message = "设备预设连接超时".to_owned();
                    self.profile_connect_targets.clear();
                    self.profile_connect_deadline = None;
                    true
                } else {
                    false
                }
            }
            "autofocus" | "tuning" => {
                if !self.focus_workspace.is_active() {
                    forced_failed = self.focus_workspace.status().contains("失败");
                    completion_message = self.focus_workspace.status().to_owned();
                }
                !self.focus_workspace.is_active()
            }
            "multi-camera/start" => {
                if !self.multi_camera_workspace.is_recording() {
                    forced_failed = true;
                    completion_message = "多相机同步录像未启动".to_owned();
                }
                !self.multi_camera_workspace.is_recording()
            }
            action if action.starts_with("device/") || action == "sun/slew" => {
                match self.ascom_devices.poll_automation_completion() {
                    None => false,
                    Some(Ok(message)) => {
                        completion_message = message;
                        true
                    }
                    Some(Err(error)) => {
                        forced_failed = true;
                        completion_message = error;
                        true
                    }
                }
            }
            _ => true,
        };
        if !finished {
            return;
        }
        let failed = forced_failed
            || (action == "autorun" || action == "script")
                && (self.sequence.status().contains("失败")
                    || self.sequence.status().contains("错误"));
        if let Some(object) = self.automation_job.as_object_mut() {
            object.insert(
                "phase".to_owned(),
                Value::String(if failed { "failed" } else { "completed" }.to_owned()),
            );
            object.insert(
                "message".to_owned(),
                Value::String(if failed {
                    if action == "autorun" || action == "script" {
                        self.sequence.status().to_owned()
                    } else {
                        completion_message
                    }
                } else {
                    completion_message
                }),
            );
        }
        self.automation_wait_until = None;
        self.profile_connect_deadline = None;
    }

    fn refresh_remote_status(&self) {
        let (camera, state, recorded_frames) = if let Some(engine) = &self.engine {
            let recorded = engine.current_recording_frames();
            let state = if engine.is_recording() {
                "Recording"
            } else {
                "Streaming"
            };
            (engine.driver_info().display_name, state, recorded)
        } else {
            ("None".to_owned(), "Idle", 0)
        };
        let analysis = self.analysis.as_ref();
        let phd2 = self.guiding.snapshot();
        let phd2_guiding = matches!(phd2.app_state.as_str(), "Guiding" | "LostLock");
        let mut status = json!({
            "application": "PlanetCapture",
            "state": state,
            "camera": camera,
            "receivedFrames": self.stats.produced_frames,
            "recordedFrames": recorded_frames,
            "driverDroppedFrames": self.stats.driver_dropped_frames,
            "sdkDroppedFrames": self.stats.sdk_dropped_frames,
            "autorun": false,
            "liveStackFrames": 0,
            "guidingActive": self.built_in_guiding.is_active() || phd2_guiding,
            "guidingSamples": self.built_in_guiding.sample_count().max(phd2.guide_steps),
            "ramBufferMiB": 0,
            "preRecordSeconds": 0,
            "qualityRejectedFrames": 0,
            "autoExposureEnabled": self.auto_exposure,
            "autoExposureTargetPercent": 50.0,
            "seeingTriggerArmed": false,
            "seeingTriggeredCapture": false,
            "seeingTriggerCaptures": 0,
            "recorderQueueDepth": self.stats.recorder_queue_depth,
            "recorderDroppedFrames": self.stats.recorder_dropped_frames,
        });
        if let Some(analysis) = analysis
            && let Some(object) = status.as_object_mut()
        {
            object.insert("quality".to_owned(), json!(analysis.quality_score));
            object.insert("minimumLuma".to_owned(), json!(analysis.minimum_luma));
            object.insert("meanLuma".to_owned(), json!(analysis.mean_luma));
            object.insert("maximumLuma".to_owned(), json!(analysis.maximum_luma));
            object.insert("contrast".to_owned(), json!(analysis.contrast));
            object.insert(
                "saturatedFraction".to_owned(),
                json!(analysis.saturated_fraction),
            );
            object.insert("centroidX".to_owned(), json!(analysis.centroid_x));
            object.insert("centroidY".to_owned(), json!(analysis.centroid_y));
            object.insert("objectDetected".to_owned(), json!(analysis.object_detected));
            object.insert("objectClipped".to_owned(), json!(analysis.object_clipped));
            object.insert(
                "equivalentDiameter".to_owned(),
                json!(analysis.equivalent_diameter),
            );
            object.insert(
                "objectDetectionThreshold".to_owned(),
                json!(analysis.object_detection_threshold),
            );
            object.insert(
                "featureDetected".to_owned(),
                json!(analysis.feature_detected),
            );
            object.insert("featureX".to_owned(), json!(analysis.feature_x));
            object.insert("featureY".to_owned(), json!(analysis.feature_y));
        }
        self.remote_api.set_status(status);
    }

    fn diagnostics_value(&self) -> Value {
        let camera = self.engine.as_ref().map(|engine| {
            let info = engine.driver_info();
            let statistics = engine.driver_statistics();
            json!({
                "driver": info.driver_name,
                "displayName": if info.id.starts_with("network:") {
                    "network camera (address redacted)".to_owned()
                } else {
                    info.display_name
                },
                "idScheme": info.id.split(':').next().unwrap_or("unknown"),
                "settings": {
                    "exposureMicroseconds": engine.camera_settings().exposure_microseconds,
                    "gain": engine.camera_settings().gain,
                    "binning": engine.camera_settings().binning,
                    "pixelFormat": format!("{:?}", engine.camera_settings().pixel_format),
                    "roi": engine.camera_settings().roi,
                    "fps": engine.camera_settings().requested_frames_per_second
                },
                "statistics": {
                    "driverDroppedFrames": statistics.frames_dropped_by_driver,
                    "sdkDroppedFrames": statistics.frames_dropped_by_sdk,
                    "lastError": statistics.last_error
                },
                "reconnect": engine.reconnect_diagnostics()
            })
        });
        let analysis = self.analysis.as_ref().map(|analysis| {
            json!({
                "sequence": analysis.sequence,
                "width": analysis.width,
                "height": analysis.height,
                "meanLuma": analysis.mean_luma,
                "minimumLuma": analysis.minimum_luma,
                "maximumLuma": analysis.maximum_luma,
                "contrast": analysis.contrast,
                "saturationFraction": analysis.saturated_fraction,
                "sharpness": analysis.sharpness,
                "qualityScore": analysis.quality_score,
                "objectDetected": analysis.object_detected,
                "objectClipped": analysis.object_clipped,
                "centroid": {
                    "x": analysis.centroid_x,
                    "y": analysis.centroid_y,
                    "diameter": analysis.equivalent_diameter
                }
            })
        });
        let last_recording = self.last_recording.as_ref().map(|summary| {
            json!({
                "file": redacted_path(&summary.path),
                "manifest": summary.manifest_path.as_ref().map(redacted_path),
                "framesWritten": summary.frames_written,
                "framesDropped": summary.frames_dropped,
                "stopReason": summary.stop_reason
            })
        });
        json!({
            "schemaVersion": 1,
            "generatedUtc": chrono::Utc::now().to_rfc3339(),
            "application": "PlanetCapture Rust",
            "applicationVersion": env!("CARGO_PKG_VERSION"),
            "platform": {
                "os": std::env::consts::OS,
                "architecture": std::env::consts::ARCH
            },
            "settings": {
                "profileNames": self.settings.capture_profiles.iter().map(|profile| profile.name.clone()).collect::<Vec<_>>(),
                "outputFormat": format!("{:?}", self.settings.file_naming.output_format),
                "limits": self.settings.file_naming.limits,
                "observationSchedule": self.automation_safety.schedule_settings(),
                "networkCameraCount": self.settings.network_camera_urls.len(),
                "deviceProfileNames": self.settings.device_profiles.iter().map(|profile| profile.name.clone()).collect::<Vec<_>>()
            },
            "camera": camera,
            "captureStats": {
                "producedFrames": self.stats.produced_frames,
                "recorderDroppedFrames": self.stats.recorder_dropped_frames,
                "recorderQueueDepth": self.stats.recorder_queue_depth,
                "driverDroppedFrames": self.stats.driver_dropped_frames,
                "sdkDroppedFrames": self.stats.sdk_dropped_frames
            },
            "analysis": analysis,
            "lastRecording": last_recording,
            "ascom": self.ascom_devices.diagnostics(),
            "previewStream": self.preview_stream.diagnostics(),
            "sequence": {
                "active": self.sequence.is_active(),
                "status": self.sequence.status()
            },
            "automationJob": self.automation_job
        })
    }

    fn naming_context(&self) -> NamingContext {
        let frame = self.engine.as_ref().and_then(CaptureEngine::latest_frame);
        let mut context = NamingContext {
            application_start_date: self.application_start_date.clone(),
            target_name: self.settings.capture_defaults.target_name.clone(),
            image_type: self.settings.capture_defaults.image_type.clone(),
            filter_name: self.settings.capture_defaults.filter_name.clone(),
            camera_name: self
                .engine
                .as_ref()
                .map(|engine| engine.driver_info().display_name.clone())
                .unwrap_or_else(|| "未连接相机".to_owned()),
            binning: self.settings.capture_defaults.binning,
            exposure_microseconds: self.settings.capture_defaults.exposure_microseconds,
            gain: self.settings.capture_defaults.gain,
            target_fps: self.settings.simulator.frames_per_second,
            ..Default::default()
        };
        if let Some(frame) = frame {
            context.pixel_format = "Mono8".to_owned();
            context.roi_width = frame.descriptor.width;
            context.roi_height = frame.descriptor.height;
        }
        context
    }

    fn planned_path(&self) -> PathBuf {
        let context = self.naming_context();
        self.settings
            .file_naming
            .preview_path(&context, Local::now())
    }

    fn save_settings(&mut self) {
        match self.settings.save(&self.settings_path) {
            Ok(()) => self.status = format!("设置已保存：{}", self.settings_path.display()),
            Err(error) => self.status = format!("保存设置失败：{error}"),
        }
    }

    fn save_settings_silent(&mut self) {
        if let Err(error) = self.settings.save(&self.settings_path) {
            self.status.push_str(&format!("；保存设置失败：{error}"));
        }
    }

    fn profile_from_current(&self) -> CaptureProfile {
        let limits = self.settings.file_naming.limits;
        let (limit_kind, limit_value) = if let Some(seconds) = limits.maximum_duration_seconds {
            (CaptureLimitKind::Seconds, seconds.round() as u64)
        } else if let Some(frames) = limits.maximum_frames {
            (CaptureLimitKind::Frames, frames)
        } else if let Some(bytes) = limits.maximum_bytes {
            (CaptureLimitKind::Megabytes, bytes / (1024 * 1024))
        } else {
            (CaptureLimitKind::Manual, 0)
        };
        CaptureProfile {
            schema_version: 3,
            name: self.profile_name.trim().to_owned(),
            target: self.settings.capture_defaults.target_name.clone(),
            filter: self.settings.capture_defaults.filter_name.clone(),
            exposure_microseconds: self.settings.capture_defaults.exposure_microseconds,
            gain: self.settings.capture_defaults.gain,
            binning: self.settings.capture_defaults.binning,
            requested_frames_per_second: self.settings.simulator.frames_per_second,
            output_format: self.settings.file_naming.output_format,
            output_directory: self.settings.file_naming.root_directory.clone(),
            subfolder_pattern: self.settings.file_naming.subfolder_pattern.clone(),
            filename_pattern: self.settings.file_naming.filename_pattern.clone(),
            limit_kind,
            limit_value,
        }
    }

    fn save_profile(&mut self) {
        let profile = self.profile_from_current();
        if !profile.validate().valid {
            self.status = format!("拍摄配置无效：{}", profile.validate().message);
            return;
        }
        if let Some(existing) = self
            .settings
            .capture_profiles
            .iter_mut()
            .find(|existing| existing.name == profile.name)
        {
            *existing = profile.clone();
        } else {
            self.settings.capture_profiles.push(profile.clone());
        }
        self.selected_profile = profile.name;
        self.save_settings();
    }

    fn apply_selected_profile(&mut self) {
        let profile = self
            .settings
            .capture_profiles
            .iter()
            .find(|profile| profile.name == self.selected_profile)
            .cloned();
        let Some(profile) = profile else {
            self.status = "未找到所选拍摄配置".to_owned();
            return;
        };
        self.settings.capture_defaults.target_name = profile.target;
        self.settings.capture_defaults.filter_name = profile.filter;
        self.settings.capture_defaults.exposure_microseconds = profile.exposure_microseconds;
        self.settings.capture_defaults.gain = profile.gain;
        self.settings.capture_defaults.binning = profile.binning;
        self.settings.file_naming.output_format = profile.output_format;
        self.settings.file_naming.root_directory = profile.output_directory;
        self.settings.file_naming.subfolder_pattern = profile.subfolder_pattern;
        self.settings.file_naming.filename_pattern = profile.filename_pattern;
        self.settings.file_naming.limits = match profile.limit_kind {
            CaptureLimitKind::Manual => Default::default(),
            CaptureLimitKind::Seconds => planetcapture_core::CaptureLimits {
                maximum_duration_seconds: Some(profile.limit_value as f64),
                ..Default::default()
            },
            CaptureLimitKind::Frames => planetcapture_core::CaptureLimits {
                maximum_frames: Some(profile.limit_value),
                ..Default::default()
            },
            CaptureLimitKind::Megabytes => planetcapture_core::CaptureLimits {
                maximum_bytes: Some(profile.limit_value.saturating_mul(1024 * 1024)),
                ..Default::default()
            },
        };
        self.profile_name = profile.name;
        self.apply_camera_controls();
        self.status = "拍摄配置已套用".to_owned();
    }

    fn delete_selected_profile(&mut self) {
        let selected = self.selected_profile.clone();
        self.settings
            .capture_profiles
            .retain(|profile| profile.name != selected);
        self.selected_profile = self
            .settings
            .capture_profiles
            .first()
            .map_or_else(String::new, |profile| profile.name.clone());
        self.save_settings();
    }

    fn run_storage_benchmark(&mut self) {
        if self.storage_benchmark_rx.is_some() {
            return;
        }
        let directory = self.settings.file_naming.root_directory.clone();
        if let Err(error) = std::fs::create_dir_all(&directory) {
            self.status = format!("无法创建写速测试目录：{error}");
            return;
        }
        let bytes_per_frame = self
            .engine
            .as_ref()
            .and_then(CaptureEngine::latest_frame)
            .map_or(640_u64 * 480, |frame| frame.data.len() as u64);
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.storage_benchmark_cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let result =
                benchmark_capture_storage(directory, 64 * 1024 * 1024, bytes_per_frame, cancel);
            let _ = sender.send(result);
        });
        self.storage_benchmark_rx = Some(receiver);
        self.storage_benchmark = None;
        self.status = "正在测试目标磁盘写速…".to_owned();
    }

    fn detect_zwo_cameras(&mut self) {
        match ZwoDriver::available_cameras() {
            Ok(cameras) => {
                for camera in cameras {
                    if !self
                        .available_cameras
                        .iter()
                        .any(|existing| existing.id == camera.id)
                    {
                        self.available_cameras.push(camera);
                    }
                }
                let count = self
                    .available_cameras
                    .iter()
                    .filter(|camera| camera.id.starts_with("zwo:"))
                    .count();
                self.camera_detection_message = if count == 0 {
                    "未发现 ZWO 相机".to_owned()
                } else {
                    format!("发现 {count} 台 ZWO 相机")
                };
            }
            Err(error) => {
                self.camera_detection_message = format!("ZWO 检测失败：{error}");
            }
        }
    }

    fn detect_touptek_cameras(&mut self) {
        match ToupTekDriver::available_cameras() {
            Ok(cameras) => {
                for camera in cameras {
                    if !self
                        .available_cameras
                        .iter()
                        .any(|existing| existing.id == camera.id)
                    {
                        self.available_cameras.push(camera);
                    }
                }
                let count = self
                    .available_cameras
                    .iter()
                    .filter(|camera| camera.id.starts_with("touptek:"))
                    .count();
                self.camera_detection_message = if count == 0 {
                    "未发现 ToupTek 相机".to_owned()
                } else {
                    format!("发现 {count} 台 ToupTek 相机")
                };
            }
            Err(error) => {
                self.camera_detection_message = format!("ToupTek 检测失败：{error}");
            }
        }
    }

    fn detect_qhy_cameras(&mut self) {
        match QhyDriver::available_cameras() {
            Ok(cameras) => {
                for camera in cameras {
                    if !self
                        .available_cameras
                        .iter()
                        .any(|existing| existing.id == camera.id)
                    {
                        self.available_cameras.push(camera);
                    }
                }
                let count = self
                    .available_cameras
                    .iter()
                    .filter(|camera| camera.id.starts_with("qhy:"))
                    .count();
                self.camera_detection_message = if count == 0 {
                    "未发现 QHY 相机".to_owned()
                } else {
                    format!("发现 {count} 台 QHY 相机")
                };
            }
            Err(error) => {
                self.camera_detection_message = format!("QHY 检测失败：{error}");
            }
        }
    }

    fn detect_playerone_cameras(&mut self) {
        match PlayerOneDriver::available_cameras() {
            Ok(cameras) => {
                for camera in cameras {
                    if !self
                        .available_cameras
                        .iter()
                        .any(|existing| existing.id == camera.id)
                    {
                        self.available_cameras.push(camera);
                    }
                }
                let count = self
                    .available_cameras
                    .iter()
                    .filter(|camera| camera.id.starts_with("playerone:"))
                    .count();
                self.camera_detection_message = if count == 0 {
                    "未发现 Player One 相机".to_owned()
                } else {
                    format!("发现 {count} 台 Player One 相机")
                };
            }
            Err(error) => {
                self.camera_detection_message = format!("Player One 检测失败：{error}");
            }
        }
    }

    fn detect_uvc_cameras(&mut self) {
        match FfmpegCameraDriver::available_uvc_cameras() {
            Ok(cameras) => {
                for camera in cameras {
                    if !self
                        .available_cameras
                        .iter()
                        .any(|existing| existing.id == camera.id)
                    {
                        self.available_cameras.push(camera);
                    }
                }
                let count = self
                    .available_cameras
                    .iter()
                    .filter(|camera| camera.id.starts_with("uvc:"))
                    .count();
                self.camera_detection_message = if count == 0 {
                    "未发现 UVC / DirectShow 相机".to_owned()
                } else {
                    format!("发现 {count} 台 UVC / DirectShow 相机")
                };
            }
            Err(error) => self.camera_detection_message = format!("UVC 检测失败：{error}"),
        }
    }

    fn add_network_camera(&mut self) {
        let url = self.network_camera_url.trim().to_owned();
        if url.is_empty() {
            self.camera_detection_message = "请输入网络相机 URL".to_owned();
            return;
        }
        match FfmpegCameraDriver::network(url.clone()) {
            Ok(driver) => {
                let info = driver.info();
                if !self
                    .available_cameras
                    .iter()
                    .any(|camera| camera.id == info.id)
                {
                    self.available_cameras.push(info.clone());
                }
                self.network_camera_sources
                    .insert(info.id.clone(), url.clone());
                if !self.settings.network_camera_urls.contains(&url) {
                    self.settings.network_camera_urls.push(url.clone());
                    self.save_settings_silent();
                }
                self.selected_camera_id = info.id;
                self.camera_detection_message = format!("已添加网络相机：{url}");
            }
            Err(error) => self.camera_detection_message = format!("网络相机地址无效：{error}"),
        }
    }

    fn save_device_profile(&mut self) {
        let name = self.device_profile_name.trim().to_owned();
        if name.is_empty() {
            self.status = "设备预设名称不能为空".to_owned();
            return;
        }
        let profile = DeviceProfile {
            name: name.clone(),
            camera_id: self.selected_camera_id.clone(),
            network_camera_urls: self.settings.network_camera_urls.clone(),
            ascom_instances: self.ascom_devices.profile_instances(),
        };
        self.settings
            .device_profiles
            .retain(|item| item.name != name);
        self.settings.device_profiles.push(profile);
        self.settings
            .device_profiles
            .sort_by(|left, right| left.name.cmp(&right.name));
        self.save_settings_silent();
        self.status = format!("已保存设备预设 {name}");
    }

    fn apply_device_profile(&mut self, name: &str, connect_ascom: bool) -> Result<(), String> {
        let profile = self
            .settings
            .device_profiles
            .iter()
            .find(|profile| profile.name == name)
            .cloned()
            .ok_or_else(|| format!("设备预设不存在：{name}"))?;
        for url in &profile.network_camera_urls {
            if !self.settings.network_camera_urls.contains(url) {
                self.settings.network_camera_urls.push(url.clone());
            }
            if let Ok(driver) = FfmpegCameraDriver::network(url.clone()) {
                let info = driver.info();
                self.network_camera_sources
                    .insert(info.id.clone(), url.clone());
                if !self
                    .available_cameras
                    .iter()
                    .any(|camera| camera.id == info.id)
                {
                    self.available_cameras.push(info);
                }
            }
        }
        if !profile.camera_id.is_empty() {
            self.selected_camera_id = profile.camera_id;
            self.switch_selected_camera();
            if self.engine.is_none() {
                return Err(self.status.clone());
            }
        }
        let mut targets = Vec::new();
        for selection in &profile.ascom_instances {
            let Some(device_type) = AscomDeviceType::ALL
                .into_iter()
                .find(|device_type| device_type.registry_name() == selection.device_type)
            else {
                continue;
            };
            if self
                .ascom_devices
                .instance_prog_id(device_type, selection.instance_index)
                != Some(selection.prog_id.as_str())
            {
                self.ascom_devices.configure_instance(
                    device_type,
                    selection.instance_index,
                    &selection.prog_id,
                )?;
            }
            if connect_ascom {
                self.ascom_devices
                    .connect_instance(device_type, selection.instance_index)?;
                targets.push((device_type, selection.instance_index));
            }
        }
        self.profile_connect_deadline =
            (!targets.is_empty()).then_some(Instant::now() + Duration::from_secs(45));
        self.profile_connect_targets = targets;
        self.save_settings_silent();
        self.status = format!("设备预设 {name} 已应用");
        Ok(())
    }

    fn switch_selected_camera(&mut self) {
        if self.recording() {
            self.status = "录制中不能切换相机".to_owned();
            return;
        }
        let selected = self.selected_camera_id.clone();
        let engine = if selected.starts_with("uvc:") {
            let mut driver = match FfmpegCameraDriver::uvc(&selected) {
                Ok(driver) => driver,
                Err(error) => {
                    self.status = format!("UVC 相机无效：{error}");
                    return;
                }
            };
            if let Err(error) = driver.connect(&selected) {
                self.status = format!("UVC 连接失败：{error}");
                return;
            }
            CaptureEngine::from_driver(Box::new(driver))
        } else if selected.starts_with("network:") {
            let Some(url) = self.network_camera_sources.get(&selected).cloned() else {
                self.status = "网络相机 URL 映射丢失，请重新添加".to_owned();
                return;
            };
            let mut driver = match FfmpegCameraDriver::network(url) {
                Ok(driver) => driver,
                Err(error) => {
                    self.status = format!("网络相机无效：{error}");
                    return;
                }
            };
            if let Err(error) = driver.connect(&selected) {
                self.status = format!("网络相机连接失败：{error}");
                return;
            }
            CaptureEngine::from_driver(Box::new(driver))
        } else if selected.starts_with("zwo:") {
            let mut driver = match ZwoDriver::detect() {
                Ok(driver) => driver,
                Err(error) => {
                    self.status = format!("无法加载 ZWO SDK：{error}");
                    return;
                }
            };
            if let Err(error) = driver.connect(&selected) {
                self.status = format!("ZWO 连接失败：{error}");
                return;
            }
            CaptureEngine::from_driver(Box::new(driver))
        } else if selected.starts_with("touptek:") {
            let mut driver = match ToupTekDriver::detect() {
                Ok(driver) => driver,
                Err(error) => {
                    self.status = format!("无法加载 ToupTek SDK：{error}");
                    return;
                }
            };
            if let Err(error) = driver.connect(&selected) {
                self.status = format!("ToupTek 连接失败：{error}");
                return;
            }
            CaptureEngine::from_driver(Box::new(driver))
        } else if selected.starts_with("qhy:") {
            let mut driver = match QhyDriver::detect() {
                Ok(driver) => driver,
                Err(error) => {
                    self.status = format!("无法加载 QHY SDK：{error}");
                    return;
                }
            };
            if let Err(error) = driver.connect(&selected) {
                self.status = format!("QHY 连接失败：{error}");
                return;
            }
            CaptureEngine::from_driver(Box::new(driver))
        } else if selected.starts_with("playerone:") {
            let mut driver = match PlayerOneDriver::detect() {
                Ok(driver) => driver,
                Err(error) => {
                    self.status = format!("无法加载 Player One SDK：{error}");
                    return;
                }
            };
            if let Err(error) = driver.connect(&selected) {
                self.status = format!("Player One 连接失败：{error}");
                return;
            }
            CaptureEngine::from_driver(Box::new(driver))
        } else {
            CaptureEngine::start(self.settings.simulator.clone())
        };
        match engine {
            Ok(engine) => {
                self.engine = Some(engine);
                self.preview = PreviewState::new();
                self.analysis = None;
                self.last_analysis_sequence = 0;
                self.restore_camera_settings();
                self.status = format!("已切换相机：{selected}");
            }
            Err(error) => self.status = format!("相机启动失败：{error}"),
        }
    }

    fn apply_auto_exposure(&mut self) {
        let Some(analysis) = &self.analysis else {
            return;
        };
        let Some(engine) = &mut self.engine else {
            return;
        };
        let current = engine.camera_settings();
        let capabilities = engine.capabilities();
        match calculate_auto_exposure(
            &current,
            &capabilities,
            analysis.mean_luma,
            analysis.saturated_fraction,
            AutoExposureSettings::default(),
        ) {
            Ok(result) if result.changed => {
                if let Err(error) = engine.apply_camera_settings(&result.requested) {
                    self.status = format!("自动曝光应用失败：{error}");
                    return;
                }
                self.settings.capture_defaults.exposure_microseconds =
                    result.requested.exposure_microseconds;
                self.settings.capture_defaults.gain = result.requested.gain;
            }
            Ok(_) => {}
            Err(error) => self.status = format!("自动曝光计算失败：{error}"),
        }
    }

    fn apply_camera_controls(&mut self) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        let mut settings = engine.camera_settings();
        settings.exposure_microseconds = self.settings.capture_defaults.exposure_microseconds;
        settings.gain = self.settings.capture_defaults.gain;
        settings.binning = self.settings.capture_defaults.binning;
        match engine.apply_camera_settings(&settings) {
            Ok(()) => self.remember_camera_settings(),
            Err(error) => self.status = format!("无法应用相机参数：{error}"),
        }
    }

    fn remember_camera_settings(&mut self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let key = camera_settings_key(&self.selected_camera_id);
        self.settings
            .camera_settings
            .insert(key, engine.camera_settings());
        self.save_settings_silent();
    }

    fn restore_camera_settings(&mut self) {
        let key = camera_settings_key(&self.selected_camera_id);
        let stored = self.settings.camera_settings.get(&key).cloned();
        let Some(engine) = &mut self.engine else {
            return;
        };
        let used_stored = stored.is_some();
        if let Some(stored) = stored {
            match engine.apply_camera_settings(&stored) {
                Ok(()) => {
                    self.settings.capture_defaults.exposure_microseconds =
                        stored.exposure_microseconds;
                    self.settings.capture_defaults.gain = stored.gain;
                    self.settings.capture_defaults.binning = stored.binning;
                    self.status = "已恢复该相机的上次设置".to_owned();
                }
                Err(error) => {
                    self.status = format!("恢复相机设置失败，使用当前值：{error}");
                }
            }
        }
        if !used_stored {
            self.apply_camera_controls();
        }
    }

    fn apply_preview_roi(&mut self, normalized: [f32; 4]) {
        let Some(engine) = &mut self.engine else {
            self.status = "相机未运行，无法应用 ROI".to_owned();
            return;
        };
        let capabilities = engine.capabilities();
        let mut settings = engine.camera_settings();
        let base_x = settings.roi.x;
        let base_y = settings.roi.y;
        let frame_width = engine
            .latest_frame()
            .map_or(capabilities.roi.width, |frame| frame.descriptor.width);
        let frame_height = engine
            .latest_frame()
            .map_or(capabilities.roi.height, |frame| frame.descriptor.height);
        let align_down = |value: u32, alignment: u32| {
            if alignment <= 1 {
                value
            } else {
                value - value % alignment
            }
        };
        let align_up = |value: u32, alignment: u32| {
            if alignment <= 1 {
                value
            } else {
                value.div_ceil(alignment) * alignment
            }
        };
        let mut x = align_down(
            base_x + (normalized[0].clamp(0.0, 1.0) * frame_width as f32).round() as u32,
            capabilities.roi_x_alignment,
        );
        let mut y = align_down(
            base_y + (normalized[1].clamp(0.0, 1.0) * frame_height as f32).round() as u32,
            capabilities.roi_y_alignment,
        );
        let mut width = align_up(
            ((normalized[2] - normalized[0]).max(1.0 / frame_width as f32) * frame_width as f32)
                .round() as u32,
            capabilities.roi_width_alignment,
        );
        let mut height = align_up(
            ((normalized[3] - normalized[1]).max(1.0 / frame_height as f32) * frame_height as f32)
                .round() as u32,
            capabilities.roi_height_alignment,
        );
        if x >= capabilities.roi.width {
            x = capabilities.roi.width.saturating_sub(1);
        }
        if y >= capabilities.roi.height {
            y = capabilities.roi.height.saturating_sub(1);
        }
        width = width.min(capabilities.roi.width.saturating_sub(x)).max(1);
        height = height.min(capabilities.roi.height.saturating_sub(y)).max(1);
        settings.roi = planetcapture_core::Roi {
            x,
            y,
            width,
            height,
        };
        match engine.apply_camera_settings(&settings) {
            Ok(()) => {
                self.status = format!("已应用 ROI {x},{y} {width}×{height}");
                self.preview.sequence = 0;
            }
            Err(error) => self.status = format!("应用 ROI 失败：{error}"),
        }
    }
}

fn ascom_device_type(value: &str) -> Option<AscomDeviceType> {
    AscomDeviceType::ALL
        .into_iter()
        .find(|device_type| device_type.registry_name() == value)
}

fn com_value_matches(actual: &ComValue, expected: &str) -> bool {
    if let Ok(expected) = expected.parse::<bool>() {
        return actual.as_bool() == Some(expected);
    }
    if let Ok(expected) = expected.parse::<f64>() {
        return actual
            .as_f64()
            .is_some_and(|actual| (actual - expected).abs() <= 1e-9);
    }
    actual
        .as_str()
        .is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
}

fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

fn unix_milliseconds() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis())
}

fn append_path_suffix(path: &std::path::Path, suffix: &str) -> Result<PathBuf, String> {
    let stem = path
        .file_stem()
        .ok_or_else(|| format!("输出路径没有文件名：{}", path.display()))?;
    let mut file_name = stem.to_os_string();
    file_name.push(suffix);
    if let Some(extension) = path.extension() {
        file_name.push(".");
        file_name.push(extension);
    }
    Ok(path.with_file_name(file_name))
}

fn camera_settings_key(camera_id: &str) -> String {
    if camera_id.starts_with("network:") {
        let digest = Sha256::digest(camera_id.as_bytes());
        format!("network:{}", hex_lower_prefix(&digest, 12))
    } else {
        camera_id.to_owned()
    }
}

fn hex_lower_prefix(bytes: &[u8], limit: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(limit * 2);
    for byte in bytes.iter().take(limit) {
        result.push(HEX[(byte >> 4) as usize] as char);
        result.push(HEX[(byte & 0x0f) as usize] as char);
    }
    result
}

fn catalog_number_field(
    name: &str,
    label: &str,
    value: f64,
    minimum: f64,
    maximum: f64,
    decimals: u32,
) -> Value {
    json!({
        "name": name,
        "label": label,
        "type": "number",
        "value": value,
        "minimum": minimum,
        "maximum": maximum,
        "decimals": decimals
    })
}

fn catalog_choice_field(name: &str, label: &str, options: Vec<String>, value: usize) -> Value {
    json!({
        "name": name,
        "label": label,
        "type": "choice",
        "options": options,
        "value": value
    })
}

fn parameter_i64(parameters: &Value, name: &str) -> Option<i64> {
    parameters.get(name).and_then(|value| {
        value
            .as_i64()
            .or_else(|| value.as_f64().map(|value| value as i64))
    })
}

fn parameter_u32(parameters: &Value, name: &str) -> Option<u32> {
    parameter_i64(parameters, name).and_then(|value| u32::try_from(value).ok())
}

struct PlanetCaptureApp {
    state: AppState,
    dock_state: DockState<AppTab>,
    requested_tab: Option<AppTab>,
    reset_layout_requested: bool,
    last_layout_save: Instant,
    last_layout_json: String,
}

impl PlanetCaptureApp {
    fn new(automation_port: Option<u16>) -> Self {
        let state = AppState::new(automation_port);
        let saved_layout = sanitize_dock_layout_json(&state.settings.dock_layout_json);
        let mut dock_state = serde_json::from_str(&saved_layout)
            .ok()
            .unwrap_or_else(default_dock_state);
        if dock_state.find_tab(&AppTab::PlayerOneWheel).is_none() {
            dock_state
                .main_surface_mut()
                .push_to_first_leaf(AppTab::PlayerOneWheel);
        }
        let last_layout_json =
            sanitize_dock_layout_json(&serde_json::to_string(&dock_state).unwrap_or_default());
        Self {
            state,
            dock_state,
            requested_tab: None,
            reset_layout_requested: false,
            last_layout_save: Instant::now(),
            last_layout_json,
        }
    }
}

fn default_dock_state() -> DockState<AppTab> {
    let mut dock_state = DockState::new(vec![AppTab::Preview, AppTab::Playback, AppTab::Recovery]);
    let [left, _] = dock_state.main_surface_mut().split_left(
        NodeIndex::root(),
        0.28,
        vec![
            AppTab::Capture,
            AppTab::FileSettings,
            AppTab::TelescopeProfiles,
            AppTab::Devices,
            AppTab::PlayerOneWheel,
            AppTab::Guiding,
            AppTab::BuiltInGuiding,
            AppTab::BodyOverlay,
            AppTab::SolarObserving,
            AppTab::LunarReference,
            AppTab::RemoteApi,
            AppTab::PreviewStream,
            AppTab::Sequence,
            AppTab::Safety,
            AppTab::Focus,
            AppTab::Calibration,
            AppTab::Science,
            AppTab::Analysis,
            AppTab::MultiCamera,
            AppTab::Mosaic,
            AppTab::TargetPlanner,
        ],
    );
    let _ = dock_state
        .main_surface_mut()
        .split_below(left, 0.72, vec![AppTab::Statistics]);
    dock_state
}

fn sanitize_dock_layout_json(value: &str) -> String {
    value
        .replace("\"x\":null", "\"x\":0.0")
        .replace("\"y\":null", "\"y\":0.0")
}

impl eframe::App for PlanetCaptureApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.state.solar_observing.tick(ui.ctx());
        self.state.lunar_reference.tick(ui.ctx());
        self.state.playerone_filter_wheel.tick(ui.ctx());
        if let Some(filter_name) = self.state.playerone_filter_wheel.metadata_filter_name()
            && self.state.settings.capture_defaults.filter_name != filter_name
        {
            self.state.settings.capture_defaults.filter_name = filter_name;
            self.state.save_settings_silent();
        }
        self.state.refresh();
        let preview_tone = self.state.preview_stream.display_tone().clone();
        self.state.preview.update(
            ui.ctx(),
            self.state.processed_preview_frame.clone(),
            &preview_tone,
        );
        ui.ctx().request_repaint_after(Duration::from_millis(16));

        egui::Panel::top("workspace-navigation")
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(27, 32, 40))
                    .inner_margin(4.0),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong("工作区");
                    for tab in [
                        AppTab::Capture,
                        AppTab::FileSettings,
                        AppTab::TelescopeProfiles,
                        AppTab::Devices,
                        AppTab::PlayerOneWheel,
                        AppTab::Guiding,
                        AppTab::BuiltInGuiding,
                        AppTab::BodyOverlay,
                        AppTab::SolarObserving,
                        AppTab::LunarReference,
                        AppTab::RemoteApi,
                        AppTab::PreviewStream,
                        AppTab::Sequence,
                        AppTab::Safety,
                        AppTab::Focus,
                        AppTab::Calibration,
                        AppTab::Science,
                        AppTab::Analysis,
                        AppTab::MultiCamera,
                        AppTab::Mosaic,
                        AppTab::TargetPlanner,
                    ] {
                        if ui.small_button(tab.title()).clicked() {
                            self.requested_tab = Some(tab);
                        }
                    }
                    if ui.small_button("恢复布局").clicked() {
                        self.reset_layout_requested = true;
                    }
                });
            });
        if std::mem::take(&mut self.reset_layout_requested) {
            self.dock_state = default_dock_state();
            self.last_layout_json.clear();
            self.last_layout_save = Instant::now() - Duration::from_secs(3);
        }
        if let Some(tab) = self.requested_tab.take()
            && let Some(path) = self.dock_state.find_tab(&tab)
        {
            let _ = self.dock_state.set_active_tab(path);
        }

        egui::Frame::new()
            .fill(Color32::from_rgb(22, 25, 30))
            .inner_margin(6.0)
            .show(ui, |ui| {
                let mut viewer = TabViewer {
                    state: &mut self.state,
                };
                DockArea::new(&mut self.dock_state)
                    .style(Style::from_egui(ui.style().as_ref()))
                    .show_close_buttons(false)
                    .show_add_buttons(false)
                    .draggable_tabs(true)
                    .show_inside(ui, &mut viewer);
            });
        if self.state.automation_safety.take_settings_dirty() {
            self.state.settings.observation_schedule =
                self.state.automation_safety.schedule_settings();
            self.state.save_settings_silent();
        }
        if let Some((profiles, selected_id)) = self.state.telescope_workspace.take_dirty() {
            self.state.settings.telescope_profiles = profiles;
            self.state.settings.selected_telescope_id = selected_id;
            self.state.save_settings_silent();
        }
        if let Some(tone) = self.state.preview_stream.take_tone_dirty() {
            self.state.settings.preview_tone = tone;
            self.state.preview.sequence = 0;
            self.state.save_settings_silent();
        }
        if let Some(settings) = self.state.preview_stream.take_settings_dirty() {
            self.state.settings.preview_stream = settings;
            self.state.save_settings_silent();
        }
        if self.last_layout_save.elapsed() >= Duration::from_secs(2)
            && let Ok(layout) = serde_json::to_string(&self.dock_state)
            && sanitize_dock_layout_json(&layout) != self.last_layout_json
        {
            let layout = sanitize_dock_layout_json(&layout);
            self.state.settings.dock_layout_json = layout.clone();
            self.state.save_settings_silent();
            self.last_layout_json = layout;
            self.last_layout_save = Instant::now();
        }
    }
}

struct TabViewer<'a> {
    state: &'a mut AppState,
}

impl egui_dock::TabViewer for TabViewer<'_> {
    type Tab = AppTab;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        tab.id()
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        match tab {
            AppTab::Capture => capture_ui(ui, self.state),
            AppTab::FileSettings => file_settings_ui(ui, self.state),
            AppTab::TelescopeProfiles => self.state.telescope_workspace.ui(ui),
            AppTab::Devices => self.state.ascom_devices.ui(ui),
            AppTab::PlayerOneWheel => self.state.playerone_filter_wheel.ui(ui),
            AppTab::Guiding => self.state.guiding.ui(ui),
            AppTab::BuiltInGuiding => self.state.built_in_guiding.ui(ui),
            AppTab::BodyOverlay => self.state.body_overlay.ui(ui),
            AppTab::SolarObserving => {
                let frame = self
                    .state
                    .engine
                    .as_ref()
                    .and_then(CaptureEngine::latest_frame);
                let analysis = self.state.analysis.clone();
                self.state.solar_observing.ui(ui, frame, analysis.as_ref());
            }
            AppTab::LunarReference => {
                let frame = self
                    .state
                    .engine
                    .as_ref()
                    .and_then(CaptureEngine::latest_frame);
                let analysis = self.state.analysis.clone();
                self.state.lunar_reference.ui(ui, frame, analysis.as_ref());
            }
            AppTab::RemoteApi => self.state.remote_api.ui(ui),
            AppTab::PreviewStream => self.state.preview_stream.ui(ui),
            AppTab::Sequence => self.state.sequence.ui(ui),
            AppTab::Safety => self.state.automation_safety.ui(ui),
            AppTab::Focus => self.state.focus_workspace.ui(ui),
            AppTab::Calibration => {
                let frame = self
                    .state
                    .engine
                    .as_ref()
                    .and_then(CaptureEngine::latest_frame);
                self.state.calibration_workspace.ui(ui, frame);
            }
            AppTab::Playback => self.state.playback_workspace.ui(ui),
            AppTab::Recovery => self.state.recovery_workspace.ui(ui),
            AppTab::Science => science_ui(ui, self.state),
            AppTab::Analysis => analysis_tools_ui(ui, self.state),
            AppTab::MultiCamera => multi_camera_ui(ui, self.state),
            AppTab::Mosaic => mosaic_ui(ui, self.state),
            AppTab::TargetPlanner => {
                let frame = self
                    .state
                    .engine
                    .as_ref()
                    .and_then(CaptureEngine::latest_frame);
                let capabilities = self.state.engine.as_ref().map(CaptureEngine::capabilities);
                self.state.target_planner_workspace.ui(
                    ui,
                    &mut self.state.ascom_devices,
                    frame,
                    capabilities.as_ref(),
                )
            }
            AppTab::Preview => preview_ui(ui, self.state),
            AppTab::Statistics => statistics_ui(ui, self.state),
        }
    }

    fn is_closeable(&self, _tab: &Self::Tab) -> bool {
        false
    }
}

fn capture_ui(ui: &mut egui::Ui, state: &mut AppState) {
    ui.heading("拍摄");
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label("设备预设");
        let profiles = state.settings.device_profiles.clone();
        egui::ComboBox::from_id_salt("device-profile")
            .selected_text(if state.device_profile_name.is_empty() {
                "选择预设"
            } else {
                state.device_profile_name.as_str()
            })
            .show_ui(ui, |ui| {
                for profile in &profiles {
                    ui.selectable_value(
                        &mut state.device_profile_name,
                        profile.name.clone(),
                        &profile.name,
                    );
                }
            });
        ui.add(
            egui::TextEdit::singleline(&mut state.device_profile_name)
                .hint_text("预设名称")
                .desired_width(150.0),
        );
        if ui.button("保存预设").clicked() {
            state.save_device_profile();
        }
        if ui
            .add_enabled(
                !state.device_profile_name.is_empty(),
                egui::Button::new("应用"),
            )
            .clicked()
        {
            let name = state.device_profile_name.clone();
            if let Err(error) = state.apply_device_profile(&name, false) {
                state.status = error;
            }
        }
        if ui
            .add_enabled(
                !state.device_profile_name.is_empty(),
                egui::Button::new("一键连接"),
            )
            .clicked()
        {
            let name = state.device_profile_name.clone();
            if let Err(error) = state.apply_device_profile(&name, true) {
                state.status = error;
            }
        }
    });
    ui.horizontal(|ui| {
        ui.label("相机");
        let cameras = state.available_cameras.clone();
        egui::ComboBox::from_id_salt("active-camera-source")
            .selected_text(
                cameras
                    .iter()
                    .find(|camera| camera.id == state.selected_camera_id)
                    .map_or("未选择", |camera| camera.display_name.as_str()),
            )
            .show_ui(ui, |ui| {
                for camera in cameras {
                    ui.selectable_value(
                        &mut state.selected_camera_id,
                        camera.id.clone(),
                        format!("{} · {}", camera.display_name, camera.driver_name),
                    );
                }
            });
        if ui.button("检测 ZWO").clicked() {
            state.detect_zwo_cameras();
        }
        if ui.button("检测 ToupTek").clicked() {
            state.detect_touptek_cameras();
        }
        if ui.button("检测 QHY").clicked() {
            state.detect_qhy_cameras();
        }
        if ui.button("检测 Player One").clicked() {
            state.detect_playerone_cameras();
        }
        if ui.button("检测 UVC").clicked() {
            state.detect_uvc_cameras();
        }
        if ui.button("切换").clicked() {
            state.switch_selected_camera();
        }
    });
    ui.horizontal(|ui| {
        ui.label("网络相机 URL");
        ui.text_edit_singleline(&mut state.network_camera_url);
        if ui.button("添加").clicked() {
            state.add_network_camera();
        }
    });
    if !state.camera_detection_message.is_empty() {
        ui.small(&state.camera_detection_message);
    }
    let driver_snapshot = state.engine.as_ref().map(|engine| {
        (
            engine.driver_info(),
            engine.is_recording(),
            engine.recording_is_finishing(),
        )
    });
    let Some((driver, is_recording, is_finishing)) = driver_snapshot else {
        ui.colored_label(Color32::LIGHT_RED, "相机未运行");
        return;
    };
    egui::Grid::new("capture-device-grid")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("设备");
            ui.label(&driver.display_name);
            ui.end_row();
            ui.label("驱动");
            ui.label(&driver.driver_name);
            ui.end_row();
            ui.label("状态");
            ui.label(if is_recording {
                "录制中"
            } else if is_finishing {
                "正在封口"
            } else {
                "实时预览"
            });
            ui.end_row();
        });

    ui.separator();
    let mut camera_settings_changed = false;
    egui::Grid::new("capture-metadata-grid")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("目标");
            ui.text_edit_singleline(&mut state.settings.capture_defaults.target_name);
            ui.end_row();
            ui.label("目标类型");
            ui.text_edit_singleline(&mut state.settings.capture_defaults.image_type);
            ui.end_row();
            ui.label("滤镜");
            ui.text_edit_singleline(&mut state.settings.capture_defaults.filter_name);
            ui.end_row();
            ui.label("曝光 μs");
            let response = ui.add(
                egui::DragValue::new(&mut state.settings.capture_defaults.exposure_microseconds)
                    .range(1..=3_600_000_000_i64),
            );
            camera_settings_changed |= response.changed();
            ui.end_row();
            ui.label("增益");
            let response = ui.add(
                egui::DragValue::new(&mut state.settings.capture_defaults.gain)
                    .range(0..=100_000_i64),
            );
            camera_settings_changed |= response.changed();
            ui.end_row();
            ui.label("Binning");
            let response = ui.add(
                egui::DragValue::new(&mut state.settings.capture_defaults.binning).range(1..=8_u32),
            );
            camera_settings_changed |= response.changed();
            ui.end_row();
            ui.label("自动曝光");
            ui.checkbox(&mut state.auto_exposure, "以目标亮度自动调整");
            ui.end_row();
        });
    if camera_settings_changed {
        state.apply_camera_controls();
    }
    if let Some(engine) = state.engine.as_ref() {
        let capabilities = engine.capabilities();
        ui.small(format!(
            "像元 {:.2} µm · Bayer {:?} · ROI 对齐 {}/{}/{}/{}",
            capabilities.pixel_size_micrometers,
            capabilities.bayer_pattern,
            capabilities.roi_x_alignment,
            capabilities.roi_y_alignment,
            capabilities.roi_width_alignment,
            capabilities.roi_height_alignment
        ));
    }
    let mut control_message = None;
    ui.collapsing("相机 SDK 动态参数", |ui| {
        let Some(engine) = state.engine.as_mut() else {
            ui.label("相机未连接");
            return;
        };
        let controls = engine.camera_controls();
        if controls.is_empty() {
            ui.small("当前驱动没有暴露额外 SDK 参数");
            return;
        }
        let mut message = None;
        egui::Grid::new("camera-sdk-controls")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for control in controls {
                    ui.monospace(&control.display_name);
                    if control.momentary {
                        ui.label("瞬时动作");
                        if ui
                            .add_enabled(control.writable, egui::Button::new("执行"))
                            .clicked()
                        {
                            match engine.set_camera_control(control.id, 1, false) {
                                Ok(_) => message = Some(format!("{} 已执行", control.display_name)),
                                Err(error) => {
                                    message =
                                        Some(format!("{} 失败：{error}", control.display_name))
                                }
                            }
                        }
                        ui.label(control.description);
                        ui.end_row();
                        continue;
                    }
                    let current = engine.camera_control(control.id);
                    match current {
                        Ok(value) => {
                            let scale = if control.display_scale.abs() < 1e-12 {
                                1.0
                            } else {
                                control.display_scale
                            };
                            let mut display = value.value as f64 * scale;
                            let minimum = control.range.minimum as f64 * scale;
                            let maximum = control.range.maximum as f64 * scale;
                            let response = ui.add_enabled(
                                control.writable,
                                egui::DragValue::new(&mut display)
                                    .range(minimum..=maximum)
                                    .speed(
                                        ((maximum - minimum) / 200.0)
                                            .abs()
                                            .max(10_f64.powi(-(control.display_decimals as i32))),
                                    )
                                    .fixed_decimals(control.display_decimals as usize),
                            );
                            let mut automatic = value.automatic;
                            if control.automatic_supported {
                                ui.checkbox(&mut automatic, "A");
                            } else {
                                ui.label("");
                            }
                            if ui
                                .add_enabled(
                                    control.writable
                                        && (response.changed() || automatic != value.automatic),
                                    egui::Button::new("应用"),
                                )
                                .clicked()
                            {
                                let requested = (display / scale).round() as i64;
                                match engine.set_camera_control(control.id, requested, automatic) {
                                    Ok(_) => {
                                        message = Some(format!("{} 已应用", control.display_name));
                                    }
                                    Err(error) => {
                                        message =
                                            Some(format!("{} 失败：{error}", control.display_name));
                                    }
                                }
                            }
                            let unit = if control.unit.is_empty() {
                                String::new()
                            } else {
                                format!(" {}", control.unit)
                            };
                            ui.small(format!(
                                "{}{}{}",
                                control.description,
                                if control.description.is_empty() {
                                    ""
                                } else {
                                    " · "
                                },
                                if automatic {
                                    "SDK 自动模式"
                                } else {
                                    unit.as_str()
                                }
                            ));
                        }
                        Err(error) => {
                            ui.label("不可用");
                            ui.label("");
                            ui.small(error);
                        }
                    }
                    ui.end_row();
                }
            });
        control_message = message;
    });
    if let Some(message) = control_message {
        if !message.contains("失败") {
            state.remember_camera_settings();
        }
        state.status = message;
    }
    ui.separator();
    ui.label("完整路径预览");
    ui.monospace(state.planned_path().display().to_string());
    ui.add_space(4.0);
    stop_limit_ui(ui, state);
    storage_ui(ui, state);
    ui.add_space(6.0);
    let marker_shortcut =
        ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::M));
    if marker_shortcut && state.recording() {
        state.add_recording_marker();
    }
    ui.horizontal(|ui| {
        ui.label("现场标记");
        ui.add(
            egui::TextEdit::singleline(&mut state.marker_label)
                .hint_text("备注（Ctrl+M）")
                .desired_width(180.0),
        );
        if ui
            .add_enabled(state.recording(), egui::Button::new("添加"))
            .clicked()
        {
            state.add_recording_marker();
        }
    });
    ui.horizontal(|ui| {
        if !state.recording() {
            if ui
                .add_sized([120.0, 32.0], egui::Button::new("开始录制"))
                .clicked()
            {
                state.start_recording();
            }
        } else if ui
            .add_sized([120.0, 32.0], egui::Button::new("安全停止"))
            .clicked()
        {
            let _ = state.stop_recording();
        }
    });
    ui.add_space(8.0);
    ui.separator();
    ui.label("当前实现");
    ui.small("模拟相机 · 帧管线 · 实时预览 · SER/FITS/AVI · N.I.N.A. 文件规则");
    ui.add_space(8.0);
    status_label(ui, &state.status);
}

fn storage_ui(ui: &mut egui::Ui, state: &mut AppState) {
    ui.collapsing("存储", |ui| {
        if let Some(preflight) = &state.storage_preflight {
            let color = if preflight.ready {
                Color32::LIGHT_GREEN
            } else {
                Color32::LIGHT_RED
            };
            ui.colored_label(color, &preflight.message);
            ui.label(format!(
                "可用 {:.1} GiB，需要 {:.1} GiB",
                preflight.available_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                preflight.required_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
            ));
            if preflight.estimated_seconds_available.is_finite() {
                ui.label(format!(
                    "按当前数据率约可录制 {:.1} 秒",
                    preflight.estimated_seconds_available
                ));
            }
        } else {
            ui.label("正在检查目标目录…");
        }
        let benchmark_running = state.storage_benchmark_rx.is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!benchmark_running, egui::Button::new("测试写速 64 MiB"))
                .clicked()
            {
                state.run_storage_benchmark();
            }
            if benchmark_running {
                ui.spinner();
            }
        });
        if let Some(result) = &state.storage_benchmark {
            ui.label(result.message.clone());
            if result.completed {
                ui.label(format!(
                    "{:.1} MiB/s，安全值 {:.1} MiB/s，约 {:.1} FPS",
                    result.megabytes_per_second,
                    result.safe_megabytes_per_second,
                    result.sustainable_frames_per_second
                ));
            }
        }
    });
}

fn file_settings_ui(ui: &mut egui::Ui, state: &mut AppState) {
    ui.heading("文件设置");
    ui.separator();
    egui::Grid::new("file-settings-grid")
        .num_columns(2)
        .spacing([12.0, 8.0])
        .show(ui, |ui| {
            ui.label("主保存位置");
            let mut root = state
                .settings
                .file_naming
                .root_directory
                .display()
                .to_string();
            if ui.text_edit_singleline(&mut root).changed() {
                state.settings.file_naming.root_directory = PathBuf::from(root);
            }
            ui.end_row();
            ui.label("图像格式");
            egui::ComboBox::from_id_salt("capture-output-format")
                .selected_text(format_name(state.settings.file_naming.output_format))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut state.settings.file_naming.output_format,
                        OutputCaptureFormat::Ser,
                        "SER",
                    );
                    ui.selectable_value(
                        &mut state.settings.file_naming.output_format,
                        OutputCaptureFormat::Fits,
                        "FITS 序列",
                    );
                    ui.selectable_value(
                        &mut state.settings.file_naming.output_format,
                        OutputCaptureFormat::Avi,
                        "AVI（无压缩）",
                    );
                });
            ui.end_row();
            ui.label("子文件夹规则");
            ui.text_edit_singleline(&mut state.settings.file_naming.subfolder_pattern);
            ui.end_row();
            ui.label("文件名规则");
            ui.text_edit_singleline(&mut state.settings.file_naming.filename_pattern);
            ui.end_row();
            ui.label("完整路径预览");
            ui.monospace(state.planned_path().display().to_string());
            ui.end_row();
        });
    ui.horizontal(|ui| {
        if ui.button("保存设置").clicked() {
            state.save_settings();
        }
        if ui.button("恢复默认规则").clicked() {
            let defaults = FileNamingSettings::default();
            state.settings.file_naming.subfolder_pattern = defaults.subfolder_pattern;
            state.settings.file_naming.filename_pattern = defaults.filename_pattern;
        }
    });
    ui.collapsing("预览增强与像素对齐", |ui| {
        ui.horizontal_wrapped(|ui| {
            let mut changed = ui
                .checkbox(&mut state.preview.sharpening_enabled, "实时锐化")
                .changed();
            changed |= ui
                .add_enabled(
                    state.preview.sharpening_enabled,
                    egui::Slider::new(&mut state.preview.sharpening_amount, 0.0..=3.0).text("强度"),
                )
                .changed();
            changed |= ui
                .add_enabled(
                    state.preview.sharpening_enabled,
                    egui::DragValue::new(&mut state.preview.sharpening_radius)
                        .range(1..=8)
                        .prefix("半径 "),
                )
                .changed();
            changed |= ui
                .checkbox(&mut state.preview.focus_peaking, "对焦峰值")
                .changed();
            changed |= ui
                .add_enabled(
                    state.preview.focus_peaking,
                    egui::Slider::new(&mut state.preview.focus_peaking_threshold, 5..=150)
                        .text("峰值阈值"),
                )
                .changed();
            if changed {
                state.preview.sequence = 0;
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut changed = ui
                .checkbox(&mut state.preview.rgb_alignment_enabled, "RGB 通道对齐")
                .changed();
            changed |= ui
                .add_enabled(
                    state.preview.rgb_alignment_enabled,
                    egui::DragValue::new(&mut state.preview.red_shift.x)
                        .range(-20.0..=20.0)
                        .prefix("R x "),
                )
                .changed();
            changed |= ui
                .add_enabled(
                    state.preview.rgb_alignment_enabled,
                    egui::DragValue::new(&mut state.preview.red_shift.y)
                        .range(-20.0..=20.0)
                        .prefix("R y "),
                )
                .changed();
            changed |= ui
                .add_enabled(
                    state.preview.rgb_alignment_enabled,
                    egui::DragValue::new(&mut state.preview.blue_shift.x)
                        .range(-20.0..=20.0)
                        .prefix("B x "),
                )
                .changed();
            changed |= ui
                .add_enabled(
                    state.preview.rgb_alignment_enabled,
                    egui::DragValue::new(&mut state.preview.blue_shift.y)
                        .range(-20.0..=20.0)
                        .prefix("B y "),
                )
                .changed();
            if ui.button("重置通道位移").clicked() {
                state.preview.red_shift = egui::Vec2::ZERO;
                state.preview.blue_shift = egui::Vec2::ZERO;
                changed = true;
            }
            if changed {
                state.preview.sequence = 0;
            }
        });
    });
    ui.separator();
    ui.label("拍摄配置");
    let profile_names = state
        .settings
        .capture_profiles
        .iter()
        .map(|profile| profile.name.clone())
        .collect::<Vec<_>>();
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("capture-profile-selection")
            .selected_text(if state.selected_profile.is_empty() {
                "未选择"
            } else {
                &state.selected_profile
            })
            .show_ui(ui, |ui| {
                for name in &profile_names {
                    ui.selectable_value(&mut state.selected_profile, name.clone(), name);
                }
            });
        if ui.button("套用").clicked() {
            state.apply_selected_profile();
        }
        if ui.button("删除").clicked() {
            state.delete_selected_profile();
        }
    });
    ui.horizontal(|ui| {
        ui.label("配置名称");
        ui.text_edit_singleline(&mut state.profile_name);
        if ui.button("保存为拍摄配置").clicked() {
            state.save_profile();
        }
    });
    ui.separator();
    ui.label(format!("支持占位符 {}", FILE_NAME_TOKENS.len()));
    egui::ScrollArea::vertical()
        .max_height(240.0)
        .show(ui, |ui| {
            egui::Grid::new("filename-token-table")
                .num_columns(3)
                .striped(true)
                .show(ui, |ui| {
                    ui.strong("类别");
                    ui.strong("占位符");
                    ui.strong("说明");
                    ui.end_row();
                    for token in FILE_NAME_TOKENS {
                        ui.label(token.category);
                        ui.monospace(token.token);
                        ui.label(token.description);
                        ui.end_row();
                    }
                });
        });
    status_label(ui, &state.status);
}

fn stop_limit_ui(ui: &mut egui::Ui, state: &mut AppState) {
    ui.collapsing("停止条件", |ui| {
        optional_f64_limit_ui(
            ui,
            "按时长",
            "秒",
            &mut state.settings.file_naming.limits.maximum_duration_seconds,
            60.0,
            0.1..=86_400.0,
            0.1,
        );
        optional_u64_limit_ui(
            ui,
            "按帧数",
            "帧",
            &mut state.settings.file_naming.limits.maximum_frames,
            10_000_u64,
            1..=u32::MAX as u64,
        );
        optional_byte_limit_ui(ui, &mut state.settings.file_naming.limits.maximum_bytes);
    });
}

fn optional_f64_limit_ui(
    ui: &mut egui::Ui,
    label: &str,
    unit: &str,
    value: &mut Option<f64>,
    default: f64,
    range: std::ops::RangeInclusive<f64>,
    speed: f64,
) {
    ui.horizontal(|ui| {
        let mut enabled = value.is_some();
        if ui.checkbox(&mut enabled, label).changed() {
            *value = enabled.then_some(default);
        }
        if let Some(current) = value {
            ui.add(egui::DragValue::new(current).range(range).speed(speed));
            ui.label(unit);
        }
    });
}

fn optional_u64_limit_ui(
    ui: &mut egui::Ui,
    label: &str,
    unit: &str,
    value: &mut Option<u64>,
    default: u64,
    range: std::ops::RangeInclusive<u64>,
) {
    ui.horizontal(|ui| {
        let mut enabled = value.is_some();
        if ui.checkbox(&mut enabled, label).changed() {
            *value = enabled.then_some(default);
        }
        if let Some(current) = value {
            ui.add(egui::DragValue::new(current).range(range));
            ui.label(unit);
        }
    });
}

fn optional_byte_limit_ui(ui: &mut egui::Ui, value: &mut Option<u64>) {
    const MIB: u64 = 1024 * 1024;
    ui.horizontal(|ui| {
        let mut enabled = value.is_some();
        if ui.checkbox(&mut enabled, "按容量").changed() {
            *value = enabled.then_some(1024 * MIB);
        }
        if let Some(bytes) = value {
            let mut mib = (*bytes / MIB).max(1);
            if ui
                .add(egui::DragValue::new(&mut mib).range(1..=u32::MAX as u64))
                .changed()
            {
                *bytes = mib.saturating_mul(MIB);
            }
            ui.label("MiB");
        }
    });
}

fn format_name(format: OutputCaptureFormat) -> &'static str {
    match format {
        OutputCaptureFormat::Ser => "SER",
        OutputCaptureFormat::Fits => "FITS 序列",
        OutputCaptureFormat::Avi => "AVI（无压缩）",
    }
}

fn summarize_recording(summary: &RecordingSummary) -> String {
    let reason = match summary.stop_reason {
        RecordingStopReason::Manual => "手动停止",
        RecordingStopReason::DurationLimit => "达到时长限制",
        RecordingStopReason::FrameLimit => "达到帧数限制",
        RecordingStopReason::ByteLimit => "达到容量限制",
        RecordingStopReason::InputClosed => "输入结束",
    };
    format!(
        "{reason}：{} 帧，丢帧 {}，{}",
        summary.frames_written,
        summary.frames_dropped,
        summary.path.display()
    )
}

fn science_ui(ui: &mut egui::Ui, state: &mut AppState) {
    let frame = state.engine.as_ref().and_then(CaptureEngine::latest_frame);
    let capabilities = state.engine.as_ref().map(CaptureEngine::capabilities);
    let settings = state.engine.as_ref().map(CaptureEngine::camera_settings);
    let analysis = state.analysis.clone();
    let safe_storage = state
        .storage_benchmark
        .as_ref()
        .map_or(0.0, |result| result.safe_megabytes_per_second);
    let balance = state.science_workspace.ui(
        ui,
        frame,
        capabilities.as_ref(),
        settings.as_ref(),
        analysis.as_ref(),
        safe_storage,
    );
    if let Some(balance) = balance
        && let Some(engine) = &state.engine
    {
        engine.set_raw_bayer_balance(balance);
    }
}

fn analysis_tools_ui(ui: &mut egui::Ui, state: &mut AppState) {
    let frame = state.engine.as_ref().and_then(CaptureEngine::latest_frame);
    let analysis = state.analysis.clone();
    let capabilities = state.engine.as_ref().map(CaptureEngine::capabilities);
    state
        .analysis_workspace
        .ui(ui, frame, analysis.as_ref(), capabilities.as_ref());
}

fn multi_camera_ui(ui: &mut egui::Ui, state: &mut AppState) {
    let available_cameras = state.available_cameras.clone();
    let main_camera_id = state.selected_camera_id.clone();
    let simulator = state.settings.simulator.clone();
    let network_camera_sources = state.network_camera_sources.clone();
    let naming = state.settings.file_naming.clone();
    let context = state.naming_context();
    state.multi_camera_workspace.ui(
        ui,
        &available_cameras,
        &main_camera_id,
        &simulator,
        &network_camera_sources,
        &naming,
        &context,
    );
}

fn signed_hours_difference(left: f64, right: f64) -> f64 {
    (left - right + 12.0).rem_euclid(24.0) - 12.0
}

fn mosaic_axis_rate(snapshot: &AscomAxisRateSnapshot, primary: bool) -> f64 {
    let rates = if primary {
        &snapshot.primary
    } else {
        &snapshot.secondary
    };
    let ranges = rates
        .iter()
        .map(|rate| MosaicRateRange {
            minimum: rate.minimum,
            maximum: rate.maximum,
        })
        .collect::<Vec<_>>();
    mosaic_supported_axis_rate(&ranges)
}

fn mosaic_ui(ui: &mut egui::Ui, state: &mut AppState) {
    let frame = state.engine.as_ref().and_then(CaptureEngine::latest_frame);
    let mount_position = state.ascom_devices.telescope_position();
    let tracking = state.ascom_devices.telescope_tracking();
    let alignment = state.ascom_devices.telescope_alignment();
    let axis_rates = state
        .ascom_devices
        .telescope_axis_rates()
        .unwrap_or_default();
    let axis_ranges: Vec<MosaicRateRange> = axis_rates
        .primary
        .iter()
        .chain(axis_rates.secondary.iter())
        .map(|rate| MosaicRateRange {
            minimum: rate.minimum,
            maximum: rate.maximum,
        })
        .collect();
    let geometry = state
        .analysis
        .as_ref()
        .map(|analysis| MosaicObjectGeometry {
            detected: analysis.object_detected,
            clipped: analysis.object_clipped,
            limb_fit_reliable: analysis.outline_fit_reliable,
            center_x: analysis.centroid_x,
            center_y: analysis.centroid_y,
            diameter_pixels: analysis.equivalent_diameter,
            frame_width: analysis.width,
            frame_height: analysis.height,
        });
    state.mosaic_workspace.ui(
        ui,
        MosaicUiContext {
            frame: frame.as_ref(),
            mount_position,
            tracking,
            alignment_mode: alignment,
            axis_ranges: &axis_ranges,
            object_geometry: geometry,
        },
    );
    if let Some(command) = state.mosaic_workspace.take_command() {
        state.handle_mosaic_command(command);
    }
}

fn preview_ui(ui: &mut egui::Ui, state: &mut AppState) {
    ui.horizontal(|ui| {
        ui.heading("实时预览");
        if let Some(texture) = &state.preview.texture {
            ui.label(format!("{}×{}", state.preview.width, state.preview.height));
            let _ = texture;
        }
        if ui
            .selectable_label(state.preview.fit_to_window, "适应")
            .clicked()
        {
            state.preview.fit_to_window = true;
            state.preview.zoom = 1.0;
            state.preview.pan = egui::Vec2::ZERO;
        }
        if ui
            .selectable_label(
                !state.preview.fit_to_window && state.preview.zoom == 1.0,
                "1:1",
            )
            .clicked()
        {
            state.preview.fit_to_window = false;
            state.preview.zoom = 1.0;
        }
        ui.add(
            egui::Slider::new(&mut state.preview.zoom, 0.1..=20.0)
                .logarithmic(true)
                .show_value(false),
        );
        ui.checkbox(&mut state.preview.flip_horizontal, "水平翻转");
        ui.checkbox(&mut state.preview.flip_vertical, "垂直翻转");
        ui.checkbox(&mut state.preview.show_crosshair, "十字线");
        ui.checkbox(&mut state.preview.show_rings, "同心圆");
        let clipping_changed = ui
            .checkbox(&mut state.preview.show_clipping, "过曝标记")
            .changed();
        if clipping_changed {
            state.preview.sequence = 0;
        }
        if ui.button("清除标记").clicked() {
            state.preview.marker = None;
        }
        ui.toggle_value(&mut state.preview.place_marker, "点击放置标记");
        if ui.button("保存 PNG").clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("PNG 图像", &["png"])
                .set_file_name("PlanetCapture-preview.png")
                .save_file()
        {
            if let Some(frame) = state.engine.as_ref().and_then(CaptureEngine::latest_frame) {
                match frame_to_rgb_image(&frame).and_then(|mut image| {
                    state.preview_stream.display_tone().apply(&mut image)?;
                    image
                        .save_with_format(&path, image::ImageFormat::Png)
                        .map_err(|error| error.to_string())
                }) {
                    Ok(()) => state.status = format!("预览快照已保存：{}", path.display()),
                    Err(error) => state.status = format!("保存预览快照失败：{error}"),
                }
            } else {
                state.status = "当前没有可保存画面".to_owned();
            }
        }
    });
    ui.separator();
    let Some(texture) = state.preview.texture.clone() else {
        ui.centered_and_justified(|ui| ui.label("等待模拟相机首帧…"));
        status_label(ui, &state.status);
        return;
    };
    let available = ui.available_size();
    let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, Color32::from_rgb(8, 10, 13));
    if response.hovered() {
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        if scroll.abs() > 0.01 {
            state.preview.fit_to_window = false;
            state.preview.zoom = (state.preview.zoom * (scroll * 0.0025).exp()).clamp(0.1, 20.0);
        }
    }
    let shift_drag = ui.input(|input| input.modifiers.shift);
    if response.drag_started() && shift_drag {
        state.preview.roi_drag_start = response.interact_pointer_pos();
    }
    if response.dragged() && !shift_drag {
        state.preview.fit_to_window = false;
        state.preview.pan += response.drag_delta();
    }
    if response.double_clicked() {
        state.preview.fit_to_window = true;
        state.preview.zoom = 1.0;
        state.preview.pan = egui::Vec2::ZERO;
    }
    let source_width = state.preview.width.max(1) as f32;
    let source_height = state.preview.height.max(1) as f32;
    let fit_scale = (rect.width() / source_width)
        .min(rect.height() / source_height)
        .max(0.0001);
    let scale = if state.preview.fit_to_window {
        fit_scale
    } else {
        state.preview.zoom
    };
    let image_size = egui::vec2(source_width, source_height) * scale;
    let center = if state.preview.fit_to_window {
        rect.center()
    } else {
        rect.center() + state.preview.pan
    };
    let image_rect = egui::Rect::from_center_size(center, image_size);
    let mut uv_min = egui::pos2(0.0, 0.0);
    let mut uv_max = egui::pos2(1.0, 1.0);
    if state.preview.flip_horizontal {
        std::mem::swap(&mut uv_min.x, &mut uv_max.x);
    }
    if state.preview.flip_vertical {
        std::mem::swap(&mut uv_min.y, &mut uv_max.y);
    }
    painter.image(
        texture.id(),
        image_rect,
        egui::Rect::from_min_max(uv_min, uv_max),
        Color32::WHITE,
    );
    if let (Some(start), Some(current)) = (
        state.preview.roi_drag_start,
        response.interact_pointer_pos(),
    ) {
        let start = egui::pos2(
            start.x.clamp(image_rect.left(), image_rect.right()),
            start.y.clamp(image_rect.top(), image_rect.bottom()),
        );
        let current = egui::pos2(
            current.x.clamp(image_rect.left(), image_rect.right()),
            current.y.clamp(image_rect.top(), image_rect.bottom()),
        );
        let selection = egui::Rect::from_two_pos(start, current);
        painter.rect_stroke(
            selection,
            0.0,
            egui::Stroke::new(1.5, Color32::CYAN),
            egui::StrokeKind::Inside,
        );
        if response.drag_stopped() {
            let mut left = (start.x - image_rect.left()) / image_rect.width();
            let mut right = (current.x - image_rect.left()) / image_rect.width();
            let mut top = (start.y - image_rect.top()) / image_rect.height();
            let mut bottom = (current.y - image_rect.top()) / image_rect.height();
            if left > right {
                std::mem::swap(&mut left, &mut right);
            }
            if top > bottom {
                std::mem::swap(&mut top, &mut bottom);
            }
            if state.preview.flip_horizontal {
                let old_left = left;
                left = 1.0 - right;
                right = 1.0 - old_left;
            }
            if state.preview.flip_vertical {
                let old_top = top;
                top = 1.0 - bottom;
                bottom = 1.0 - old_top;
            }
            state.preview.pending_roi = Some([
                left.clamp(0.0, 1.0),
                top.clamp(0.0, 1.0),
                right.clamp(0.0, 1.0),
                bottom.clamp(0.0, 1.0),
            ]);
            state.preview.roi_drag_start = None;
        }
    }
    if state.preview.place_marker
        && response.clicked()
        && let Some(position) = response.interact_pointer_pos()
        && image_rect.contains(position)
    {
        state.preview.marker = Some(egui::vec2(
            ((position.x - image_rect.left()) / image_rect.width()).clamp(0.0, 1.0),
            ((position.y - image_rect.top()) / image_rect.height()).clamp(0.0, 1.0),
        ));
        state.preview.place_marker = false;
    }
    if state.preview.show_crosshair {
        painter.line_segment(
            [image_rect.left_center(), image_rect.right_center()],
            egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(80, 220, 255, 180)),
        );
        painter.line_segment(
            [image_rect.center_top(), image_rect.center_bottom()],
            egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(80, 220, 255, 180)),
        );
    }
    if state.preview.show_rings {
        let diameter = source_width.min(source_height);
        for fraction in [0.25, 0.5, 0.75] {
            painter.circle_stroke(
                image_rect.center(),
                diameter * scale * fraction * 0.5,
                egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 210, 80, 150)),
            );
        }
    }
    let overlay_analysis = state.analysis.clone();
    let plate_solution = state.target_planner_workspace.plate_solution().cloned();
    let selected_target = state.target_planner_workspace.selected_target();
    state.body_overlay.draw_preview(
        ui,
        &painter,
        OverlayDrawContext {
            image_rect,
            source_size: (state.preview.width, state.preview.height),
            flip_horizontal: state.preview.flip_horizontal,
            flip_vertical: state.preview.flip_vertical,
            analysis: overlay_analysis.as_ref(),
            plate_solution: plate_solution.as_ref(),
            selected_target: selected_target.as_ref(),
        },
    );
    if state.body_overlay.is_solar_active() {
        state.solar_observing.draw_reference_image(
            &painter,
            image_rect,
            (state.preview.width, state.preview.height),
            overlay_analysis.as_ref(),
        );
        state.solar_observing.draw_preview(
            &painter,
            image_rect,
            (state.preview.width, state.preview.height),
            overlay_analysis.as_ref(),
        );
    }
    if state.body_overlay.is_lunar_active() {
        state.lunar_reference.draw_reference_image(
            &painter,
            image_rect,
            (state.preview.width, state.preview.height),
            overlay_analysis.as_ref(),
        );
    }
    if let Some(marker) = state.preview.marker {
        let position = image_rect.min
            + egui::vec2(
                marker.x * image_rect.width(),
                marker.y * image_rect.height(),
            );
        painter.circle_stroke(position, 8.0, egui::Stroke::new(2.0, Color32::LIGHT_RED));
        painter.line_segment(
            [
                position - egui::vec2(5.0, 0.0),
                position + egui::vec2(5.0, 0.0),
            ],
            egui::Stroke::new(1.0, Color32::LIGHT_RED),
        );
        painter.line_segment(
            [
                position - egui::vec2(0.0, 5.0),
                position + egui::vec2(0.0, 5.0),
            ],
            egui::Stroke::new(1.0, Color32::LIGHT_RED),
        );
    }
    if let Some(roi) = state.preview.pending_roi {
        ui.horizontal(|ui| {
            ui.small(format!(
                "框选 ROI {:.1}%–{:.1}% × {:.1}%–{:.1}%",
                roi[0] * 100.0,
                roi[2] * 100.0,
                roi[1] * 100.0,
                roi[3] * 100.0
            ));
            if ui.button("应用框选 ROI").clicked() {
                state.apply_preview_roi(roi);
                state.preview.pending_roi = None;
            }
            if ui.button("取消 ROI").clicked() {
                state.preview.pending_roi = None;
            }
        });
    }
    status_label(ui, &state.status);
}

fn statistics_ui(ui: &mut egui::Ui, state: &mut AppState) {
    ui.heading("状态");
    if ui.button("导出诊断报告…").clicked()
        && let Some(path) = rfd::FileDialog::new()
            .add_filter("JSON 诊断报告", &["json"])
            .set_file_name(format!(
                "PlanetCapture_diagnostics_{}.json",
                Local::now().format("%Y%m%d_%H%M%S")
            ))
            .save_file()
    {
        match write_diagnostics_json(&path, &state.diagnostics_value()) {
            Ok(path) => state.status = format!("诊断报告已导出：{}", path.display()),
            Err(error) => state.status = format!("诊断导出失败：{error}"),
        }
    }
    ui.separator();
    egui::Grid::new("capture-statistics")
        .num_columns(2)
        .spacing([20.0, 8.0])
        .show(ui, |ui| {
            ui.label("相机产生帧");
            ui.label(state.stats.produced_frames.to_string());
            ui.end_row();
            ui.label("实测帧率");
            ui.label(format!("{:.1} FPS", state.measured_fps));
            ui.end_row();
            ui.label("录像队列");
            ui.label(format!("{} 帧", state.stats.recorder_queue_depth));
            ui.end_row();
            ui.label("录像丢帧");
            ui.label(state.stats.recorder_dropped_frames.to_string());
            ui.end_row();
        });
    if let Some(summary) = &state.last_recording {
        ui.separator();
        ui.label(format!("最近文件：{}", summary.path.display()));
        ui.label(format!("写入：{} 帧", summary.frames_written));
        let quality = &summary.quality_summary;
        ui.label(format!(
            "质量 {} 样本 · 中位 {:.2} · P90 {:.2} · 平均饱和 {:.2}%",
            quality.sample_count,
            quality.median,
            quality.percentile90,
            quality.average_saturated_fraction * 100.0
        ));
        ui.label(format!("现场标记：{}", summary.markers.len()));
        if let Some(manifest) = &summary.manifest_path {
            ui.label(format!("会话清单：{}", manifest.display()));
        }
    }
    if let Some(analysis) = &state.analysis {
        ui.separator();
        ui.label(format!("分析帧号：{}", analysis.sequence));
        egui::Grid::new("live-analysis-statistics")
            .num_columns(2)
            .spacing([20.0, 8.0])
            .show(ui, |ui| {
                ui.label("平均亮度");
                ui.label(format!("{:.2} ADU", analysis.mean_luma));
                ui.end_row();
                ui.label("亮度范围");
                ui.label(format!(
                    "{:.0}–{:.0} ADU",
                    analysis.minimum_luma, analysis.maximum_luma
                ));
                ui.end_row();
                ui.label("P1 / P50 / P99");
                ui.label(format!(
                    "{:.0} / {:.0} / {:.0}",
                    analysis.percentile_01, analysis.percentile_50, analysis.percentile_99
                ));
                ui.end_row();
                ui.label("对比度");
                ui.label(format!("{:.4}", analysis.contrast));
                ui.end_row();
                ui.label("饱和度");
                ui.label(format!("{:.3}%", analysis.saturated_fraction * 100.0));
                ui.end_row();
                ui.label("锐度");
                ui.label(format!("{:.5}", analysis.sharpness));
                ui.end_row();
                ui.label("质量分数");
                ui.label(format!("{:.1}", analysis.quality_score));
                ui.end_row();
            });
    }
}

fn status_label(ui: &mut egui::Ui, status: &str) {
    if status.is_empty() {
        return;
    }
    let color = if status.contains("失败") || status.contains("无法") {
        Color32::LIGHT_RED
    } else {
        Color32::LIGHT_GREEN
    };
    ui.colored_label(color, status);
}

#[cfg(test)]
mod preview_processing_tests {
    use super::{
        apply_focus_peaking, apply_rgb_alignment, apply_unsharp_mask, default_dock_state,
        sanitize_dock_layout_json,
    };

    #[test]
    fn rgb_alignment_moves_only_red_and_blue_channels() {
        let mut pixels = vec![0_u8; 3 * 3 * 3];
        pixels[12] = 200;
        pixels[13] = 80;
        pixels[14] = 40;
        apply_rgb_alignment(
            &mut pixels,
            3,
            3,
            super::egui::vec2(1.0, 0.0),
            super::egui::vec2(-1.0, 0.0),
        );
        assert_eq!(pixels[15], 200);
        assert_eq!(pixels[13], 80);
        assert_eq!(pixels[11], 40);
    }

    #[test]
    fn sharpening_and_focus_peaking_preserve_buffer_size() {
        let mut pixels = vec![32_u8; 5 * 5 * 3];
        for row in 0..5 {
            let index = (row * 5 + 2) * 3;
            pixels[index..index + 3].fill(220);
        }
        apply_unsharp_mask(&mut pixels, 5, 5, 1, 1.0);
        apply_focus_peaking(&mut pixels, 5, 5, 20);
        assert_eq!(pixels.len(), 75);
        assert!(pixels.iter().step_by(3).any(|value| *value < 32));
    }

    #[test]
    fn dock_layout_round_trips_through_settings_json() {
        let layout = default_dock_state();
        let json = sanitize_dock_layout_json(&serde_json::to_string(&layout).unwrap());
        let restored: egui_dock::DockState<super::AppTab> = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.surfaces_count(), layout.surfaces_count());
    }
}
