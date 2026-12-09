use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Instant;

use chrono::Local;
use eframe::egui;
use egui::{Color32, ColorImage, TextureHandle, TextureOptions};
use planetcapture_core::{
    CameraDriver, CameraDriverInfo, CameraSettings, CaptureEngine, FfmpegCameraDriver,
    FileNamingSettings, NamingContext, PlayerOneDriver, QhyDriver, RecordingSummary, SerMetadata,
    SimulatorSettings, ToupTekDriver, ZwoDriver, frame_to_rgb_image, recording_start_time_ticks,
};

struct SecondaryCamera {
    id: String,
    display_name: String,
    engine: CaptureEngine,
    last_summary: Option<RecordingSummary>,
    status: String,
    texture: Option<TextureHandle>,
    texture_sequence: u64,
}

struct SynchronizedCaptureResult {
    summaries: Vec<RecordingSummary>,
    cancelled: bool,
}

pub struct MultiCameraWorkspace {
    selected_ids: BTreeSet<String>,
    cameras: Vec<SecondaryCamera>,
    exposure_microseconds: i64,
    gain: i64,
    frames_per_second: f64,
    binning: u32,
    recording_started: Option<Instant>,
    stop_requested: bool,
    last_result: Option<SynchronizedCaptureResult>,
    status: String,
}

impl Default for MultiCameraWorkspace {
    fn default() -> Self {
        Self {
            selected_ids: BTreeSet::new(),
            cameras: Vec::new(),
            exposure_microseconds: 10_000,
            gain: 0,
            frames_per_second: 30.0,
            binning: 1,
            recording_started: None,
            stop_requested: false,
            last_result: None,
            status: "选择附加相机后连接".to_owned(),
        }
    }
}

impl MultiCameraWorkspace {
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        available_cameras: &[CameraDriverInfo],
        main_camera_id: &str,
        simulator: &SimulatorSettings,
        network_camera_sources: &std::collections::HashMap<String, String>,
        naming: &FileNamingSettings,
        context: &NamingContext,
    ) {
        self.tick(ui.ctx());
        ui.heading("多相机同步录像");
        ui.label("每台附加相机使用独立采集引擎，录像命令在同一界面刷新内连续发送。");
        ui.separator();
        egui::Grid::new("multi-camera-selection")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for camera in available_cameras
                    .iter()
                    .filter(|camera| camera.id != main_camera_id)
                {
                    let mut selected = self.selected_ids.contains(&camera.id);
                    if ui
                        .checkbox(
                            &mut selected,
                            format!("{} · {}", camera.display_name, camera.driver_name),
                        )
                        .changed()
                    {
                        if selected {
                            self.selected_ids.insert(camera.id.clone());
                        } else {
                            self.selected_ids.remove(&camera.id);
                        }
                    }
                    ui.small(
                        if self
                            .cameras
                            .iter()
                            .any(|connected| connected.id == camera.id)
                        {
                            "已连接"
                        } else {
                            "未连接"
                        },
                    );
                    ui.end_row();
                }
            });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.is_recording(), egui::Button::new("连接已选附加相机"))
                .clicked()
            {
                self.connect_selected(
                    available_cameras,
                    main_camera_id,
                    simulator,
                    network_camera_sources,
                );
            }
            if ui
                .add_enabled(!self.is_recording(), egui::Button::new("断开全部附加相机"))
                .clicked()
            {
                self.cameras.clear();
                self.status = "附加相机已断开".to_owned();
            }
        });
        if !self.cameras.is_empty() {
            ui.horizontal(|ui| {
                ui.label("曝光 µs");
                ui.add(egui::DragValue::new(&mut self.exposure_microseconds).range(1..=60_000_000));
                ui.label("增益");
                ui.add(egui::DragValue::new(&mut self.gain).range(0..=5_000));
                ui.label("fps");
                ui.add(egui::DragValue::new(&mut self.frames_per_second).range(0.1..=1_000.0));
                ui.label("Binning");
                ui.add(egui::DragValue::new(&mut self.binning).range(1..=16));
                if ui
                    .add_enabled(!self.is_recording(), egui::Button::new("应用相机设置"))
                    .clicked()
                {
                    self.apply_settings();
                }
            });
            ui.horizontal(|ui| {
                if self.is_recording() {
                    if ui.button("安全停止同步录像").clicked() {
                        self.stop_all();
                    }
                } else if ui.button("开始同步录像").clicked() {
                    let _ = self.start_synchronized(naming, context);
                }
            });
            egui::Grid::new("multi-camera-results")
                .num_columns(3)
                .striped(true)
                .show(ui, |ui| {
                    ui.monospace("相机");
                    ui.monospace("状态");
                    ui.monospace("最近文件");
                    ui.end_row();
                    for camera in &self.cameras {
                        ui.monospace(&camera.display_name);
                        ui.monospace(&camera.status);
                        ui.monospace(
                            camera
                                .last_summary
                                .as_ref()
                                .map_or_else(String::new, |summary| {
                                    summary.path.display().to_string()
                                }),
                        );
                        ui.end_row();
                    }
                });
            ui.horizontal_wrapped(|ui| {
                for camera in &self.cameras {
                    if let Some(texture) = &camera.texture {
                        ui.vertical(|ui| {
                            ui.label(&camera.display_name);
                            ui.add(
                                egui::Image::from_texture((texture.id(), egui::vec2(240.0, 160.0)))
                                    .fit_to_exact_size(egui::vec2(240.0, 160.0)),
                            );
                        });
                    }
                }
            });
        }
        if let Some(result) = &self.last_result {
            let frames = result
                .summaries
                .iter()
                .map(|summary| format!("{}:{}", summary.path.display(), summary.frames_written))
                .collect::<Vec<_>>()
                .join(" · ");
            ui.small(format!(
                "最近同步结果：{} · {}",
                if result.cancelled {
                    "部分停止"
                } else {
                    "全部完成"
                },
                frames
            ));
        }
        let color = if self.status.contains("失败") {
            Color32::LIGHT_RED
        } else {
            Color32::LIGHT_GREEN
        };
        ui.colored_label(color, &self.status);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }

    pub fn is_recording(&self) -> bool {
        self.cameras
            .iter()
            .any(|camera| camera.engine.is_recording() || camera.engine.recording_is_finishing())
    }

    pub fn stop_all(&mut self) {
        self.stop_requested = true;
        for camera in &mut self.cameras {
            match camera.engine.stop_recording() {
                Ok(summary) => {
                    camera.status = format!("已停止 {} 帧", summary.frames_written);
                    camera.last_summary = Some(summary);
                }
                Err(error) if !camera.engine.is_recording() => {
                    camera.status = format!("停止时已无活动录像：{error}");
                }
                Err(error) => camera.status = format!("停止失败：{error}"),
            }
        }
        self.recording_started = None;
        self.status = "同步录像已安全停止".to_owned();
    }

    fn connect_selected(
        &mut self,
        available_cameras: &[CameraDriverInfo],
        main_camera_id: &str,
        simulator: &SimulatorSettings,
        network_camera_sources: &std::collections::HashMap<String, String>,
    ) {
        self.cameras.clear();
        for id in self.selected_ids.iter() {
            if id == main_camera_id {
                continue;
            }
            let Some(info) = available_cameras.iter().find(|camera| &camera.id == id) else {
                continue;
            };
            match build_engine(id, simulator, network_camera_sources) {
                Ok(engine) => self.cameras.push(SecondaryCamera {
                    id: id.clone(),
                    display_name: info.display_name.clone(),
                    engine,
                    last_summary: None,
                    status: "已连接".to_owned(),
                    texture: None,
                    texture_sequence: 0,
                }),
                Err(error) => {
                    self.status = format!("{} 连接失败：{error}", info.display_name);
                }
            }
        }
        if !self.cameras.is_empty() {
            self.apply_settings();
            self.status = format!("已连接 {} 台附加相机", self.cameras.len());
        }
    }

    fn apply_settings(&mut self) {
        for camera in &mut self.cameras {
            let current = camera.engine.camera_settings();
            let requested = CameraSettings {
                exposure_microseconds: self.exposure_microseconds,
                gain: self.gain,
                requested_frames_per_second: self.frames_per_second,
                binning: self.binning,
                ..current
            };
            match camera.engine.apply_camera_settings(&requested) {
                Ok(()) => camera.status = "设置已应用".to_owned(),
                Err(error) => camera.status = format!("设置失败：{error}"),
            }
        }
    }

    pub fn start_synchronized(
        &mut self,
        naming: &FileNamingSettings,
        context: &NamingContext,
    ) -> Result<(), String> {
        let limits = naming.limits;
        let mut targets = Vec::with_capacity(self.cameras.len());
        for (index, camera) in self.cameras.iter().enumerate() {
            let mut camera_context = context.clone();
            camera_context.camera_name = camera.display_name.clone();
            camera_context.exposure_microseconds = self.exposure_microseconds;
            camera_context.gain = self.gain;
            camera_context.binning = self.binning;
            camera_context.target_fps = self.frames_per_second;
            let planned = match naming.planned_path(&camera_context, Local::now()) {
                Ok(planned) => planned,
                Err(error) => {
                    self.status = format!("{} 路径失败：{error}", camera.display_name);
                    return Err(self.status.clone());
                }
            };
            let path = append_suffix(&planned.path, &format!("_同步{}", index + 1));
            let (start_local, start_utc) = recording_start_time_ticks();
            let metadata = SerMetadata {
                observer: "PlanetCapture Rust".to_owned(),
                instrument: camera.display_name.clone(),
                telescope: camera_context.telescope_name.clone(),
                camera: camera.display_name.clone(),
                target: camera_context.target_name.clone(),
                filter: camera_context.filter_name.clone(),
                session_note: "synchronized multi-camera capture".to_owned(),
                exposure_microseconds: self.exposure_microseconds,
                gain: self.gain,
                binning: self.binning,
                start_time_local: start_local,
                start_time_utc: start_utc,
            };
            targets.push((index, camera.display_name.clone(), path, metadata));
        }
        let mut started = Vec::new();
        for (index, display_name, path, metadata) in targets {
            let result = self.cameras[index]
                .engine
                .start_recording_with_limits(&path, metadata, limits);
            match result {
                Ok(()) => {
                    self.cameras[index].status = format!("同步录制中：{}", path.display());
                    started.push(index);
                }
                Err(error) => {
                    self.rollback_started(&mut started);
                    self.status = format!("{display_name} 启动失败：{error}");
                    return Err(self.status.clone());
                }
            }
        }
        if started.is_empty() {
            self.status = "没有可启动的附加相机".to_owned();
            return Err(self.status.clone());
        }
        self.recording_started = Some(Instant::now());
        self.stop_requested = false;
        self.last_result = None;
        self.status = format!("{} 台附加相机已同步开始录像", started.len());
        Ok(())
    }

    fn rollback_started(&mut self, started: &mut Vec<usize>) {
        for index in started.drain(..) {
            if let Some(camera) = self.cameras.get_mut(index) {
                let _ = camera.engine.stop_recording();
                camera.status = "同步启动失败，已回滚".to_owned();
            }
        }
    }

    fn tick(&mut self, context: &egui::Context) {
        let mut completed = Vec::new();
        for (index, camera) in self.cameras.iter_mut().enumerate() {
            if let Some(frame) = camera.engine.latest_frame()
                && frame.descriptor.sequence != camera.texture_sequence
                && let Ok(rgb) = frame_to_rgb_image(&frame)
            {
                let image = ColorImage::from_rgb(
                    [
                        frame.descriptor.width as usize,
                        frame.descriptor.height as usize,
                    ],
                    &rgb.into_raw(),
                );
                if let Some(texture) = &mut camera.texture {
                    texture.set(image, TextureOptions::LINEAR);
                } else {
                    camera.texture = Some(context.load_texture(
                        format!("secondary-camera-{}", camera.id),
                        image,
                        TextureOptions::LINEAR,
                    ));
                }
                camera.texture_sequence = frame.descriptor.sequence;
            }
            if let Some(result) = camera.engine.poll_recording_completion() {
                match result {
                    Ok(summary) => {
                        camera.status = format!("完成 {} 帧", summary.frames_written);
                        completed.push((index, summary));
                    }
                    Err(error) => camera.status = format!("录像失败：{error}"),
                }
            }
        }
        for (index, summary) in completed {
            if let Some(camera) = self.cameras.get_mut(index) {
                camera.last_summary = Some(summary);
            }
        }
        if self.recording_started.is_some() && !self.is_recording() {
            self.recording_started = None;
            let summaries = self
                .cameras
                .iter()
                .filter_map(|camera| camera.last_summary.clone())
                .collect();
            self.last_result = Some(SynchronizedCaptureResult {
                summaries,
                cancelled: self.stop_requested,
            });
            self.status = "所有附加相机录像已收尾".to_owned();
        }
    }
}

fn build_engine(
    camera_id: &str,
    simulator: &SimulatorSettings,
    network_camera_sources: &std::collections::HashMap<String, String>,
) -> Result<CaptureEngine, String> {
    if camera_id.starts_with("uvc:") {
        let mut driver = FfmpegCameraDriver::uvc(camera_id)?;
        driver
            .connect(camera_id)
            .map_err(|error| error.to_string())?;
        CaptureEngine::from_driver(Box::new(driver))
    } else if camera_id.starts_with("network:") {
        let url = network_camera_sources
            .get(camera_id)
            .ok_or_else(|| "network camera URL mapping is unavailable".to_owned())?;
        let mut driver = FfmpegCameraDriver::network(url.clone())?;
        driver
            .connect(camera_id)
            .map_err(|error| error.to_string())?;
        CaptureEngine::from_driver(Box::new(driver))
    } else if camera_id.starts_with("zwo:") {
        let mut driver = ZwoDriver::detect().map_err(|error| error.to_string())?;
        driver
            .connect(camera_id)
            .map_err(|error| error.to_string())?;
        CaptureEngine::from_driver(Box::new(driver))
    } else if camera_id.starts_with("touptek:") {
        let mut driver = ToupTekDriver::detect().map_err(|error| error.to_string())?;
        driver
            .connect(camera_id)
            .map_err(|error| error.to_string())?;
        CaptureEngine::from_driver(Box::new(driver))
    } else if camera_id.starts_with("qhy:") {
        let mut driver = QhyDriver::detect().map_err(|error| error.to_string())?;
        driver
            .connect(camera_id)
            .map_err(|error| error.to_string())?;
        CaptureEngine::from_driver(Box::new(driver))
    } else if camera_id.starts_with("playerone:") {
        let mut driver = PlayerOneDriver::detect().map_err(|error| error.to_string())?;
        driver
            .connect(camera_id)
            .map_err(|error| error.to_string())?;
        CaptureEngine::from_driver(Box::new(driver))
    } else {
        CaptureEngine::start(simulator.clone())
    }
}

fn append_suffix(path: &std::path::Path, suffix: &str) -> PathBuf {
    let mut file_name = path
        .file_stem()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    file_name.push(suffix);
    if let Some(extension) = path.extension() {
        file_name.push(".");
        file_name.push(extension);
    }
    path.with_file_name(file_name)
}
