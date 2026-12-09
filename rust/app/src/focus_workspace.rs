use std::time::{Duration, Instant};

use eframe::egui;
use egui::Color32;
use planetcapture_core::{
    AscomDeviceType, AutofocusResult, ComValue, FocusMetricGoal, FocusSample, FrameAnalysis,
    plan_adaptive_focus,
};

use crate::ascom_devices::AscomDeviceWorkspace;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum FocusMode {
    #[default]
    Autofocus,
    Tuning,
}

#[derive(Debug)]
enum FocusPhase {
    Idle,
    ReadCurrent {
        deadline: Instant,
    },
    MoveTo {
        target: i32,
        deadline: Instant,
        final_move: bool,
    },
    Settle {
        until: Instant,
        target: i32,
        final_move: bool,
    },
    Collect {
        target: i32,
        until: Instant,
        values: Vec<f64>,
        last_sequence: u64,
    },
}

pub struct FocusWorkspace {
    mode: FocusMode,
    step: i32,
    settle_milliseconds: u64,
    samples_per_position: u32,
    phase: FocusPhase,
    samples: Vec<FocusSample>,
    fit: Option<AutofocusResult>,
    current_position: Option<i32>,
    maximum_position: Option<i32>,
    status: String,
    needs_position_read: bool,
}

impl Default for FocusWorkspace {
    fn default() -> Self {
        Self {
            mode: FocusMode::Autofocus,
            step: 100,
            settle_milliseconds: 800,
            samples_per_position: 3,
            phase: FocusPhase::Idle,
            samples: Vec::new(),
            fit: None,
            current_position: None,
            maximum_position: None,
            status: "未运行".to_owned(),
            needs_position_read: false,
        }
    }
}

impl FocusWorkspace {
    pub fn start_automation(
        &mut self,
        tuning: bool,
        step: i32,
        settle_milliseconds: u64,
    ) -> Result<(), String> {
        if !matches!(self.phase, FocusPhase::Idle) {
            return Err("autofocus or tuning is already running".to_owned());
        }
        if step <= 0 {
            return Err("focus step must be positive".to_owned());
        }
        self.mode = if tuning {
            FocusMode::Tuning
        } else {
            FocusMode::Autofocus
        };
        self.step = step;
        self.settle_milliseconds = settle_milliseconds.min(60_000);
        self.start_scan();
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.phase, FocusPhase::Idle)
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("自动调焦 / 调谐");
        ui.horizontal(|ui| {
            ui.label("模式");
            ui.selectable_value(&mut self.mode, FocusMode::Autofocus, "行星锐度");
            ui.selectable_value(&mut self.mode, FocusMode::Tuning, "质量调谐");
        });
        ui.horizontal(|ui| {
            ui.label("步长");
            ui.add(egui::DragValue::new(&mut self.step).range(1..=100_000));
            ui.label("停稳 ms");
            ui.add(egui::DragValue::new(&mut self.settle_milliseconds).range(0..=60_000));
            ui.label("每点帧数");
            ui.add(egui::DragValue::new(&mut self.samples_per_position).range(1..=30));
        });
        ui.horizontal(|ui| {
            if matches!(self.phase, FocusPhase::Idle) {
                if ui.button("开始").clicked() {
                    self.start_scan();
                }
            } else {
                if ui.button("停止").clicked() {
                    self.stop_scan();
                }
            }
            ui.label("当前位置");
            ui.monospace(
                self.current_position
                    .map_or_else(|| "未知".to_owned(), |value| value.to_string()),
            );
            ui.label("最大位置");
            ui.monospace(
                self.maximum_position
                    .map_or_else(|| "未知".to_owned(), |value| value.to_string()),
            );
        });
        let color = if self.status.contains("失败") || self.status.contains("超时") {
            Color32::LIGHT_RED
        } else {
            Color32::LIGHT_GREEN
        };
        ui.colored_label(color, &self.status);
        ui.separator();
        if self.samples.is_empty() {
            ui.small("尚未采集调焦样本。");
        } else {
            egui::Grid::new("focus-samples")
                .num_columns(3)
                .striped(true)
                .show(ui, |ui| {
                    ui.monospace("位置");
                    ui.monospace("指标");
                    ui.monospace("不确定度");
                    ui.end_row();
                    for sample in &self.samples {
                        ui.monospace(sample.position.to_string());
                        ui.monospace(format!("{:.6}", sample.metric));
                        ui.monospace(format!("{:.6}", sample.uncertainty));
                        ui.end_row();
                    }
                });
        }
        if let Some(fit) = &self.fit {
            ui.separator();
            ui.label(format!(
                "拟合：{:?} · 最佳位置 {} · 置信度 {:.1}%",
                fit.model,
                fit.best_position,
                fit.confidence * 100.0
            ));
            ui.small(&fit.message);
        }
    }

    pub fn tick(&mut self, ascom: &mut AscomDeviceWorkspace, analysis: Option<&FrameAnalysis>) {
        if self.needs_position_read {
            if let Err(error) = ascom.read_on_device(AscomDeviceType::Focuser, "Position") {
                self.fail(format!("电调焦不可用：{error}"));
                return;
            }
            let _ = ascom.read_on_device(AscomDeviceType::Focuser, "MaxStep");
            self.needs_position_read = false;
        }
        self.current_position = ascom
            .device_value(AscomDeviceType::Focuser, "Position")
            .and_then(ComValue::as_i64)
            .map(|value| value as i32);
        self.maximum_position = ascom
            .device_value(AscomDeviceType::Focuser, "MaxStep")
            .and_then(ComValue::as_i64)
            .map(|value| value.clamp(0, i64::from(i32::MAX)) as i32);
        let now = Instant::now();
        let phase = std::mem::replace(&mut self.phase, FocusPhase::Idle);
        match phase {
            FocusPhase::Idle => {
                self.phase = FocusPhase::Idle;
            }
            FocusPhase::ReadCurrent { deadline } => {
                if let Some(start) = self.current_position {
                    let maximum = self.maximum_position.unwrap_or(i32::MAX);
                    let decision =
                        plan_adaptive_focus(&self.samples, start, self.step, self.goal(), maximum);
                    if decision.finished && !decision.success {
                        self.fail(decision.message);
                        return;
                    }
                    self.move_to(ascom, decision.next_position, false);
                } else if now >= deadline {
                    self.fail("读取电调焦当前位置超时");
                } else {
                    self.phase = FocusPhase::ReadCurrent { deadline };
                }
            }
            FocusPhase::MoveTo {
                target,
                deadline,
                final_move,
            } => {
                if self
                    .current_position
                    .is_some_and(|position| (position - target).abs() <= 1)
                {
                    self.phase = FocusPhase::Settle {
                        until: now + Duration::from_millis(self.settle_milliseconds),
                        target,
                        final_move,
                    };
                    self.status = format!("电调焦已到达 {target}，等待停稳");
                } else if now >= deadline {
                    self.fail(format!("电调焦移动到 {target} 超时"));
                } else {
                    self.phase = FocusPhase::MoveTo {
                        target,
                        deadline,
                        final_move,
                    };
                }
            }
            FocusPhase::Settle {
                until,
                target,
                final_move,
            } => {
                if now >= until {
                    if final_move {
                        self.finish_success(target);
                    } else {
                        self.phase = FocusPhase::Collect {
                            target,
                            until: now + Duration::from_secs(15),
                            values: Vec::new(),
                            last_sequence: 0,
                        };
                        self.status = format!("正在采集位置 {target} 的调焦指标");
                    }
                } else {
                    self.phase = FocusPhase::Settle {
                        until,
                        target,
                        final_move,
                    };
                }
            }
            FocusPhase::Collect {
                target,
                until,
                mut values,
                mut last_sequence,
            } => {
                if let Some(analysis) = analysis
                    && analysis.sequence != last_sequence
                {
                    last_sequence = analysis.sequence;
                    values.push(self.metric(analysis));
                    if values.len() >= self.samples_per_position as usize {
                        let mean = values.iter().sum::<f64>() / values.len() as f64;
                        let uncertainty = values
                            .iter()
                            .map(|value| (value - mean).abs())
                            .fold(0.0_f64, f64::max);
                        self.samples.push(FocusSample {
                            position: target,
                            metric: mean,
                            uncertainty,
                        });
                        let decision = plan_adaptive_focus(
                            &self.samples,
                            self.samples[0].position,
                            self.step,
                            self.goal(),
                            self.maximum_position.unwrap_or(i32::MAX),
                        );
                        if decision.finished {
                            self.fit = Some(decision.fit.clone());
                            if decision.success {
                                if decision.fit.best_position != target {
                                    self.move_to(ascom, decision.fit.best_position, true);
                                    return;
                                } else {
                                    self.finish_success(decision.fit.best_position);
                                    return;
                                }
                            } else {
                                self.fail(decision.message);
                                return;
                            }
                        } else {
                            self.move_to(ascom, decision.next_position, false);
                            return;
                        }
                    }
                }
                if now >= until {
                    self.fail("等待新的分析帧超时");
                } else {
                    self.phase = FocusPhase::Collect {
                        target,
                        until,
                        values,
                        last_sequence,
                    };
                }
            }
        }
    }

    fn start_scan(&mut self) {
        self.samples.clear();
        self.fit = None;
        self.status = "正在读取电调焦位置".to_owned();
        self.phase = FocusPhase::ReadCurrent {
            deadline: Instant::now() + Duration::from_secs(8),
        };
        self.needs_position_read = true;
    }

    fn stop_scan(&mut self) {
        self.phase = FocusPhase::Idle;
        self.status = "自动调焦已停止".to_owned();
    }

    fn move_to(&mut self, ascom: &mut AscomDeviceWorkspace, target: i32, final_move: bool) {
        let timeout = self.current_position.map_or(30_000, |current| {
            (i64::from((current - target).abs()) * 3).clamp(5_000, 300_000)
        });
        match ascom.invoke_on_device(
            AscomDeviceType::Focuser,
            "Move",
            vec![ComValue::I32(target)],
        ) {
            Ok(()) => {
                self.status = format!("移动电调焦到 {target}");
                self.phase = FocusPhase::MoveTo {
                    target,
                    deadline: Instant::now() + Duration::from_millis(timeout as u64),
                    final_move,
                };
            }
            Err(error) => self.fail(format!("移动电调焦失败：{error}")),
        }
    }

    fn goal(&self) -> FocusMetricGoal {
        FocusMetricGoal::Maximize
    }

    fn metric(&self, analysis: &FrameAnalysis) -> f64 {
        match self.mode {
            FocusMode::Autofocus => analysis.sharpness,
            FocusMode::Tuning => analysis.quality_score,
        }
    }

    fn finish_success(&mut self, position: i32) {
        self.phase = FocusPhase::Idle;
        self.status = format!("自动调焦完成，最佳位置 {position}");
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.phase = FocusPhase::Idle;
        self.status = format!("自动调焦失败：{}", message.into());
    }
}
