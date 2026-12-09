use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::Color32;
use planetcapture_core::{
    CameraCapabilities, CameraSettings, CaptureLinkAssessment, CaptureQualitySummary, Frame,
    FrameAnalysis, PlanetaryCapturePlan, RawBayerBalance, RawBayerStatistics, SamplingCalculation,
    SeeingTriggerController, SeeingTriggerDecision, SeeingTriggerSettings, SolarSystemTarget,
    advise_flat_exposure, assess_capture_link, calculate_sampling, measure_raw_bayer_channels,
    plan_planetary_capture, plan_planetary_derotation, recommend_raw_black_balance,
    recommend_raw_white_balance, recommend_tracking_roi, summarize_capture_quality,
};

pub struct ScienceWorkspace {
    target: SolarSystemTarget,
    focal_length_millimeters: f64,
    aperture_millimeters: f64,
    wavelength_nanometers: f64,
    requested_duration_seconds: f64,
    maximum_rotation_per_segment_degrees: f64,
    sampling: Option<SamplingCalculation>,
    plan: Option<PlanetaryCapturePlan>,
    link: Option<CaptureLinkAssessment>,
    status: String,
    raw_balance: RawBayerBalance,
    raw_statistics: Option<RawBayerStatistics>,
    raw_status: String,
    quality_samples: Vec<f64>,
    saturation_samples: Vec<f64>,
    quality_summary: CaptureQualitySummary,
    seeing_settings: SeeingTriggerSettings,
    pre_record_seconds: f64,
    seeing_controller: SeeingTriggerController,
    seeing_was_recording: bool,
    last_quality_sequence: Option<u64>,
    seeing_status: String,
}

impl Default for ScienceWorkspace {
    fn default() -> Self {
        Self {
            target: SolarSystemTarget::Jupiter,
            focal_length_millimeters: 2_000.0,
            aperture_millimeters: 200.0,
            wavelength_nanometers: 550.0,
            requested_duration_seconds: 0.0,
            maximum_rotation_per_segment_degrees: 1.0,
            sampling: None,
            plan: None,
            link: None,
            status: "等待计算".to_owned(),
            raw_balance: RawBayerBalance::default(),
            raw_statistics: None,
            raw_status: "RAW Bayer 平衡保持中性".to_owned(),
            quality_samples: Vec::new(),
            saturation_samples: Vec::new(),
            quality_summary: CaptureQualitySummary::default(),
            seeing_settings: SeeingTriggerSettings::default(),
            pre_record_seconds: 2.0,
            seeing_controller: SeeingTriggerController::default(),
            seeing_was_recording: false,
            last_quality_sequence: None,
            seeing_status: "视宁触发未启用".to_owned(),
        }
    }
}

impl ScienceWorkspace {
    pub fn set_optics(&mut self, focal_length_millimeters: f64, aperture_millimeters: f64) {
        if focal_length_millimeters.is_finite() && focal_length_millimeters > 0.0 {
            self.focal_length_millimeters = focal_length_millimeters;
        }
        if aperture_millimeters.is_finite() && aperture_millimeters > 0.0 {
            self.aperture_millimeters = aperture_millimeters;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        frame: Option<Arc<Frame>>,
        camera_capabilities: Option<&CameraCapabilities>,
        camera_settings: Option<&CameraSettings>,
        analysis: Option<&FrameAnalysis>,
        safe_storage_megabytes_per_second: f64,
    ) -> Option<RawBayerBalance> {
        ui.heading("观测与科学规划");
        ui.label("采样、数据速率、行星自转分段、跟踪 ROI、视宁触发与 RAW Bayer 平衡。");
        ui.separator();
        let mut apply_balance = None;
        let mut changed = false;
        egui::Grid::new("science-target-settings")
            .num_columns(2)
            .spacing([12.0, 5.0])
            .show(ui, |ui| {
                ui.label("目标");
                egui::ComboBox::from_id_salt("science-target")
                    .selected_text(self.target.name())
                    .show_ui(ui, |ui| {
                        for target in [
                            SolarSystemTarget::Sun,
                            SolarSystemTarget::Moon,
                            SolarSystemTarget::Mercury,
                            SolarSystemTarget::Venus,
                            SolarSystemTarget::Mars,
                            SolarSystemTarget::Jupiter,
                            SolarSystemTarget::Saturn,
                            SolarSystemTarget::Uranus,
                            SolarSystemTarget::Neptune,
                            SolarSystemTarget::Generic,
                        ] {
                            changed |= ui
                                .selectable_value(&mut self.target, target, target.name())
                                .changed();
                        }
                    });
                ui.end_row();
                ui.label("焦距 mm");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.focal_length_millimeters)
                            .range(1.0..=100_000.0),
                    )
                    .changed();
                ui.end_row();
                ui.label("口径 mm");
                changed |= ui
                    .add(egui::DragValue::new(&mut self.aperture_millimeters).range(1.0..=10_000.0))
                    .changed();
                ui.end_row();
                ui.label("波长 nm");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.wavelength_nanometers)
                            .range(200.0..=2_000.0),
                    )
                    .changed();
                ui.end_row();
                ui.label("计划时长秒");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.requested_duration_seconds)
                            .range(0.0..=86_400.0),
                    )
                    .changed();
                ui.end_row();
                ui.label("每段最大自转 °");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.maximum_rotation_per_segment_degrees)
                            .range(0.1..=30.0),
                    )
                    .changed();
                ui.end_row();
            });
        if ui.button("计算采样与拍摄计划").clicked() {
            self.calculate(
                camera_capabilities,
                camera_settings,
                safe_storage_megabytes_per_second,
            );
        }
        if changed {
            self.status = "参数已修改，请重新计算".to_owned();
        }
        if let Some(sampling) = self.sampling {
            ui.group(|ui| {
                ui.label(format!(
                    "像元比例 {:.3} ″/px · Rayleigh {:.3} ″ · Nyquist {:.3} ″/px",
                    sampling.image_scale_arcseconds_per_pixel,
                    sampling.rayleigh_resolution_arcseconds,
                    sampling.nyquist_image_scale_arcseconds_per_pixel
                ));
                ui.label(format!(
                    "当前焦比 f/{:.1} · Nyquist 需要焦距 {:.0} mm，f/{:.1} · 采样比 {:.2}",
                    sampling.current_focal_ratio,
                    sampling.nyquist_focal_length_millimeters,
                    sampling.nyquist_focal_ratio,
                    sampling.sampling_ratio
                ));
            });
        }
        if let Some(plan) = self.plan {
            ui.group(|ui| {
                ui.label(format!(
                    "建议 {} 帧 · {:.2} GB · {:.1} MB/s · 保守时长 {:.0} s",
                    plan.recommended_frames,
                    plan.estimated_size_gigabytes,
                    plan.estimated_write_megabytes_per_second,
                    plan.conservative_duration_seconds
                ));
                let duration = if self.requested_duration_seconds > 0.0 {
                    self.requested_duration_seconds
                } else {
                    plan.conservative_duration_seconds
                };
                if let Ok(derotation) = plan_planetary_derotation(
                    self.target,
                    duration,
                    self.maximum_rotation_per_segment_degrees,
                ) {
                    ui.label(format!(
                        "自转 {:.3} °/min · 建议 {:.1} s 一段，共 {} 段",
                        derotation.estimated_rotation_degrees_per_minute,
                        derotation.maximum_segment_seconds,
                        derotation.recommended_segments
                    ));
                }
            });
        }
        if let Some(link) = self.link {
            let color = if link.safe {
                Color32::LIGHT_GREEN
            } else {
                Color32::LIGHT_RED
            };
            ui.colored_label(
                color,
                format!(
                    "请求 {:.1} fps / {:.1} MB/s · 可持续 {:.1} fps · 限制：{:?}",
                    link.requested_frames_per_second,
                    link.requested_megabytes_per_second,
                    link.sustainable_frames_per_second,
                    link.limiting_factor
                ),
            );
        }
        if let Some(frame) = frame.as_deref() {
            self.raw_balance_ui(ui, frame, &mut apply_balance);
        }
        self.analysis_ui(ui, analysis, camera_settings);
        self.seeing_ui(ui);
        if !self.status.is_empty() {
            ui.small(&self.status);
        }
        apply_balance
    }

    pub fn tick_seeing(
        &mut self,
        quality: Option<(u64, f64)>,
        capture_available: bool,
        recording: bool,
    ) -> bool {
        if self.seeing_was_recording && !recording {
            let finished = self.seeing_controller.capture_finished(Instant::now());
            self.seeing_status = if finished {
                "视宁触发已完成最大拍摄数".to_owned()
            } else {
                "视宁触发等待冷却和下一次高质量窗口".to_owned()
            };
        }
        self.seeing_was_recording = recording;
        let Some((sequence, quality)) = quality else {
            return false;
        };
        if self.last_quality_sequence == Some(sequence) {
            return false;
        }
        self.last_quality_sequence = Some(sequence);
        self.seeing_controller
            .sample(quality, capture_available, Instant::now())
            == SeeingTriggerDecision::StartCapture
    }

    pub fn seeing_capture_start_failed(&mut self) {
        self.seeing_controller.capture_start_failed();
    }

    pub const fn pre_record_seconds(&self) -> f64 {
        self.pre_record_seconds
    }

    fn calculate(
        &mut self,
        camera_capabilities: Option<&CameraCapabilities>,
        camera_settings: Option<&CameraSettings>,
        safe_storage: f64,
    ) {
        let Some(capabilities) = camera_capabilities else {
            self.status = "相机能力尚未就绪".to_owned();
            return;
        };
        let Some(settings) = camera_settings else {
            self.status = "相机设置尚未就绪".to_owned();
            return;
        };
        let pixel_size = capabilities.pixel_size_micrometers;
        let sampling = calculate_sampling(
            pixel_size,
            self.focal_length_millimeters,
            self.aperture_millimeters,
            self.wavelength_nanometers,
        );
        let frame_bytes = u64::from(settings.roi.width)
            .saturating_mul(u64::from(settings.roi.height))
            .saturating_mul(u64::from(settings.pixel_format.bytes_per_pixel()));
        let plan = plan_planetary_capture(
            self.target,
            settings.requested_frames_per_second,
            frame_bytes,
            self.requested_duration_seconds,
        );
        let link = assess_capture_link(
            settings.requested_frames_per_second,
            frame_bytes,
            settings.exposure_microseconds as f64,
            safe_storage,
        );
        match (sampling, plan, link) {
            (Ok(sampling), Ok(plan), Ok(link)) => {
                self.sampling = Some(sampling);
                self.plan = Some(plan);
                self.link = Some(link);
                self.status = "采样与拍摄计划已更新".to_owned();
            }
            (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                self.status = error;
            }
        }
    }

    fn raw_balance_ui(
        &mut self,
        ui: &mut egui::Ui,
        frame: &Frame,
        apply_balance: &mut Option<RawBayerBalance>,
    ) {
        ui.separator();
        ui.heading("RAW Bayer 白/黑平衡");
        ui.horizontal(|ui| {
            ui.label("白 %");
            for white in &mut self.raw_balance.white_percent {
                ui.add(egui::DragValue::new(white).range(25..=400));
            }
            ui.label("黑 DN");
            for black in &mut self.raw_balance.black_digital_numbers {
                ui.add(egui::DragValue::new(black).range(0..=65_535));
            }
        });
        ui.horizontal(|ui| {
            if ui.button("测量当前 RAW").clicked() {
                match measure_raw_bayer_channels(frame) {
                    Some(statistics) => {
                        self.raw_statistics = Some(statistics);
                        self.raw_status = "RAW 通道统计已更新".to_owned();
                    }
                    None => {
                        self.raw_statistics = None;
                        self.raw_status = "当前帧不是有效 Bayer RAW，或样本不足".to_owned();
                    }
                }
            }
            if ui
                .add_enabled(
                    self.raw_statistics.is_some(),
                    egui::Button::new("推荐白平衡"),
                )
                .clicked()
                && let Some(statistics) = self.raw_statistics
            {
                if let Some(recommended) =
                    recommend_raw_white_balance(&statistics, self.raw_balance)
                {
                    self.raw_balance = recommended;
                    self.raw_status = "已计算 RAW 白平衡".to_owned();
                } else {
                    self.raw_status = "RAW 亮度样本不足以计算白平衡".to_owned();
                }
            }
            if ui
                .add_enabled(
                    self.raw_statistics.is_some(),
                    egui::Button::new("推荐黑平衡"),
                )
                .clicked()
                && let Some(statistics) = self.raw_statistics
            {
                if let Some(recommended) =
                    recommend_raw_black_balance(&statistics, self.raw_balance)
                {
                    self.raw_balance = recommended;
                    self.raw_status = "已计算 RAW 黑平衡；请确认遮光帧".to_owned();
                } else {
                    self.raw_status = "当前帧仍有较多高亮，黑平衡要求遮光".to_owned();
                }
            }
            if ui.button("应用到实时与录像").clicked() {
                *apply_balance = Some(self.raw_balance);
                self.raw_status = "RAW 平衡已应用".to_owned();
            }
            if ui.button("恢复中性").clicked() {
                self.raw_balance = RawBayerBalance::default();
                *apply_balance = Some(self.raw_balance);
                self.raw_status = "RAW 平衡已恢复中性".to_owned();
            }
        });
        if let Some(statistics) = self.raw_statistics {
            ui.small(format!(
                "中调均值 R/G/B {:.1}/{:.1}/{:.1} · 低百分位 {}/{}/{} · 高百分位 {}/{}/{}",
                statistics.midtone_mean[0],
                statistics.midtone_mean[1],
                statistics.midtone_mean[2],
                statistics.low_percentile[0],
                statistics.low_percentile[1],
                statistics.low_percentile[2],
                statistics.high_percentile[0],
                statistics.high_percentile[1],
                statistics.high_percentile[2]
            ));
        }
        ui.small(&self.raw_status);
    }

    fn analysis_ui(
        &mut self,
        ui: &mut egui::Ui,
        analysis: Option<&FrameAnalysis>,
        camera_settings: Option<&CameraSettings>,
    ) {
        ui.separator();
        ui.heading("质量、ROI 与平场曝光");
        if let Some(analysis) = analysis {
            if ui.button("记录当前质量样本").clicked() {
                self.quality_samples.push(analysis.quality_score);
                self.saturation_samples.push(analysis.saturated_fraction);
                self.quality_summary =
                    summarize_capture_quality(&self.quality_samples, &self.saturation_samples);
            }
            if analysis.feature_detected {
                let diameter = ((analysis.width.min(analysis.height) as f64) * 0.2).max(8.0);
                let roi = recommend_tracking_roi(
                    analysis.width,
                    analysis.height,
                    analysis.feature_x,
                    analysis.feature_y,
                    diameter,
                    1.8,
                    8,
                    64,
                );
                if roi.valid {
                    ui.small(format!(
                        "跟踪 ROI 建议：x={} y={} {}×{}，余量 {:.1} px",
                        roi.x, roi.y, roi.width, roi.height, roi.margin_pixels
                    ));
                }
            }
            if let Some(settings) = camera_settings
                && let Ok(advice) = advise_flat_exposure(
                    analysis.mean_luma,
                    analysis.saturated_fraction,
                    settings.exposure_microseconds as f64,
                    50.0,
                    5.0,
                    1.0,
                    60_000_000.0,
                )
            {
                ui.small(format!(
                    "平场：{:?}，当前 {:.1}%，建议曝光 {:.0} µs",
                    advice.state,
                    advice.measured_level_percent,
                    advice.recommended_exposure_microseconds
                ));
            }
        }
        let summary = self.quality_summary;
        ui.small(format!(
            "质量样本 {} · 均值 {:.2} · 中位数 {:.2} · P90 {:.2} · 标准差 {:.2} · 趋势 {:.2}/100",
            summary.sample_count,
            summary.mean,
            summary.median,
            summary.percentile90,
            summary.standard_deviation,
            summary.trend_per_100_samples
        ));
    }

    fn seeing_ui(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.heading("视宁触发拍摄");
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("质量阈值");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.seeing_settings.quality_threshold)
                        .range(0.0..=100.0),
                )
                .changed();
            ui.label("连续帧");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.seeing_settings.consecutive_samples)
                        .range(1..=100),
                )
                .changed();
            ui.label("最多次数");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.seeing_settings.maximum_captures)
                        .range(1..=10_000),
                )
                .changed();
            ui.label("冷却秒");
            let mut cooldown = self.seeing_settings.cooldown.as_secs();
            if ui
                .add(egui::DragValue::new(&mut cooldown).range(0..=86_400))
                .changed()
            {
                self.seeing_settings.cooldown = Duration::from_secs(cooldown);
                changed = true;
            }
            ui.label("预录秒");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.pre_record_seconds)
                        .range(0.0..=30.0)
                        .speed(0.1),
                )
                .changed();
        });
        if changed && let Err(error) = self.seeing_controller.configure(self.seeing_settings) {
            self.seeing_status = error;
        }
        let snapshot = self.seeing_controller.snapshot(Instant::now());
        ui.horizontal(|ui| {
            if snapshot.armed {
                if ui.button("停止视宁触发").clicked() {
                    self.seeing_controller.disarm();
                    self.seeing_status = "视宁触发已停止".to_owned();
                }
            } else if ui.button("启用视宁触发").clicked() {
                if let Err(error) = self.seeing_controller.configure(self.seeing_settings) {
                    self.seeing_status = error;
                } else {
                    self.seeing_controller.arm(Instant::now());
                    self.seeing_status = "视宁触发已启用".to_owned();
                }
            }
            ui.small(format!(
                "连续 {}/{} · 已拍 {}/{} · 冷却 {:.1}s",
                snapshot.consecutive_above_threshold,
                self.seeing_settings.consecutive_samples,
                snapshot.captures_started,
                self.seeing_settings.maximum_captures,
                snapshot.cooldown_remaining.as_secs_f64()
            ));
        });
        ui.small(&self.seeing_status);
    }
}
