use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use eframe::egui;
use planetcapture_core::{
    SerFileInspection, inspect_ser_file, mark_ser_pixels_little_endian, repair_incomplete_ser_file,
};

const MAX_SCAN_FILES: usize = 2_000;
const MAX_SCAN_DEPTH: usize = 6;

pub struct RecoveryWorkspace {
    path: String,
    scan_root: String,
    inspection: Option<SerFileInspection>,
    candidates: Vec<PathBuf>,
    recent_sessions: Vec<(PathBuf, serde_json::Value)>,
    selected_session: usize,
    confirm_repair: bool,
    status: String,
}

impl RecoveryWorkspace {
    pub fn new(scan_root: impl AsRef<Path>) -> Self {
        let scan_root = scan_root.as_ref().to_path_buf();
        let candidates = scan_incomplete_ser_files(&scan_root);
        let recent_sessions = scan_session_manifests(&scan_root);
        let status = if candidates.is_empty() {
            "当前目录未发现未完成 SER".to_owned()
        } else {
            format!("发现 {} 个未完成 SER", candidates.len())
        };
        Self {
            path: String::new(),
            scan_root: scan_root.display().to_string(),
            inspection: None,
            candidates,
            recent_sessions,
            selected_session: 0,
            confirm_repair: false,
            status,
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("诊断与恢复");
        ui.label("检查未完成 SER 的帧数、文件尾和字节序，并原位修复可恢复录像。");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("扫描目录");
            ui.text_edit_singleline(&mut self.scan_root);
            if ui.button("选择目录").clicked()
                && let Some(path) = rfd::FileDialog::new().pick_folder()
            {
                self.scan_root = path.display().to_string();
                self.scan_candidates();
            }
            if ui.button("扫描").clicked() {
                self.scan_candidates();
            }
        });
        if !self.candidates.is_empty() {
            let candidates = self.candidates.clone();
            egui::ComboBox::from_id_salt("incomplete-ser-candidates")
                .width(ui.available_width().min(640.0))
                .selected_text(if self.path.is_empty() {
                    "选择检测结果"
                } else {
                    self.path.as_str()
                })
                .show_ui(ui, |ui| {
                    for path in candidates {
                        let selected = self.path == path.display().to_string();
                        if ui
                            .selectable_label(selected, path.display().to_string())
                            .clicked()
                        {
                            self.path = path.display().to_string();
                            self.inspect();
                        }
                    }
                });
        }
        ui.horizontal(|ui| {
            ui.label("SER 文件");
            ui.text_edit_singleline(&mut self.path);
            if ui.button("浏览…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("SER 视频", &["ser"])
                    .pick_file()
            {
                self.path = path.display().to_string();
                self.inspect();
            }
            if ui.button("检查").clicked() {
                self.inspect();
            }
        });
        ui.horizontal(|ui| {
            let can_repair = self.inspection.as_ref().is_some_and(|inspection| {
                inspection.valid_header
                    && !inspection.finalized
                    && inspection.declared_frames == 0
                    && inspection.recoverable_frames > 0
            });
            if ui
                .add_enabled(can_repair, egui::Button::new("修复未完成 SER"))
                .clicked()
            {
                self.confirm_repair = true;
            }
            let can_mark = self.inspection.as_ref().is_some_and(|inspection| {
                inspection.valid_header && !inspection.format.little_endian_pixels
            });
            if ui
                .add_enabled(can_mark, egui::Button::new("标记为小端像素"))
                .clicked()
            {
                self.mark_little_endian();
            }
            let can_open = !self.path.trim().is_empty();
            if ui
                .add_enabled(can_open, egui::Button::new("打开所在目录"))
                .clicked()
            {
                self.open_parent_directory();
            }
        });
        if self.confirm_repair
            && let Some(inspection) = &self.inspection
        {
            ui.separator();
            ui.colored_label(
                egui::Color32::YELLOW,
                format!(
                    "将保留 {} 个完整帧，并删除尾部 {} 字节。是否继续？",
                    inspection.recoverable_frames, inspection.trailing_partial_bytes
                ),
            );
            ui.horizontal(|ui| {
                if ui.button("确认修复").clicked() {
                    self.repair();
                }
                if ui.button("取消").clicked() {
                    self.confirm_repair = false;
                }
            });
        }
        ui.separator();
        if let Some(inspection) = &self.inspection {
            self.inspection_ui(ui, inspection);
        }
        ui.separator();
        ui.heading("最近会话");
        ui.horizontal(|ui| {
            if ui.button("刷新会话列表").clicked() {
                self.recent_sessions = scan_session_manifests(Path::new(&self.scan_root));
                self.selected_session = self
                    .selected_session
                    .min(self.recent_sessions.len().saturating_sub(1));
            }
            ui.small(format!("{} 段", self.recent_sessions.len()));
        });
        if self.recent_sessions.is_empty() {
            ui.small("当前目录没有会话清单");
        } else {
            self.selected_session = self.selected_session.min(self.recent_sessions.len() - 1);
            egui::ComboBox::from_id_salt("recent-session-list")
                .width(ui.available_width().min(640.0))
                .selected_text(
                    self.recent_sessions[self.selected_session]
                        .0
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("会话"),
                )
                .show_ui(ui, |ui| {
                    for (index, (path, _)) in self.recent_sessions.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.selected_session,
                            index,
                            path.file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("会话"),
                        );
                    }
                });
            let (path, value) = &self.recent_sessions[self.selected_session];
            egui::Grid::new("recent-session-details")
                .num_columns(2)
                .show(ui, |ui| {
                    for (label, key) in [
                        ("状态", "status"),
                        ("相机", "camera"),
                        ("目标", "target"),
                        ("文件", "captureFile"),
                        ("帧数", "recordedFrames"),
                        ("录像丢帧", "recorderDroppedFrames"),
                        ("开始 UTC", "startedUtc"),
                        ("结束 UTC", "endedUtc"),
                    ] {
                        ui.label(label);
                        ui.monospace(
                            value
                                .get(key)
                                .map_or_else(|| "—".to_owned(), serde_json::Value::to_string),
                        );
                        ui.end_row();
                    }
                });
            if let Some(quality) = value.get("qualitySummary") {
                ui.small(format!(
                    "质量样本 {} · 中位 {} · P90 {} · 平均饱和 {}",
                    quality
                        .get("sampleCount")
                        .map_or_else(|| "0".to_owned(), serde_json::Value::to_string),
                    quality
                        .get("median")
                        .map_or_else(|| "—".to_owned(), serde_json::Value::to_string),
                    quality
                        .get("percentile90")
                        .map_or_else(|| "—".to_owned(), serde_json::Value::to_string),
                    quality
                        .get("averageSaturatedFraction")
                        .map_or_else(|| "—".to_owned(), serde_json::Value::to_string)
                ));
            }
            ui.horizontal(|ui| {
                if ui.button("打开会话目录").clicked()
                    && let Some(parent) = path.parent()
                {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg(parent)
                        .spawn();
                }
            });
        }
        if !self.status.is_empty() {
            let color = if self.status.contains("失败") || self.status.contains("无法") {
                egui::Color32::LIGHT_RED
            } else if self.status.contains("发现") || self.status.contains("已恢复") {
                egui::Color32::LIGHT_GREEN
            } else {
                ui.visuals().text_color()
            };
            ui.colored_label(color, &self.status);
        }
    }

    fn inspection_ui(&self, ui: &mut egui::Ui, inspection: &SerFileInspection) {
        ui.group(|ui| {
            ui.label(format!(
                "SER {} × {}，{} bit，{:?}",
                inspection.format.width,
                inspection.format.height,
                inspection.format.pixel_depth_per_plane,
                inspection.format.color_id
            ));
            ui.label(format!(
                "声明帧数 {}，可恢复完整帧 {}，尾部不完整字节 {}",
                inspection.declared_frames,
                inspection.recoverable_frames,
                inspection.trailing_partial_bytes
            ));
            ui.label(format!(
                "状态：{}；时间戳尾部：{}；像素：{}",
                if inspection.finalized {
                    "已收尾"
                } else {
                    "未完成"
                },
                if inspection.has_timestamp_trailer {
                    "存在"
                } else {
                    "不存在"
                },
                if inspection.format.little_endian_pixels {
                    "小端"
                } else {
                    "大端/旧版标记"
                }
            ));
            ui.label(&inspection.message);
        });
    }

    fn inspect(&mut self) {
        let path = PathBuf::from(self.path.trim());
        if path.as_os_str().is_empty() {
            self.status = "请选择 SER 文件".to_owned();
            return;
        }
        let inspection = inspect_ser_file(&path);
        self.status = inspection.message.clone();
        self.inspection = Some(inspection);
        self.confirm_repair = false;
    }

    fn repair(&mut self) {
        let path = PathBuf::from(self.path.trim());
        let result = repair_incomplete_ser_file(&path);
        self.confirm_repair = false;
        if result.repaired {
            self.status = format!(
                "已恢复 {} 个完整帧，删除 {} 字节",
                result.recovered_frames, result.discarded_bytes
            );
            self.inspection = Some(inspect_ser_file(path));
            self.scan_candidates();
        } else {
            self.status = format!("修复失败：{}", result.message);
        }
    }

    fn mark_little_endian(&mut self) {
        let path = PathBuf::from(self.path.trim());
        let result = mark_ser_pixels_little_endian(&path);
        if result.changed {
            self.status = "已修复像素字节序标记".to_owned();
            self.inspection = Some(inspect_ser_file(path));
        } else {
            self.status = format!("无法修改字节序：{}", result.message);
        }
    }

    fn scan_candidates(&mut self) {
        self.candidates = scan_incomplete_ser_files(Path::new(self.scan_root.trim()));
        self.status = if self.candidates.is_empty() {
            "当前目录未发现未完成 SER".to_owned()
        } else {
            format!("发现 {} 个未完成 SER", self.candidates.len())
        };
    }

    fn open_parent_directory(&mut self) {
        let path = PathBuf::from(self.path.trim());
        let directory = path.parent().unwrap_or(&path);
        let result = if path.is_file() {
            std::process::Command::new("explorer.exe")
                .arg(format!("/select,{}", path.display()))
                .spawn()
        } else {
            std::process::Command::new("explorer.exe")
                .arg(directory)
                .spawn()
        };
        if result.is_err() {
            self.status = "无法打开资源管理器".to_owned();
        }
    }
}

pub fn scan_incomplete_ser_files(root: &Path) -> Vec<PathBuf> {
    let mut result = Vec::new();
    if root.as_os_str().is_empty() || !root.is_dir() {
        return result;
    }
    let mut pending = VecDeque::from([(root.to_path_buf(), 0_usize)]);
    let mut visited = 0_usize;
    while let Some((directory, depth)) = pending.pop_front() {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_SCAN_FILES {
                return result;
            }
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_SCAN_DEPTH {
                    pending.push_back((path, depth + 1));
                }
                continue;
            }
            if !path
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("ser"))
            {
                continue;
            }
            let inspection = inspect_ser_file(&path);
            if inspection.valid_header && !inspection.finalized {
                result.push(path);
            }
        }
    }
    result.sort_by_cached_key(|path| {
        std::fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .map(std::cmp::Reverse)
    });
    result
}

pub fn scan_session_manifests(root: &Path) -> Vec<(PathBuf, serde_json::Value)> {
    let mut result = Vec::new();
    if root.as_os_str().is_empty() || !root.is_dir() {
        return result;
    }
    let mut pending = VecDeque::from([(root.to_path_buf(), 0_usize)]);
    let mut visited = 0_usize;
    while let Some((directory, depth)) = pending.pop_front() {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_SCAN_FILES {
                result.sort_by_cached_key(|(path, _)| {
                    std::fs::metadata(path)
                        .and_then(|metadata| metadata.modified())
                        .ok()
                        .map(std::cmp::Reverse)
                });
                return result;
            }
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_SCAN_DEPTH {
                    pending.push_back((path, depth + 1));
                }
                continue;
            }
            if !path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            if value.get("captureFile").is_some() && value.get("status").is_some() {
                result.push((path, value));
            }
        }
    }
    result.sort_by_cached_key(|(path, _)| {
        std::fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .map(std::cmp::Reverse)
    });
    result.truncate(50);
    result
}
