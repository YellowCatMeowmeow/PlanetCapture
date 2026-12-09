use std::sync::Arc;

use eframe::egui;
use planetcapture_core::{
    Frame, LiveStack, LiveStackMode, PreviewCalibration, detect_hot_pixels, subtract_reference,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayMode {
    Live,
    Frozen,
    Difference,
    Ghost,
    Blink,
}

pub struct CalibrationWorkspace {
    calibration: PreviewCalibration,
    calibration_enabled: bool,
    hot_pixel_threshold: f64,
    stack: LiveStack,
    stack_enabled: bool,
    stack_mode: LiveStackMode,
    normalize_brightness: bool,
    sigma_threshold: f64,
    shift_x: i32,
    shift_y: i32,
    last_stack_sequence: Option<u64>,
    stacked_frame: Option<Arc<Frame>>,
    reference_frame: Option<Arc<Frame>>,
    display_mode: DisplayMode,
    status: String,
}

impl Default for CalibrationWorkspace {
    fn default() -> Self {
        Self {
            calibration: PreviewCalibration::default(),
            calibration_enabled: true,
            hot_pixel_threshold: 6.0,
            stack: LiveStack::default(),
            stack_enabled: false,
            stack_mode: LiveStackMode::SigmaClipped,
            normalize_brightness: true,
            sigma_threshold: 3.0,
            shift_x: 0,
            shift_y: 0,
            last_stack_sequence: None,
            stacked_frame: None,
            reference_frame: None,
            display_mode: DisplayMode::Live,
            status: "预览校准未载入参考帧".to_owned(),
        }
    }
}

impl CalibrationWorkspace {
    pub fn ui(&mut self, ui: &mut egui::Ui, frame: Option<Arc<Frame>>) {
        ui.heading("预览校准与实时叠加");
        ui.small("暗场、平场、坏点、冻结和叠加只作用于预览与外显，录像 writer 始终接收原始帧。");
        ui.horizontal(|ui| {
            if ui
                .add_enabled(frame.is_some(), egui::Button::new("捕获暗场"))
                .clicked()
                && let Some(frame) = &frame
            {
                match self.calibration.set_dark((**frame).clone()) {
                    Ok(()) => self.status = "暗场参考已载入".to_owned(),
                    Err(error) => self.status = error,
                }
            }
            if ui
                .add_enabled(frame.is_some(), egui::Button::new("捕获平场"))
                .clicked()
                && let Some(frame) = &frame
            {
                match self.calibration.set_flat((**frame).clone()) {
                    Ok(()) => self.status = "平场参考已载入".to_owned(),
                    Err(error) => self.status = error,
                }
            }
            ui.label("坏点阈值 σ");
            ui.add(
                egui::DragValue::new(&mut self.hot_pixel_threshold)
                    .range(2.0..=50.0)
                    .speed(0.1),
            );
            if ui
                .add_enabled(frame.is_some(), egui::Button::new("检测坏点"))
                .clicked()
                && let Some(frame) = &frame
            {
                match detect_hot_pixels(frame, self.hot_pixel_threshold) {
                    Ok(indices) => {
                        self.status = format!("检测到 {} 个热点", indices.len());
                        self.calibration.set_hot_pixels(indices);
                    }
                    Err(error) => self.status = error,
                }
            }
            if ui.button("清除校准").clicked() {
                self.calibration.clear();
                self.status = "预览校准已清除".to_owned();
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.calibration_enabled, "应用暗/平/坏点校正");
            ui.small(format!(
                "暗场 {} · 平场 {} · 坏点 {}",
                if self.calibration.has_dark() {
                    "已载入"
                } else {
                    "无"
                },
                if self.calibration.has_flat() {
                    "已载入"
                } else {
                    "无"
                },
                self.calibration.hot_pixel_count()
            ));
        });
        ui.separator();
        ui.heading("实时叠加");
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.stack_enabled, "启用叠加");
            ui.selectable_value(&mut self.stack_mode, LiveStackMode::Mean, "均值");
            ui.selectable_value(&mut self.stack_mode, LiveStackMode::SigmaClipped, "σ 剔除");
            ui.checkbox(&mut self.normalize_brightness, "亮度归一化");
            ui.label("σ");
            ui.add(
                egui::DragValue::new(&mut self.sigma_threshold)
                    .range(0.5..=10.0)
                    .speed(0.1),
            );
            if ui.button("重置叠加").clicked() {
                self.stack.reset();
                self.last_stack_sequence = None;
                self.stacked_frame = None;
                self.status = "实时叠加已重置".to_owned();
            }
        });
        ui.horizontal(|ui| {
            ui.label("对齐位移 px");
            ui.add(egui::DragValue::new(&mut self.shift_x).range(-10_000..=10_000));
            ui.add(egui::DragValue::new(&mut self.shift_y).range(-10_000..=10_000));
            ui.small(format!("叠加 {} 帧", self.stack.count()));
        });
        ui.separator();
        ui.heading("参考显示");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.display_mode, DisplayMode::Live, "实时");
            ui.selectable_value(&mut self.display_mode, DisplayMode::Frozen, "冻结");
            ui.selectable_value(&mut self.display_mode, DisplayMode::Difference, "差分");
            ui.selectable_value(&mut self.display_mode, DisplayMode::Ghost, "幽灵");
            ui.selectable_value(&mut self.display_mode, DisplayMode::Blink, "闪烁");
            if ui
                .add_enabled(frame.is_some(), egui::Button::new("捕获参考帧"))
                .clicked()
                && let Some(frame) = &frame
            {
                self.reference_frame = Some(Arc::clone(frame));
                self.status = "参考帧已捕获".to_owned();
            }
        });
        ui.small(&self.status);
    }

    pub fn process(&mut self, frame: Option<Arc<Frame>>) -> Option<Arc<Frame>> {
        let frame = frame?;
        let mut display = if self.calibration_enabled {
            match self.calibration.apply(&frame) {
                Ok(frame) => Arc::new(frame),
                Err(error) => {
                    self.status = format!("校准未应用：{error}");
                    Arc::clone(&frame)
                }
            }
        } else {
            Arc::clone(&frame)
        };
        if self.stack_enabled && self.last_stack_sequence != Some(display.descriptor.sequence) {
            self.last_stack_sequence = Some(display.descriptor.sequence);
            match self.stack.add(
                &display,
                self.shift_x,
                self.shift_y,
                self.normalize_brightness,
                self.stack_mode,
                self.sigma_threshold,
            ) {
                Ok(stacked) => {
                    self.stacked_frame = Some(Arc::new(stacked));
                    if let Some(stacked) = &self.stacked_frame {
                        display = Arc::clone(stacked);
                    }
                }
                Err(error) => {
                    self.status = format!("叠加失败：{error}");
                    self.stack_enabled = false;
                }
            }
        }
        let Some(reference) = self.reference_frame.as_ref() else {
            return Some(display);
        };
        match self.display_mode {
            DisplayMode::Live => Some(display),
            DisplayMode::Frozen => Some(Arc::clone(reference)),
            DisplayMode::Difference => subtract_reference(&display, reference)
                .map(Arc::new)
                .map_err(|error| self.status = error)
                .ok()
                .or(Some(display)),
            DisplayMode::Ghost => blend_frames(reference, &display, 0.5)
                .map(Arc::new)
                .map_err(|error| self.status = error)
                .ok()
                .or(Some(display)),
            DisplayMode::Blink => {
                if display.descriptor.sequence & 1 == 0 {
                    Some(Arc::clone(reference))
                } else {
                    Some(display)
                }
            }
        }
    }
}

fn blend_frames(first: &Frame, second: &Frame, mix: f64) -> Result<Frame, String> {
    if first.descriptor.width != second.descriptor.width
        || first.descriptor.height != second.descriptor.height
        || first.descriptor.pixel_format != second.descriptor.pixel_format
    {
        return Err("ghost reference dimensions or format changed".to_owned());
    }
    let mix = mix.clamp(0.0, 1.0);
    let data = first
        .data
        .iter()
        .zip(second.data.iter())
        .map(|(first, second)| {
            (f64::from(*first) * (1.0 - mix) + f64::from(*second) * mix).round() as u8
        })
        .collect();
    Frame::new(second.descriptor.clone(), data).map_err(|error| error.to_string())
}
