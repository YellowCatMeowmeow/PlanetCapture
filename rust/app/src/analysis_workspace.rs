use std::fmt::Write as _;
use std::sync::Arc;

use eframe::egui;
use egui::Color32;
use planetcapture_core::{
    AnnularSymmetryMeasurement, AtmosphericDispersionCalculation, BrightTransientDetector,
    BrightTransientResult, BrightTransientSettings, CameraCapabilities, DetectedPointSource,
    DiskRadialProfile, Frame, FrameAnalysis, IntensityProfile, IntensityProfileSettings,
    LunarOrientationResult, ObjectGeometryCalculation, PointSourceSettings, SensorCharacterization,
    SpectralLineMeasurement, SpectralScanPlan, SpectralScanSettings, SpectrumAccumulator,
    SpectrumAxis, SpectrumExtractionSettings, SpectrumProfile, analyze_annular_symmetry,
    analyze_disk_radial_profile, analyze_spectral_line, calculate_atmospheric_dispersion,
    calculate_object_geometry, calculate_sensor_characterization,
    celestial_pole_position_angle_degrees, detect_point_sources, estimate_lunar_orientation,
    extract_intensity_profile, extract_spectrum, plan_spectral_scan,
};

pub struct AnalysisWorkspace {
    spectrum_settings: SpectrumExtractionSettings,
    spectrum: Option<SpectrumProfile>,
    spectrum_accumulator: SpectrumAccumulator,
    averaged_spectrum: Option<SpectrumProfile>,
    point_settings: PointSourceSettings,
    point_sources: Vec<DetectedPointSource>,
    intensity_settings: IntensityProfileSettings,
    intensity_profile: Option<IntensityProfile>,
    radial_bins: u32,
    disk_profile: Option<DiskRadialProfile>,
    annular_inner: f64,
    annular_outer: f64,
    annular: Option<AnnularSymmetryMeasurement>,
    lunar_center_x: f64,
    lunar_center_y: f64,
    lunar_radius: f64,
    lunar_mirrored: bool,
    lunar_orientation: Option<LunarOrientationResult>,
    diameter_pixels: f64,
    angular_diameter_arcseconds: f64,
    pixel_size_micrometers: f64,
    aperture_millimeters: f64,
    geometry: Option<ObjectGeometryCalculation>,
    altitude_degrees: f64,
    pressure_hectopascals: f64,
    temperature_celsius: f64,
    humidity_percent: f64,
    blue_wavelength_nanometers: f64,
    red_wavelength_nanometers: f64,
    image_scale_arcseconds: f64,
    atmospheric_dispersion: Option<AtmosphericDispersionCalculation>,
    bias_mean: f64,
    bias_variance: f64,
    flat_mean: f64,
    flat_variance: f64,
    saturation_adu: f64,
    sensor_bit_depth: u32,
    sensor: Option<SensorCharacterization>,
    scan_settings: SpectralScanSettings,
    scan_plan: Option<SpectralScanPlan>,
    rest_wavelength_nanometers: f64,
    observed_wavelength_nanometers: f64,
    line_fwhm_nanometers: f64,
    line_measurement: Option<SpectralLineMeasurement>,
    transient_settings: BrightTransientSettings,
    transient_detector: BrightTransientDetector,
    transient_result: BrightTransientResult,
    transient_armed: bool,
    last_transient_sequence: Option<u64>,
    transient_status: String,
    status: String,
}

impl Default for AnalysisWorkspace {
    fn default() -> Self {
        Self {
            spectrum_settings: SpectrumExtractionSettings::default(),
            spectrum: None,
            spectrum_accumulator: SpectrumAccumulator::default(),
            averaged_spectrum: None,
            point_settings: PointSourceSettings::default(),
            point_sources: Vec::new(),
            intensity_settings: IntensityProfileSettings::default(),
            intensity_profile: None,
            radial_bins: 64,
            disk_profile: None,
            annular_inner: 0.45,
            annular_outer: 0.95,
            annular: None,
            lunar_center_x: 0.0,
            lunar_center_y: 0.0,
            lunar_radius: 160.0,
            lunar_mirrored: false,
            lunar_orientation: None,
            diameter_pixels: 120.0,
            angular_diameter_arcseconds: 40.0,
            pixel_size_micrometers: 2.9,
            aperture_millimeters: 200.0,
            geometry: None,
            altitude_degrees: 30.0,
            pressure_hectopascals: 1_013.25,
            temperature_celsius: 15.0,
            humidity_percent: 50.0,
            blue_wavelength_nanometers: 450.0,
            red_wavelength_nanometers: 650.0,
            image_scale_arcseconds: 0.3,
            atmospheric_dispersion: None,
            bias_mean: 100.0,
            bias_variance: 20.0,
            flat_mean: 1_000.0,
            flat_variance: 220.0,
            saturation_adu: 16_000.0,
            sensor_bit_depth: 16,
            sensor: None,
            scan_settings: SpectralScanSettings::default(),
            scan_plan: None,
            rest_wavelength_nanometers: 656.28,
            observed_wavelength_nanometers: 656.28,
            line_fwhm_nanometers: 0.1,
            line_measurement: None,
            transient_settings: BrightTransientSettings::default(),
            transient_detector: BrightTransientDetector::default(),
            transient_result: BrightTransientResult::default(),
            transient_armed: false,
            last_transient_sequence: None,
            transient_status: "瞬变检测未启用".to_owned(),
            status: String::new(),
        }
    }
}

impl AnalysisWorkspace {
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        frame: Option<Arc<Frame>>,
        analysis: Option<&FrameAnalysis>,
        capabilities: Option<&CameraCapabilities>,
    ) {
        ui.heading("光谱与科学分析");
        ui.small("所有测量只读取当前帧副本，不改变预览或录像数据。");
        if let Some(capabilities) = capabilities {
            self.pixel_size_micrometers = capabilities.pixel_size_micrometers.max(0.001);
        }
        egui::ScrollArea::vertical()
            .id_salt("scientific-analysis-scroll")
            .show(ui, |ui| {
                self.spectrum_ui(ui, frame.as_deref());
                self.point_source_ui(ui, frame.as_deref());
                self.profile_ui(ui, frame.as_deref(), analysis);
                self.geometry_ui(ui, frame.as_deref());
                self.atmospheric_ui(ui);
                self.sensor_ui(ui);
                self.spectral_scan_ui(ui);
                self.transient_ui(ui);
            });
        if !self.status.is_empty() {
            ui.small(&self.status);
        }
    }

    pub fn observe_transient(&mut self, frame: Option<&Frame>) {
        if !self.transient_armed {
            return;
        }
        let Some(frame) = frame else {
            return;
        };
        if self.last_transient_sequence == Some(frame.descriptor.sequence) {
            return;
        }
        self.last_transient_sequence = Some(frame.descriptor.sequence);
        match self
            .transient_detector
            .update(frame, self.transient_settings)
        {
            Ok(result) => {
                self.transient_result = result;
                self.transient_status = if result.detected {
                    format!(
                        "检测到瞬变：({:.1}, {:.1})，Δ={:.1} ADU，{:.1}σ",
                        result.x, result.y, result.delta_adu, result.significance_sigma
                    )
                } else if !result.baseline_ready {
                    format!(
                        "建立背景 {}/{}",
                        result.baseline_samples, self.transient_settings.baseline_frames
                    )
                } else {
                    "背景已就绪，等待局部亮瞬变".to_owned()
                };
            }
            Err(error) => {
                self.transient_armed = false;
                self.transient_status = error;
            }
        }
    }

    pub fn browser_overlay(&self, width: u32, height: u32) -> serde_json::Value {
        let mut markers = self
            .point_sources
            .iter()
            .map(|source| {
                serde_json::json!({
                    "name": format!("SNR {:.1}", source.signal_to_noise),
                    "x": source.x,
                    "y": source.y,
                    "color": [255, 205, 90]
                })
            })
            .collect::<Vec<_>>();
        if self.transient_result.detected
            && !self.transient_result.rejected_as_motion_or_broad_change
        {
            markers.push(serde_json::json!({
                "name": format!(
                    "瞬变 {:+.1} ADU · {:.1}σ",
                    self.transient_result.delta_adu,
                    self.transient_result.significance_sigma
                ),
                "x": self.transient_result.x,
                "y": self.transient_result.y,
                "color": [255, 88, 72]
            }));
        }
        let mut measurements = Vec::new();
        if self.intensity_profile.is_some() {
            let line = if self.intensity_settings.axis == SpectrumAxis::Horizontal {
                vec![
                    [0.0, f64::from(self.intensity_settings.center)],
                    [f64::from(width), f64::from(self.intensity_settings.center)],
                ]
            } else {
                vec![
                    [f64::from(self.intensity_settings.center), 0.0],
                    [f64::from(self.intensity_settings.center), f64::from(height)],
                ]
            };
            measurements.push(serde_json::json!({
                "name": "强度剖面",
                "line": line,
                "color": [105, 220, 255]
            }));
        }
        if self.spectrum.is_some() {
            let line = if self.spectrum_settings.axis == SpectrumAxis::Horizontal {
                vec![
                    [0.0, f64::from(self.spectrum_settings.trace_center)],
                    [
                        f64::from(width),
                        f64::from(self.spectrum_settings.trace_center),
                    ],
                ]
            } else {
                vec![
                    [f64::from(self.spectrum_settings.trace_center), 0.0],
                    [
                        f64::from(self.spectrum_settings.trace_center),
                        f64::from(height),
                    ],
                ]
            };
            measurements.push(serde_json::json!({
                "name": "光谱选带",
                "line": line,
                "color": [255, 205, 90]
            }));
        }
        let tuning = self.intensity_profile.as_ref().map(|profile| {
            if profile.axis == SpectrumAxis::Horizontal {
                serde_json::json!({
                    "center": [profile.peak_position_pixels, self.intensity_settings.center],
                    "brightness": [profile.peak_position_pixels, self.intensity_settings.center]
                })
            } else {
                serde_json::json!({
                    "center": [self.intensity_settings.center, profile.peak_position_pixels],
                    "brightness": [self.intensity_settings.center, profile.peak_position_pixels]
                })
            }
        });
        let transient = serde_json::json!({
            "baselineReady": self.transient_result.baseline_ready,
            "detected": self.transient_result.detected,
            "baselineSamples": self.transient_result.baseline_samples,
            "eventCount": self.transient_result.event_count,
            "sequence": self.transient_result.sequence,
            "x": self.transient_result.x,
            "y": self.transient_result.y,
            "deltaAdu": self.transient_result.delta_adu,
            "significanceSigma": self.transient_result.significance_sigma,
            "commonBrightnessShiftAdu": self.transient_result.common_brightness_shift_adu,
            "rejected": self.transient_result.rejected_as_motion_or_broad_change
        });
        let geometry = self.geometry.map(|geometry| {
            serde_json::json!({
                "diameterPixels": geometry.diameter_pixels,
                "angularDiameterArcseconds": geometry.angular_diameter_arcseconds,
                "imageScaleArcsecondsPerPixel": geometry.image_scale_arcseconds_per_pixel,
                "focalLengthMillimeters": geometry.focal_length_millimeters,
                "focalRatio": geometry.focal_ratio,
                "fieldWidthArcminutes": geometry.field_width_arcminutes,
                "fieldHeightArcminutes": geometry.field_height_arcminutes
            })
        });
        serde_json::json!({
            "markers": markers,
            "measurements": measurements,
            "tuning": tuning,
            "transient": transient,
            "pointSourceCount": self.point_sources.len(),
            "spectrumReady": self.spectrum.is_some(),
            "geometry": geometry
        })
    }

    fn spectrum_ui(&mut self, ui: &mut egui::Ui, frame: Option<&Frame>) {
        ui.separator();
        ui.heading("一维光谱");
        egui::Grid::new("spectrum-settings")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("色散方向");
                egui::ComboBox::from_id_salt("spectrum-axis")
                    .selected_text(match self.spectrum_settings.axis {
                        SpectrumAxis::Horizontal => "水平",
                        SpectrumAxis::Vertical => "垂直",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.spectrum_settings.axis,
                            SpectrumAxis::Horizontal,
                            "水平",
                        );
                        ui.selectable_value(
                            &mut self.spectrum_settings.axis,
                            SpectrumAxis::Vertical,
                            "垂直",
                        );
                    });
                ui.end_row();
                ui.label("轨迹中心");
                ui.add(egui::DragValue::new(
                    &mut self.spectrum_settings.trace_center,
                ));
                ui.end_row();
                ui.label("孔径宽度");
                ui.add(
                    egui::DragValue::new(&mut self.spectrum_settings.aperture_width)
                        .range(1..=10_000),
                );
                ui.end_row();
                ui.label("平滑半径");
                ui.add(
                    egui::DragValue::new(&mut self.spectrum_settings.smoothing_radius)
                        .range(0..=100),
                );
                ui.end_row();
                ui.label("校准像素 0/1");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(
                        &mut self.spectrum_settings.calibration_pixel0,
                    ));
                    ui.add(egui::DragValue::new(
                        &mut self.spectrum_settings.calibration_pixel1,
                    ));
                });
                ui.end_row();
                ui.label("波长 0/1 nm");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(
                        &mut self.spectrum_settings.calibration_wavelength0_nanometers,
                    ));
                    ui.add(egui::DragValue::new(
                        &mut self.spectrum_settings.calibration_wavelength1_nanometers,
                    ));
                });
                ui.end_row();
            });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(frame.is_some(), egui::Button::new("提取当前光谱"))
                .clicked()
                && let Some(frame) = frame
            {
                match extract_spectrum(frame, &self.spectrum_settings) {
                    Ok(profile) => {
                        self.spectrum = Some(profile);
                        self.status = "光谱已提取".to_owned();
                    }
                    Err(error) => self.status = error,
                }
            }
            if ui
                .add_enabled(self.spectrum.is_some(), egui::Button::new("加入光谱叠加"))
                .clicked()
                && let Some(profile) = &self.spectrum
            {
                self.averaged_spectrum = Some(self.spectrum_accumulator.add(profile));
            }
            if ui.button("清空叠加").clicked() {
                self.spectrum_accumulator.reset();
                self.averaged_spectrum = None;
            }
        });
        if let Some(profile) = &self.spectrum {
            ui.small(format!(
                "范围 {:.1}–{:.1} nm · 最小/最大 {:.2}/{:.2} · 积分 {:.2} · 峰 {}",
                profile
                    .wavelengths_nanometers
                    .first()
                    .copied()
                    .unwrap_or_default(),
                profile
                    .wavelengths_nanometers
                    .last()
                    .copied()
                    .unwrap_or_default(),
                profile.minimum,
                profile.maximum,
                profile.integrated_flux,
                profile.peaks.len()
            ));
            for peak in profile.peaks.iter().take(6) {
                ui.monospace(format!(
                    "{:.2} nm · px {} · 强度 {:.2} · S/N {:.1}",
                    peak.wavelength_nanometers, peak.pixel, peak.intensity, peak.signal_to_noise
                ));
            }
            if ui.button("导出光谱 CSV").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .set_file_name("spectrum.csv")
                    .save_file()
            {
                let mut csv = "pixel,wavelength_nm,intensity,background\n".to_owned();
                for index in 0..profile.intensity.len() {
                    let _ = writeln!(
                        csv,
                        "{},{:.8},{:.8},{:.8}",
                        index,
                        profile.wavelengths_nanometers[index],
                        profile.intensity[index],
                        profile.background[index]
                    );
                }
                self.status = match std::fs::write(&path, csv) {
                    Ok(()) => format!("光谱 CSV 已导出：{}", path.display()),
                    Err(error) => format!("光谱 CSV 导出失败：{error}"),
                };
            }
        }
        if let Some(profile) = &self.averaged_spectrum {
            ui.small(format!(
                "光谱叠加 {} 帧 · 最大 {:.2} · 积分 {:.2}",
                self.spectrum_accumulator.count(),
                profile.maximum,
                profile.integrated_flux
            ));
        }
    }

    fn point_source_ui(&mut self, ui: &mut egui::Ui, frame: Option<&Frame>) {
        ui.separator();
        ui.heading("点源与星点测量");
        ui.horizontal(|ui| {
            ui.label("阈值 σ");
            ui.add(
                egui::DragValue::new(&mut self.point_settings.threshold_sigma).range(0.1..=100.0),
            );
            ui.label("最多");
            ui.add(egui::DragValue::new(&mut self.point_settings.maximum_sources).range(1..=1_000));
            ui.label("最小间距");
            ui.add(
                egui::DragValue::new(&mut self.point_settings.minimum_separation_pixels)
                    .range(1.0..=10_000.0),
            );
            if ui
                .add_enabled(frame.is_some(), egui::Button::new("检测"))
                .clicked()
                && let Some(frame) = frame
            {
                match detect_point_sources(frame, self.point_settings) {
                    Ok(sources) => self.point_sources = sources,
                    Err(error) => self.status = error,
                }
            }
        });
        if !self.point_sources.is_empty() {
            ui.small(format!("检测到 {} 个点源", self.point_sources.len()));
            for source in self.point_sources.iter().take(8) {
                ui.monospace(format!(
                    "({:.2}, {:.2}) · FWHM {:.2} px · S/N {:.1}",
                    source.x, source.y, source.fwhm_pixels, source.signal_to_noise
                ));
            }
            if ui.button("导出点源 CSV").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .set_file_name("point-sources.csv")
                    .save_file()
            {
                let mut csv = "x,y,peak,integrated_brightness,fwhm_pixels,snr\n".to_owned();
                for source in &self.point_sources {
                    let _ = writeln!(
                        csv,
                        "{:.6},{:.6},{:.6},{:.6},{:.6},{:.6}",
                        source.x,
                        source.y,
                        source.peak,
                        source.integrated_brightness,
                        source.fwhm_pixels,
                        source.signal_to_noise
                    );
                }
                self.status = match std::fs::write(&path, csv) {
                    Ok(()) => format!("点源 CSV 已导出：{}", path.display()),
                    Err(error) => format!("点源 CSV 导出失败：{error}"),
                };
            }
        }
    }

    fn profile_ui(
        &mut self,
        ui: &mut egui::Ui,
        frame: Option<&Frame>,
        analysis: Option<&FrameAnalysis>,
    ) {
        ui.separator();
        ui.heading("强度、圆面与环带");
        ui.horizontal(|ui| {
            ui.label("剖面方向");
            egui::ComboBox::from_id_salt("intensity-axis")
                .selected_text(match self.intensity_settings.axis {
                    SpectrumAxis::Horizontal => "水平",
                    SpectrumAxis::Vertical => "垂直",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.intensity_settings.axis,
                        SpectrumAxis::Horizontal,
                        "水平",
                    );
                    ui.selectable_value(
                        &mut self.intensity_settings.axis,
                        SpectrumAxis::Vertical,
                        "垂直",
                    );
                });
            ui.label("中心");
            ui.add(egui::DragValue::new(&mut self.intensity_settings.center));
            ui.label("条带");
            ui.add(
                egui::DragValue::new(&mut self.intensity_settings.strip_width).range(1..=10_000),
            );
            if ui
                .add_enabled(frame.is_some(), egui::Button::new("提取剖面"))
                .clicked()
                && let Some(frame) = frame
            {
                match extract_intensity_profile(frame, self.intensity_settings) {
                    Ok(profile) => self.intensity_profile = Some(profile),
                    Err(error) => self.status = error,
                }
            }
        });
        if let Some(profile) = &self.intensity_profile {
            ui.small(format!(
                "最小/最大/均值 {:.2}/{:.2}/{:.2} · 峰值位置 {:.1}",
                profile.minimum, profile.maximum, profile.mean, profile.peak_position_pixels
            ));
            if ui.button("导出强度剖面 CSV").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .set_file_name("intensity-profile.csv")
                    .save_file()
            {
                let mut csv = "position_px,intensity\n".to_owned();
                for (position, intensity) in profile.positions_pixels.iter().zip(&profile.intensity)
                {
                    let _ = writeln!(csv, "{position:.6},{intensity:.8}");
                }
                self.status = match std::fs::write(&path, csv) {
                    Ok(()) => format!("强度剖面 CSV 已导出：{}", path.display()),
                    Err(error) => format!("强度剖面导出失败：{error}"),
                };
            }
        }
        let Some(frame) = frame else {
            return;
        };
        let Some(analysis) = analysis else {
            return;
        };
        let center_x = if analysis.object_detected {
            analysis.centroid_x
        } else {
            analysis.feature_x
        };
        let center_y = if analysis.object_detected {
            analysis.centroid_y
        } else {
            analysis.feature_y
        };
        let radius = if analysis.object_detected {
            (analysis.equivalent_diameter * 0.5).max(3.0)
        } else {
            (analysis.width.min(analysis.height) as f64 * 0.15).max(8.0)
        };
        if analysis.object_detected && self.lunar_center_x == 0.0 && self.lunar_center_y == 0.0 {
            self.lunar_center_x = center_x;
            self.lunar_center_y = center_y;
            self.lunar_radius = radius;
        }
        ui.horizontal(|ui| {
            ui.label("径向分箱");
            ui.add(egui::DragValue::new(&mut self.radial_bins).range(8..=1_024));
            if ui.button("圆面径向分析").clicked() {
                match analyze_disk_radial_profile(
                    frame,
                    center_x,
                    center_y,
                    radius,
                    self.radial_bins,
                ) {
                    Ok(profile) => self.disk_profile = Some(profile),
                    Err(error) => self.status = error,
                }
            }
            if ui.button("环带对称分析").clicked() {
                match analyze_annular_symmetry(
                    frame,
                    center_x,
                    center_y,
                    radius,
                    self.annular_inner,
                    self.annular_outer,
                ) {
                    Ok(result) => self.annular = Some(result),
                    Err(error) => self.status = error,
                }
            }
        });
        if let Some(profile) = &self.disk_profile {
            ui.small(format!(
                "中心/中盘/边缘/外部 {:.1}/{:.1}/{:.1}/{:.1} · 边缘对比 {:.3} · 方位不均 {:.2}%",
                profile.center_mean,
                profile.mid_disk_mean,
                profile.limb_mean,
                profile.outside_mean,
                profile.limb_contrast,
                profile.limb_azimuthal_non_uniformity_percent
            ));
            if ui.button("导出径向轮廓 CSV").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .set_file_name("disk-radial-profile.csv")
                    .save_file()
            {
                let mut csv = "normalized_radius,intensity\n".to_owned();
                for (radius, intensity) in profile.normalized_radius.iter().zip(&profile.intensity)
                {
                    let _ = writeln!(csv, "{radius:.8},{intensity:.8}");
                }
                self.status = match std::fs::write(&path, csv) {
                    Ok(()) => format!("径向轮廓 CSV 已导出：{}", path.display()),
                    Err(error) => format!("径向轮廓导出失败：{error}"),
                };
            }
        }
        if let Some(result) = &self.annular {
            ui.small(format!(
                "光重心偏移 {:.2} px ({:.2}% R) · 环带不均 {:.2}% · 有效 {}",
                result.offset_pixels,
                result.offset_percent_radius,
                result.annular_non_uniformity_percent,
                result.valid
            ));
        }
        ui.horizontal(|ui| {
            ui.label("月面中心/半径");
            ui.add(egui::DragValue::new(&mut self.lunar_center_x));
            ui.add(egui::DragValue::new(&mut self.lunar_center_y));
            ui.add(egui::DragValue::new(&mut self.lunar_radius).range(35.0..=100_000.0));
            ui.checkbox(&mut self.lunar_mirrored, "东西镜像");
            if ui.button("估计月面北向").clicked() {
                match estimate_lunar_orientation(
                    frame,
                    self.lunar_center_x,
                    self.lunar_center_y,
                    self.lunar_radius,
                    self.lunar_mirrored,
                ) {
                    Ok(result) => self.lunar_orientation = Some(result),
                    Err(error) => self.status = error,
                }
            }
        });
        if let Some(result) = self.lunar_orientation {
            ui.small(format!(
                "北向顺时针 {:.2}° · 置信度 {:.1}% · 匹配 {} · 可见 {:.1}% · {}",
                result.north_clockwise_degrees,
                result.confidence * 100.0,
                result.matched_features,
                result.visible_fraction * 100.0,
                if result.partial_frame {
                    "局部月面"
                } else {
                    "完整月面"
                }
            ));
        }
    }

    fn geometry_ui(&mut self, ui: &mut egui::Ui, frame: Option<&Frame>) {
        ui.separator();
        ui.heading("天体几何与极轴定向");
        ui.horizontal(|ui| {
            ui.label("直径 px");
            ui.add(egui::DragValue::new(&mut self.diameter_pixels).range(1.0..=100_000.0));
            ui.label("角直径 ″");
            ui.add(
                egui::DragValue::new(&mut self.angular_diameter_arcseconds)
                    .range(0.001..=1_000_000.0),
            );
            ui.label("像元 µm");
            ui.add(egui::DragValue::new(&mut self.pixel_size_micrometers).range(0.01..=100.0));
            ui.label("口径 mm");
            ui.add(egui::DragValue::new(&mut self.aperture_millimeters).range(1.0..=100_000.0));
            if ui.button("计算").clicked() {
                let (width, height) = frame.map_or((1920, 1080), |frame| {
                    (frame.descriptor.width, frame.descriptor.height)
                });
                match calculate_object_geometry(
                    self.diameter_pixels,
                    self.angular_diameter_arcseconds,
                    self.pixel_size_micrometers,
                    self.aperture_millimeters,
                    width,
                    height,
                ) {
                    Ok(geometry) => self.geometry = Some(geometry),
                    Err(error) => self.status = error,
                }
            }
        });
        if let Some(geometry) = self.geometry {
            ui.small(format!(
                "{:.3} ″/px · 焦距 {:.1} mm · f/{:.2} · 视场 {:.2}′×{:.2}′ · 1 px 误差 {:.3}%",
                geometry.image_scale_arcseconds_per_pixel,
                geometry.focal_length_millimeters,
                geometry.focal_ratio,
                geometry.field_width_arcminutes,
                geometry.field_height_arcminutes,
                geometry.one_pixel_relative_uncertainty_percent
            ));
        }
        if ui
            .button("计算示例天体极点位置角（RA 0h / Dec 44° / 极点 RA 0° / Dec 66°）")
            .clicked()
        {
            match celestial_pole_position_angle_degrees(0.0, 44.0, 0.0, 66.0) {
                Ok(angle) => self.status = format!("天体极点位置角 {angle:.3}°"),
                Err(error) => self.status = error,
            }
        }
    }

    fn atmospheric_ui(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.heading("大气色散");
        ui.horizontal_wrapped(|ui| {
            ui.label("高度");
            ui.add(egui::DragValue::new(&mut self.altitude_degrees).range(0.1..=90.0));
            ui.label("气压 hPa");
            ui.add(egui::DragValue::new(&mut self.pressure_hectopascals).range(1.0..=2_000.0));
            ui.label("温度 °C");
            ui.add(egui::DragValue::new(&mut self.temperature_celsius).range(-270.0..=100.0));
            ui.label("湿度 %");
            ui.add(egui::DragValue::new(&mut self.humidity_percent).range(0.0..=100.0));
            ui.label("蓝/红 nm");
            ui.add(
                egui::DragValue::new(&mut self.blue_wavelength_nanometers).range(300.0..=1_100.0),
            );
            ui.add(
                egui::DragValue::new(&mut self.red_wavelength_nanometers).range(300.0..=1_100.0),
            );
            ui.label("比例 ″/px");
            ui.add(egui::DragValue::new(&mut self.image_scale_arcseconds).range(0.001..=100.0));
            if ui.button("计算").clicked() {
                match calculate_atmospheric_dispersion(
                    self.altitude_degrees,
                    self.pressure_hectopascals,
                    self.temperature_celsius,
                    self.humidity_percent,
                    self.blue_wavelength_nanometers,
                    self.red_wavelength_nanometers,
                    self.image_scale_arcseconds,
                ) {
                    Ok(value) => self.atmospheric_dispersion = Some(value),
                    Err(error) => self.status = error,
                }
            }
        });
        if let Some(value) = self.atmospheric_dispersion {
            ui.small(format!(
                "天顶距 {:.2}° · 红光差 {:.3} ″ / {:.2} px",
                value.zenith_distance_degrees,
                value.differential_refraction_arcseconds,
                value.differential_refraction_pixels
            ));
        }
    }

    fn sensor_ui(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.heading("光子转移传感器表征");
        ui.horizontal_wrapped(|ui| {
            ui.label("Bias 均值");
            ui.add(egui::DragValue::new(&mut self.bias_mean));
            ui.label("Bias 差分方差");
            ui.add(egui::DragValue::new(&mut self.bias_variance));
            ui.label("Flat 均值");
            ui.add(egui::DragValue::new(&mut self.flat_mean));
            ui.label("Flat 差分方差");
            ui.add(egui::DragValue::new(&mut self.flat_variance));
            ui.label("饱和 ADU");
            ui.add(egui::DragValue::new(&mut self.saturation_adu));
            ui.label("位深");
            ui.add(egui::DragValue::new(&mut self.sensor_bit_depth).range(1..=24));
            if ui.button("计算").clicked() {
                match calculate_sensor_characterization(
                    self.bias_mean,
                    self.bias_variance,
                    self.flat_mean,
                    self.flat_variance,
                    self.saturation_adu,
                    self.sensor_bit_depth,
                ) {
                    Ok(value) => self.sensor = Some(value),
                    Err(error) => self.status = error,
                }
            }
        });
        if let Some(value) = self.sensor {
            ui.small(format!(
                "增益 {:.3} e-/ADU · 读出噪声 {:.2} e- · 满井 {:.0} e- · 动态范围 {:.2} stop",
                value.system_gain_electrons_per_adu,
                value.read_noise_electrons,
                value.estimated_full_well_electrons,
                value.dynamic_range_stops
            ));
        }
    }

    fn spectral_scan_ui(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.heading("光谱扫描与谱线");
        ui.horizontal_wrapped(|ui| {
            ui.label("起止 nm");
            ui.add(egui::DragValue::new(
                &mut self.scan_settings.start_wavelength_nanometers,
            ));
            ui.add(egui::DragValue::new(
                &mut self.scan_settings.end_wavelength_nanometers,
            ));
            ui.label("步长");
            ui.add(
                egui::DragValue::new(&mut self.scan_settings.step_nanometers)
                    .range(0.001..=1_000.0),
            );
            ui.label("曝光/间隔 ms");
            ui.add(
                egui::DragValue::new(&mut self.scan_settings.exposure_milliseconds)
                    .range(0.001..=60_000.0),
            );
            ui.add(
                egui::DragValue::new(&mut self.scan_settings.interval_milliseconds)
                    .range(0.0..=60_000.0),
            );
            ui.checkbox(&mut self.scan_settings.bidirectional, "往返");
            if ui.button("生成扫描计划").clicked() {
                match plan_spectral_scan(self.scan_settings) {
                    Ok(plan) => self.scan_plan = Some(plan),
                    Err(error) => self.status = error,
                }
            }
        });
        if let Some(plan) = &self.scan_plan {
            ui.small(format!(
                "{} 点 · {} 次积分 · {:.1} s · 范围 {:.1} nm",
                plan.points.len(),
                plan.total_integrations,
                plan.estimated_duration_seconds,
                plan.spectral_range_nanometers
            ));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("静止/观测/FWHM nm");
            ui.add(
                egui::DragValue::new(&mut self.rest_wavelength_nanometers).range(0.001..=100_000.0),
            );
            ui.add(
                egui::DragValue::new(&mut self.observed_wavelength_nanometers)
                    .range(0.001..=100_000.0),
            );
            ui.add(
                egui::DragValue::new(&mut self.line_fwhm_nanometers).range(0.000_001..=100_000.0),
            );
            if ui.button("分析谱线").clicked() {
                match analyze_spectral_line(
                    self.rest_wavelength_nanometers,
                    self.observed_wavelength_nanometers,
                    self.line_fwhm_nanometers,
                ) {
                    Ok(value) => self.line_measurement = Some(value),
                    Err(error) => self.status = error,
                }
            }
        });
        if let Some(value) = self.line_measurement {
            ui.small(format!(
                "位移 {:.4} nm · R={:.0} · 速度分辨率 {:.2} km/s · 视向速度 {:.2} km/s",
                value.wavelength_shift_nanometers,
                value.resolving_power,
                value.velocity_resolution_kilometers_per_second,
                value.radial_velocity_kilometers_per_second
            ));
        }
    }

    fn transient_ui(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.heading("月面/行星亮瞬变");
        ui.horizontal(|ui| {
            ui.label("背景帧");
            ui.add(
                egui::DragValue::new(&mut self.transient_settings.baseline_frames)
                    .range(3..=10_000),
            );
            ui.label("阈值 σ");
            ui.add(
                egui::DragValue::new(&mut self.transient_settings.threshold_sigma)
                    .range(2.0..=100.0),
            );
            ui.label("最小 ΔADU");
            ui.add(
                egui::DragValue::new(&mut self.transient_settings.minimum_delta_adu)
                    .range(1.0..=255.0),
            );
            ui.label("冷却帧");
            ui.add(egui::DragValue::new(
                &mut self.transient_settings.cooldown_frames,
            ));
            if self.transient_armed {
                if ui.button("停止").clicked() {
                    self.transient_armed = false;
                    self.transient_status = "瞬变检测已停止".to_owned();
                }
            } else if ui.button("建立背景并检测").clicked() {
                self.transient_detector.reset();
                self.transient_result = BrightTransientResult::default();
                self.last_transient_sequence = None;
                self.transient_armed = true;
                self.transient_status = "正在建立背景".to_owned();
            }
        });
        let color = if self.transient_result.detected {
            Color32::LIGHT_GREEN
        } else {
            ui.visuals().text_color()
        };
        ui.colored_label(color, &self.transient_status);
        ui.small(format!(
            "背景 {}/{} · 事件 {} · 正/负活跃点 {}/{} · 全局偏移 {:.2}",
            self.transient_result.baseline_samples,
            self.transient_settings.baseline_frames,
            self.transient_result.event_count,
            self.transient_result.positive_active_samples,
            self.transient_result.negative_active_samples,
            self.transient_result.common_brightness_shift_adu
        ));
    }
}
