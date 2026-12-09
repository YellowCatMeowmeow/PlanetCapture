use std::time::SystemTime;

use eframe::egui;
use egui::Color32;
use planetcapture_core::{
    AscomDeviceType, ComValue, ObservationConstraints, ObservationSample,
    ObservationScheduleSettings, SafetyAction, SafetyInterlock, SafetyLevel, SafetyObservation,
    ScheduleDecision, ScheduleEvaluation, evaluate_observation_window,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleAction {
    StartSequence,
}

pub struct AutomationSafetyPanel {
    interlock: SafetyInterlock,
    last_snapshot: planetcapture_core::SafetySnapshot,
    shutdown_issued: bool,
    status: String,
    humidity_limit: f64,
    wind_limit: f64,
    cloud_limit: f64,
    schedule_settings: ObservationScheduleSettings,
    constraints: ObservationConstraints,
    sample: ObservationSample,
    last_evaluation: Option<ScheduleEvaluation>,
    schedule_active: bool,
    schedule_confirmed: bool,
    automation_busy: bool,
    start_requested: bool,
    settings_dirty: bool,
}

impl Default for AutomationSafetyPanel {
    fn default() -> Self {
        Self::new(ObservationScheduleSettings::default())
    }
}

impl AutomationSafetyPanel {
    pub fn new(settings: ObservationScheduleSettings) -> Self {
        let mut panel = Self {
            interlock: SafetyInterlock::default(),
            last_snapshot: planetcapture_core::SafetySnapshot::default(),
            shutdown_issued: false,
            status: "安全联锁等待观测数据".to_owned(),
            humidity_limit: 90.0,
            wind_limit: 15.0,
            cloud_limit: 80.0,
            schedule_settings: settings,
            constraints: ObservationConstraints::default(),
            sample: ObservationSample {
                utc: SystemTime::now(),
                target_altitude: -90.0,
                sun_altitude: 90.0,
                moon_altitude: 90.0,
                minutes_to_meridian_flip: 720.0,
                manually_confirmed: false,
            },
            last_evaluation: None,
            schedule_active: false,
            schedule_confirmed: false,
            automation_busy: false,
            start_requested: false,
            settings_dirty: false,
        };
        panel.sync_constraints();
        panel
    }

    pub fn observe_ascom(&mut self, value: impl Fn(AscomDeviceType, &str) -> Option<ComValue>) {
        if let Some(safe) =
            value(AscomDeviceType::SafetyMonitor, "IsSafe").and_then(|value| value.as_bool())
        {
            let _ = self.interlock.observe(SafetyObservation::new(
                "ascom.safety",
                if safe {
                    SafetyLevel::Safe
                } else {
                    SafetyLevel::Unsafe
                },
                if safe {
                    "ASCOM safety monitor reports safe"
                } else {
                    "ASCOM safety monitor reports unsafe"
                },
            ));
        }
        for (member, threshold, source) in [
            ("Humidity", self.humidity_limit, "ascom.humidity"),
            ("WindSpeed", self.wind_limit, "ascom.wind"),
            ("CloudCover", self.cloud_limit, "ascom.cloud"),
        ] {
            if let Some(value) =
                value(AscomDeviceType::ObservingConditions, member).and_then(|value| value.as_f64())
            {
                let level = if value >= threshold {
                    SafetyLevel::Unsafe
                } else if value >= threshold * 0.8 {
                    SafetyLevel::Warning
                } else {
                    SafetyLevel::Safe
                };
                let _ = self.interlock.observe(SafetyObservation::new(
                    source,
                    level,
                    format!("{member}={value:.2}, limit={threshold:.2}"),
                ));
            }
        }
        let snapshot = self.interlock.snapshot();
        if snapshot.latched && !self.shutdown_issued {
            self.status = snapshot.reason.clone();
        }
        self.last_snapshot = snapshot;
    }

    pub fn take_shutdown_actions(&mut self) -> Vec<SafetyAction> {
        if self.last_snapshot.latched && !self.shutdown_issued {
            self.shutdown_issued = true;
            return self.last_snapshot.required_actions.clone();
        }
        Vec::new()
    }

    pub fn set_automation_busy(&mut self, busy: bool) {
        self.automation_busy = busy;
    }

    pub fn tick(&mut self, mount_altitude: Option<f64>) -> Option<ScheduleAction> {
        if self.last_snapshot.latched {
            self.schedule_active = false;
            self.start_requested = false;
            self.status = self.last_snapshot.reason.clone();
            return None;
        }
        if self.start_requested {
            self.start_requested = false;
            self.schedule_active = false;
            self.status = "所有条件已满足，正在启动脚本".to_owned();
            return Some(ScheduleAction::StartSequence);
        }
        if !self.schedule_active {
            return None;
        }
        if self.schedule_settings.use_mount_altitude {
            let Some(altitude) = mount_altitude else {
                self.sample.utc = SystemTime::now();
                self.status = "等待赤道仪连接，以读取目标高度".to_owned();
                return None;
            };
            self.sample.target_altitude = altitude;
        }
        self.sample.utc = SystemTime::now();
        self.sample.manually_confirmed = self.schedule_confirmed;
        let evaluation = evaluate_observation_window(&self.constraints, &self.sample);
        match evaluation.decision {
            ScheduleDecision::Ready => {
                self.schedule_active = false;
                self.status = "所有条件已满足，正在启动脚本".to_owned();
                Some(ScheduleAction::StartSequence)
            }
            ScheduleDecision::NeedsConfirmation => {
                self.status = "条件已满足，等待人工确认".to_owned();
                self.last_evaluation = Some(evaluation);
                None
            }
            ScheduleDecision::Waiting => {
                self.status = evaluation.reason.clone();
                self.last_evaluation = Some(evaluation);
                None
            }
            ScheduleDecision::Blocked | ScheduleDecision::Expired => {
                self.schedule_active = false;
                self.status = evaluation.reason.clone();
                self.last_evaluation = Some(evaluation);
                None
            }
        }
    }

    pub fn schedule_settings(&self) -> ObservationScheduleSettings {
        self.schedule_settings.clone()
    }

    pub fn take_settings_dirty(&mut self) -> bool {
        std::mem::take(&mut self.settings_dirty)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("安全联锁与调度");
        let snapshot = self.interlock.snapshot();
        let color = match snapshot.level {
            SafetyLevel::Safe => Color32::LIGHT_GREEN,
            SafetyLevel::Warning => Color32::LIGHT_YELLOW,
            SafetyLevel::Unknown => Color32::GRAY,
            SafetyLevel::Unsafe | SafetyLevel::Emergency => Color32::LIGHT_RED,
        };
        ui.colored_label(
            color,
            format!(
                "状态：{:?}{}",
                snapshot.level,
                if snapshot.latched {
                    " · 已锁定"
                } else {
                    ""
                }
            ),
        );
        if !snapshot.reason.is_empty() {
            ui.label(&snapshot.reason);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(snapshot.latched, egui::Button::new("确认并复位"))
                .clicked()
            {
                if self.interlock.acknowledge_and_reset() {
                    self.shutdown_issued = false;
                    self.status = "所有安全来源均为 Safe，联锁已复位".to_owned();
                } else {
                    self.status = "仍有非安全来源，不能复位".to_owned();
                }
            }
            ui.label("湿度上限 %");
            ui.add(egui::DragValue::new(&mut self.humidity_limit).range(1.0..=100.0));
            ui.label("风速上限");
            ui.add(egui::DragValue::new(&mut self.wind_limit).range(0.1..=100.0));
            ui.label("云量上限 %");
            ui.add(egui::DragValue::new(&mut self.cloud_limit).range(1.0..=100.0));
        });
        if !self.status.is_empty() {
            ui.small(&self.status);
        }
        ui.separator();
        ui.heading("观测窗口");
        let mut changed = false;
        changed |= ui
            .horizontal(|ui| {
                ui.label("最早时间");
                ui.add(
                    egui::TextEdit::singleline(&mut self.schedule_settings.earliest_local)
                        .desired_width(190.0),
                )
                .changed()
            })
            .inner;
        changed |= ui
            .horizontal(|ui| {
                ui.label("最晚时间");
                ui.add(
                    egui::TextEdit::singleline(&mut self.schedule_settings.latest_local)
                        .desired_width(190.0),
                )
                .changed()
            })
            .inner;
        ui.small("格式：YYYY-MM-DD HH:MM:SS，也接受 RFC 3339。未加时区时按本机时区解释。");
        egui::Grid::new("scheduler-constraints")
            .num_columns(2)
            .spacing([10.0, 5.0])
            .show(ui, |ui| {
                ui.label("目标最低高度 °");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.schedule_settings.minimum_target_altitude)
                            .range(-90.0..=90.0),
                    )
                    .changed();
                ui.end_row();
                ui.label("太阳最高高度 °");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.schedule_settings.maximum_sun_altitude)
                            .range(-90.0..=90.0),
                    )
                    .changed();
                ui.end_row();
                ui.label("月球最高高度 °");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut self.schedule_settings.maximum_moon_altitude)
                            .range(-90.0..=90.0),
                    )
                    .changed();
                ui.end_row();
                ui.label("距子午线最少分钟");
                changed |= ui
                    .add(
                        egui::DragValue::new(
                            &mut self.schedule_settings.minimum_minutes_to_meridian_flip,
                        )
                        .range(0.0..=1_440.0),
                    )
                    .changed();
                ui.end_row();
                ui.label("当前目标高度 °");
                let response = ui.add(
                    egui::DragValue::new(&mut self.sample.target_altitude).range(-90.0..=90.0),
                );
                changed |= response.changed();
                ui.end_row();
                ui.label("当前太阳高度 °");
                let response =
                    ui.add(egui::DragValue::new(&mut self.sample.sun_altitude).range(-90.0..=90.0));
                changed |= response.changed();
                ui.end_row();
                ui.label("当前月亮高度 °");
                let response = ui
                    .add(egui::DragValue::new(&mut self.sample.moon_altitude).range(-90.0..=90.0));
                changed |= response.changed();
                ui.end_row();
                ui.label("距子午线分钟");
                let response = ui.add(
                    egui::DragValue::new(&mut self.sample.minutes_to_meridian_flip)
                        .range(0.0..=1_440.0),
                );
                changed |= response.changed();
                ui.end_row();
            });
        ui.horizontal(|ui| {
            changed |= ui
                .checkbox(
                    &mut self.schedule_settings.use_mount_altitude,
                    "从已连接赤道仪读取目标高度",
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.schedule_settings.require_manual_confirmation,
                    "条件满足后需人工确认",
                )
                .changed();
        });
        if changed {
            self.settings_dirty = true;
            if self.schedule_active {
                self.sync_constraints();
            }
        }
        ui.horizontal(|ui| {
            if self.schedule_active {
                if ui.button("取消观测计划").clicked() {
                    self.schedule_active = false;
                    self.schedule_confirmed = false;
                    self.status = "观测计划已取消".to_owned();
                }
            } else if ui
                .add_enabled(!self.automation_busy, egui::Button::new("按条件计划启动"))
                .clicked()
            {
                match self.schedule_settings.constraints() {
                    Ok(constraints) => {
                        self.constraints = constraints;
                        self.schedule_active = true;
                        self.schedule_confirmed = false;
                        self.status = "观测计划已启用，正在评估条件".to_owned();
                    }
                    Err(error) => self.status = error,
                }
            }
        });
        if let Some(evaluation) = &self.last_evaluation {
            let color = match evaluation.decision {
                ScheduleDecision::Ready => Color32::LIGHT_GREEN,
                ScheduleDecision::Waiting | ScheduleDecision::NeedsConfirmation => {
                    Color32::LIGHT_YELLOW
                }
                ScheduleDecision::Blocked | ScheduleDecision::Expired => Color32::LIGHT_RED,
            };
            ui.colored_label(
                color,
                format!("{:?}：{}", evaluation.decision, evaluation.reason),
            );
            if self.schedule_active
                && evaluation.decision == ScheduleDecision::NeedsConfirmation
                && ui.button("确认条件满足并启动").clicked()
            {
                self.schedule_confirmed = true;
                self.sample.manually_confirmed = true;
                self.start_requested = true;
            }
        }
    }

    fn sync_constraints(&mut self) {
        if let Ok(constraints) = self.schedule_settings.constraints() {
            self.constraints = constraints;
        }
    }
}
