use std::collections::HashMap;

use eframe::egui;
use egui::Color32;
use planetcapture_core::{Phd2Event, Phd2Result, Phd2Snapshot, Phd2Worker, SettlePhase};
use serde_json::{Value, json};

pub struct GuidingWorkspace {
    port: u16,
    worker: Option<Phd2Worker>,
    connected: bool,
    status: String,
    snapshot: Phd2Snapshot,
    next_request_id: u64,
    pending: HashMap<u64, String>,
    dither_amount: f64,
    settle_pixels: f64,
    settle_seconds: f64,
    settle_timeout: f64,
    lock_x: f64,
    lock_y: f64,
    generic_method: String,
    generic_parameters: String,
}

impl GuidingWorkspace {
    pub fn new() -> Self {
        Self {
            port: 4400,
            worker: None,
            connected: false,
            status: String::new(),
            snapshot: Phd2Snapshot::default(),
            next_request_id: 0,
            pending: HashMap::new(),
            dither_amount: 1.5,
            settle_pixels: 1.5,
            settle_seconds: 8.0,
            settle_timeout: 40.0,
            lock_x: 0.0,
            lock_y: 0.0,
            generic_method: "get_app_state".to_owned(),
            generic_parameters: "{}".to_owned(),
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll_events();
        ui.heading("PHD2 导星");
        ui.horizontal(|ui| {
            ui.label("端口");
            ui.add_enabled(
                !self.connected,
                egui::DragValue::new(&mut self.port).range(1..=u16::MAX),
            );
            if self.connected {
                if ui.button("断开 PHD2").clicked() {
                    self.request_disconnect();
                }
            } else if ui.button("连接 PHD2").clicked() {
                self.connect();
            }
            if ui.button("强制关闭").clicked() {
                self.close_worker();
                self.status = "PHD2 会话已关闭".to_owned();
            }
        });
        if !self.status.is_empty() {
            let color = if self.status.contains("失败") || self.status.contains("错误") {
                Color32::LIGHT_RED
            } else {
                Color32::LIGHT_GREEN
            };
            ui.colored_label(color, &self.status);
        }
        ui.separator();
        self.state_ui(ui);
        ui.separator();
        self.commands_ui(ui);
        ui.separator();
        self.lock_ui(ui);
        ui.separator();
        self.generic_ui(ui);
    }

    pub fn snapshot(&self) -> &Phd2Snapshot {
        &self.snapshot
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn dither(&mut self, amount: f64) {
        self.dither_amount = amount.clamp(0.1, 100.0);
        self.request(
            "dither",
            json!({
                "amount": self.dither_amount,
                "raOnly": false,
                "settle": {
                    "pixels": self.settle_pixels,
                    "time": self.settle_seconds,
                    "timeout": self.settle_timeout,
                },
            }),
        );
    }

    pub fn stop_guiding(&mut self) {
        if self.connected {
            self.request("stop_capture", json!({}));
        }
    }

    fn state_ui(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("状态");
            let (label, color) = state_display(&self.snapshot);
            ui.colored_label(color, label);
        });
        egui::Grid::new("phd2-state-grid")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                ui.label("最后事件");
                ui.monospace(if self.snapshot.last_event.is_empty() {
                    "无"
                } else {
                    &self.snapshot.last_event
                });
                ui.end_row();
                ui.label("导星帧");
                ui.monospace(self.snapshot.guide_steps.to_string());
                ui.end_row();
                ui.label("锁定位置");
                ui.monospace(
                    self.snapshot
                        .lock_position
                        .map_or_else(|| "无".to_owned(), |(x, y)| format!("{x:.2}, {y:.2}")),
                );
                ui.end_row();
                ui.label("稳定状态");
                ui.monospace(settle_text(&self.snapshot));
                ui.end_row();
                if !self.snapshot.last_error.is_empty() {
                    ui.label("错误");
                    ui.colored_label(Color32::LIGHT_RED, &self.snapshot.last_error);
                    ui.end_row();
                }
            });
    }

    fn commands_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (label, method) in [
                ("循环曝光", "loop"),
                ("停止曝光", "stop_capture"),
                ("暂停", "set_paused"),
                ("继续", "set_paused"),
            ] {
                if ui
                    .add_enabled(self.connected, egui::Button::new(label))
                    .clicked()
                {
                    let parameters = if method == "set_paused" {
                        json!({
                            "paused": label == "暂停",
                            "full": false,
                        })
                    } else {
                        json!({})
                    };
                    self.request(method, parameters);
                }
            }
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.connected, egui::Button::new("开始导星"))
                .clicked()
            {
                self.request(
                    "guide",
                    json!({
                        "settle": {
                            "pixels": self.settle_pixels,
                            "time": self.settle_seconds,
                            "timeout": self.settle_timeout,
                        },
                        "recalibrate": false,
                    }),
                );
            }
            ui.label("抖动 px");
            ui.add(
                egui::DragValue::new(&mut self.dither_amount)
                    .range(0.1..=50.0)
                    .speed(0.1),
            );
            if ui
                .add_enabled(self.connected, egui::Button::new("抖动"))
                .clicked()
            {
                self.request(
                    "dither",
                    json!({
                        "amount": self.dither_amount,
                        "raOnly": false,
                        "settle": {
                            "pixels": self.settle_pixels,
                            "time": self.settle_seconds,
                            "timeout": self.settle_timeout,
                        },
                    }),
                );
            }
        });
        ui.horizontal(|ui| {
            ui.label("稳像阈值");
            ui.add(egui::DragValue::new(&mut self.settle_pixels).range(0.1..=20.0));
            ui.label("稳定秒数");
            ui.add(egui::DragValue::new(&mut self.settle_seconds).range(0.1..=60.0));
            ui.label("超时");
            ui.add(egui::DragValue::new(&mut self.settle_timeout).range(1.0..=300.0));
        });
    }

    fn lock_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("锁定 X/Y");
            ui.add(egui::DragValue::new(&mut self.lock_x).speed(0.1));
            ui.add(egui::DragValue::new(&mut self.lock_y).speed(0.1));
            if ui
                .add_enabled(self.connected, egui::Button::new("设置锁定位置"))
                .clicked()
            {
                self.request(
                    "set_lock_position",
                    json!({
                        "X": self.lock_x,
                        "Y": self.lock_y,
                        "is_locked": true,
                    }),
                );
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("解锁"))
                .clicked()
            {
                self.request(
                    "set_lock_position",
                    json!({
                        "is_locked": false,
                    }),
                );
            }
        });
    }

    fn generic_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("通用 PHD2 JSON-RPC")
            .default_open(false)
            .show(ui, |ui| {
                ui.label("方法");
                ui.text_edit_singleline(&mut self.generic_method);
                ui.label("参数 JSON");
                ui.text_edit_multiline(&mut self.generic_parameters);
                if ui
                    .add_enabled(self.connected, egui::Button::new("发送"))
                    .clicked()
                {
                    match serde_json::from_str::<Value>(&self.generic_parameters) {
                        Ok(parameters) => {
                            self.request(&self.generic_method.clone(), parameters);
                        }
                        Err(error) => self.status = format!("参数 JSON 无效：{error}"),
                    }
                }
            });
    }

    fn connect(&mut self) {
        match Phd2Worker::spawn(self.port) {
            Ok(worker) => {
                self.worker = Some(worker);
                self.connected = false;
                self.status = format!("正在连接 PHD2 127.0.0.1:{}", self.port);
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn request_disconnect(&mut self) {
        let request_id = self.next_request_id();
        let Some(worker) = &self.worker else {
            return;
        };
        match worker.set_connected(request_id, false) {
            Ok(()) => {
                self.pending.insert(request_id, "断开 PHD2".to_owned());
                self.status = "正在断开 PHD2".to_owned();
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn request(&mut self, method: &str, parameters: Value) {
        let request_id = self.next_request_id();
        let Some(worker) = &self.worker else {
            self.status = "PHD2 尚未连接".to_owned();
            return;
        };
        match worker.request(request_id, method, parameters) {
            Ok(()) => {
                self.pending.insert(request_id, method.to_owned());
                self.status = format!("已发送 PHD2 命令 {method}");
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn next_request_id(&mut self) -> u64 {
        self.next_request_id = self.next_request_id.wrapping_add(1);
        self.next_request_id
    }

    fn poll_events(&mut self) {
        while let Some(event) = self.worker.as_ref().and_then(Phd2Worker::try_recv) {
            match event {
                Phd2Event::Opened(result) => match result {
                    Ok(snapshot) => {
                        self.connected = true;
                        self.snapshot = snapshot;
                        self.status = "PHD2 协议握手完成".to_owned();
                    }
                    Err(error) => {
                        self.status = error.to_string();
                        self.close_worker();
                    }
                },
                Phd2Event::State(snapshot) => self.snapshot = snapshot,
                Phd2Event::Response { request_id, result } => {
                    self.apply_response(request_id, result);
                }
                Phd2Event::Closed(error) => {
                    self.connected = false;
                    self.status = error.to_string();
                    self.close_worker();
                }
            }
        }
    }

    fn apply_response(&mut self, request_id: u64, result: Phd2Result) {
        let method = self.pending.remove(&request_id).unwrap_or_default();
        match result {
            Ok(value) => {
                self.status = if value.is_null() {
                    format!("PHD2 {method} 完成")
                } else {
                    format!("PHD2 {method} 返回：{value}")
                };
                if method == "断开 PHD2" {
                    self.connected = false;
                    self.close_worker();
                }
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn close_worker(&mut self) {
        self.worker = None;
        self.connected = false;
        self.pending.clear();
    }
}

fn state_display(snapshot: &Phd2Snapshot) -> (&str, Color32) {
    if snapshot.settle_phase == SettlePhase::Pending {
        return ("稳定中", Color32::LIGHT_YELLOW);
    }
    match snapshot.app_state.as_str() {
        "Guiding" => ("导星中", Color32::LIGHT_GREEN),
        "LostLock" => ("丢星", Color32::LIGHT_RED),
        "Calibrating" => ("校准中", Color32::LIGHT_YELLOW),
        "Looping" => ("循环曝光", Color32::LIGHT_BLUE),
        "Selected" => ("已选星", Color32::LIGHT_BLUE),
        "Paused" => ("已暂停", Color32::LIGHT_YELLOW),
        "Stopped" => ("已停止", Color32::GRAY),
        _ => (snapshot.app_state.as_str(), Color32::GRAY),
    }
}

fn settle_text(snapshot: &Phd2Snapshot) -> String {
    match snapshot.settle_phase {
        SettlePhase::Idle => "未运行".to_owned(),
        SettlePhase::Pending => format!(
            "{:.2} px · {:.1}/{:.1} 秒 · {}",
            snapshot.settle_distance,
            snapshot.settle_elapsed_seconds,
            snapshot.settle_required_seconds,
            if snapshot.settle_star_locked {
                "已锁星"
            } else {
                "未锁星"
            }
        ),
        SettlePhase::Succeeded => format!(
            "完成 · {} 帧，丢失 {} 帧",
            snapshot.settle_total_frames, snapshot.settle_dropped_frames
        ),
        SettlePhase::Failed => format!("失败：{}", snapshot.last_error),
    }
}
