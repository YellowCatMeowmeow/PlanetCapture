use std::collections::VecDeque;
use std::sync::Arc;

use eframe::egui;
use egui::Color32;
use planetcapture_core::{
    Frame, FrameAnalysis, GuideCorrection, GuideDirection, GuideMeasurement, GuideRect,
    GuidingController, GuidingSettings, SurfaceGuideReference, lock_surface_guide,
    match_surface_guide, project_guide_displacement,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuiltInGuideMode {
    #[default]
    Centroid,
    Feature,
}

#[derive(Debug, Clone, Copy)]
pub struct GuidePulseCommand {
    pub direction: GuideDirection,
    pub milliseconds: u32,
}

pub struct BuiltInGuidingPanel {
    mode: BuiltInGuideMode,
    active: bool,
    target_to_frame_center: bool,
    target_x: f64,
    target_y: f64,
    measured_x: f64,
    measured_y: f64,
    feature_search_size: u32,
    reference: Option<SurfaceGuideReference>,
    controller: GuidingController,
    aggressiveness_ra: f64,
    aggressiveness_dec: f64,
    minimum_move: f64,
    milliseconds_per_pixel: f64,
    maximum_pulse_ms: u32,
    reverse_ra: bool,
    reverse_dec: bool,
    use_image_orientation: bool,
    orientation_degrees: f64,
    mirror_east: bool,
    divergence_protection: bool,
    outlier_count: u32,
    has_accepted: bool,
    previous_ra_error: f64,
    previous_dec_error: f64,
    awaiting_evaluation: bool,
    pulse_had_ra: bool,
    pulse_had_dec: bool,
    pulse_start_abs_ra: f64,
    pulse_start_abs_dec: f64,
    divergence_count_ra: u32,
    divergence_count_dec: u32,
    last_sequence: u64,
    latest_frame: Option<Arc<Frame>>,
    latest_analysis: Option<FrameAnalysis>,
    sample_count: u64,
    history: VecDeque<(f64, f64)>,
    pulses: Vec<GuidePulseCommand>,
    status: String,
    output_status: String,
}

impl Default for BuiltInGuidingPanel {
    fn default() -> Self {
        Self {
            mode: BuiltInGuideMode::Centroid,
            active: false,
            target_to_frame_center: false,
            target_x: 0.0,
            target_y: 0.0,
            measured_x: 0.0,
            measured_y: 0.0,
            feature_search_size: 192,
            reference: None,
            controller: GuidingController::default(),
            aggressiveness_ra: 0.7,
            aggressiveness_dec: 0.7,
            minimum_move: 0.5,
            milliseconds_per_pixel: 60.0,
            maximum_pulse_ms: 1_000,
            reverse_ra: false,
            reverse_dec: false,
            use_image_orientation: true,
            orientation_degrees: 0.0,
            mirror_east: false,
            divergence_protection: true,
            outlier_count: 0,
            has_accepted: false,
            previous_ra_error: 0.0,
            previous_dec_error: 0.0,
            awaiting_evaluation: false,
            pulse_had_ra: false,
            pulse_had_dec: false,
            pulse_start_abs_ra: 0.0,
            pulse_start_abs_dec: 0.0,
            divergence_count_ra: 0,
            divergence_count_dec: 0,
            last_sequence: 0,
            latest_frame: None,
            latest_analysis: None,
            sample_count: 0,
            history: VecDeque::new(),
            pulses: Vec::new(),
            status: "未导星".to_owned(),
            output_status: String::new(),
        }
    }
}

impl BuiltInGuidingPanel {
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("内置导星");
        ui.horizontal(|ui| {
            ui.label("检测");
            ui.selectable_value(&mut self.mode, BuiltInGuideMode::Centroid, "目标质心");
            ui.selectable_value(&mut self.mode, BuiltInGuideMode::Feature, "局部特征");
            if self.active {
                if ui.button("停止导星").clicked() {
                    self.stop("导星已停止");
                }
            } else if ui.button("锁定并开始导星").clicked() {
                self.start();
            }
        });
        if !self.status.is_empty() {
            let color = if self.status.contains("失败") || self.status.contains("保护停止") {
                Color32::LIGHT_RED
            } else {
                Color32::LIGHT_GREEN
            };
            ui.colored_label(color, &self.status);
        }
        if !self.output_status.is_empty() {
            ui.small(&self.output_status);
        }
        ui.separator();
        egui::Grid::new("built-in-guide-state")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                ui.label("目标");
                ui.monospace(format!("{:.2}, {:.2}", self.target_x, self.target_y));
                ui.end_row();
                ui.label("测量");
                if self.active {
                    ui.monospace(format!("{:.2}, {:.2}", self.measured_x, self.measured_y));
                } else {
                    ui.monospace("未锁定");
                }
                ui.end_row();
                ui.label("样本");
                ui.monospace(self.sample_count.to_string());
                ui.end_row();
                ui.label("偏差");
                ui.monospace(
                    self.history
                        .back()
                        .map_or_else(|| "无".to_owned(), |(x, y)| format!("{x:.2}, {y:.2}")),
                );
                ui.end_row();
            });
        self.graph(ui);
        ui.separator();
        self.settings_ui(ui);
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("导星设置")
            .default_open(true)
            .show(ui, |ui| {
                ui.add_enabled_ui(!self.active, |ui| {
                    ui.checkbox(&mut self.target_to_frame_center, "质心模式锁定到画面中心");
                    ui.horizontal(|ui| {
                        ui.label("特征搜索框");
                        ui.add(
                            egui::DragValue::new(&mut self.feature_search_size)
                                .range(48..=2_048)
                                .speed(16),
                        );
                        ui.label("px");
                    });
                });
                ui.add_enabled_ui(!self.active, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("RA 攻击性");
                        ui.add(
                            egui::DragValue::new(&mut self.aggressiveness_ra)
                                .range(0.0..=1.0)
                                .speed(0.01),
                        );
                        ui.label("DEC 攻击性");
                        ui.add(
                            egui::DragValue::new(&mut self.aggressiveness_dec)
                                .range(0.0..=1.0)
                                .speed(0.01),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("最小误差");
                        ui.add(
                            egui::DragValue::new(&mut self.minimum_move)
                                .range(0.0..=20.0)
                                .speed(0.01),
                        );
                        ui.label("px");
                        ui.label("脉冲比例");
                        ui.add(
                            egui::DragValue::new(&mut self.milliseconds_per_pixel)
                                .range(0.1..=1_000.0)
                                .speed(1.0),
                        );
                        ui.label("ms/px");
                    });
                    ui.horizontal(|ui| {
                        ui.label("最大脉冲");
                        ui.add(egui::DragValue::new(&mut self.maximum_pulse_ms).range(1..=10_000));
                        ui.label("ms");
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.reverse_ra, "反转 RA");
                        ui.checkbox(&mut self.reverse_dec, "反转 DEC");
                        ui.checkbox(&mut self.divergence_protection, "跳点与发散保护");
                    });
                    ui.checkbox(
                        &mut self.use_image_orientation,
                        "按当前北向角与东西镜像映射 RA/DEC",
                    );
                    ui.horizontal(|ui| {
                        ui.label("北向角");
                        ui.add(
                            egui::DragValue::new(&mut self.orientation_degrees)
                                .range(-360.0..=360.0)
                                .speed(0.1),
                        );
                        ui.label("°");
                        ui.checkbox(&mut self.mirror_east, "东西镜像");
                    });
                });
            });
    }

    fn graph(&self, ui: &mut egui::Ui) {
        if self.history.is_empty() {
            return;
        }
        let desired = egui::vec2(ui.available_width(), 120.0);
        let (response, painter) = ui.allocate_painter(desired, egui::Sense::hover());
        let rect = response.rect;
        painter.rect_filled(rect, 3.0, Color32::from_rgb(18, 22, 27));
        painter.line_segment(
            [rect.center_top(), rect.center_bottom()],
            egui::Stroke::new(1.0, Color32::DARK_GRAY),
        );
        painter.line_segment(
            [rect.left_center(), rect.right_center()],
            egui::Stroke::new(1.0, Color32::DARK_GRAY),
        );
        let maximum = self
            .history
            .iter()
            .map(|(x, y)| x.abs().max(y.abs()))
            .fold(1.0_f64, f64::max);
        let mut ra_points = Vec::with_capacity(self.history.len());
        let mut dec_points = Vec::with_capacity(self.history.len());
        for (index, (ra, dec)) in self.history.iter().enumerate() {
            let x = rect.left() + rect.width() * index as f32 / self.history.len().max(2) as f32;
            let ra_y = rect.center().y - (*ra / maximum) as f32 * rect.height() * 0.45;
            let dec_y = rect.center().y - (*dec / maximum) as f32 * rect.height() * 0.45;
            ra_points.push(egui::pos2(x, ra_y));
            dec_points.push(egui::pos2(x, dec_y));
        }
        painter.add(egui::Shape::line(
            ra_points,
            egui::Stroke::new(1.4, Color32::LIGHT_RED),
        ));
        painter.add(egui::Shape::line(
            dec_points,
            egui::Stroke::new(1.4, Color32::LIGHT_BLUE),
        ));
    }

    pub fn observe_frame(&mut self, frame: &Arc<Frame>, analysis: &FrameAnalysis) {
        self.latest_frame = Some(Arc::clone(frame));
        self.latest_analysis = Some(analysis.clone());
        if !self.active || analysis.sequence == self.last_sequence {
            return;
        }
        self.last_sequence = analysis.sequence;
        let (detected, x, y) = match self.mode {
            BuiltInGuideMode::Centroid => (
                analysis.feature_detected,
                analysis.feature_x,
                analysis.feature_y,
            ),
            BuiltInGuideMode::Feature => {
                let Some(reference) = &self.reference else {
                    self.status = "局部特征模板尚未锁定".to_owned();
                    return;
                };
                let matched = match_surface_guide(frame, reference);
                (matched.valid, matched.x, matched.y)
            }
        };
        if !detected || !x.is_finite() || !y.is_finite() {
            self.status = if self.mode == BuiltInGuideMode::Feature {
                "局部模板匹配不可靠，等待新帧且不发送脉冲".to_owned()
            } else {
                "导星目标暂时丢失，等待新帧且不发送脉冲".to_owned()
            };
            return;
        }
        self.measured_x = x;
        self.measured_y = y;
        let raw_dx = x - self.target_x;
        let raw_dy = y - self.target_y;
        let (ra_error, dec_error) = self.project(raw_dx, raw_dy);
        let current_magnitude = ra_error.hypot(dec_error);
        let change = (ra_error - self.previous_ra_error).hypot(dec_error - self.previous_dec_error);
        let outlier_distance = if self.mode == BuiltInGuideMode::Feature {
            8.0_f64.max(f64::from(self.feature_search_size) * 0.08)
        } else {
            8.0
        };
        let likely_outlier = self.has_accepted
            && change > outlier_distance
            && current_magnitude
                > (self.previous_ra_error.hypot(self.previous_dec_error) * 1.8 + self.minimum_move)
                    .max(self.minimum_move * 6.0);
        if self.divergence_protection && likely_outlier {
            self.outlier_count += 1;
            self.status = format!(
                "检测点跳变 {change:.1} px（{}/3），已忽略且未发送脉冲",
                self.outlier_count
            );
            if self.outlier_count >= 3 {
                self.stop("导星已保护停止：检测点连续跳变，请重新锁定。");
            }
            return;
        }
        self.outlier_count = 0;
        self.has_accepted = true;
        self.previous_ra_error = ra_error;
        self.previous_dec_error = dec_error;

        if self.awaiting_evaluation {
            self.awaiting_evaluation = false;
            self.evaluate_divergence(ra_error.abs(), dec_error.abs());
            if self.divergence_protection
                && (self.divergence_count_ra >= 3 || self.divergence_count_dec >= 3)
            {
                self.stop("导星已保护停止：连续三次校正后误差仍增大。");
                return;
            }
        }

        let settings = GuidingSettings {
            right_ascension_aggressiveness: self.aggressiveness_ra,
            declination_aggressiveness: self.aggressiveness_dec,
            minimum_move_pixels: self.minimum_move,
            milliseconds_per_pixel: self.milliseconds_per_pixel,
            maximum_pulse_milliseconds: self.maximum_pulse_ms,
            ..Default::default()
        };
        if self.controller.set_settings(settings).is_err() {
            self.status = "导星设置无效".to_owned();
            return;
        }
        let mut correction = self.controller.compute(GuideMeasurement {
            x: ra_error,
            y: dec_error,
            target_x: 0.0,
            target_y: 0.0,
            valid: true,
        });
        if !correction.valid {
            return;
        }
        if self.reverse_ra {
            correction.right_ascension.direction = correction.right_ascension.direction.opposite();
        }
        if self.reverse_dec {
            correction.declination.direction = correction.declination.direction.opposite();
        }
        self.queue_pulses(correction);
        self.record_correction(correction);
    }

    pub fn take_pulses(&mut self) -> Vec<GuidePulseCommand> {
        std::mem::take(&mut self.pulses)
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn sample_count(&self) -> u64 {
        self.sample_count
    }

    pub fn browser_overlay(&self) -> serde_json::Value {
        let Some(analysis) = &self.latest_analysis else {
            return serde_json::Value::Null;
        };
        if !self.active {
            return serde_json::Value::Null;
        }
        let half = match self.mode {
            BuiltInGuideMode::Feature => self.feature_search_size as f64 * 0.5,
            BuiltInGuideMode::Centroid => 48.0,
        };
        let search_box = [
            (self.target_x - half).max(0.0),
            (self.target_y - half).max(0.0),
            (self.target_x + half).min(f64::from(analysis.width)),
            (self.target_y + half).min(f64::from(analysis.height)),
        ];
        serde_json::json!({
            "searchBox": search_box,
            "target": {
                "name": "锁定",
                "x": self.target_x,
                "y": self.target_y,
                "color": [255, 220, 80]
            },
            "centroid": {
                "name": format!("残差 {:.1}px", (self.measured_x-self.target_x).hypot(self.measured_y-self.target_y)),
                "x": self.measured_x,
                "y": self.measured_y,
                "color": [115, 235, 255]
            },
            "features": if analysis.feature_detected {
                vec![serde_json::json!({
                    "name": "特征",
                    "x": analysis.feature_x,
                    "y": analysis.feature_y,
                    "color": [115, 235, 255]
                })]
            } else {
                Vec::<serde_json::Value>::new()
            },
            "samples": self.sample_count
        })
    }

    pub fn set_output_status(&mut self, status: impl Into<String>) {
        self.output_status = status.into();
    }

    fn start(&mut self) {
        let Some(analysis) = &self.latest_analysis else {
            self.status = "尚无可用图像分析，无法开始导星".to_owned();
            return;
        };
        if !analysis.feature_detected {
            self.status = "当前帧没有可用的导星目标".to_owned();
            return;
        }
        self.target_x = if self.mode == BuiltInGuideMode::Centroid && self.target_to_frame_center {
            f64::from(analysis.width) / 2.0
        } else {
            analysis.feature_x
        };
        self.target_y = if self.mode == BuiltInGuideMode::Centroid && self.target_to_frame_center {
            f64::from(analysis.height) / 2.0
        } else {
            analysis.feature_y
        };
        self.reference = None;
        if self.mode == BuiltInGuideMode::Feature {
            if let Some(frame) = self.latest_frame.clone() {
                self.lock_with_frame(&frame);
            } else {
                self.status = "局部特征模式需要先取得参考帧".to_owned();
            }
            return;
        }
        self.reset_runtime();
        self.active = true;
        self.status = format!("已锁定目标 ({:.2}, {:.2})", self.target_x, self.target_y);
    }

    pub fn lock_with_frame(&mut self, frame: &Arc<Frame>) {
        if self.mode != BuiltInGuideMode::Feature {
            return;
        }
        let Some(analysis) = &self.latest_analysis else {
            return;
        };
        if !analysis.feature_detected {
            return;
        }
        self.target_x = analysis.feature_x;
        self.target_y = analysis.feature_y;
        let size = self
            .feature_search_size
            .min(frame.descriptor.width)
            .min(frame.descriptor.height);
        let x = (self.target_x - f64::from(size) / 2.0)
            .round()
            .clamp(0.0, f64::from(frame.descriptor.width.saturating_sub(size)))
            as u32;
        let y = (self.target_y - f64::from(size) / 2.0)
            .round()
            .clamp(0.0, f64::from(frame.descriptor.height.saturating_sub(size)))
            as u32;
        self.reference = lock_surface_guide(
            frame,
            GuideRect {
                x,
                y,
                width: size,
                height: size,
            },
            self.target_x,
            self.target_y,
            1,
        );
        if self.reference.is_some() {
            self.reset_runtime();
            self.active = true;
            self.status = "局部纹理已锁定，开始导星".to_owned();
        } else {
            self.status = "未找到稳定的局部纹理，请重新选择画面".to_owned();
        }
    }

    fn stop(&mut self, status: impl Into<String>) {
        self.active = false;
        self.reference = None;
        self.pulses.clear();
        self.controller.reset();
        self.awaiting_evaluation = false;
        self.status = status.into();
    }

    fn reset_runtime(&mut self) {
        self.controller.reset();
        self.has_accepted = false;
        self.previous_ra_error = 0.0;
        self.previous_dec_error = 0.0;
        self.outlier_count = 0;
        self.awaiting_evaluation = false;
        self.pulse_had_ra = false;
        self.pulse_had_dec = false;
        self.divergence_count_ra = 0;
        self.divergence_count_dec = 0;
        self.last_sequence = 0;
        self.sample_count = 0;
        self.history.clear();
    }

    fn project(&self, dx: f64, dy: f64) -> (f64, f64) {
        if self.use_image_orientation {
            project_guide_displacement(dx, dy, self.orientation_degrees, self.mirror_east)
        } else {
            (dx, dy)
        }
    }

    fn queue_pulses(&mut self, correction: GuideCorrection) {
        self.pulse_had_ra = correction.right_ascension.pulse_milliseconds > 0;
        self.pulse_had_dec = correction.declination.pulse_milliseconds > 0;
        self.pulse_start_abs_ra = correction.right_ascension.error_pixels.abs();
        self.pulse_start_abs_dec = correction.declination.error_pixels.abs();
        if self.pulse_had_ra {
            self.pulses.push(GuidePulseCommand {
                direction: correction.right_ascension.direction,
                milliseconds: correction.right_ascension.pulse_milliseconds,
            });
        }
        if self.pulse_had_dec {
            self.pulses.push(GuidePulseCommand {
                direction: correction.declination.direction,
                milliseconds: correction.declination.pulse_milliseconds,
            });
        }
        self.awaiting_evaluation = correction.needs_pulse();
    }

    fn record_correction(&mut self, correction: GuideCorrection) {
        self.sample_count += 1;
        self.history.push_back((
            correction.right_ascension.error_pixels,
            correction.declination.error_pixels,
        ));
        while self.history.len() > 240 {
            self.history.pop_front();
        }
        self.status = if correction.needs_pulse() {
            format!(
                "RA {:.2} px / {} ms · DEC {:.2} px / {} ms · 样本 {}",
                correction.right_ascension.error_pixels,
                correction.right_ascension.pulse_milliseconds,
                correction.declination.error_pixels,
                correction.declination.pulse_milliseconds,
                self.sample_count
            )
        } else if correction.right_ascension.waiting_for_confirmation
            || correction.declination.waiting_for_confirmation
        {
            "误差超过启动阈值，等待下一帧确认".to_owned()
        } else {
            format!(
                "RA {:.2} px · DEC {:.2} px · 位于导星死区",
                correction.right_ascension.error_pixels, correction.declination.error_pixels
            )
        };
    }

    fn evaluate_divergence(&mut self, current_ra: f64, current_dec: f64) {
        let margin = 0.25_f64.max(self.minimum_move * 0.5);
        evaluate_axis(
            current_ra,
            self.pulse_start_abs_ra,
            self.pulse_had_ra,
            &mut self.divergence_count_ra,
            margin,
        );
        evaluate_axis(
            current_dec,
            self.pulse_start_abs_dec,
            self.pulse_had_dec,
            &mut self.divergence_count_dec,
            margin,
        );
    }
}

fn evaluate_axis(current: f64, before: f64, pulsed: bool, count: &mut u32, margin: f64) {
    if !pulsed {
        return;
    }
    if current > before * 1.18 + margin {
        *count += 1;
    } else if current + margin < before {
        *count = 0;
    } else {
        *count = count.saturating_sub(1);
    }
}
