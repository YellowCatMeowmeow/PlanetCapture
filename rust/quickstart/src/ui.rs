use crate::capture_api::{
    ApiResponse, AutomationAction, AutomationCatalog, action_field_values, catalog,
    launch_planetcapture, run_action, start_additional_program, wait_catalog, wait_job,
};
use crate::config::{
    CaptureActionStep, QuickStartConfig, SoftwarePath, StepDescriptor, default_profile_library,
};
use crate::model::{ProcessingJob, RunOutcome, RunSettings, ScanResult};
use crate::profile::{ProcessingProfile, record_processing_profile, verify_profile};
use crate::runner::{ProcessingLock, ProcessingRunner};
use crate::scanner::{
    is_processing_job_complete, processing_inputs_valid, read_json, save_json_atomic,
    scan_capture_root,
};
use chrono::{Local, Utc};
use eframe::egui;
use egui::{Color32, FontData, FontDefinitions, FontFamily};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Capture,
    Processing,
    Settings,
}

enum ScanEvent {
    Finished(ScanResult),
}

enum QueueEvent {
    Log(String),
    Started(String, usize, usize),
    Finished(String, RunOutcome),
    Stopped,
}

enum CaptureEvent {
    Catalog(Result<AutomationCatalog, String>),
    Step(Option<usize>, String, String, &'static str),
    Finished(String),
    Error(String),
}

struct FrozenJob {
    id: String,
    job: ProcessingJob,
    settings: RunSettings,
}

pub struct QuickStartApp {
    config_path: PathBuf,
    config: QuickStartConfig,
    tab: Tab,
    profiles: Vec<ProcessingProfile>,
    jobs: Vec<ProcessingJob>,
    target_filter: String,
    selected_job: Option<usize>,
    scan_rx: Option<mpsc::Receiver<ScanEvent>>,
    scan_busy: bool,
    queue_rx: Option<mpsc::Receiver<QueueEvent>>,
    queue_busy: bool,
    queue_cancel: Arc<AtomicBool>,
    queue_pause_after_current: Arc<AtomicBool>,
    queue_total: usize,
    queue_completed: usize,
    queue_status: String,
    capture_rx: Option<mpsc::Receiver<CaptureEvent>>,
    capture_busy: bool,
    capture_stop: Arc<AtomicBool>,
    capture_catalog: Option<AutomationCatalog>,
    capture_profiles: Vec<String>,
    selected_profile: String,
    selected_action: Option<usize>,
    selected_step: Option<usize>,
    capture_status: String,
    solar_safety_confirmed: bool,
    profile_dialog: bool,
    profile_stage: usize,
    profile_name: String,
    profile_source: String,
    date_dialog: bool,
    date_stack_profile: String,
    date_transit_profile: String,
    logs: VecDeque<String>,
}

impl QuickStartApp {
    pub fn new(config_path: PathBuf) -> Self {
        let mut config = QuickStartConfig::load(&config_path);
        if config.token.is_empty() {
            config.token = Uuid::new_v4().simple().to_string();
        }
        let profiles = load_profiles(&config_path, &config);
        let mut app = Self {
            config_path: config_path.clone(),
            config,
            tab: Tab::Capture,
            profiles,
            jobs: Vec::new(),
            target_filter: String::new(),
            selected_job: None,
            scan_rx: None,
            scan_busy: false,
            queue_rx: None,
            queue_busy: false,
            queue_cancel: Arc::new(AtomicBool::new(false)),
            queue_pause_after_current: Arc::new(AtomicBool::new(false)),
            queue_total: 0,
            queue_completed: 0,
            queue_status: "尚未处理".to_owned(),
            capture_rx: None,
            capture_busy: false,
            capture_stop: Arc::new(AtomicBool::new(false)),
            capture_catalog: None,
            capture_profiles: Vec::new(),
            selected_profile: String::new(),
            selected_action: None,
            selected_step: None,
            capture_status: "尚未连接 PlanetCapture".to_owned(),
            solar_safety_confirmed: false,
            profile_dialog: false,
            profile_stage: 0,
            profile_name: String::new(),
            profile_source: String::new(),
            date_dialog: false,
            date_stack_profile: String::new(),
            date_transit_profile: String::new(),
            logs: VecDeque::new(),
        };
        app.selected_profile = app.config.profile.clone();
        app.restore_queue();
        app.append_log("已载入 QuickStart 配置");
        app
    }

    fn poll_events(&mut self, context: &egui::Context) {
        let mut scan_done = false;
        if let Some(receiver) = &self.scan_rx {
            match receiver.try_recv() {
                Ok(ScanEvent::Finished(result)) => {
                    scan_done = true;
                    self.scan_busy = false;
                    if !result.error.is_empty() {
                        self.append_log(format!("扫描失败：{}", result.error));
                    } else {
                        self.jobs = result.jobs;
                        self.selected_job = None;
                        self.apply_saved_date_parameters();
                        self.sort_jobs();
                        self.append_log(format!(
                            "视频 {} 份；已有叠加 {} 份、凌日 {} 份；待处理日期批次 {} 项",
                            result.sources,
                            result.stacked,
                            result.transit_done,
                            self.jobs.len()
                        ));
                        self.persist_queue();
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    scan_done = true;
                    self.scan_busy = false;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if scan_done {
            self.scan_rx = None;
        }

        let mut queue_done = false;
        let mut queue_events = Vec::new();
        if let Some(receiver) = &self.queue_rx {
            loop {
                match receiver.try_recv() {
                    Ok(event) => queue_events.push(event),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        queue_done = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        for event in queue_events {
            match event {
                QueueEvent::Log(line) => self.append_log(line),
                QueueEvent::Started(id, current, total) => {
                    self.queue_total = total;
                    if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
                        job.state = "running".to_owned();
                        job.message.clear();
                    }
                    self.queue_status = format!("处理中 {current} / {total}");
                }
                QueueEvent::Finished(id, outcome) => {
                    self.queue_completed += 1;
                    if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
                        job.state = if outcome.ok {
                            "completed".to_owned()
                        } else {
                            "failed".to_owned()
                        };
                        job.message = outcome.message.clone();
                        job.result = outcome.result.to_string_lossy().into_owned();
                    }
                    self.append_log(outcome.message);
                    self.persist_queue();
                }
                QueueEvent::Stopped => queue_done = true,
            }
        }
        if queue_done {
            self.queue_busy = false;
            self.queue_rx = None;
            self.queue_status = format!(
                "已暂停或完成：本轮完成 {} / {}",
                self.queue_completed, self.queue_total
            );
            self.persist_queue();
        }

        let mut capture_done = false;
        let mut capture_events = Vec::new();
        if let Some(receiver) = &self.capture_rx {
            loop {
                match receiver.try_recv() {
                    Ok(event) => capture_events.push(event),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        capture_done = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        for event in capture_events {
            match event {
                CaptureEvent::Catalog(result) => match result {
                    Ok(catalog) => self.load_catalog(catalog),
                    Err(error) => {
                        self.capture_status = error.clone();
                        self.append_log(error);
                    }
                },
                CaptureEvent::Step(row, label, message, phase) => {
                    self.capture_status = format!("{label} · {message}");
                    self.append_log(self.capture_status.clone());
                    if let Some(index) = row
                        && let Some(step) = self.config.steps.get_mut(index)
                    {
                        step.status = phase.to_owned();
                    }
                }
                CaptureEvent::Finished(message) => {
                    self.capture_status = message.clone();
                    self.append_log(message);
                    capture_done = true;
                }
                CaptureEvent::Error(error) => {
                    self.capture_status = error.clone();
                    self.append_log(error);
                    capture_done = true;
                }
            }
        }
        if capture_done {
            self.capture_busy = false;
            self.capture_rx = None;
        }

        if self.scan_busy || self.queue_busy || self.capture_busy {
            context.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn capture_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("拍摄区");
        ui.horizontal(|ui| {
            ui.label("设备预设");
            ui.add_enabled(
                !self.capture_busy,
                egui::TextEdit::singleline(&mut self.selected_profile).desired_width(260.0),
            );
            if ui
                .add_enabled(!self.capture_busy, egui::Button::new("读取动作目录"))
                .clicked()
            {
                self.reload_catalog();
            }
            ui.checkbox(&mut self.config.auto_connect, "启动流程时连接所选设备预设");
        });
        ui.checkbox(
            &mut self.solar_safety_confirmed,
            "本次太阳指向前，已确认太阳滤镜、光路及周围人员安全",
        );
        let status_color =
            if self.capture_status.contains("失败") || self.capture_status.contains("错误") {
                Color32::LIGHT_RED
            } else {
                Color32::LIGHT_GREEN
            };
        ui.colored_label(status_color, &self.capture_status);
        ui.separator();

        ui.horizontal(|ui| {
            let actions = self
                .capture_catalog
                .as_ref()
                .map_or(&[][..], |catalog| catalog.actions.as_slice());
            let selected_label = self
                .selected_action
                .and_then(|index| actions.get(index))
                .map_or("选择动作", |action| action.label.as_str());
            egui::ComboBox::from_id_salt("quickstart-actions")
                .selected_text(selected_label)
                .width(420.0)
                .show_ui(ui, |ui| {
                    for (index, action) in actions.iter().enumerate() {
                        ui.selectable_value(&mut self.selected_action, Some(index), &action.label);
                    }
                });
            if ui
                .add_enabled(!self.capture_busy, egui::Button::new("添加动作"))
                .clicked()
                && let Some(index) = self.selected_action
                && let Some(action) = actions.get(index).cloned()
            {
                if !action.available {
                    self.append_log("该动作当前不可用，未添加".to_owned());
                } else {
                    let parameters = action_field_values(&action, None);
                    self.config.steps.push(CaptureActionStep {
                        descriptor: step_descriptor(&action),
                        parameters,
                        enabled: true,
                        status: String::new(),
                    });
                    self.selected_step = Some(self.config.steps.len() - 1);
                }
            }
        });

        egui::ScrollArea::vertical()
            .id_salt("quickstart-step-list")
            .max_height(280.0)
            .show(ui, |ui| {
                let mut remove = None;
                let mut move_up = None;
                let mut move_down = None;
                for index in 0..self.config.steps.len() {
                    let selected = self.selected_step == Some(index);
                    let step = &mut self.config.steps[index];
                    ui.horizontal(|ui| {
                        ui.add_enabled(
                            !self.capture_busy,
                            egui::Checkbox::new(&mut step.enabled, ""),
                        );
                        if ui
                            .selectable_label(
                                selected,
                                format!(
                                    "{}. {}\n{}",
                                    index + 1,
                                    step.descriptor.label,
                                    parameter_summary(&step.parameters, &step.descriptor.fields)
                                ),
                            )
                            .clicked()
                        {
                            self.selected_step = Some(index);
                        }
                        if !step.status.is_empty() {
                            ui.colored_label(
                                if step.status.contains("失败") {
                                    Color32::LIGHT_RED
                                } else {
                                    Color32::LIGHT_BLUE
                                },
                                &step.status,
                            );
                        }
                        if ui
                            .add_enabled(!self.capture_busy, egui::Button::new("上移"))
                            .clicked()
                        {
                            move_up = Some(index);
                        }
                        if ui
                            .add_enabled(!self.capture_busy, egui::Button::new("下移"))
                            .clicked()
                        {
                            move_down = Some(index);
                        }
                        if ui
                            .add_enabled(!self.capture_busy, egui::Button::new("移除"))
                            .clicked()
                        {
                            remove = Some(index);
                        }
                    });
                    ui.separator();
                }
                if let Some(index) = move_up
                    && index > 0
                {
                    self.config.steps.swap(index, index - 1);
                    self.selected_step = Some(index - 1);
                }
                if let Some(index) = move_down
                    && index + 1 < self.config.steps.len()
                {
                    self.config.steps.swap(index, index + 1);
                    self.selected_step = Some(index + 1);
                }
                if let Some(index) = remove {
                    self.config.steps.remove(index);
                    self.selected_step = None;
                }
            });

        if let Some(index) = self.selected_step
            && let Some(step) = self.config.steps.get_mut(index)
        {
            ui.separator();
            ui.strong("动作参数");
            edit_step_parameters(
                ui,
                &step.descriptor.fields,
                &mut step.parameters,
                !self.capture_busy,
            );
        }

        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.capture_busy,
                    egui::Button::new("启动拍摄流程").min_size(egui::vec2(150.0, 34.0)),
                )
                .clicked()
            {
                self.start_capture_flow();
            }
            if ui
                .add_enabled(self.capture_busy, egui::Button::new("停止后续步骤"))
                .clicked()
            {
                self.capture_stop.store(true, Ordering::Release);
                self.capture_status = "当前动作继续完成，随后停止".to_owned();
            }
        });
    }

    fn processing_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("处理区");
        ui.horizontal(|ui| {
            ui.label("拍摄主文件夹");
            let mut capture_root = self.config.capture_root.to_string_lossy().into_owned();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut capture_root)
                        .hint_text("D:\\AstroCaptures")
                        .desired_width(430.0),
                )
                .changed()
            {
                self.config.capture_root = PathBuf::from(capture_root);
            }
            if ui.button("浏览").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_directory(if self.config.capture_root.exists() {
                        &self.config.capture_root
                    } else {
                        Path::new(".")
                    })
                    .pick_folder()
            {
                self.config.capture_root = path;
                self.restore_queue();
            }
            if ui
                .add_enabled(
                    !self.scan_busy && !self.queue_busy,
                    egui::Button::new("扫描日期文件夹"),
                )
                .clicked()
            {
                self.start_scan();
            }
        });
        ui.horizontal(|ui| {
            ui.label("凌日结果子目录");
            ui.add(
                egui::TextEdit::singleline(&mut self.config.transit_subfolder).desired_width(80.0),
            );
            ui.label("太阳名称");
            ui.add(egui::TextEdit::singleline(&mut self.config.solar_names).desired_width(260.0));
            ui.label("排序");
            egui::ComboBox::from_id_salt("quickstart-sort")
                .selected_text(["天体 / 日期", "凌日优先", "叠加优先"][self.config.order.min(2)])
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.config.order, 0, "天体 / 日期");
                    ui.selectable_value(&mut self.config.order, 1, "凌日优先");
                    ui.selectable_value(&mut self.config.order, 2, "叠加优先");
                });
            if ui.button("应用排序").clicked() {
                self.sort_jobs();
                self.persist_queue();
            }
        });
        ui.horizontal(|ui| {
            let selected_target = if self.target_filter.is_empty() {
                "全部天体".to_owned()
            } else {
                self.target_filter.clone()
            };
            egui::ComboBox::from_id_salt("quickstart-target-filter")
                .selected_text(selected_target)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(self.target_filter.is_empty(), "全部天体")
                        .clicked()
                    {
                        self.target_filter.clear();
                    }
                    for target in self.targets() {
                        if ui
                            .selectable_label(self.target_filter == target, &target)
                            .clicked()
                        {
                            self.target_filter = target;
                        }
                    }
                });
            if ui.button("参数库 / 记录参数").clicked() {
                self.profile_dialog = true;
            }
            if ui
                .add_enabled(
                    self.selected_job.is_some(),
                    egui::Button::new("设置本日期参数"),
                )
                .clicked()
            {
                self.open_date_dialog();
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("quickstart-jobs")
            .max_height(360.0)
            .show(ui, |ui| {
                egui::Grid::new("quickstart-job-grid")
                    .num_columns(7)
                    .striped(true)
                    .min_col_width(80.0)
                    .show(ui, |ui| {
                        ui.strong("执行");
                        ui.strong("天体");
                        ui.strong("日期文件夹");
                        ui.strong("阶段");
                        ui.strong("参数");
                        ui.strong("状态");
                        ui.strong("输入");
                        ui.end_row();
                        let now = Utc::now();
                        let _ = now;
                        for index in 0..self.jobs.len() {
                            if !self.job_visible(index) {
                                continue;
                            }
                            let should_select = {
                                let job = &mut self.jobs[index];
                                let response = ui.add_enabled(
                                    !self.queue_busy,
                                    egui::Checkbox::new(&mut job.enabled, ""),
                                );
                                if response.clicked() {
                                    self.selected_job = Some(index);
                                }
                                self.selected_job == Some(index)
                            };
                            if ui
                                .selectable_label(should_select, self.jobs[index].target.clone())
                                .clicked()
                            {
                                self.selected_job = Some(index);
                            }
                            ui.label(self.jobs[index].source.file_name().map_or_else(
                                || self.jobs[index].source.display().to_string(),
                                |name| name.to_string_lossy().into_owned(),
                            ));
                            ui.label(self.jobs[index].stage.label());
                            ui.label(self.profile_name(&self.jobs[index].profile_id));
                            ui.label(format!(
                                "{} · {}",
                                state_label(&self.jobs[index].state),
                                self.jobs[index].message
                            ));
                            ui.label(self.jobs[index].inputs.len().to_string());
                            ui.end_row();
                        }
                    });
            });
        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.queue_busy && !self.scan_busy,
                    egui::Button::new("开始 / 继续处理").min_size(egui::vec2(140.0, 34.0)),
                )
                .clicked()
            {
                self.start_queue();
            }
            ui.add_enabled_ui(self.queue_busy, |ui| {
                let mut pause_after = self.queue_pause_after_current.load(Ordering::Acquire);
                if ui.checkbox(&mut pause_after, "本项完成后暂停").changed() {
                    self.queue_pause_after_current
                        .store(pause_after, Ordering::Release);
                }
                if ui.button("取消当前任务").clicked() {
                    self.queue_cancel.store(true, Ordering::Release);
                }
            });
            ui.label(&self.queue_status);
        });
        if self.queue_busy && self.queue_total > 0 {
            ui.add(
                egui::ProgressBar::new(self.queue_completed as f32 / self.queue_total as f32)
                    .show_percentage(),
            );
        }
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("软件路径与参数");
        ui.horizontal(|ui| {
            ui.add_sized([180.0, 20.0], egui::Label::new("软件"));
            ui.add_sized([520.0, 20.0], egui::Label::new("路径"));
            ui.label("随拍摄流程启动");
        });
        for index in 0..self.config.software.len() {
            let software = &mut self.config.software[index];
            ui.horizontal(|ui| {
                ui.add_sized([180.0, 24.0], egui::Label::new(&software.name));
                let mut path = software.path.to_string_lossy().into_owned();
                if ui
                    .add_sized([520.0, 24.0], egui::TextEdit::singleline(&mut path))
                    .changed()
                {
                    software.path = PathBuf::from(path);
                }
                ui.add_sized(
                    [130.0, 24.0],
                    egui::Checkbox::new(&mut software.capture, "启动"),
                );
                if ui.button("浏览").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("可执行程序", &["exe"])
                        .set_directory(
                            software
                                .path
                                .parent()
                                .filter(|path| path.is_dir())
                                .unwrap_or_else(|| Path::new(".")),
                        )
                        .pick_file()
                {
                    software.path = path;
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button("添加附加软件").clicked() {
                let serial = self.config.software.len();
                self.config.software.push(SoftwarePath {
                    key: format!("extra-{serial}"),
                    name: format!("附加软件 {serial}"),
                    path: PathBuf::new(),
                    capture: true,
                });
            }
            ui.label(format!(
                "本机控制令牌：{}…",
                &self.config.token[..self.config.token.len().min(12)]
            ));
        });
        ui.separator();
        path_setting(
            ui,
            "AS4 太阳预设",
            &mut self.config.solar_preset,
            &["as3", "as4"],
        );
        path_setting(
            ui,
            "AS4 月球预设",
            &mut self.config.moon_preset,
            &["as3", "as4"],
        );
        path_setting(
            ui,
            "AS4 行星预设",
            &mut self.config.planet_preset,
            &["as3", "as4"],
        );
        path_setting(
            ui,
            "凌日检测参数",
            &mut self.config.transit_config,
            &["json"],
        );
        ui.horizontal(|ui| {
            ui.label("PlanetCapture 本机端口");
            ui.add(egui::DragValue::new(&mut self.config.port).range(1024..=u16::MAX));
            ui.label("单项处理超时");
            ui.add(egui::DragValue::new(&mut self.config.timeout_minutes).range(1..=10_080));
            ui.label("分钟");
        });
        if ui.button("保存全部设置").clicked() {
            self.save_config();
            self.append_log(format!("设置已保存：{}", self.config_path.display()));
        }
    }

    fn profile_dialog(&mut self, context: &egui::Context) {
        if !self.profile_dialog {
            return;
        }
        let mut open = self.profile_dialog;
        egui::Window::new("参数库 · 记录已保存的软件设置")
            .open(&mut open)
            .default_width(780.0)
            .show(context, |ui| {
                ui.horizontal(|ui| {
                    ui.label("处理软件");
                    egui::ComboBox::from_id_salt("quickstart-profile-stage")
                        .selected_text(if self.profile_stage == 0 {
                            "AutoStakkert! 4"
                        } else {
                            "太阳凌日检测器"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.profile_stage, 0, "AutoStakkert! 4");
                            ui.selectable_value(&mut self.profile_stage, 1, "太阳凌日检测器");
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("参数名称");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.profile_name)
                            .hint_text("例如：太阳 Ha 叠加 25%")
                            .desired_width(360.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("已保存的参数文件");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.profile_source)
                            .desired_width(480.0),
                    );
                    if ui.button("浏览").clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter(
                                if self.profile_stage == 0 {
                                    "AS4 会话"
                                } else {
                                    "JSON 参数"
                                },
                                if self.profile_stage == 0 {
                                    &["as3", "as4"]
                                } else {
                                    &["json"]
                                },
                            )
                            .pick_file()
                    {
                        self.profile_source = path.to_string_lossy().into_owned();
                    }
                });
                if ui.button("记录为新预设").clicked() {
                    let stage = if self.profile_stage == 0 {
                        crate::ProcessingStage::Stack
                    } else {
                        crate::ProcessingStage::Transit
                    };
                    match record_processing_profile(
                        stage,
                        &self.profile_name,
                        Path::new(&self.profile_source),
                        &default_profile_library(&self.config_path),
                    ) {
                        Ok(profile) => {
                            self.append_log(format!("已记录参数快照：{}", profile.name));
                            self.profiles.push(profile);
                            self.profile_name.clear();
                            self.save_profiles();
                        }
                        Err(error) => self.append_log(format!("记录失败：{error}")),
                    }
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("quickstart-profile-list")
                    .max_height(300.0)
                    .show(ui, |ui| {
                        let mut remove = None;
                        for (index, profile) in self.profiles.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(profile.stage.label());
                                ui.strong(&profile.name);
                                ui.label(&profile.saved_utc);
                                ui.small(profile.path.display().to_string());
                                if ui.button("删除").clicked() {
                                    remove = Some(index);
                                }
                            });
                        }
                        if let Some(index) = remove {
                            self.profiles.remove(index);
                            self.save_profiles();
                        }
                    });
                ui.small(
                    "记录的是软件已经保存的文件。AS4 使用 Save Session 生成的完整 .as3；凌日软件使用 .sun_transit_settings.json。",
                );
            });
        self.profile_dialog = open;
    }

    fn date_dialog(&mut self, context: &egui::Context) {
        if !self.date_dialog {
            return;
        }
        let mut open = self.date_dialog;
        egui::Window::new("设置日期参数")
            .open(&mut open)
            .default_width(620.0)
            .show(context, |ui| {
                let Some(index) = self.selected_job else {
                    ui.label("请先选择一个日期文件夹");
                    return;
                };
                let Some(job) = self.jobs.get(index) else {
                    ui.label("所选任务已不存在");
                    return;
                };
                ui.label(format!("{} · {}", job.target, job.source.display()));
                profile_combo(
                    ui,
                    "AS4 叠加参数",
                    "quickstart-stack-profile",
                    &self.profiles,
                    crate::ProcessingStage::Stack,
                    &mut self.date_stack_profile,
                );
                profile_combo(
                    ui,
                    "凌日检测参数",
                    "quickstart-transit-profile",
                    &self.profiles,
                    crate::ProcessingStage::Transit,
                    &mut self.date_transit_profile,
                );
                if ui.button("应用到本日期").clicked()
                    && let Some(selected) = self.jobs.get(index).cloned()
                {
                    for job in &mut self.jobs {
                        if job.source == selected.source && job.target == selected.target {
                            job.profile_id = if job.stage == crate::ProcessingStage::Stack {
                                self.date_stack_profile.clone()
                            } else {
                                self.date_transit_profile.clone()
                            };
                        }
                    }
                    self.persist_queue();
                    self.append_log(format!("已保存日期参数：{}", selected.source.display()));
                    self.date_dialog = false;
                }
            });
        self.date_dialog = open;
    }

    fn reload_catalog(&mut self) {
        if self.capture_busy {
            return;
        }
        self.capture_busy = true;
        self.capture_status = "正在读取动作目录".to_owned();
        let (sender, receiver) = mpsc::channel();
        self.capture_rx = Some(receiver);
        let port = self.config.port;
        let token = self.config.token.clone();
        std::thread::Builder::new()
            .name("quickstart-catalog".to_owned())
            .spawn(move || {
                let _ = sender.send(CaptureEvent::Catalog(catalog(port, &token)));
            })
            .ok();
    }

    fn load_catalog(&mut self, catalog: AutomationCatalog) {
        self.capture_profiles = catalog.profiles.clone();
        if self.selected_profile.is_empty() {
            self.selected_profile = catalog.selected_profile.clone();
        }
        self.config.profile = self.selected_profile.clone();
        self.selected_action = catalog
            .actions
            .iter()
            .position(|action| action.available)
            .or((!catalog.actions.is_empty()).then_some(0));
        self.capture_status = format!(
            "已读取 {} 个动作、{} 个设备预设",
            catalog.actions.len(),
            catalog.profiles.len()
        );
        self.capture_catalog = Some(catalog);
    }

    fn start_capture_flow(&mut self) {
        if self.capture_busy {
            return;
        }
        let mut queue = Vec::new();
        if self.config.auto_connect {
            if self.selected_profile.trim().is_empty() {
                self.append_log("请先读取并选择设备预设".to_owned());
                return;
            }
            queue.push((
                "连接设备预设".to_owned(),
                "profile/connect".to_owned(),
                json!({"profile": self.selected_profile}),
                None,
            ));
        }
        for (index, step) in self.config.steps.iter().enumerate() {
            if !step.enabled {
                continue;
            }
            let mut parameters = step.parameters.clone();
            if step.descriptor.id == "sun/slew" {
                if !self.solar_safety_confirmed {
                    self.append_log("请先勾选本次太阳光路安全确认".to_owned());
                    return;
                }
                if let Some(object) = parameters.as_object_mut() {
                    object.insert("solarSafetyConfirmed".to_owned(), Value::Bool(true));
                }
            }
            queue.push((
                step.descriptor.label.clone(),
                step.descriptor.id.clone(),
                parameters,
                Some(index),
            ));
        }
        if queue.is_empty() {
            self.append_log("请选择设备自动连接或添加拍摄动作".to_owned());
            return;
        }
        self.save_config();
        self.capture_busy = true;
        self.capture_stop.store(false, Ordering::Release);
        self.capture_status = "正在启动 PlanetCapture".to_owned();
        let (sender, receiver) = mpsc::channel();
        self.capture_rx = Some(receiver);
        let port = self.config.port;
        let token = self.config.token.clone();
        let executable = self
            .config
            .executable("planetcapture")
            .map(Path::to_path_buf);
        let additional: Vec<PathBuf> = self
            .config
            .software
            .iter()
            .filter(|software| {
                software.capture
                    && !matches!(software.key.as_str(), "planetcapture" | "as4" | "transit")
            })
            .map(|software| software.path.clone())
            .collect();
        let stop = Arc::clone(&self.capture_stop);
        std::thread::Builder::new()
            .name("quickstart-capture-flow".to_owned())
            .spawn(move || {
                let first = catalog(port, &token);
                let ready = match first {
                    Ok(catalog) => {
                        let _ = sender.send(CaptureEvent::Catalog(Ok(catalog)));
                        true
                    }
                    Err(error) => {
                        if error.contains("Start PlanetCapture") {
                            let _ = sender.send(CaptureEvent::Error(format!(
                                "端口已有程序但无法自动控制。请关闭旧 PlanetCapture，或修改本机端口。\n{error}"
                            )));
                            false
                        } else if let Some(executable) = executable {
                            match launch_planetcapture(&executable, port, &token) {
                                Ok(()) => match wait_catalog(
                                    port,
                                    &token,
                                    60,
                                    Duration::from_secs(1),
                                ) {
                                    Ok(catalog) => {
                                        let _ = sender.send(CaptureEvent::Catalog(Ok(catalog)));
                                        true
                                    }
                                    Err(error) => {
                                        let _ = sender.send(CaptureEvent::Error(error));
                                        false
                                    }
                                },
                                Err(error) => {
                                    let _ = sender.send(CaptureEvent::Error(error));
                                    false
                                }
                            }
                        } else {
                            let _ = sender.send(CaptureEvent::Error(error));
                            false
                        }
                    }
                };
                if !ready {
                    return;
                }
                if let Some(path) = additional.iter().find(|path| !path.is_file()) {
                    let _ = sender.send(CaptureEvent::Error(format!(
                        "附加软件不存在：{}",
                        path.display()
                    )));
                    return;
                }
                for path in additional {
                    if let Err(error) = start_additional_program(&path) {
                        let _ = sender.send(CaptureEvent::Error(error));
                        return;
                    }
                }
                for (label, action, parameters, row) in queue {
                    if stop.load(Ordering::Acquire) {
                        let _ = sender.send(CaptureEvent::Finished(
                            "已停止后续步骤".to_owned(),
                        ));
                        return;
                    }
                    if let Some(row) = row {
                        let _ = sender.send(CaptureEvent::Step(
                            Some(row),
                            label.clone(),
                            "执行中".to_owned(),
                            "执行中",
                        ));
                    }
                    let response = match run_action(port, &token, &action, &parameters) {
                        Ok(response) if response.ok => response,
                        Ok(response) => {
                            let _ = sender.send(CaptureEvent::Error(format!(
                                "流程暂停：{}",
                                response_message(&response)
                            )));
                            return;
                        }
                        Err(error) => {
                            let _ = sender.send(CaptureEvent::Error(format!(
                                "流程暂停：{error}"
                            )));
                            return;
                        }
                    };
                    let Some(job_id) = response
                        .payload
                        .get("job")
                        .and_then(|job| job.get("id"))
                        .and_then(Value::as_str)
                    else {
                        let _ = sender.send(CaptureEvent::Error(
                            "PlanetCapture 未返回自动化任务编号".to_owned(),
                        ));
                        return;
                    };
                    if let Err(error) =
                        wait_job(port, &token, job_id, Duration::from_secs(86_400))
                    {
                        let _ = sender.send(CaptureEvent::Error(format!(
                            "流程暂停：{error}"
                        )));
                        return;
                    }
                    let _ = sender.send(CaptureEvent::Step(
                        row,
                        label,
                        "已完成".to_owned(),
                        "已完成",
                    ));
                }
                let _ = sender.send(CaptureEvent::Finished("拍摄流程全部完成".to_owned()));
            })
            .ok();
    }

    fn start_scan(&mut self) {
        if !self.config.capture_root.is_dir() {
            self.append_log("请选择存在的拍摄主文件夹".to_owned());
            return;
        }
        let root = self.config.capture_root.clone();
        let subfolder = self.config.transit_subfolder.clone();
        let solar_names = self
            .config
            .solar_names
            .split([',', '，'])
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        self.scan_busy = true;
        self.queue_status = "正在扫描天体、日期文件夹和已有处理记录".to_owned();
        let (sender, receiver) = mpsc::channel();
        self.scan_rx = Some(receiver);
        std::thread::Builder::new()
            .name("quickstart-scan".to_owned())
            .spawn(move || {
                let result = scan_capture_root(&root, &subfolder, &solar_names);
                let _ = sender.send(ScanEvent::Finished(result));
            })
            .ok();
    }

    fn start_queue(&mut self) {
        if self.queue_busy || self.scan_busy {
            return;
        }
        if self.config.capture_root.as_os_str().is_empty() || !self.config.capture_root.is_dir() {
            self.append_log("请先扫描当前拍摄主文件夹".to_owned());
            return;
        }
        let selected: Vec<ProcessingJob> = self
            .jobs
            .iter()
            .filter(|job| job.enabled && self.job_visible_by_job(job) && job.state != "completed")
            .cloned()
            .collect();
        if selected.is_empty() {
            self.append_log("没有勾选待处理任务".to_owned());
            return;
        }
        let lock = match ProcessingLock::acquire(&self.config.capture_root) {
            Ok(lock) => lock,
            Err(error) => {
                self.append_log(error);
                return;
            }
        };
        let frozen = match self.freeze_jobs(&selected) {
            Ok(frozen) => frozen,
            Err(error) => {
                self.append_log(error);
                return;
            }
        };
        self.save_config();
        self.queue_busy = true;
        self.queue_cancel.store(false, Ordering::Release);
        self.queue_pause_after_current
            .store(false, Ordering::Release);
        self.queue_total = frozen.len();
        self.queue_completed = 0;
        self.queue_status = format!("准备处理 {} 个日期批次", frozen.len());
        let (sender, receiver) = mpsc::channel();
        self.queue_rx = Some(receiver);
        let root = self.config.capture_root.clone();
        let cancel = Arc::clone(&self.queue_cancel);
        let pause = Arc::clone(&self.queue_pause_after_current);
        std::thread::Builder::new()
            .name("quickstart-queue".to_owned())
            .spawn(move || {
                let _lock = lock;
                let total = frozen.len();
                for (current, item) in frozen.into_iter().enumerate() {
                    if cancel.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = sender.send(QueueEvent::Started(item.id.clone(), current + 1, total));
                    let outcome = ProcessingRunner::run(
                        &root,
                        &item.job,
                        &item.settings,
                        Arc::clone(&cancel),
                        &mut |line| {
                            let _ = sender.send(QueueEvent::Log(line));
                        },
                    );
                    let should_pause = !outcome.ok || pause.load(Ordering::Acquire);
                    let _ = sender.send(QueueEvent::Finished(item.id, outcome));
                    if should_pause {
                        break;
                    }
                }
                let _ = sender.send(QueueEvent::Stopped);
            })
            .ok();
    }

    fn freeze_jobs(&self, jobs: &[ProcessingJob]) -> Result<Vec<FrozenJob>, String> {
        let run_directory = self
            .config
            .capture_root
            .join(".quickstart")
            .join("parameter-runs")
            .join(Uuid::new_v4().simple().to_string());
        fs::create_dir_all(&run_directory)
            .map_err(|error| format!("无法建立参数冻结目录：{error}"))?;
        let mut result = Vec::with_capacity(jobs.len());
        for job in jobs {
            let mut settings = RunSettings {
                as4: self
                    .config
                    .executable("as4")
                    .map(Path::to_path_buf)
                    .unwrap_or_default(),
                transit: self
                    .config
                    .executable("transit")
                    .map(Path::to_path_buf)
                    .unwrap_or_default(),
                solar_preset: self.config.solar_preset.clone(),
                moon_preset: self.config.moon_preset.clone(),
                planet_preset: self.config.planet_preset.clone(),
                transit_config: self.config.transit_config.clone(),
                timeout_minutes: self.config.timeout_minutes,
                as4_explicit_preset: false,
            };
            if !job.profile_id.is_empty() {
                let profile = self
                    .profiles
                    .iter()
                    .find(|profile| profile.id == job.profile_id)
                    .ok_or_else(|| {
                        format!("日期参数预设缺失，请重新记录并选择：{}", job.profile_id)
                    })?;
                verify_profile(profile, job.stage)?;
                let extension = if job.stage == crate::ProcessingStage::Stack {
                    "as3"
                } else {
                    "json"
                };
                let frozen = run_directory.join(format!("{}.{}", job.id, extension));
                fs::copy(&profile.path, &frozen)
                    .map_err(|error| format!("无法保存本轮日期参数快照：{error}"))?;
                if job.stage == crate::ProcessingStage::Transit {
                    settings.transit_config = frozen;
                } else {
                    match job.object_kind {
                        crate::ObjectKind::Solar => settings.solar_preset = frozen,
                        crate::ObjectKind::Lunar => settings.moon_preset = frozen,
                        crate::ObjectKind::Planet => settings.planet_preset = frozen,
                    }
                    settings.as4_explicit_preset = true;
                }
            }
            result.push(FrozenJob {
                id: job.id.clone(),
                job: job.clone(),
                settings,
            });
        }
        Ok(result)
    }

    fn open_date_dialog(&mut self) {
        let Some(job) = self.selected_job.and_then(|index| self.jobs.get(index)) else {
            return;
        };
        let source = job.source.clone();
        let target = job.target.clone();
        self.date_stack_profile = self
            .jobs
            .iter()
            .find(|job| {
                job.source == source
                    && job.target == target
                    && job.stage == crate::ProcessingStage::Stack
            })
            .map_or_else(String::new, |job| job.profile_id.clone());
        self.date_transit_profile = self
            .jobs
            .iter()
            .find(|job| {
                job.source == source
                    && job.target == target
                    && job.stage == crate::ProcessingStage::Transit
            })
            .map_or_else(String::new, |job| job.profile_id.clone());
        self.date_dialog = true;
    }

    fn sort_jobs(&mut self) {
        let order = self.config.order;
        self.jobs.sort_by(|left, right| {
            if order != 0 && left.stage != right.stage {
                return if order == 1 {
                    stage_rank(right.stage).cmp(&stage_rank(left.stage))
                } else {
                    stage_rank(left.stage).cmp(&stage_rank(right.stage))
                };
            }
            left.source
                .to_string_lossy()
                .to_lowercase()
                .cmp(&right.source.to_string_lossy().to_lowercase())
                .then_with(|| stage_rank(left.stage).cmp(&stage_rank(right.stage)))
        });
    }

    fn targets(&self) -> Vec<String> {
        let mut targets: Vec<String> = self.jobs.iter().map(|job| job.target.clone()).collect();
        targets.sort();
        targets.dedup();
        targets
    }

    fn job_visible(&self, index: usize) -> bool {
        self.jobs
            .get(index)
            .is_some_and(|job| self.target_filter.is_empty() || job.target == self.target_filter)
    }

    fn job_visible_by_job(&self, job: &ProcessingJob) -> bool {
        self.target_filter.is_empty() || job.target == self.target_filter
    }

    fn profile_name(&self, id: &str) -> String {
        if id.is_empty() {
            "默认参数".to_owned()
        } else {
            self.profiles
                .iter()
                .find(|profile| profile.id == id)
                .map_or_else(|| "预设已丢失".to_owned(), |profile| profile.name.clone())
        }
    }

    fn restore_queue(&mut self) {
        if !self.config.capture_root.is_dir() {
            return;
        }
        let queue = read_json(
            &self
                .config
                .capture_root
                .join(".quickstart")
                .join("queue.json"),
        );
        let Some(entries) = queue.get("jobs").and_then(Value::as_array) else {
            return;
        };
        self.jobs.clear();
        for entry in entries {
            let Ok(mut job) = serde_json::from_value::<ProcessingJob>(entry.clone()) else {
                continue;
            };
            if job.inputs.is_empty()
                || !processing_inputs_valid(&self.config.capture_root, &job)
                || is_processing_job_complete(&self.config.capture_root, &job)
            {
                continue;
            }
            if job.state == "running" {
                job.state = "pending".to_owned();
                job.message = "上次运行中断，等待重试".to_owned();
            }
            self.jobs.push(job);
        }
        self.apply_saved_date_parameters();
        if !self.jobs.is_empty() {
            self.queue_status = format!(
                "已恢复上次日期批次 {} 项，可继续处理或重新扫描",
                self.jobs.len()
            );
        }
    }

    fn apply_saved_date_parameters(&mut self) {
        let assignments = read_json(
            &self
                .config
                .capture_root
                .join(".quickstart")
                .join("date-parameters.json"),
        );
        let Some(assignments) = assignments.as_object() else {
            return;
        };
        for job in &mut self.jobs {
            if let Some(profile) = assignments.get(&job.id).and_then(Value::as_str)
                && !profile.is_empty()
            {
                job.profile_id = profile.to_owned();
            }
        }
    }

    fn persist_queue(&mut self) {
        if self.config.capture_root.as_os_str().is_empty() {
            return;
        }
        let directory = self.config.capture_root.join(".quickstart");
        let queue = json!({
            "jobs": self.jobs,
            "savedUtc": Utc::now().to_rfc3339()
        });
        let mut assignments = serde_json::Map::new();
        for job in &self.jobs {
            assignments.insert(job.id.clone(), Value::String(job.profile_id.clone()));
        }
        if let Err(error) = save_json_atomic(&directory.join("queue.json"), &queue) {
            self.append_log(format!("队列保存失败：{error}"));
        }
        if let Err(error) = save_json_atomic(
            &directory.join("date-parameters.json"),
            &Value::Object(assignments),
        ) {
            self.append_log(format!("日期参数保存失败：{error}"));
        }
    }

    fn save_profiles(&mut self) {
        self.config.processing_profiles = self
            .profiles
            .iter()
            .filter_map(|profile| serde_json::to_value(profile).ok())
            .collect();
        self.save_config();
        let index = json!({"profiles": self.config.processing_profiles});
        if let Err(error) = save_json_atomic(
            &default_profile_library(&self.config_path).join("index.json"),
            &index,
        ) {
            self.append_log(format!("参数库保存失败：{error}"));
        }
    }

    fn save_config(&mut self) {
        self.config.profile = self.selected_profile.clone();
        let value = match serde_json::to_value(&self.config) {
            Ok(value) => value,
            Err(error) => {
                self.append_log(format!("配置序列化失败：{error}"));
                return;
            }
        };
        if let Err(error) = save_json_atomic(&self.config_path, &value) {
            self.append_log(format!("配置保存失败：{error}"));
        }
    }

    fn append_log(&mut self, line: impl Into<String>) {
        let line = line.into();
        if line.is_empty() {
            return;
        }
        let line = format!("{}  {line}", Local::now().format("%H:%M:%S"));
        self.logs.push_back(line.clone());
        while self.logs.len() > 1500 {
            self.logs.pop_front();
        }
        let directory = self
            .config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("logs");
        let _ = fs::create_dir_all(&directory);
        let path = directory.join(format!("{}.log", Local::now().format("%Y-%m-%d")));
        if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
            use std::io::Write;
            let _ = writeln!(file, "{line}");
        }
    }
}

impl eframe::App for QuickStartApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_events(ui.ctx());
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.heading("PlanetCapture · 观测工作台");
                ui.small("QuickStart 1.1 Rust");
            });
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Capture, "拍摄区");
                ui.selectable_value(&mut self.tab, Tab::Processing, "处理区");
                ui.selectable_value(&mut self.tab, Tab::Settings, "软件路径与参数");
            });
            ui.separator();
            match self.tab {
                Tab::Capture => self.capture_tab(ui),
                Tab::Processing => self.processing_tab(ui),
                Tab::Settings => self.settings_tab(ui),
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong("运行日志");
                if ui.button("清空").clicked() {
                    self.logs.clear();
                }
            });
            egui::ScrollArea::vertical()
                .id_salt("quickstart-log-scroll")
                .max_height(150.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.logs {
                        ui.monospace(line);
                    }
                });
        });
        self.profile_dialog(ui.ctx());
        self.date_dialog(ui.ctx());
    }
}

pub fn configure_fonts(context: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
    ];
    let Some((path, bytes)) = candidates
        .iter()
        .find_map(|path| fs::read(path).ok().map(|bytes| (*path, bytes)))
    else {
        return;
    };
    let mut definitions = FontDefinitions::default();
    definitions.font_data.insert(
        "quickstart-cjk".to_owned(),
        Arc::new(FontData::from_owned(bytes)),
    );
    definitions
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "quickstart-cjk".to_owned());
    definitions
        .families
        .entry(FontFamily::Monospace)
        .or_default();
    let _ = path;
    context.set_fonts(definitions);
}

fn load_profiles(config_path: &Path, config: &QuickStartConfig) -> Vec<ProcessingProfile> {
    let mut profiles = HashMap::new();
    for value in &config.processing_profiles {
        if let Ok(profile) = serde_json::from_value::<ProcessingProfile>(value.clone()) {
            profiles.insert(profile.id.clone(), profile);
        }
    }
    let index = read_json(&default_profile_library(config_path).join("index.json"));
    if let Some(values) = index.get("profiles").and_then(Value::as_array) {
        for value in values {
            if let Ok(profile) = serde_json::from_value::<ProcessingProfile>(value.clone()) {
                profiles.insert(profile.id.clone(), profile);
            }
        }
    }
    let mut result: Vec<_> = profiles.into_values().collect();
    result.sort_by(|left, right| {
        left.saved_utc
            .cmp(&right.saved_utc)
            .then_with(|| left.name.cmp(&right.name))
    });
    result
}

fn path_setting(ui: &mut egui::Ui, label: &str, value: &mut PathBuf, _extensions: &[&str]) {
    ui.horizontal(|ui| {
        ui.add_sized([180.0, 24.0], egui::Label::new(label));
        let mut text = value.to_string_lossy().into_owned();
        if ui
            .add_sized([520.0, 24.0], egui::TextEdit::singleline(&mut text))
            .changed()
        {
            *value = PathBuf::from(text);
        }
        if ui.button("浏览").clicked()
            && let Some(path) = rfd::FileDialog::new().pick_file()
        {
            *value = path;
        }
    });
}

fn profile_combo(
    ui: &mut egui::Ui,
    label: &str,
    id: &str,
    profiles: &[ProcessingProfile],
    stage: crate::ProcessingStage,
    selected: &mut String,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        let text = profiles
            .iter()
            .find(|profile| profile.id == *selected)
            .map_or("默认参数（设置页）", |profile| {
                profile.name.as_str()
            });
        egui::ComboBox::from_id_salt(id)
            .selected_text(text)
            .show_ui(ui, |ui| {
                ui.selectable_value(selected, String::new(), "默认参数（设置页）");
                for profile in profiles.iter().filter(|profile| profile.stage == stage) {
                    ui.selectable_value(selected, profile.id.clone(), &profile.name);
                }
            });
    });
}

fn edit_step_parameters(
    ui: &mut egui::Ui,
    fields: &[Value],
    parameters: &mut Value,
    enabled: bool,
) {
    if !parameters.is_object() {
        *parameters = Value::Object(Default::default());
    }
    let Some(values) = parameters.as_object_mut() else {
        return;
    };
    for field in fields {
        let Some(definition) = field.as_object() else {
            continue;
        };
        let Some(name) = definition.get("name").and_then(Value::as_str) else {
            continue;
        };
        let label = definition
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(name);
        let field_type = definition
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("text");
        ui.horizontal(|ui| {
            ui.label(label);
            let value = values
                .entry(name.to_owned())
                .or_insert_with(|| definition.get("value").cloned().unwrap_or(Value::Null));
            match field_type {
                "number" => {
                    let minimum = definition
                        .get("minimum")
                        .and_then(Value::as_f64)
                        .unwrap_or(f64::MIN);
                    let maximum = definition
                        .get("maximum")
                        .and_then(Value::as_f64)
                        .unwrap_or(f64::MAX);
                    let decimals = definition
                        .get("decimals")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        .min(6) as usize;
                    let mut number = value.as_f64().unwrap_or_default();
                    if ui
                        .add_enabled(
                            enabled,
                            egui::DragValue::new(&mut number)
                                .range(minimum..=maximum)
                                .speed(10_f64.powi(-(decimals as i32)))
                                .max_decimals(decimals),
                        )
                        .changed()
                    {
                        *value = json!(number);
                    }
                }
                "choice" => {
                    let options = definition
                        .get("options")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut index = value.as_u64().unwrap_or(0) as usize;
                    let text = options.get(index).and_then(Value::as_str).unwrap_or("选择");
                    egui::ComboBox::from_id_salt(("quickstart-step-field", name))
                        .selected_text(text)
                        .show_ui(ui, |ui| {
                            for (option_index, option) in options.iter().enumerate() {
                                ui.add_enabled_ui(enabled, |ui| {
                                    ui.selectable_value(
                                        &mut index,
                                        option_index,
                                        option.as_str().unwrap_or_default(),
                                    );
                                });
                            }
                        });
                    if value.as_u64() != Some(index as u64) {
                        *value = json!(index);
                    }
                }
                "bool" => {
                    let mut checked = value.as_bool().unwrap_or(false);
                    if ui
                        .add_enabled(enabled, egui::Checkbox::new(&mut checked, ""))
                        .changed()
                    {
                        *value = Value::Bool(checked);
                    }
                }
                _ => {
                    let mut text = value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string());
                    if ui
                        .add_enabled(
                            enabled,
                            egui::TextEdit::multiline(&mut text)
                                .desired_rows(2)
                                .desired_width(520.0),
                        )
                        .changed()
                    {
                        *value = Value::String(text);
                    }
                }
            }
        });
    }
}

fn parameter_summary(parameters: &Value, fields: &[Value]) -> String {
    let mut parts = Vec::new();
    for field in fields {
        let Some(definition) = field.as_object() else {
            continue;
        };
        let Some(name) = definition.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(value) = parameters.get(name) else {
            continue;
        };
        let label = definition
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(name);
        let value = if let Some(options) = definition.get("options").and_then(Value::as_array) {
            options
                .get(value.as_u64().unwrap_or(0) as usize)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        } else if let Some(boolean) = value.as_bool() {
            if boolean { "开" } else { "关" }.to_owned()
        } else if let Some(text) = value.as_str() {
            text.to_owned()
        } else {
            value.to_string()
        };
        parts.push(format!("{label}={value}"));
    }
    parts.join("；")
}

fn step_descriptor(action: &AutomationAction) -> StepDescriptor {
    StepDescriptor {
        id: action.id.clone(),
        label: action.label.clone(),
        available: action.available,
        fields: action.fields.clone(),
    }
}

fn response_message(response: &ApiResponse) -> String {
    if !response.error.is_empty() {
        response.error.clone()
    } else if !response.message.is_empty() {
        response.message.clone()
    } else {
        "PlanetCapture 请求失败".to_owned()
    }
}

fn state_label(state: &str) -> &str {
    match state {
        "completed" => "已完成",
        "running" => "处理中",
        "failed" => "失败",
        _ => "待处理",
    }
}

const fn stage_rank(stage: crate::ProcessingStage) -> u8 {
    match stage {
        crate::ProcessingStage::Stack => 0,
        crate::ProcessingStage::Transit => 1,
    }
}
