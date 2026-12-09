use chrono::Utc;
use eframe::egui;
use egui::Color32;
use planetcapture_core::{
    AscomDeviceType, CameraCapabilities, ComValue, FitsSequenceMetadata, FitsSequenceWriter, Frame,
    FrameDescriptor, MountTarget, PixelFormat, PlateSolveRequest, PlateSolveResult,
    PlateSolverKind, build_plate_solver_process, find_mount_target, mount_target_catalog,
    parse_astap_result,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use crate::ascom_devices::AscomDeviceWorkspace;

pub struct TargetPlannerWorkspace {
    coordinates_of_date: bool,
    selected_id: String,
    targets: Vec<MountTarget>,
    solar_safety_confirmed: bool,
    custom_ra_hours: f64,
    custom_dec_degrees: f64,
    astap_path: String,
    catalog_directory: String,
    focal_length_millimeters: f64,
    search_radius_degrees: f64,
    blind_solve: bool,
    solve_receiver: Option<Receiver<Result<PlateSolveResult, String>>>,
    plate_solution: Option<PlateSolveResult>,
    solve_status: String,
    search_query: String,
    resolve_receiver: Option<Receiver<Result<MountTarget, String>>>,
    satellite_receiver: Option<Receiver<Result<Vec<MountTarget>, String>>>,
    satellites: Vec<MountTarget>,
    satellite_primary_id: String,
    resolve_status: String,
    status: String,
}

impl Default for TargetPlannerWorkspace {
    fn default() -> Self {
        let targets = mount_target_catalog(Utc::now(), false);
        let selected_id = targets
            .first()
            .map_or_else(String::new, |target| target.id.clone());
        Self {
            coordinates_of_date: false,
            selected_id,
            targets,
            solar_safety_confirmed: false,
            custom_ra_hours: 0.0,
            custom_dec_degrees: 0.0,
            astap_path: default_astap_path()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
            catalog_directory: String::new(),
            focal_length_millimeters: 2_000.0,
            search_radius_degrees: 30.0,
            blind_solve: false,
            solve_receiver: None,
            plate_solution: None,
            solve_status: "尚未解析".to_owned(),
            search_query: String::new(),
            resolve_receiver: None,
            satellite_receiver: None,
            satellites: Vec::new(),
            satellite_primary_id: String::new(),
            resolve_status: "可在线解析太阳系天体或 CDS Sesame 恒星/深空名称".to_owned(),
            status: "选择目标后可发送赤道仪异步指向".to_owned(),
        }
    }
}

impl TargetPlannerWorkspace {
    pub fn plate_solution(&self) -> Option<&PlateSolveResult> {
        self.plate_solution.as_ref()
    }

    pub fn selected_target(&self) -> Option<MountTarget> {
        self.targets
            .iter()
            .find(|target| target.id == self.selected_id)
            .cloned()
    }

    pub fn satellites(&self) -> &[MountTarget] {
        &self.satellites
    }

    pub fn set_optics(&mut self, focal_length_millimeters: f64, _aperture_millimeters: f64) {
        if focal_length_millimeters.is_finite() && focal_length_millimeters > 0.0 {
            self.focal_length_millimeters = focal_length_millimeters;
        }
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        ascom: &mut AscomDeviceWorkspace,
        frame: Option<Arc<Frame>>,
        capabilities: Option<&CameraCapabilities>,
    ) {
        self.poll_solve();
        self.poll_resolve();
        self.poll_satellites();
        ui.heading("目标与指向");
        egui::Grid::new("target-planner-controls")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label("目标");
                egui::ComboBox::from_id_salt("mount-target")
                    .width(280.0)
                    .selected_text(
                        self.targets
                            .iter()
                            .find(|target| target.id == self.selected_id)
                            .map_or("未选择", |target| target.display_name.as_str()),
                    )
                    .show_ui(ui, |ui| {
                        for target in &self.targets {
                            ui.selectable_value(
                                &mut self.selected_id,
                                target.id.clone(),
                                format!("{} · {}", target.display_name, target.id),
                            );
                        }
                    });
                ui.end_row();
                ui.label("坐标历元");
                ui.checkbox(&mut self.coordinates_of_date, "使用当日坐标");
                ui.end_row();
                ui.label("自定义 RA / Dec");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.custom_ra_hours)
                            .range(0.0..=23.999_999)
                            .speed(0.000_1),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.custom_dec_degrees)
                            .range(-90.0..=90.0)
                            .speed(0.000_1),
                    );
                });
                ui.end_row();
            });
        let satellite_primary_id = self
            .targets
            .iter()
            .find(|target| target.id == self.selected_id)
            .and_then(satellite_primary_for_target)
            .unwrap_or_default();
        if satellite_primary_id != self.satellite_primary_id {
            self.satellite_primary_id = satellite_primary_id;
            let primary_id = self.satellite_primary_id.clone();
            self.start_satellite_resolution(&primary_id);
        }
        if let Some(target) = self
            .targets
            .iter()
            .find(|target| target.id == self.selected_id)
        {
            ui.group(|ui| {
                ui.label(format!("RA {:.6} h", target.right_ascension_hours));
                ui.label(format!("Dec {:+.6}°", target.declination_degrees));
                if target.solar_warning {
                    ui.colored_label(
                        Color32::LIGHT_YELLOW,
                        "太阳目标，指向与跟踪前必须确认光路安全。",
                    );
                    ui.checkbox(&mut self.solar_safety_confirmed, "已确认太阳滤镜与光路安全");
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button("刷新当前坐标").clicked() {
                self.targets = mount_target_catalog(Utc::now(), self.coordinates_of_date);
                self.status = "目标坐标已按当前 UTC 刷新".to_owned();
            }
            if ui.button("复制坐标").clicked()
                && let Some(target) = self
                    .targets
                    .iter()
                    .find(|target| target.id == self.selected_id)
            {
                ui.ctx().copy_text(format!(
                    "{} RA={:.8} Dec={:.8}",
                    target.id, target.right_ascension_hours, target.declination_degrees
                ));
            }
            if ui.button("指向所选目标").clicked() {
                self.slew(ascom, false);
            }
            if ui.button("指向自定义坐标").clicked() {
                self.slew(ascom, true);
            }
        });
        ui.horizontal(|ui| {
            ui.label("在线解析名称");
            ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text("例如 Jupiter、M31、NGC 7000")
                    .desired_width(260.0),
            );
            if ui
                .add_enabled(
                    self.resolve_receiver.is_none() && !self.search_query.trim().is_empty(),
                    egui::Button::new("解析并加入目标"),
                )
                .clicked()
            {
                self.resolve_online();
            }
            if self.resolve_receiver.is_some() {
                ui.spinner();
            }
        });
        ui.small(&self.resolve_status);
        let color = if self.status.contains("失败") {
            Color32::LIGHT_RED
        } else {
            Color32::LIGHT_GREEN
        };
        ui.colored_label(color, &self.status);
        ui.separator();
        egui::Grid::new("target-catalog-table")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                ui.monospace("ID");
                ui.monospace("目标");
                ui.monospace("RA h");
                ui.monospace("Dec °");
                ui.end_row();
                for target in &self.targets {
                    ui.monospace(&target.id);
                    ui.label(&target.display_name);
                    ui.monospace(format!("{:.6}", target.right_ascension_hours));
                    ui.monospace(format!("{:+.6}", target.declination_degrees));
                    ui.end_row();
                }
            });
        ui.small(format!(
            "后续解析可使用当前目标作为 RA/Dec 提示。查询目标示例：{}",
            self.selected_id
        ));
        ui.separator();
        ui.heading("ASTAP 图像解析");
        egui::Grid::new("plate-solver-settings")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("ASTAP 命令行");
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.astap_path);
                    if ui.button("浏览…").clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("可执行文件", &["exe"])
                            .pick_file()
                    {
                        self.astap_path = path.display().to_string();
                    }
                });
                ui.end_row();
                ui.label("星库目录");
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.catalog_directory);
                    if ui.button("选择…").clicked()
                        && let Some(path) = rfd::FileDialog::new().pick_folder()
                    {
                        self.catalog_directory = path.display().to_string();
                    }
                });
                ui.end_row();
                ui.label("焦距 mm");
                ui.add(
                    egui::DragValue::new(&mut self.focal_length_millimeters).range(1.0..=100_000.0),
                );
                ui.end_row();
                ui.label("搜索半径 °");
                ui.add(egui::DragValue::new(&mut self.search_radius_degrees).range(0.05..=180.0));
                ui.end_row();
                ui.label("解析模式");
                ui.checkbox(&mut self.blind_solve, "盲解（不用目标提示）");
                ui.end_row();
            });
        ui.horizontal(|ui| {
            let solving = self.solve_receiver.is_some();
            if ui
                .add_enabled(frame.is_some() && !solving, egui::Button::new("解析当前画面"))
                .clicked()
            {
                self.solve_current(frame.as_deref(), capabilities);
            }
            if solving {
                ui.spinner();
            }
            if ui.button("复制解析报告").clicked()
                && let Some(result) = &self.plate_solution
            {
                ui.ctx().copy_text(format!(
                    "success={} RA={:.8}h Dec={:.8} scale={:.4}\"/px rotation={:.4} mirrored={} stars={}",
                    result.success,
                    result.right_ascension_hours,
                    result.declination_degrees,
                    result.pixel_scale_arcseconds,
                    result.rotation_degrees,
                    result.mirrored,
                    result.matched_stars
                ));
            }
        });
        if let Some(result) = self.plate_solution.clone() {
            if result.success {
                ui.colored_label(
                    Color32::LIGHT_GREEN,
                    format!(
                        "RA {:.6} h · Dec {:+.6}° · {:.3} ″/px · 旋转 {:.2}° · {} 星 · {}",
                        result.right_ascension_hours,
                        result.declination_degrees,
                        result.pixel_scale_arcseconds,
                        result.rotation_degrees,
                        result.matched_stars,
                        if result.mirrored { "镜像" } else { "正像" }
                    ),
                );
                ui.horizontal(|ui| {
                    if ui.button("同步解析中心").clicked() {
                        self.invoke_mount(
                            ascom,
                            "SyncToCoordinates",
                            result.right_ascension_hours,
                            result.declination_degrees,
                        );
                    }
                    if ui.button("重新指向解析中心").clicked() {
                        self.invoke_mount(
                            ascom,
                            "SlewToCoordinatesAsync",
                            result.right_ascension_hours,
                            result.declination_degrees,
                        );
                    }
                });
            } else {
                ui.colored_label(Color32::LIGHT_RED, format!("解析失败：{}", result.error));
            }
        }
        ui.small(&self.solve_status);
    }

    pub fn target_for_sequence(&self, id: &str) -> Option<MountTarget> {
        find_mount_target(id, Utc::now(), self.coordinates_of_date)
    }

    fn slew(&mut self, ascom: &mut AscomDeviceWorkspace, custom: bool) {
        let (ra, dec, solar) = if custom {
            (self.custom_ra_hours, self.custom_dec_degrees, false)
        } else {
            let Some(target) = self
                .targets
                .iter()
                .find(|target| target.id == self.selected_id)
                .cloned()
            else {
                self.status = "目标不存在，请刷新列表".to_owned();
                return;
            };
            (
                target.right_ascension_hours,
                target.declination_degrees,
                target.solar_warning,
            )
        };
        if solar && !self.solar_safety_confirmed {
            self.status = "太阳指向未执行：请先确认光路安全".to_owned();
            return;
        }
        match ascom.invoke_on_device(
            AscomDeviceType::Telescope,
            "SlewToCoordinatesAsync",
            vec![ComValue::F64(ra), ComValue::F64(dec)],
        ) {
            Ok(()) => self.status = format!("已提交异步指向 RA={ra:.6} h Dec={dec:+.6}°"),
            Err(error) => self.status = format!("指向失败：{error}"),
        }
    }

    fn solve_current(&mut self, frame: Option<&Frame>, capabilities: Option<&CameraCapabilities>) {
        let Some(frame) = frame else {
            self.solve_status = "当前没有可解析画面".to_owned();
            return;
        };
        let executable = PathBuf::from(self.astap_path.trim());
        if !executable.is_file() {
            self.solve_status = "ASTAP 命令行路径不可用".to_owned();
            return;
        }
        let mono = match frame_to_mono8(frame) {
            Ok(mono) => mono,
            Err(error) => {
                self.solve_status = error;
                return;
            }
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis());
        let directory = std::env::temp_dir().join(format!(
            "planetcapture-solve-{stamp}-{}",
            std::process::id()
        ));
        if let Err(error) = std::fs::create_dir_all(&directory) {
            self.solve_status = format!("无法创建解析目录：{error}");
            return;
        }
        let base_path = directory.join("solve.fits");
        let descriptor = FrameDescriptor::mono8(frame.descriptor.width, frame.descriptor.height, 1);
        let mut writer = match FitsSequenceWriter::open(
            &base_path,
            descriptor.width,
            descriptor.height,
            PixelFormat::Mono8,
            FitsSequenceMetadata {
                observer: "PlanetCapture Rust".to_owned(),
                instrument: "plate solve snapshot".to_owned(),
                telescope: "current camera".to_owned(),
            },
        ) {
            Ok(writer) => writer,
            Err(error) => {
                self.solve_status = format!("无法创建解析 FITS：{error}");
                return;
            }
        };
        if let Err(error) = writer.append_frame(&mono, frame.descriptor.utc_received_at) {
            self.solve_status = format!("无法写入解析 FITS：{error}");
            return;
        }
        writer.close();
        let image_path = directory.join("solve_000001.fits");
        let hint = if self.blind_solve {
            None
        } else {
            self.targets
                .iter()
                .find(|target| target.id == self.selected_id)
                .cloned()
        };
        let pixel_size =
            capabilities.map_or(2.9, |capabilities| capabilities.pixel_size_micrometers);
        let pixel_scale =
            206.264_806_247_096_36 * pixel_size / self.focal_length_millimeters.max(1.0);
        let request = PlateSolveRequest {
            image_path: image_path.clone(),
            hint_right_ascension_hours: hint.as_ref().map(|target| target.right_ascension_hours),
            hint_declination_degrees: hint.as_ref().map(|target| target.declination_degrees),
            field_width_degrees: pixel_scale * f64::from(frame.descriptor.width) / 3_600.0,
            field_height_degrees: pixel_scale * f64::from(frame.descriptor.height) / 3_600.0,
            search_radius_degrees: self.search_radius_degrees,
            downsample: 0,
            maximum_stars: 500,
            blind: self.blind_solve,
            catalog_directory: PathBuf::from(self.catalog_directory.trim()),
        };
        let process =
            match build_plate_solver_process(PlateSolverKind::Astap, &executable, &request) {
                Ok(process) => process,
                Err(error) => {
                    self.solve_status = error;
                    return;
                }
            };
        let (sender, receiver) = channel();
        self.solve_receiver = Some(receiver);
        self.solve_status = "ASTAP 解析中".to_owned();
        std::thread::spawn(move || {
            let output = std::process::Command::new(&process.executable)
                .args(&process.arguments)
                .creation_flags_no_window()
                .output();
            let result = match output {
                Ok(output) => match std::fs::read_to_string(&process.result_path) {
                    Ok(text) => {
                        let parsed = parse_astap_result(&text);
                        if parsed.success {
                            Ok(parsed)
                        } else {
                            Err(format!(
                                "{}: {}\n{}",
                                parsed.error,
                                text,
                                String::from_utf8_lossy(&output.stderr)
                            ))
                        }
                    }
                    Err(error) => Err(format!(
                        "无法读取 ASTAP 结果 {}：{error}\nstdout={}\nstderr={}",
                        process.result_path.display(),
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    )),
                },
                Err(error) => Err(format!("无法启动 ASTAP：{error}")),
            };
            let _ = std::fs::remove_dir_all(directory);
            let _ = sender.send(result);
        });
    }

    fn poll_solve(&mut self) {
        let Some(receiver) = &self.solve_receiver else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(result)) => {
                self.solve_status = format!(
                    "ASTAP 解析完成：{} 星，{}",
                    result.matched_stars, result.method
                );
                self.plate_solution = Some(result);
                self.solve_receiver = None;
            }
            Ok(Err(error)) => {
                self.solve_status = error;
                self.solve_receiver = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.solve_status = "ASTAP 工作线程意外结束".to_owned();
                self.solve_receiver = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn resolve_online(&mut self) {
        if self.resolve_receiver.is_some() {
            return;
        }
        let query = self.search_query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        let (sender, receiver) = channel();
        self.resolve_receiver = Some(receiver);
        self.resolve_status = format!("正在在线解析 {query}…");
        std::thread::Builder::new()
            .name("planetcapture-target-resolver".to_owned())
            .spawn(move || {
                let _ = sender.send(resolve_target_name(&query));
            })
            .map_err(|error| error.to_string())
            .err()
            .into_iter()
            .for_each(|error| {
                self.resolve_receiver = None;
                self.resolve_status = format!("无法启动目标解析线程：{error}");
            });
    }

    fn poll_resolve(&mut self) {
        let Some(receiver) = &self.resolve_receiver else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(target)) => {
                self.resolve_status = format!(
                    "已解析 {}：RA {:.6} h，Dec {:+.6}°",
                    target.display_name, target.right_ascension_hours, target.declination_degrees
                );
                self.selected_id = target.id.clone();
                if let Some(existing) = self
                    .targets
                    .iter_mut()
                    .find(|existing| existing.id == target.id)
                {
                    *existing = target;
                } else {
                    self.targets.push(target);
                }
                self.resolve_receiver = None;
                self.satellite_primary_id = self
                    .targets
                    .iter()
                    .find(|target| target.id == self.selected_id)
                    .and_then(satellite_primary_for_target)
                    .unwrap_or_default();
                let primary_id = self.satellite_primary_id.clone();
                self.start_satellite_resolution(&primary_id);
            }
            Ok(Err(error)) => {
                self.resolve_status = format!("在线解析失败：{error}");
                self.resolve_receiver = None;
                self.satellites.clear();
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.resolve_status = "目标解析线程意外结束".to_owned();
                self.resolve_receiver = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn start_satellite_resolution(&mut self, primary_id: &str) {
        let specs = satellite_specs(primary_id);
        if specs.is_empty() {
            self.satellites.clear();
            self.satellite_receiver = None;
            return;
        }
        let (sender, receiver) = channel();
        self.satellite_receiver = Some(receiver);
        let specs = specs
            .iter()
            .map(|(command, name, magnitude)| {
                ((*command).to_owned(), (*name).to_owned(), *magnitude)
            })
            .collect::<Vec<_>>();
        std::thread::Builder::new()
            .name("planetcapture-planet-satellites".to_owned())
            .spawn(move || {
                let _ = sender.send(fetch_planet_satellites(&specs));
            })
            .map_err(|error| error.to_string())
            .err()
            .into_iter()
            .for_each(|error| {
                self.satellite_receiver = None;
                self.resolve_status = format!("无法启动行星卫星历表线程：{error}");
            });
    }

    fn poll_satellites(&mut self) {
        let Some(receiver) = &self.satellite_receiver else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(satellites)) => {
                self.satellites = satellites;
                self.satellite_receiver = None;
            }
            Ok(Err(error)) => {
                self.satellites.clear();
                self.resolve_status = format!("行星卫星历表读取失败：{error}");
                self.satellite_receiver = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.satellites.clear();
                self.satellite_receiver = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn invoke_mount(
        &mut self,
        ascom: &mut AscomDeviceWorkspace,
        method: &str,
        ra_hours: f64,
        dec_degrees: f64,
    ) {
        match ascom.invoke_on_device(
            AscomDeviceType::Telescope,
            method,
            vec![ComValue::F64(ra_hours), ComValue::F64(dec_degrees)],
        ) {
            Ok(()) => self.solve_status = format!("已提交 {method}"),
            Err(error) => self.solve_status = format!("{method} 失败：{error}"),
        }
    }
}

fn resolve_target_name(query: &str) -> Result<MountTarget, String> {
    if let Some((horizons_id, canonical, solar_warning)) = solar_system_target(query) {
        return resolve_horizons(query, horizons_id, canonical, solar_warning);
    }
    resolve_sesame(query)
}

fn solar_system_target(query: &str) -> Option<(&'static str, &'static str, bool)> {
    let normalized = query.trim().to_ascii_lowercase();
    let value = match normalized.as_str() {
        "sun" | "solar" | "太阳" => ("10", "太阳", true),
        "moon" | "luna" | "月球" | "月亮" => ("301", "月球", false),
        "mercury" | "水星" => ("199", "水星", false),
        "venus" | "金星" => ("299", "金星", false),
        "mars" | "火星" => ("499", "火星", false),
        "jupiter" | "木星" => ("599", "木星", false),
        "saturn" | "土星" => ("699", "土星", false),
        "uranus" | "天王星" => ("799", "天王星", false),
        "neptune" | "海王星" => ("899", "海王星", false),
        "pluto" | "冥王星" => ("999", "冥王星", false),
        _ => return None,
    };
    Some(value)
}

fn satellite_specs(primary_id: &str) -> &'static [(&'static str, &'static str, f64)] {
    match primary_id {
        "ONLINE-499" => &[("401", "火卫一", 11.3), ("402", "火卫二", 12.4)],
        "ONLINE-599" => &[
            ("501", "木卫一", 5.0),
            ("502", "木卫二", 5.3),
            ("503", "木卫三", 4.6),
            ("504", "木卫四", 5.7),
        ],
        "ONLINE-699" => &[
            ("601", "土卫一", 12.9),
            ("602", "土卫二", 11.7),
            ("603", "土卫三", 10.2),
            ("604", "土卫四", 10.4),
            ("605", "土卫五", 9.7),
            ("606", "土卫六", 8.4),
            ("608", "土卫八", 10.2),
        ],
        "ONLINE-799" => &[
            ("705", "天卫五", 16.6),
            ("701", "天卫一", 14.4),
            ("702", "天卫二", 15.3),
            ("703", "天卫三", 13.9),
            ("704", "天卫四", 14.1),
        ],
        "ONLINE-899" => &[("801", "海卫一", 13.5), ("802", "海卫二", 18.7)],
        _ => &[],
    }
}

fn satellite_primary_for_target(target: &MountTarget) -> Option<String> {
    let text = format!("{} {}", target.id, target.display_name).to_ascii_lowercase();
    let command = if text.contains("mars") || text.contains("火星") {
        "499"
    } else if text.contains("jupiter") || text.contains("木星") {
        "599"
    } else if text.contains("saturn") || text.contains("土星") {
        "699"
    } else if text.contains("uranus") || text.contains("天王星") {
        "799"
    } else if text.contains("neptune") || text.contains("海王星") {
        "899"
    } else {
        return None;
    };
    Some(format!("ONLINE-{command}"))
}

fn fetch_planet_satellites(specs: &[(String, String, f64)]) -> Result<Vec<MountTarget>, String> {
    let mut satellites = Vec::new();
    let mut errors = Vec::new();
    for (command, name, magnitude) in specs {
        match query_horizons_coordinates(command) {
            Ok((right_ascension_hours, declination_degrees)) => {
                satellites.push((
                    *magnitude,
                    MountTarget {
                        id: format!("SATELLITE-{command}"),
                        display_name: format!("{name} · {magnitude:.1}m"),
                        right_ascension_hours,
                        declination_degrees,
                        solar_warning: false,
                    },
                ));
            }
            Err(error) => errors.push(format!("{name}: {error}")),
        }
    }
    if satellites.is_empty() && !errors.is_empty() {
        return Err(errors.join("；"));
    }
    satellites.sort_by(|left, right| left.0.total_cmp(&right.0));
    Ok(satellites
        .into_iter()
        .map(|(_, satellite)| satellite)
        .collect())
}

fn resolve_horizons(
    query: &str,
    horizons_id: &str,
    canonical: &str,
    solar_warning: bool,
) -> Result<MountTarget, String> {
    let (right_ascension_hours, declination_degrees) = query_horizons_coordinates(horizons_id)?;
    Ok(MountTarget {
        id: format!("ONLINE-{horizons_id}"),
        display_name: format!("{canonical} · {query}"),
        right_ascension_hours,
        declination_degrees,
        solar_warning,
    })
}

fn query_horizons_coordinates(horizons_id: &str) -> Result<(f64, f64), String> {
    let now = Utc::now();
    let start = (now - chrono::Duration::minutes(1))
        .format("%Y-%m-%d %H:%M")
        .to_string();
    let stop = (now + chrono::Duration::minutes(2))
        .format("%Y-%m-%d %H:%M")
        .to_string();
    let text = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(18))
        .user_agent("PlanetCapture-Rust/0.1 target-resolver")
        .build()
        .map_err(|error| error.to_string())?
        .get("https://ssd.jpl.nasa.gov/api/horizons.api")
        .query(&[
            ("format", "json"),
            ("COMMAND", &format!("'{horizons_id}'")),
            ("EPHEM_TYPE", "OBSERVER"),
            ("CENTER", "'500@399'"),
            ("START_TIME", &format!("'{start}'")),
            ("STOP_TIME", &format!("'{stop}'")),
            ("STEP_SIZE", "'1m'"),
            ("QUANTITIES", "'1'"),
            ("ANG_FORMAT", "DEG"),
            ("CSV_FORMAT", "YES"),
            ("OBJ_DATA", "NO"),
        ])
        .send()
        .map_err(|error| format!("JPL Horizons 请求失败：{error}"))?
        .error_for_status()
        .map_err(|error| format!("JPL Horizons HTTP 错误：{error}"))?
        .text()
        .map_err(|error| format!("JPL Horizons 响应读取失败：{error}"))?;
    let response: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("JPL Horizons JSON 无效：{error}"))?;
    let result = response
        .get("result")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "JPL Horizons 没有返回结果文本".to_owned())?;
    parse_horizons_coordinates(result)
}

fn parse_horizons_coordinates(result: &str) -> Result<(f64, f64), String> {
    let body = result
        .split_once("$$SOE")
        .and_then(|(_, rest)| rest.split_once("$$EOE"))
        .map(|(body, _)| body)
        .ok_or_else(|| "JPL Horizons 结果缺少 $$SOE/$$EOE 数据段".to_owned())?;
    let line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| "JPL Horizons 数据段为空".to_owned())?;
    let fields = line
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    if fields.len() < 3 {
        return Err(format!("JPL Horizons 数据列不足：{line}"));
    }
    let right_ascension_degrees = fields[fields.len() - 2]
        .parse::<f64>()
        .map_err(|error| format!("JPL Horizons RA 无效：{error}"))?;
    let declination_degrees = fields[fields.len() - 1]
        .parse::<f64>()
        .map_err(|error| format!("JPL Horizons Dec 无效：{error}"))?;
    if !right_ascension_degrees.is_finite()
        || !declination_degrees.is_finite()
        || !(0.0..360.0).contains(&right_ascension_degrees)
        || !(-90.0..=90.0).contains(&declination_degrees)
    {
        return Err("JPL Horizons 坐标超出范围".to_owned());
    }
    Ok((right_ascension_degrees / 15.0, declination_degrees))
}

fn resolve_sesame(query: &str) -> Result<MountTarget, String> {
    let mut url = reqwest::Url::parse("https://cds.unistra.fr/cgi-bin/nph-sesame/-oxp/SNV")
        .map_err(|error| error.to_string())?;
    url.set_query(Some(query));
    let text = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(18))
        .user_agent("PlanetCapture-Rust/0.1 target-resolver")
        .build()
        .map_err(|error| error.to_string())?
        .get(url)
        .send()
        .map_err(|error| format!("CDS Sesame 请求失败：{error}"))?
        .error_for_status()
        .map_err(|error| format!("CDS Sesame HTTP 错误：{error}"))?
        .text()
        .map_err(|error| format!("CDS Sesame 响应读取失败：{error}"))?;
    let right_ascension_degrees =
        xml_number(&text, "jradeg")?.ok_or_else(|| format!("CDS Sesame 没有解析到 {query}"))?;
    let declination_degrees =
        xml_number(&text, "jdedeg")?.ok_or_else(|| "CDS Sesame 缺少赤纬".to_owned())?;
    if !(0.0..360.0).contains(&right_ascension_degrees)
        || !(-90.0..=90.0).contains(&declination_degrees)
    {
        return Err("CDS Sesame 坐标超出范围".to_owned());
    }
    Ok(MountTarget {
        id: format!("SESAME-{}", query.trim().to_ascii_uppercase()),
        display_name: query.trim().to_owned(),
        right_ascension_hours: right_ascension_degrees / 15.0,
        declination_degrees,
        solar_warning: false,
    })
}

fn xml_number(text: &str, tag: &str) -> Result<Option<f64>, String> {
    let start_tag = format!("<{tag}>");
    let end_tag = format!("</{tag}>");
    let Some((_, rest)) = text.split_once(&start_tag) else {
        return Ok(None);
    };
    let Some((value, _)) = rest.split_once(&end_tag) else {
        return Ok(None);
    };
    value
        .trim()
        .parse::<f64>()
        .map(Some)
        .map_err(|error| format!("{tag} 数值无效：{error}"))
}

fn frame_to_mono8(frame: &Frame) -> Result<Vec<u8>, String> {
    let width = frame.descriptor.width as usize;
    let height = frame.descriptor.height as usize;
    let stride = frame.descriptor.stride_bytes as usize;
    if frame.data.len() < stride.saturating_mul(height) {
        return Err("解析帧缓冲区不完整".to_owned());
    }
    let mut output = vec![0_u8; width.saturating_mul(height)];
    for y in 0..height {
        let row = y * stride;
        for x in 0..width {
            output[y * width + x] = match frame.descriptor.pixel_format {
                PixelFormat::Mono8 | PixelFormat::Raw8 => frame.data[row + x],
                PixelFormat::Mono16 | PixelFormat::Raw16 => {
                    let offset = row + x * 2;
                    (u16::from_le_bytes([frame.data[offset], frame.data[offset + 1]]) >> 8) as u8
                }
                PixelFormat::Rgb24 | PixelFormat::Bgr24 => {
                    let offset = row + x * 3;
                    let bgr = frame.descriptor.pixel_format == PixelFormat::Bgr24;
                    let red = f64::from(frame.data[offset + if bgr { 2 } else { 0 }]);
                    let green = f64::from(frame.data[offset + 1]);
                    let blue = f64::from(frame.data[offset + if bgr { 0 } else { 2 }]);
                    (0.2126 * red + 0.7152 * green + 0.0722 * blue).round() as u8
                }
            };
        }
    }
    Ok(output)
}

fn default_astap_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PLANETCAPTURE_ASTAP").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    for path in [
        PathBuf::from(r"C:\astap\astap_cli.exe"),
        PathBuf::from(r"C:\astap\astap.exe"),
        PathBuf::from(r"C:\Program Files\astap\astap_cli.exe"),
        PathBuf::from(r"C:\Program Files\astap\astap.exe"),
    ] {
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&paths) {
            for name in ["astap_cli.exe", "astap.exe"] {
                let path = directory.join(name);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    None
}

trait CommandNoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

impl CommandNoWindow for std::process::Command {
    #[cfg(windows)]
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(0x0800_0000)
    }

    #[cfg(not(windows))]
    fn creation_flags_no_window(&mut self) -> &mut Self {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{
        parse_horizons_coordinates, resolve_target_name, satellite_specs, solar_system_target,
        xml_number,
    };

    #[test]
    fn parses_horizons_icrf_coordinates() {
        let text = "
 Date__(UT)__HR:MN, , , R.A._(ICRF), DEC_(ICRF),
 $$SOE
 2026-Dec-08 17:47, , ,   149.13175,   13.42674,
 $$EOE
";
        let (ra, dec) = parse_horizons_coordinates(text).unwrap();
        assert!((ra - 149.13175 / 15.0).abs() < 1e-12);
        assert!((dec - 13.42674).abs() < 1e-12);
    }

    #[test]
    fn parses_sesame_xml_and_known_solar_system_names() {
        let xml = "<jradeg>10.68470833</jradeg><jdedeg>41.26875</jdedeg>";
        assert_eq!(xml_number(xml, "jradeg").unwrap(), Some(10.68470833));
        assert_eq!(xml_number(xml, "jdedeg").unwrap(), Some(41.26875));
        assert_eq!(solar_system_target("木星").unwrap().0, "599");
        assert!(solar_system_target("M31").is_none());
        assert_eq!(satellite_specs("ONLINE-599").len(), 4);
        assert_eq!(satellite_specs("ONLINE-699")[5].0, "606");
    }

    #[test]
    #[ignore = "requires public JPL Horizons and CDS Sesame network access"]
    fn resolves_live_planet_and_catalog_target_names() {
        let jupiter = resolve_target_name("Jupiter").unwrap();
        assert!(jupiter.id.starts_with("ONLINE-"));
        assert!((0.0..24.0).contains(&jupiter.right_ascension_hours));
        let m31 = resolve_target_name("M31").unwrap();
        assert!(m31.id.starts_with("SESAME-"));
        assert!((m31.right_ascension_hours - 0.712).abs() < 0.01);
        assert!((m31.declination_degrees - 41.269).abs() < 0.2);
    }

    #[test]
    #[ignore = "requires public JPL Horizons network access"]
    fn downloads_live_jupiter_satellite_ephemerides() {
        let specs = satellite_specs("ONLINE-599")
            .iter()
            .map(|(command, name, magnitude)| {
                ((*command).to_owned(), (*name).to_owned(), *magnitude)
            })
            .collect::<Vec<_>>();
        let satellites = super::fetch_planet_satellites(&specs).unwrap();
        assert_eq!(satellites.len(), 4);
        assert!(satellites.iter().all(|satellite| {
            (0.0..24.0).contains(&satellite.right_ascension_hours)
                && (-90.0..=90.0).contains(&satellite.declination_degrees)
        }));
    }
}
