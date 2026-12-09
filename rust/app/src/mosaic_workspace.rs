use eframe::egui;
use egui::Color32;
use planetcapture_core::{
    Frame, MosaicPulseAxis, MosaicRateRange, MosaicRegistrationHint, MosaicTile,
    MosaicTranslationRegistration, mosaic_may_use_axis_motion, mosaic_supported_axis_rate,
    plan_elliptical_mosaic, plan_mosaic, register_mosaic_translation,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum MosaicCommand {
    MoveToSkyOffset {
        east_degrees: f64,
        north_degrees: f64,
        allow_axis_motion: bool,
    },
    CaptureFrames {
        tile_index: usize,
        frames: u32,
    },
    AbortMotion,
    StopCapture,
    RestoreCenter {
        ra_hours: f64,
        dec_degrees: f64,
    },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MosaicObjectGeometry {
    pub detected: bool,
    pub clipped: bool,
    pub limb_fit_reliable: bool,
    pub center_x: f64,
    pub center_y: f64,
    pub diameter_pixels: f64,
    pub frame_width: u32,
    pub frame_height: u32,
}

pub struct MosaicUiContext<'a> {
    pub frame: Option<&'a Arc<Frame>>,
    pub mount_position: Option<(f64, f64)>,
    pub tracking: Option<bool>,
    pub alignment_mode: Option<i64>,
    pub axis_ranges: &'a [MosaicRateRange],
    pub object_geometry: Option<MosaicObjectGeometry>,
}

#[derive(Debug, Clone)]
struct CapturedTile {
    tile: MosaicTile,
    image: Option<Arc<Frame>>,
    registration: MosaicTranslationRegistration,
    path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    MoveCalibrationEast,
    SettleCalibrationEast,
    MoveCalibrationNorth,
    SettleCalibrationNorth,
    MoveTile,
    SettleTile,
    CapturingTile,
    RestoreCenter,
    Done,
}

pub struct MosaicWorkspace {
    target_width: f64,
    target_height: f64,
    field_width: f64,
    field_height: f64,
    overlap_percent: f64,
    frames_per_tile: u32,
    settling_seconds: f64,
    maximum_step_percent: f64,
    lunar_phase_planning: bool,
    lunar_illumination_percent: f64,
    lunar_bright_limb_degrees: f64,
    feature_alignment: bool,
    calibrate_axes: bool,
    fast_axis_motion: bool,
    restore_center: bool,
    phase: Phase,
    running: bool,
    paused: bool,
    tiles: Vec<MosaicTile>,
    covered: Vec<bool>,
    current_tile: usize,
    captured: Vec<CapturedTile>,
    status: String,
    command: Option<MosaicCommand>,
    settle_until: Option<Instant>,
    anchor_position: Option<(f64, f64)>,
    anchor_frame: Option<Arc<Frame>>,
    calibration_east_frame: Option<Arc<Frame>>,
    previous_registration_frame: Option<Arc<Frame>>,
    manual_previous_frame: Option<Arc<Frame>>,
    manual_offset_degrees: (f64, f64),
    commanded_sensor_offset_degrees: (f64, f64),
    target_sensor_offset_degrees: (f64, f64),
    sky_to_sensor: [[f64; 2]; 2],
    guide_axis_east: MosaicPulseAxis,
    guide_axis_north: MosaicPulseAxis,
    alignment_mode: Option<i64>,
    tracking: Option<bool>,
    supported_axis_rate: f64,
    stop_requested: bool,
}

impl Default for MosaicWorkspace {
    fn default() -> Self {
        Self {
            target_width: 0.55,
            target_height: 0.55,
            field_width: 0.25,
            field_height: 0.18,
            overlap_percent: 20.0,
            frames_per_tile: 500,
            settling_seconds: 1.0,
            maximum_step_percent: 30.0,
            lunar_phase_planning: false,
            lunar_illumination_percent: 100.0,
            lunar_bright_limb_degrees: 0.0,
            feature_alignment: true,
            calibrate_axes: true,
            fast_axis_motion: false,
            restore_center: true,
            phase: Phase::Idle,
            running: false,
            paused: false,
            tiles: Vec::new(),
            covered: Vec::new(),
            current_tile: 0,
            captured: Vec::new(),
            status: "尚未规划马赛克".to_owned(),
            command: None,
            settle_until: None,
            anchor_position: None,
            anchor_frame: None,
            calibration_east_frame: None,
            previous_registration_frame: None,
            manual_previous_frame: None,
            manual_offset_degrees: (0.0, 0.0),
            commanded_sensor_offset_degrees: (0.0, 0.0),
            target_sensor_offset_degrees: (0.0, 0.0),
            sky_to_sensor: [[1.0, 0.0], [0.0, 1.0]],
            guide_axis_east: MosaicPulseAxis::default(),
            guide_axis_north: MosaicPulseAxis::default(),
            alignment_mode: None,
            tracking: None,
            supported_axis_rate: 0.0,
            stop_requested: false,
        }
    }
}

impl MosaicWorkspace {
    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn take_command(&mut self) -> Option<MosaicCommand> {
        self.command.take()
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, context: MosaicUiContext<'_>) {
        self.tracking = context.tracking;
        self.alignment_mode = context.alignment_mode;
        self.supported_axis_rate = mosaic_supported_axis_rate(context.axis_ranges);
        self.advance_with_frame(context.frame, context.object_geometry);

        ui.heading("马赛克规划与采集");
        ui.small(
            "按椭圆目标生成边缘优先的蛇形覆盖。自动运行每次只移动有限视场比例，等待稳定后拍摄并在相邻片之间做纹理配准。",
        );
        egui::Grid::new("mosaic-dimensions")
            .num_columns(4)
            .show(ui, |ui| {
                ui.label("目标宽 °");
                ui.add(
                    egui::DragValue::new(&mut self.target_width)
                        .range(0.001..=180.0)
                        .speed(0.001),
                );
                ui.label("目标高 °");
                ui.add(
                    egui::DragValue::new(&mut self.target_height)
                        .range(0.001..=180.0)
                        .speed(0.001),
                );
                ui.end_row();
                ui.label("单帧视场宽 °");
                ui.add(
                    egui::DragValue::new(&mut self.field_width)
                        .range(0.001..=90.0)
                        .speed(0.001),
                );
                ui.label("单帧视场高 °");
                ui.add(
                    egui::DragValue::new(&mut self.field_height)
                        .range(0.001..=90.0)
                        .speed(0.001),
                );
                ui.end_row();
                ui.label("重叠 %");
                ui.add(
                    egui::DragValue::new(&mut self.overlap_percent)
                        .range(0.0..=80.0)
                        .speed(1.0),
                );
                ui.label("最大单步 %");
                ui.add(
                    egui::DragValue::new(&mut self.maximum_step_percent)
                        .range(5.0..=80.0)
                        .speed(1.0),
                );
                ui.end_row();
                ui.label("每片帧数");
                ui.add(egui::DragValue::new(&mut self.frames_per_tile).range(1..=1_000_000));
                ui.label("稳定等待 s");
                ui.add(
                    egui::DragValue::new(&mut self.settling_seconds)
                        .range(0.0..=120.0)
                        .speed(0.1),
                );
                ui.end_row();
            });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.lunar_phase_planning, "按照明月相裁剪");
            if self.lunar_phase_planning {
                ui.label("照明 %");
                ui.add(
                    egui::DragValue::new(&mut self.lunar_illumination_percent)
                        .range(0.0..=100.0)
                        .speed(1.0),
                );
                ui.label("亮缘角度 °");
                ui.add(
                    egui::DragValue::new(&mut self.lunar_bright_limb_degrees)
                        .range(0.0..=360.0)
                        .speed(1.0),
                );
            }
            ui.checkbox(&mut self.feature_alignment, "相邻片纹理配准");
            ui.checkbox(&mut self.calibrate_axes, "闭环标定相机方向");
            ui.checkbox(&mut self.fast_axis_motion, "安全时使用 MoveAxis");
            ui.checkbox(&mut self.restore_center, "完成后回中");
        });
        ui.horizontal(|ui| {
            if ui.button("规划覆盖区").clicked() {
                self.rebuild_plan();
            }
            let can_start = context.frame.is_some()
                && context.mount_position.is_some()
                && !self.running
                && !self.tiles.is_empty();
            if ui
                .add_enabled(can_start, egui::Button::new("开始自动马赛克"))
                .clicked()
            {
                self.start(
                    context.frame,
                    context.mount_position,
                    context.object_geometry,
                );
            }
            if ui
                .add_enabled(
                    self.running,
                    egui::Button::new(if self.paused { "继续" } else { "暂停" }),
                )
                .clicked()
            {
                self.paused = !self.paused;
                self.status = if self.paused {
                    "当前动作完成后暂停".to_owned()
                } else {
                    "马赛克队列继续".to_owned()
                };
            }
            if ui
                .add_enabled(self.running, egui::Button::new("停止"))
                .clicked()
            {
                self.stop_requested = true;
                self.command = Some(match self.phase {
                    Phase::CapturingTile => MosaicCommand::StopCapture,
                    Phase::MoveCalibrationEast
                    | Phase::MoveCalibrationNorth
                    | Phase::MoveTile
                    | Phase::RestoreCenter => MosaicCommand::AbortMotion,
                    _ => MosaicCommand::AbortMotion,
                });
                self.running = false;
                self.phase = Phase::Idle;
                self.status = "马赛克已停止".to_owned();
            }
        });
        ui.separator();
        self.coverage_ui(ui);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    context.frame.is_some(),
                    egui::Button::new("记录当前手动拼片"),
                )
                .clicked()
            {
                self.record_manual_tile(context.frame.cloned());
            }
            if ui
                .add_enabled(context.frame.is_some(), egui::Button::new("当前帧作参考"))
                .clicked()
            {
                self.anchor_frame = context.frame.cloned();
                self.status = "已把当前画面设为首片参考".to_owned();
            }
            if ui.button("清空手动拼片").clicked() {
                self.captured.clear();
                self.covered.fill(false);
                self.manual_previous_frame = None;
                self.manual_offset_degrees = (0.0, 0.0);
                self.status = "已清空已拍摄拼片".to_owned();
            }
        });
        ui.label(&self.status);
        if let Some(geometry) = context.object_geometry.filter(|geometry| geometry.detected) {
            ui.label(format!(
                "当前轮廓：中心 ({:.1}, {:.1}) / {:.0}px / 画面 {}×{} / 裁切 {} / 拟合 {}",
                geometry.center_x,
                geometry.center_y,
                geometry.diameter_pixels,
                geometry.frame_width,
                geometry.frame_height,
                geometry.clipped,
                geometry.limb_fit_reliable
            ));
        }
        if let Some(path) = self.captured.last().and_then(|tile| tile.path.as_ref()) {
            ui.monospace(format!("最近拼片：{}", path.display()));
        }
        if let Some(tile) = self.captured.last() {
            ui.small(format!(
                "最近配准：有效 {} · 相关 {:.3} · 重叠 {:.3} · 位移 ({:.1}, {:.1}) px{}",
                tile.registration.valid,
                tile.registration.score,
                tile.registration.overlap,
                tile.registration.camera_center_displacement_pixels.0,
                tile.registration.camera_center_displacement_pixels.1,
                tile.image.as_ref().map_or_else(String::new, |frame| {
                    format!(
                        " · 源图 {}×{}",
                        frame.descriptor.width, frame.descriptor.height
                    )
                })
            ));
        }
        ui.small(format!(
            "方向矩阵 [{:.3}, {:.3}; {:.3}, {:.3}] · 支持轴速率 {:.5} °/s · 对齐 {} · 跟踪 {} · 导星轴极性 E{:+}/N{:+}",
            self.sky_to_sensor[0][0],
            self.sky_to_sensor[0][1],
            self.sky_to_sensor[1][0],
            self.sky_to_sensor[1][1],
            self.supported_axis_rate,
            self.alignment_mode
                .map_or_else(|| "未知".to_owned(), |value| value.to_string()),
            self.tracking
                .map_or_else(|| "未知".to_owned(), |value| value.to_string()),
            self.guide_axis_east.polarity,
            self.guide_axis_north.polarity
        ));
        ui.small(format!(
            "运行状态：{} · MoveAxis 可用：{}",
            self.is_running(),
            self.can_use_axis_motion(self.field_width.min(self.field_height) * 0.1)
        ));
    }

    fn rebuild_plan(&mut self) {
        if !(0.0..1.0).contains(&(self.overlap_percent / 100.0)) {
            self.status = "重叠比例无效".to_owned();
            return;
        }
        let overlap = self.overlap_percent / 100.0;
        let result = if self.lunar_phase_planning {
            plan_elliptical_mosaic(
                self.target_width,
                self.target_height,
                self.field_width,
                self.field_height,
                overlap,
            )
        } else {
            plan_mosaic(
                self.target_width,
                self.target_height,
                self.field_width,
                self.field_height,
                overlap,
            )
        };
        match result {
            Ok(mut tiles) => {
                if self.lunar_phase_planning {
                    let illumination = (self.lunar_illumination_percent / 100.0).clamp(0.0, 1.0);
                    if illumination < 0.999 {
                        let radians = self.lunar_bright_limb_degrees.to_radians();
                        let bright_x = radians.sin();
                        let bright_y = radians.cos();
                        let threshold = (std::f64::consts::PI * illumination).cos();
                        tiles.retain(|tile| {
                            let mut useful = 0;
                            for y in 0..11 {
                                for x in 0..11 {
                                    let px = tile.center_x
                                        + (f64::from(x) / 10.0 - 0.5) * self.field_width;
                                    let py = tile.center_y
                                        + (f64::from(y) / 10.0 - 0.5) * self.field_height;
                                    let nx = (px - self.target_width * 0.5)
                                        / (self.target_width * 0.5).max(0.001);
                                    let ny = (py - self.target_height * 0.5)
                                        / (self.target_height * 0.5).max(0.001);
                                    if nx * nx + ny * ny <= 1.0
                                        && nx * bright_x + ny * bright_y >= threshold
                                    {
                                        useful += 1;
                                    }
                                }
                            }
                            useful >= 4
                        });
                    }
                }
                self.status = format!("候选覆盖区：{} 块", tiles.len());
                self.tiles = tiles;
                self.covered = vec![false; self.tiles.len()];
                self.current_tile = 0;
            }
            Err(error) => self.status = format!("规划失败：{error}"),
        }
    }

    fn start(
        &mut self,
        frame: Option<&Arc<Frame>>,
        mount_position: Option<(f64, f64)>,
        object_geometry: Option<MosaicObjectGeometry>,
    ) {
        let (Some(frame), Some(position)) = (frame, mount_position) else {
            self.status = "需要相机画面和已连接的赤道仪".to_owned();
            return;
        };
        if self.tiles.is_empty() {
            self.rebuild_plan();
        }
        if self.tiles.is_empty() {
            return;
        }
        self.anchor_position = Some(position);
        self.anchor_frame = Some(Arc::clone(frame));
        self.previous_registration_frame = Some(Arc::clone(frame));
        self.captured.clear();
        self.covered.fill(false);
        self.commanded_sensor_offset_degrees = (0.0, 0.0);
        self.target_sensor_offset_degrees = (0.0, 0.0);
        self.sky_to_sensor = [[1.0, 0.0], [0.0, 1.0]];
        self.guide_axis_east = MosaicPulseAxis::default();
        self.guide_axis_north = MosaicPulseAxis::default();
        self.stop_requested = false;
        self.paused = false;
        self.running = true;
        if object_geometry.is_some_and(|geometry| geometry.clipped || !geometry.limb_fit_reliable) {
            self.current_tile = 0;
            self.phase = Phase::SettleTile;
            self.settle_until =
                Some(Instant::now() + Duration::from_secs_f64(self.settling_seconds));
            self.status =
                "目标轮廓被裁切或圆心不可靠：先记录当前位置，随后用小步和相邻纹理扩展".to_owned();
        } else if self.calibrate_axes {
            let east_step = (self.field_width * 0.05).clamp(0.001, 0.006);
            self.phase = Phase::MoveCalibrationEast;
            self.command = Some(MosaicCommand::MoveToSkyOffset {
                east_degrees: east_step,
                north_degrees: 0.0,
                allow_axis_motion: self.can_use_axis_motion(east_step),
            });
            self.status = "方向标定：天球东向 5% 视场小步探测".to_owned();
        } else {
            self.phase = Phase::MoveTile;
            self.status = "开始马赛克；方向矩阵使用未旋转默认值".to_owned();
        }
    }

    fn advance_with_frame(
        &mut self,
        frame: Option<&Arc<Frame>>,
        object_geometry: Option<MosaicObjectGeometry>,
    ) {
        if self.stop_requested {
            return;
        }
        if self.phase == Phase::SettleCalibrationEast
            && self
                .settle_until
                .is_some_and(|deadline| Instant::now() >= deadline)
            && let Some(frame) = frame
        {
            self.calibration_east_frame = Some(Arc::clone(frame));
            let north_step = (self.field_height * 0.05).clamp(0.001, 0.006);
            self.phase = Phase::MoveCalibrationNorth;
            self.command = Some(MosaicCommand::MoveToSkyOffset {
                east_degrees: 0.0,
                north_degrees: north_step,
                allow_axis_motion: self.can_use_axis_motion(north_step),
            });
            self.status = "方向标定：向天球北侧小步探测".to_owned();
            self.settle_until = None;
        } else if self.phase == Phase::SettleCalibrationNorth
            && self
                .settle_until
                .is_some_and(|deadline| Instant::now() >= deadline)
            && let (Some(anchor), Some(east), Some(final_frame)) =
                (&self.anchor_frame, &self.calibration_east_frame, frame)
        {
            let east_step = (self.field_width * 0.05).clamp(0.001, 0.006);
            let north_step = (self.field_height * 0.05).clamp(0.001, 0.006);
            let expected_east =
                east_step / self.field_width.max(0.001) * f64::from(anchor.descriptor.width);
            let east_registration = register_mosaic_translation(
                anchor,
                east,
                MosaicRegistrationHint {
                    expected_magnitude_pixels: expected_east,
                    tolerance_pixels: (expected_east * 0.7).max(12.0),
                    ..Default::default()
                },
            );
            let expected_north =
                north_step / self.field_height.max(0.001) * f64::from(east.descriptor.height);
            let north_registration = register_mosaic_translation(
                east,
                final_frame,
                MosaicRegistrationHint {
                    expected_magnitude_pixels: expected_north,
                    tolerance_pixels: (expected_north * 0.7).max(12.0),
                    ..Default::default()
                },
            );
            if !self.feature_alignment || (east_registration.valid && north_registration.valid) {
                let east_sensor = (
                    east_registration.camera_center_displacement_pixels.0 * self.field_width
                        / f64::from(anchor.descriptor.width.max(1)),
                    east_registration.camera_center_displacement_pixels.1 * self.field_height
                        / f64::from(anchor.descriptor.height.max(1)),
                );
                let north_sensor = (
                    north_registration.camera_center_displacement_pixels.0 * self.field_width
                        / f64::from(east.descriptor.width.max(1)),
                    north_registration.camera_center_displacement_pixels.1 * self.field_height
                        / f64::from(east.descriptor.height.max(1)),
                );
                self.sky_to_sensor = [
                    [east_sensor.0 / east_step, north_sensor.0 / north_step],
                    [east_sensor.1 / east_step, north_sensor.1 / north_step],
                ];
                let determinant = self.sky_to_sensor[0][0] * self.sky_to_sensor[1][1]
                    - self.sky_to_sensor[0][1] * self.sky_to_sensor[1][0];
                if determinant.abs() < 0.08 {
                    self.fail("两次小步没有形成可靠的方向矩阵");
                    return;
                }
                self.commanded_sensor_offset_degrees = (
                    east_sensor.0 + north_sensor.0,
                    east_sensor.1 + north_sensor.1,
                );
                self.previous_registration_frame = Some(Arc::clone(final_frame));
                self.phase = Phase::MoveTile;
                self.status = "方向标定完成；保留当前位置并选择相邻覆盖片".to_owned();
            } else if object_geometry
                .is_some_and(|geometry| geometry.clipped || !geometry.limb_fit_reliable)
            {
                self.sky_to_sensor = [[1.0, 0.0], [0.0, 1.0]];
                self.phase = Phase::MoveTile;
                self.status = "轮廓被裁切，方向矩阵保留默认值并以首片纹理小步扩展".to_owned();
            } else {
                self.fail("小步后未识别到可靠重叠特征；停止而不盲动");
                return;
            }
            self.settle_until = None;
        } else if self.phase == Phase::SettleTile
            && self
                .settle_until
                .is_some_and(|deadline| Instant::now() >= deadline)
            && frame.is_some()
        {
            self.phase = Phase::CapturingTile;
            self.command = Some(MosaicCommand::CaptureFrames {
                tile_index: self.current_tile,
                frames: self.frames_per_tile,
            });
            self.status = format!(
                "第 {}/{} 块：正在拍摄 {} 帧",
                self.captured.len() + 1,
                self.tiles.len(),
                self.frames_per_tile
            );
            self.settle_until = None;
        } else if self.phase == Phase::RestoreCenter
            && self
                .settle_until
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.finish("自动马赛克完成，已回到起点");
        }

        if !self.running || self.paused || self.command.is_some() {
            return;
        }
        if self.phase == Phase::MoveTile {
            self.issue_next_tile_move();
        }
    }

    fn issue_next_tile_move(&mut self) {
        let Some(tile_index) = self.choose_next_missing_tile() else {
            if self.restore_center
                && let Some((ra_hours, dec_degrees)) = self.anchor_position
            {
                self.phase = Phase::RestoreCenter;
                self.command = Some(MosaicCommand::RestoreCenter {
                    ra_hours,
                    dec_degrees,
                });
                self.settle_until =
                    Some(Instant::now() + Duration::from_secs_f64(self.settling_seconds));
                self.status = "所有覆盖片已拍摄；正在回到起点".to_owned();
            } else {
                self.finish("自动马赛克完成");
            }
            return;
        };
        self.current_tile = tile_index;
        let tile = self.tiles[tile_index];
        self.target_sensor_offset_degrees = (
            tile.center_x - self.target_width * 0.5,
            tile.center_y - self.target_height * 0.5,
        );
        let sky_target = self.sensor_to_sky(self.target_sensor_offset_degrees);
        let sky_current = self.sensor_to_sky(self.commanded_sensor_offset_degrees);
        let delta = (sky_target.0 - sky_current.0, sky_target.1 - sky_current.1);
        let safe_x = (self.field_width * self.maximum_step_percent / 100.0).max(0.001);
        let safe_y = (self.field_height * self.maximum_step_percent / 100.0).max(0.001);
        let segments = ((delta.0.abs() / safe_x).max(delta.1.abs() / safe_y))
            .ceil()
            .max(1.0);
        let mut step = (delta.0 / segments, delta.1 / segments);
        let largest = step.0.abs().max(step.1.abs());
        if largest > 0.015 {
            let fraction = 0.015 / largest;
            step = (step.0 * fraction, step.1 * fraction);
        }
        if step.0.abs() < 1e-9 && step.1.abs() < 1e-9 {
            self.phase = Phase::SettleTile;
            self.settle_until =
                Some(Instant::now() + Duration::from_secs_f64(self.settling_seconds));
            return;
        }
        let next_sensor = self.sky_to_sensor_multiply(step);
        self.commanded_sensor_offset_degrees = (
            self.commanded_sensor_offset_degrees.0 + next_sensor.0,
            self.commanded_sensor_offset_degrees.1 + next_sensor.1,
        );
        self.phase = Phase::MoveTile;
        self.command = Some(MosaicCommand::MoveToSkyOffset {
            east_degrees: step.0,
            north_degrees: step.1,
            allow_axis_motion: self.can_use_axis_motion(step.0.abs().max(step.1.abs())),
        });
        self.status = format!(
            "移动至第 {} 块：本步东 {:.4}° / 北 {:.4}°",
            self.captured.len() + 1,
            step.0,
            step.1
        );
    }

    pub fn move_completed(&mut self, success: bool, message: &str) {
        if !success {
            self.fail(format!("赤道仪移动失败：{message}"));
            return;
        }
        match self.phase {
            Phase::MoveCalibrationEast => {
                self.phase = Phase::SettleCalibrationEast;
                self.settle_until =
                    Some(Instant::now() + Duration::from_secs_f64(self.settling_seconds));
            }
            Phase::MoveCalibrationNorth => {
                self.phase = Phase::SettleCalibrationNorth;
                self.settle_until =
                    Some(Instant::now() + Duration::from_secs_f64(self.settling_seconds));
            }
            Phase::MoveTile => {
                let sky_target = self.sensor_to_sky(self.target_sensor_offset_degrees);
                let sky_current = self.sensor_to_sky(self.commanded_sensor_offset_degrees);
                if (sky_target.0 - sky_current.0).abs() < 0.001
                    && (sky_target.1 - sky_current.1).abs() < 0.001
                {
                    self.phase = Phase::SettleTile;
                    self.settle_until =
                        Some(Instant::now() + Duration::from_secs_f64(self.settling_seconds));
                }
            }
            Phase::RestoreCenter => {
                self.settle_until =
                    Some(Instant::now() + Duration::from_secs_f64(self.settling_seconds));
            }
            _ => {}
        }
    }

    pub fn capture_completed(
        &mut self,
        success: bool,
        message: &str,
        frame: Option<&Arc<Frame>>,
        path: Option<PathBuf>,
    ) {
        if !success {
            self.fail(format!("拼片拍摄失败：{message}"));
            return;
        }
        if self.current_tile >= self.tiles.len() {
            self.fail("拼片完成回调超出规划范围".to_owned());
            return;
        }
        let mut registration = MosaicTranslationRegistration {
            camera_center_displacement_pixels: (0.0, 0.0),
            score: 0.0,
            overlap: 0.0,
            valid: false,
        };
        if self.feature_alignment
            && let (Some(previous), Some(current)) = (&self.previous_registration_frame, frame)
        {
            registration =
                register_mosaic_translation(previous, current, MosaicRegistrationHint::default());
        }
        self.captured.push(CapturedTile {
            tile: self.tiles[self.current_tile],
            image: frame.cloned(),
            registration,
            path,
        });
        if self.current_tile < self.covered.len() {
            self.covered[self.current_tile] = true;
        }
        self.previous_registration_frame = frame.cloned();
        self.phase = Phase::MoveTile;
        self.status = format!(
            "已完成 {}/{} 块 · {message}",
            self.captured.len(),
            self.tiles.len()
        );
    }

    fn choose_next_missing_tile(&self) -> Option<usize> {
        self.covered.iter().position(|covered| !covered)
    }

    fn record_manual_tile(&mut self, frame: Option<Arc<Frame>>) {
        let Some(frame) = frame else {
            return;
        };
        let mut registration = MosaicTranslationRegistration {
            camera_center_displacement_pixels: (0.0, 0.0),
            score: 0.0,
            overlap: 0.0,
            valid: false,
        };
        if self.feature_alignment
            && let Some(previous) = &self.manual_previous_frame
        {
            registration =
                register_mosaic_translation(previous, &frame, MosaicRegistrationHint::default());
            if registration.valid {
                self.manual_offset_degrees.0 += registration.camera_center_displacement_pixels.0
                    * self.field_width
                    / f64::from(previous.descriptor.width.max(1));
                self.manual_offset_degrees.1 += registration.camera_center_displacement_pixels.1
                    * self.field_height
                    / f64::from(previous.descriptor.height.max(1));
            }
        }
        let index = self.captured.len();
        let tile = MosaicTile {
            row: 0,
            column: index as u32,
            center_x: self.target_width * 0.5 + self.manual_offset_degrees.0,
            center_y: self.target_height * 0.5 + self.manual_offset_degrees.1,
        };
        self.tiles.push(tile);
        self.covered.push(true);
        self.captured.push(CapturedTile {
            tile,
            image: Some(frame.clone()),
            registration,
            path: None,
        });
        self.manual_previous_frame = Some(frame);
        self.status = format!(
            "手动拼片 {} · 累计偏移东 {:.4}° / 北 {:.4}°",
            self.captured.len(),
            self.manual_offset_degrees.0,
            self.manual_offset_degrees.1
        );
    }

    fn coverage_ui(&self, ui: &mut egui::Ui) {
        let available = ui.available_width().max(320.0);
        let size = egui::vec2(available, 300.0);
        let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
        let rect = response.rect;
        painter.rect_filled(rect, 4.0, Color32::from_rgb(9, 14, 22));
        let scale = (rect.width() / self.target_width.max(0.001) as f32)
            .min(rect.height() / self.target_height.max(0.001) as f32)
            * 0.88;
        let target_center = rect.center();
        let target_rect = egui::Rect::from_center_size(
            target_center,
            egui::vec2(
                self.target_width as f32 * scale,
                self.target_height as f32 * scale,
            ),
        );
        painter.circle_stroke(
            target_center,
            target_rect.width().min(target_rect.height()) * 0.5,
            egui::Stroke::new(1.5, Color32::from_rgb(120, 195, 255)),
        );
        for (index, tile) in self.tiles.iter().enumerate() {
            let center = egui::pos2(
                target_rect.left() + tile.center_x as f32 * scale,
                target_rect.top() + tile.center_y as f32 * scale,
            );
            let tile_rect = egui::Rect::from_center_size(
                center,
                egui::vec2(
                    self.field_width as f32 * scale,
                    self.field_height as f32 * scale,
                ),
            );
            let captured = self.captured.iter().any(|captured| {
                captured.tile.row == tile.row && captured.tile.column == tile.column
            });
            let color = if index == self.current_tile && self.running {
                Color32::from_rgb(255, 204, 90)
            } else if captured || self.covered.get(index).copied().unwrap_or(false) {
                Color32::from_rgb(92, 210, 145)
            } else {
                Color32::from_rgb(92, 118, 145)
            };
            painter.rect_stroke(
                tile_rect,
                2.0,
                egui::Stroke::new(1.0, color),
                egui::StrokeKind::Inside,
            );
            painter.text(
                tile_rect.center(),
                egui::Align2::CENTER_CENTER,
                format!("{}/{}", tile.row + 1, tile.column + 1),
                egui::FontId::monospace(11.0),
                color,
            );
        }
        painter.text(
            rect.left_top() + egui::vec2(8.0, 8.0),
            egui::Align2::LEFT_TOP,
            format!(
                "覆盖 {}/{} · 当前 {}",
                self.captured.len(),
                self.tiles.len(),
                self.current_tile + 1
            ),
            egui::FontId::proportional(13.0),
            Color32::from_rgb(190, 211, 230),
        );
    }

    fn sensor_to_sky(&self, sensor: (f64, f64)) -> (f64, f64) {
        let determinant = self.sky_to_sensor[0][0] * self.sky_to_sensor[1][1]
            - self.sky_to_sensor[0][1] * self.sky_to_sensor[1][0];
        if determinant.abs() < 1e-9 {
            sensor
        } else {
            (
                (self.sky_to_sensor[1][1] * sensor.0 - self.sky_to_sensor[0][1] * sensor.1)
                    / determinant,
                (-self.sky_to_sensor[1][0] * sensor.0 + self.sky_to_sensor[0][0] * sensor.1)
                    / determinant,
            )
        }
    }

    fn sky_to_sensor_multiply(&self, sky: (f64, f64)) -> (f64, f64) {
        (
            self.sky_to_sensor[0][0] * sky.0 + self.sky_to_sensor[0][1] * sky.1,
            self.sky_to_sensor[1][0] * sky.0 + self.sky_to_sensor[1][1] * sky.1,
        )
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.status = format!("失败：{}", message.into());
        self.running = false;
        self.paused = false;
        self.phase = Phase::Idle;
        self.command = None;
    }

    fn finish(&mut self, message: impl Into<String>) {
        self.status = message.into();
        self.running = false;
        self.paused = false;
        self.phase = Phase::Done;
        self.command = None;
    }

    pub fn can_use_axis_motion(&self, error_degrees: f64) -> bool {
        self.fast_axis_motion
            && mosaic_may_use_axis_motion(
                self.alignment_mode.unwrap_or(0) as i32,
                self.tracking.unwrap_or(false),
                self.supported_axis_rate,
                error_degrees,
            )
    }

    pub fn browser_overlay(&self, frame_width: u32, frame_height: u32) -> serde_json::Value {
        let width = f64::from(frame_width.max(1));
        let height = f64::from(frame_height.max(1));
        let fields = self
            .tiles
            .iter()
            .enumerate()
            .map(|(index, tile)| {
                let center_x = width * 0.5
                    + (tile.center_x - self.target_width * 0.5) / self.field_width.max(0.001)
                        * width;
                let center_y = height * 0.5
                    + (tile.center_y - self.target_height * 0.5) / self.field_height.max(0.001)
                        * height;
                let half_width = width * 0.5;
                let half_height = height * 0.5;
                serde_json::json!({
                    "name": format!("{}", index + 1),
                    "color": if self.covered.get(index).copied().unwrap_or(false) {
                        [105, 235, 160]
                    } else if index == self.current_tile {
                        [255, 205, 90]
                    } else {
                        [95, 175, 245]
                    },
                    "polygon": [
                        [center_x-half_width, center_y-half_height],
                        [center_x+half_width, center_y-half_height],
                        [center_x+half_width, center_y+half_height],
                        [center_x-half_width, center_y+half_height]
                    ]
                })
            })
            .collect::<Vec<_>>();
        let mut match_lines = Vec::new();
        let mut match_points = Vec::new();
        for captured in &self.captured {
            if !captured.registration.valid {
                continue;
            }
            let (dx, dy) = captured.registration.camera_center_displacement_pixels;
            match_lines.push([
                [width * 0.5, height * 0.5],
                [width * 0.5 + dx, height * 0.5 + dy],
            ]);
            match_points.push(serde_json::json!({
                "name": format!(
                    "{}",
                    captured.tile.row as usize * self.tiles.len()
                        + captured.tile.column as usize
                        + 1
                ),
                "x": width * 0.5 + dx,
                "y": height * 0.5 + dy,
                "color": [100, 235, 180]
            }));
        }
        serde_json::json!({
            "fields": fields,
            "matchLines": match_lines,
            "matchPoints": match_points
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use planetcapture_core::{BayerPattern, FrameDescriptor, PixelFormat};
    use std::time::SystemTime;

    #[test]
    fn automated_plan_moves_captures_and_restores_center() {
        let mut workspace = MosaicWorkspace {
            target_width: 0.2,
            target_height: 0.15,
            field_width: 0.1,
            field_height: 0.08,
            overlap_percent: 20.0,
            frames_per_tile: 2,
            settling_seconds: 0.0,
            calibrate_axes: false,
            restore_center: true,
            ..MosaicWorkspace::default()
        };
        workspace.rebuild_plan();
        let total = workspace.tiles.len();
        assert!(total > 1);
        let frame = Arc::new(test_frame());
        workspace.start(Some(&frame), Some((10.0, 20.0)), None);
        let mut moves = 0;
        let mut captures = 0;
        for _ in 0..500 {
            workspace.advance_with_frame(Some(&frame), None);
            match workspace.take_command() {
                Some(MosaicCommand::MoveToSkyOffset { .. }) => {
                    moves += 1;
                    workspace.move_completed(true, "moved");
                }
                Some(MosaicCommand::CaptureFrames { .. }) => {
                    captures += 1;
                    workspace.capture_completed(
                        true,
                        "captured",
                        Some(&frame),
                        Some(PathBuf::from("tile.ser")),
                    );
                }
                Some(MosaicCommand::RestoreCenter { .. }) => {
                    workspace.move_completed(true, "centered");
                }
                Some(MosaicCommand::AbortMotion | MosaicCommand::StopCapture) => {
                    panic!("unexpected stop command")
                }
                None => std::thread::sleep(Duration::from_millis(1)),
            }
            if !workspace.is_running() {
                break;
            }
        }
        assert_eq!(captures, total);
        assert!(moves >= total - 1);
        assert_eq!(workspace.captured.len(), total);
        assert!(!workspace.is_running());
        assert!(workspace.status.contains("完成"));
    }

    fn test_frame() -> Frame {
        let width = 128;
        let height = 96;
        let data: Vec<u8> = (0..width * height)
            .map(|index| ((index * 37) & 0xff) as u8)
            .collect();
        Frame {
            descriptor: FrameDescriptor {
                sequence: 1,
                width,
                height,
                stride_bytes: width,
                pixel_format: PixelFormat::Mono8,
                bayer_pattern: BayerPattern::None,
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            data: Arc::from(data),
        }
    }
}
