use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use eframe::egui;
use egui::Color32;
use image::{RgbImage, imageops::FilterType};
use pbkdf2::pbkdf2_hmac;
use planetcapture_core::{
    DisplayColorMode, DisplayTone, Frame, PreviewStreamSettings, default_settings_path,
    frame_to_rgb_image,
};
use rcgen::generate_simple_self_signed;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::acme::{
    AcmeEnvironment, AcmeIdentity, AcmeIssueRequest, issue_certificate, load_identity,
};

const MAXIMUM_VIEWERS: usize = 8;

struct SharedPreviewFrame {
    source: Arc<Mutex<Option<Arc<Frame>>>>,
    bytes: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    version: Arc<AtomicU64>,
    tone: Arc<Mutex<DisplayTone>>,
    overlay: Arc<Mutex<Value>>,
    reference_image: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    lunar_reference_image: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    maximum_width: Arc<AtomicU64>,
    maximum_height: Arc<AtomicU64>,
}

impl Clone for SharedPreviewFrame {
    fn clone(&self) -> Self {
        Self {
            source: Arc::clone(&self.source),
            bytes: Arc::clone(&self.bytes),
            version: Arc::clone(&self.version),
            tone: Arc::clone(&self.tone),
            overlay: Arc::clone(&self.overlay),
            reference_image: Arc::clone(&self.reference_image),
            lunar_reference_image: Arc::clone(&self.lunar_reference_image),
            maximum_width: Arc::clone(&self.maximum_width),
            maximum_height: Arc::clone(&self.maximum_height),
        }
    }
}

impl SharedPreviewFrame {
    fn new() -> Self {
        Self {
            source: Arc::new(Mutex::new(None)),
            bytes: Arc::new(Mutex::new(None)),
            version: Arc::new(AtomicU64::new(0)),
            tone: Arc::new(Mutex::new(DisplayTone::default())),
            overlay: Arc::new(Mutex::new(Value::Null)),
            reference_image: Arc::new(Mutex::new(None)),
            lunar_reference_image: Arc::new(Mutex::new(None)),
            maximum_width: Arc::new(AtomicU64::new(0)),
            maximum_height: Arc::new(AtomicU64::new(0)),
        }
    }

    fn current_tone(&self) -> DisplayTone {
        self.tone
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn overlay_json(&self) -> Vec<u8> {
        let overlay = self
            .overlay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        serde_json::to_vec(&overlay).unwrap_or_else(|_| b"null".to_vec())
    }

    fn reference_bytes(&self) -> Option<Arc<Vec<u8>>> {
        self.reference_image
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn lunar_reference_bytes(&self) -> Option<Arc<Vec<u8>>> {
        self.lunar_reference_image
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_maximum_size(&self, width: u32, height: u32) {
        self.maximum_width
            .store(u64::from(width), Ordering::Release);
        self.maximum_height
            .store(u64::from(height), Ordering::Release);
    }

    fn maximum_size(&self) -> (u32, u32) {
        (
            self.maximum_width
                .load(Ordering::Acquire)
                .min(u64::from(u32::MAX)) as u32,
            self.maximum_height
                .load(Ordering::Acquire)
                .min(u64::from(u32::MAX)) as u32,
        )
    }
}

pub struct PreviewStreamUi {
    port: u16,
    frames_per_second: f64,
    resolution: PreviewResolution,
    allow_lan: bool,
    tls_enabled: bool,
    certificate_mode: PreviewCertificateMode,
    acme_environment: AcmeEnvironment,
    acme_host: String,
    acme_validation_port: u16,
    acme_auto_renew: bool,
    acme_consent: bool,
    acme_busy: bool,
    acme_rx: Option<mpsc::Receiver<Result<AcmeIdentity, String>>>,
    acme_cancel: Arc<AtomicBool>,
    acme_status: String,
    trusted_identity: Option<AcmeIdentity>,
    require_password: bool,
    password: String,
    tone: DisplayTone,
    tone_dirty: bool,
    server: Option<PreviewStreamServer>,
    frame: Option<SharedPreviewFrame>,
    last_encode_at: Instant,
    last_encoded_size: usize,
    message: String,
    settings_dirty: bool,
}

impl Default for PreviewStreamUi {
    fn default() -> Self {
        Self {
            port: 8767,
            frames_per_second: 10.0,
            resolution: PreviewResolution::P1280,
            allow_lan: false,
            tls_enabled: false,
            certificate_mode: PreviewCertificateMode::SelfSigned,
            acme_environment: AcmeEnvironment::Production,
            acme_host: String::new(),
            acme_validation_port: 8768,
            acme_auto_renew: true,
            acme_consent: false,
            acme_busy: false,
            acme_rx: None,
            acme_cancel: Arc::new(AtomicBool::new(false)),
            acme_status: "未申请正规证书".to_owned(),
            trusted_identity: None,
            require_password: false,
            password: String::new(),
            tone: DisplayTone::default(),
            tone_dirty: false,
            server: None,
            frame: None,
            last_encode_at: Instant::now() - Duration::from_secs(1),
            last_encoded_size: 0,
            message: "默认仅监听 127.0.0.1".to_owned(),
            settings_dirty: false,
        }
    }
}

impl PreviewStreamUi {
    pub fn new(tone: DisplayTone, settings: PreviewStreamSettings) -> Self {
        let certificate_mode = if settings.certificate_mode.eq_ignore_ascii_case("managed") {
            PreviewCertificateMode::Managed
        } else {
            PreviewCertificateMode::SelfSigned
        };
        let acme_environment = if settings.acme_environment.eq_ignore_ascii_case("staging") {
            AcmeEnvironment::Staging
        } else {
            AcmeEnvironment::Production
        };
        Self {
            tone,
            port: settings.port,
            frames_per_second: settings.frames_per_second.clamp(1.0, 30.0),
            resolution: PreviewResolution::parse(&settings.resolution),
            allow_lan: settings.allow_lan,
            tls_enabled: settings.tls_enabled,
            certificate_mode,
            acme_environment,
            acme_host: settings.acme_host,
            acme_validation_port: settings.acme_validation_port,
            acme_auto_renew: settings.acme_auto_renew,
            acme_consent: settings.acme_terms_accepted,
            ..Self::default()
        }
    }

    pub fn take_settings_dirty(&mut self) -> Option<PreviewStreamSettings> {
        if !std::mem::take(&mut self.settings_dirty) {
            return None;
        }
        Some(self.current_settings())
    }

    fn current_settings(&self) -> PreviewStreamSettings {
        PreviewStreamSettings {
            port: self.port,
            frames_per_second: self.frames_per_second,
            resolution: self.resolution.name().to_owned(),
            allow_lan: self.allow_lan,
            tls_enabled: self.tls_enabled,
            certificate_mode: self.certificate_mode.key().to_owned(),
            acme_environment: match self.acme_environment {
                AcmeEnvironment::Production => "production".to_owned(),
                AcmeEnvironment::Staging => "staging".to_owned(),
            },
            acme_host: self.acme_host.clone(),
            acme_validation_port: self.acme_validation_port,
            acme_auto_renew: self.acme_auto_renew,
            acme_terms_accepted: self.acme_consent,
        }
    }

    pub fn take_tone_dirty(&mut self) -> Option<DisplayTone> {
        if std::mem::take(&mut self.tone_dirty) {
            Some(self.tone.clone())
        } else {
            None
        }
    }

    pub const fn display_tone(&self) -> &DisplayTone {
        &self.tone
    }

    pub fn diagnostics(&self) -> serde_json::Value {
        json!({
            "running": self.server.is_some(),
            "port": self.port,
            "allowLan": self.allow_lan,
            "tls": self.tls_enabled,
            "certificateMode": self.certificate_mode.key(),
            "acme": {
                "environment": match self.acme_environment {
                    AcmeEnvironment::Production => "production",
                    AcmeEnvironment::Staging => "staging"
                },
                "host": self.acme_host,
                "validationPort": self.acme_validation_port,
                "autoRenew": self.acme_auto_renew,
                "busy": self.acme_busy,
                "status": self.acme_status
            },
            "passwordRequired": self.require_password,
            "viewerLimit": MAXIMUM_VIEWERS,
            "lastJpegBytes": self.last_encoded_size,
            "resolution": self.resolution.label(),
            "framesPerSecond": self.frames_per_second
        })
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll_acme();
        self.maintain_managed_certificate();
        let settings_before = self.current_settings();
        ui.heading("预览外显 / OBS");
        ui.horizontal_wrapped(|ui| {
            ui.label("端口");
            ui.add_enabled(
                self.server.is_none(),
                egui::DragValue::new(&mut self.port).range(1024..=u16::MAX),
            );
            ui.checkbox(&mut self.allow_lan, "允许局域网访问");
            ui.checkbox(&mut self.tls_enabled, "HTTPS");
            ui.checkbox(&mut self.require_password, "需要访问密码");
            if self.server.is_some() {
                if ui.button("停止外显").clicked() {
                    self.stop();
                }
            } else if ui.button("启动外显").clicked() {
                self.start();
            }
        });
        if self.tls_enabled {
            ui.horizontal_wrapped(|ui| {
                ui.label("证书");
                ui.add_enabled_ui(self.server.is_none() && !self.acme_busy, |ui| {
                    ui.selectable_value(
                        &mut self.certificate_mode,
                        PreviewCertificateMode::SelfSigned,
                        "自签名证书",
                    );
                    ui.selectable_value(
                        &mut self.certificate_mode,
                        PreviewCertificateMode::Managed,
                        "公开 CA 正规证书",
                    );
                });
            });
            if self.certificate_mode == PreviewCertificateMode::Managed {
                egui::CollapsingHeader::new("ACME 自动申请 / 续期")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("CA 环境");
                            ui.add_enabled_ui(
                                self.server.is_none() && !self.acme_busy,
                                |ui| {
                                    ui.selectable_value(
                                        &mut self.acme_environment,
                                        AcmeEnvironment::Production,
                                        "正式 Let's Encrypt",
                                    );
                                    ui.selectable_value(
                                        &mut self.acme_environment,
                                        AcmeEnvironment::Staging,
                                        "测试环境",
                                    );
                                },
                            );
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label("公网地址");
                            ui.add_enabled(
                                self.server.is_none() && !self.acme_busy,
                                egui::TextEdit::singleline(&mut self.acme_host)
                                    .hint_text("example.com 或公网 IP")
                                    .desired_width(300.0),
                            );
                            ui.label("HTTP-01 本机验证端口");
                            ui.add_enabled(
                                self.server.is_none() && !self.acme_busy,
                                egui::DragValue::new(&mut self.acme_validation_port)
                                    .range(1024..=u16::MAX),
                            );
                        });
                        ui.small(
                            "公网 TCP 80 必须映射到此验证端口。验证服务只在申请期间临时开启，仅回答精确的 ACME 令牌路径。",
                        );
                        ui.checkbox(&mut self.acme_auto_renew, "运行期间自动续期");
                        ui.checkbox(
                            &mut self.acme_consent,
                            "同意 CA 服务条款，并了解公网 IP / 域名会进入证书透明度记录",
                        );
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(
                                    !self.acme_busy,
                                    egui::Button::new("申请 / 续期正规证书"),
                                )
                                .clicked()
                            {
                                self.start_acme_issue();
                            }
                            if self.acme_busy {
                                ui.spinner();
                                if ui.button("取消申请").clicked() {
                                    self.acme_cancel.store(true, Ordering::Release);
                                    self.acme_status = "正在取消 ACME 申请".to_owned();
                                }
                            }
                            ui.colored_label(
                                if self.acme_status.contains("失败")
                                    || self.acme_status.contains("错误")
                                    || self.acme_status.contains("冷却")
                                {
                                    Color32::LIGHT_RED
                                } else {
                                    Color32::LIGHT_BLUE
                                },
                                &self.acme_status,
                            );
                        });
                        if let Some(identity) = &self.trusted_identity {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(format!(
                                    "证书：{} · 到期 {}",
                                    identity.host,
                                    identity.expires_at.format("%Y-%m-%d %H:%M UTC")
                                ));
                                if ui.button("导出叶证书…").clicked()
                                    && let Some(path) = rfd::FileDialog::new()
                                        .add_filter("DER 证书", &["cer", "der"])
                                        .set_file_name("planetcapture-preview-acme.cer")
                                        .save_file()
                                {
                                    match fs::write(&path, &identity.certificate_chain_der[0]) {
                                        Ok(()) => self.message = "正规证书叶证书已导出".to_owned(),
                                        Err(error) => {
                                            self.message = format!("正规证书导出失败：{error}")
                                        }
                                    }
                                }
                            });
                        }
                    });
            }
        }
        ui.horizontal_wrapped(|ui| {
            self.tone_dirty |= ui.checkbox(&mut self.tone.stf_enabled, "STF").changed();
            ui.label("黑");
            self.tone_dirty |= ui
                .add(
                    egui::DragValue::new(&mut self.tone.shadows)
                        .range(0.0..=0.999)
                        .speed(0.001),
                )
                .changed();
            ui.label("中");
            self.tone_dirty |= ui
                .add(
                    egui::DragValue::new(&mut self.tone.midtones)
                        .range(0.000_1..=0.999_9)
                        .speed(0.001),
                )
                .changed();
            ui.label("白");
            self.tone_dirty |= ui
                .add(
                    egui::DragValue::new(&mut self.tone.highlights)
                        .range(0.001..=1.0)
                        .speed(0.001),
                )
                .changed();
            self.tone_dirty |= ui.checkbox(&mut self.tone.curves_enabled, "曲线").changed();
            let previous_mode = self.tone.color_mode;
            egui::ComboBox::from_id_salt("preview-color-mode")
                .selected_text(match self.tone.color_mode {
                    DisplayColorMode::Natural => "自然色",
                    DisplayColorMode::SolarHAlpha => "Hα",
                    DisplayColorMode::CalciumK => "Ca-K",
                    DisplayColorMode::LunarWarm => "月面暖中性",
                    DisplayColorMode::Thermal => "热力",
                    DisplayColorMode::Inverted => "反相",
                    DisplayColorMode::NightVision => "夜视红",
                })
                .show_ui(ui, |ui| {
                    for (mode, text) in [
                        (DisplayColorMode::Natural, "自然色"),
                        (DisplayColorMode::SolarHAlpha, "Hα"),
                        (DisplayColorMode::CalciumK, "Ca-K"),
                        (DisplayColorMode::LunarWarm, "月面暖中性"),
                        (DisplayColorMode::Thermal, "热力"),
                        (DisplayColorMode::Inverted, "反相"),
                        (DisplayColorMode::NightVision, "夜视红"),
                    ] {
                        ui.selectable_value(&mut self.tone.color_mode, mode, text);
                    }
                });
            self.tone_dirty |= previous_mode != self.tone.color_mode;
            if ui.button("重置显示").clicked() {
                self.tone = DisplayTone::default();
                self.tone_dirty = true;
            }
        });
        egui::CollapsingHeader::new("访客曲线")
            .default_open(false)
            .show(ui, |ui| {
                ui.small("曲线按主/R/G/B四通道保存。修改中间控制点的输出值即可改变显示。");
                for (channel, name) in ["主", "R", "G", "B"].into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(name);
                        let points = &mut self.tone.channels[channel];
                        if points.len() == 2 {
                            points.insert(1, [128, 128]);
                        }
                        let middle_count = points.len().saturating_sub(2);
                        for point in points.iter_mut().skip(1).take(middle_count) {
                            self.tone_dirty |= ui
                                .add(egui::DragValue::new(&mut point[1]).range(0..=255).speed(1))
                                .changed();
                        }
                        if ui.small_button("重置通道").clicked() {
                            *points = vec![[0, 0], [255, 255]];
                            self.tone_dirty = true;
                        }
                    });
                }
            });
        if self.require_password && self.server.is_none() {
            ui.horizontal_wrapped(|ui| {
                ui.label("访问密码");
                ui.add(
                    egui::TextEdit::singleline(&mut self.password)
                        .password(true)
                        .desired_width(180.0),
                );
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("帧率");
            ui.add(
                egui::DragValue::new(&mut self.frames_per_second)
                    .range(1.0..=30.0)
                    .speed(1.0),
            );
            ui.label("fps");
            ui.label("分辨率");
            let previous_resolution = self.resolution;
            egui::ComboBox::from_id_salt("preview-stream-resolution")
                .selected_text(self.resolution.label())
                .show_ui(ui, |ui| {
                    for resolution in PreviewResolution::ALL {
                        ui.selectable_value(&mut self.resolution, resolution, resolution.label());
                    }
                });
            if previous_resolution != self.resolution
                && let Some(frame) = &self.frame
            {
                let maximum = self.resolution.maximum_size().unwrap_or((0, 0));
                frame.set_maximum_size(maximum.0, maximum.1);
            }
        });
        let color = if self.message.contains("失败") {
            Color32::LIGHT_RED
        } else {
            Color32::LIGHT_GREEN
        };
        ui.colored_label(color, &self.message);
        if self.server.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.label("网页");
                ui.monospace(self.base_url());
                if ui.button("复制").clicked() {
                    ui.ctx().copy_text(self.base_url());
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("MJPEG");
                ui.monospace(self.stream_url());
                if ui.button("复制").clicked() {
                    ui.ctx().copy_text(self.stream_url());
                }
            });
            if let Some(certificate) = self
                .server
                .as_ref()
                .and_then(PreviewStreamServer::certificate_path)
            {
                ui.horizontal(|ui| {
                    ui.label("证书");
                    ui.monospace(certificate.display().to_string());
                    if ui.button("复制路径").clicked() {
                        ui.ctx().copy_text(certificate.display().to_string());
                    }
                    if ui.button("导出证书…").clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("DER 证书", &["cer", "der"])
                            .set_file_name("planetcapture-preview.cer")
                            .save_file()
                    {
                        match self
                            .server
                            .as_ref()
                            .and_then(PreviewStreamServer::certificate_path)
                            .map(|certificate| (certificate.to_path_buf(), path))
                        {
                            Some((source, destination)) => match fs::copy(source, destination) {
                                Ok(_) => self.message = "证书已导出".to_owned(),
                                Err(error) => self.message = format!("证书导出失败：{error}"),
                            },
                            None => self.message = "当前没有可导出的证书".to_owned(),
                        }
                    }
                });
            }
            ui.small(format!(
                "最新帧编码 · 上限 {} 位访客 · 当前 JPEG {} KiB",
                MAXIMUM_VIEWERS,
                self.last_encoded_size.div_ceil(1024)
            ));
        }
        ui.separator();
        ui.small(
            "外显只提供固定 GET 展示页面、MJPEG 与 JPEG。慢客户端自动跳过帧，相机录制数据不受影响。",
        );
        if self.current_settings() != settings_before {
            self.settings_dirty = true;
        }
    }

    pub fn update_frame(&mut self, frame: &Arc<Frame>) {
        let Some(shared) = &self.frame else {
            return;
        };
        if self.server.is_none() {
            return;
        }
        let interval = Duration::from_secs_f64(1.0 / self.frames_per_second.clamp(1.0, 30.0));
        if self.last_encode_at.elapsed() < interval {
            return;
        }
        *shared
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(frame));
        *shared
            .tone
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = self.tone.clone();
        shared.version.fetch_add(1, Ordering::Release);
        match encode_frame(frame, self.resolution.maximum_width(), &self.tone) {
            Ok(bytes) => {
                self.last_encoded_size = bytes.len();
                *shared
                    .bytes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(bytes));
                self.last_encode_at = Instant::now();
            }
            Err(error) => self.message = format!("预览帧编码失败：{error}"),
        }
    }

    pub fn update_overlay_state(&mut self, overlay: Value) {
        let Some(shared) = &self.frame else {
            return;
        };
        *shared
            .overlay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = overlay;
    }

    pub fn update_reference_image(&mut self, image: Option<Arc<Vec<u8>>>) {
        let Some(shared) = &self.frame else {
            return;
        };
        *shared
            .reference_image
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = image;
    }

    pub fn update_lunar_reference_image(&mut self, image: Option<Arc<Vec<u8>>>) {
        let Some(shared) = &self.frame else {
            return;
        };
        *shared
            .lunar_reference_image
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = image;
    }

    fn start(&mut self) {
        if self.require_password && self.password.is_empty() {
            self.message = "已启用访问密码，但密码为空".to_owned();
            return;
        }
        if self.tls_enabled
            && self.certificate_mode == PreviewCertificateMode::Managed
            && self.acme_host.trim().is_empty()
        {
            self.message = "正规证书模式需要填写公网 IP 或域名".to_owned();
            return;
        }
        let identity = if self.tls_enabled
            && self.certificate_mode == PreviewCertificateMode::Managed
        {
            match load_identity(
                &preview_tls_directory(),
                self.acme_environment,
                self.acme_host.trim(),
            ) {
                Ok(Some(identity)) if !identity.is_expired(chrono::Utc::now()) => Some(identity),
                Ok(Some(_)) => {
                    self.message = "正规证书已到期，请先完成续期再启动外显".to_owned();
                    return;
                }
                Ok(None) => {
                    self.message = "没有可用于当前地址的正规证书，请先申请".to_owned();
                    return;
                }
                Err(error) => {
                    self.message = format!("无法读取正规证书：{error}");
                    return;
                }
            }
        } else {
            None
        };
        let password =
            (self.require_password && !self.password.is_empty()).then_some(self.password.as_str());
        match PreviewStreamServer::start(
            self.port,
            self.allow_lan,
            self.tls_enabled,
            self.certificate_mode,
            self.acme_environment,
            &self.acme_host,
            password,
        ) {
            Ok((server, shared)) => {
                let maximum = self.resolution.maximum_size().unwrap_or((0, 0));
                shared.set_maximum_size(maximum.0, maximum.1);
                self.port = server.port();
                self.server = Some(server);
                self.frame = Some(shared);
                self.trusted_identity = identity;
                self.last_encode_at = Instant::now() - Duration::from_secs(1);
                self.message = if self.allow_lan {
                    format!("局域网外显已启动：{}", self.base_url())
                } else {
                    format!("本机外显已启动：{}", self.base_url())
                };
            }
            Err(error) => self.message = format!("启动失败：{error}"),
        }
    }

    fn stop(&mut self) {
        self.server = None;
        self.frame = None;
        self.last_encoded_size = 0;
        self.message = "默认仅监听 127.0.0.1".to_owned();
    }

    fn start_acme_issue(&mut self) {
        if self.acme_busy {
            return;
        }
        if !self.acme_consent {
            self.acme_status = "必须先确认 CA 服务条款".to_owned();
            return;
        }
        let host = self.acme_host.trim().trim_end_matches('.').to_owned();
        if host.is_empty() {
            self.acme_status = "请填写公网 IP 或域名".to_owned();
            return;
        }
        self.acme_host = host.clone();
        let request = AcmeIssueRequest {
            host,
            validation_port: self.acme_validation_port,
            environment: self.acme_environment,
            storage_root: preview_tls_directory(),
            consent: true,
            timeout: Duration::from_secs(90),
            cancel: Arc::clone(&self.acme_cancel),
        };
        let (sender, receiver) = mpsc::channel();
        self.acme_rx = Some(receiver);
        self.acme_busy = true;
        self.acme_cancel.store(false, Ordering::Release);
        self.acme_status = "正在申请 ACME 正规证书".to_owned();
        let _ = std::thread::Builder::new()
            .name("planetcapture-acme-issue".to_owned())
            .spawn(move || {
                let result = issue_certificate(&request).map_err(|error| error.to_string());
                let _ = sender.send(result);
            });
    }

    fn poll_acme(&mut self) {
        let event = match self.acme_rx.as_ref().map(mpsc::Receiver::try_recv) {
            Some(Ok(result)) => Some(result),
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                Some(Err("ACME 工作线程意外结束".to_owned()))
            }
            Some(Err(mpsc::TryRecvError::Empty)) | None => None,
        };
        let Some(result) = event else {
            return;
        };
        self.acme_rx = None;
        self.acme_busy = false;
        match result {
            Ok(identity) => {
                self.acme_status = format!(
                    "正规证书已安装，到期 {}",
                    identity.expires_at.format("%Y-%m-%d %H:%M UTC")
                );
                self.trusted_identity = Some(identity.clone());
                if let Some(server) = &self.server
                    && let Err(error) = server.update_trusted_identity(&identity)
                {
                    self.acme_status = format!("证书已保存，但热更新失败：{error}");
                }
                self.message = "ACME 正规证书已保存；新连接使用新证书".to_owned();
            }
            Err(error) => {
                self.acme_status = format!("ACME 失败：{error}");
            }
        }
    }

    fn maintain_managed_certificate(&mut self) {
        if self.server.is_none()
            || self.certificate_mode != PreviewCertificateMode::Managed
            || self.acme_busy
        {
            return;
        }
        let now = chrono::Utc::now();
        if self
            .trusted_identity
            .as_ref()
            .is_some_and(|identity| identity.is_expired(now))
        {
            self.stop();
            self.message = "正规证书已到期，外显已停止".to_owned();
            self.acme_status = "证书到期；续期成功前不会退回自签名或 HTTP".to_owned();
            return;
        }
        if self.acme_auto_renew
            && self.acme_consent
            && self
                .trusted_identity
                .as_ref()
                .is_some_and(|identity| identity.needs_renewal(now))
        {
            self.acme_status = "证书临近到期，正在后台自动续期".to_owned();
            self.start_acme_issue();
        }
    }

    fn base_url(&self) -> String {
        let host = if self.certificate_mode == PreviewCertificateMode::Managed
            && !self.acme_host.trim().is_empty()
        {
            self.acme_host.trim()
        } else {
            "127.0.0.1"
        };
        format!(
            "{}://{host}:{}/",
            if self.tls_enabled { "https" } else { "http" },
            self.port
        )
    }

    fn stream_url(&self) -> String {
        let host = if self.certificate_mode == PreviewCertificateMode::Managed
            && !self.acme_host.trim().is_empty()
        {
            self.acme_host.trim()
        } else {
            "127.0.0.1"
        };
        format!(
            "{}://{host}:{}/stream.mjpg",
            if self.tls_enabled { "https" } else { "http" },
            self.port
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewCertificateMode {
    SelfSigned,
    Managed,
}

impl PreviewCertificateMode {
    const fn key(self) -> &'static str {
        match self {
            Self::SelfSigned => "selfSigned",
            Self::Managed => "managed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewResolution {
    Original,
    P640,
    P1280,
    P1920,
    P2560,
    P3840,
}

impl PreviewResolution {
    const ALL: [Self; 6] = [
        Self::Original,
        Self::P640,
        Self::P1280,
        Self::P1920,
        Self::P2560,
        Self::P3840,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Original => "原始分辨率",
            Self::P640 => "最高 640",
            Self::P1280 => "最高 1280",
            Self::P1920 => "最高 1920",
            Self::P2560 => "最高 2560",
            Self::P3840 => "最高 3840",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Original => "source",
            Self::P640 => "640",
            Self::P1280 => "1280",
            Self::P1920 => "1920",
            Self::P2560 => "2560",
            Self::P3840 => "3840",
        }
    }

    fn parse(value: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|resolution| resolution.name() == value)
            .unwrap_or(Self::P1280)
    }

    const fn maximum_width(self) -> Option<u32> {
        match self {
            Self::Original => None,
            Self::P640 => Some(640),
            Self::P1280 => Some(1280),
            Self::P1920 => Some(1920),
            Self::P2560 => Some(2560),
            Self::P3840 => Some(3840),
        }
    }

    const fn maximum_size(self) -> Option<(u32, u32)> {
        match self {
            Self::Original => None,
            Self::P640 => Some((640, 480)),
            Self::P1280 => Some((1280, 720)),
            Self::P1920 => Some((1920, 1080)),
            Self::P2560 => Some((2560, 1440)),
            Self::P3840 => Some((3840, 2160)),
        }
    }
}

struct PreviewStreamServer {
    port: u16,
    certificate_path: Option<PathBuf>,
    tls_config: Arc<RwLock<Option<Arc<ServerConfig>>>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl PreviewStreamServer {
    fn start(
        requested_port: u16,
        allow_lan: bool,
        tls_enabled: bool,
        certificate_mode: PreviewCertificateMode,
        managed_environment: AcmeEnvironment,
        managed_host: &str,
        password: Option<&str>,
    ) -> Result<(Self, SharedPreviewFrame), String> {
        let address = if allow_lan { "0.0.0.0" } else { "127.0.0.1" };
        let listener = TcpListener::bind((address, requested_port))
            .map_err(|error| format!("无法监听 {address}:{requested_port}：{error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("无法设置外显监听套接字：{error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("无法读取外显端口：{error}"))?
            .port();
        let shared = SharedPreviewFrame::new();
        let security = Arc::new(PreviewSecurity::new(password, tls_enabled)?);
        let worker_frame = shared.clone();
        let (tls_config, certificate_path) = if tls_enabled {
            let (config, path) = match certificate_mode {
                PreviewCertificateMode::SelfSigned => load_or_generate_tls_config()?,
                PreviewCertificateMode::Managed => {
                    load_managed_tls_config(managed_environment, managed_host)?
                }
            };
            (Some(Arc::new(config)), Some(path))
        } else {
            (None, None)
        };
        let tls_config = Arc::new(RwLock::new(tls_config));
        let worker_tls_config = Arc::clone(&tls_config);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let active = Arc::new(AtomicUsize::new(0));
        let join = thread::Builder::new()
            .name("planetcapture-preview-stream".to_owned())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            if active.fetch_add(1, Ordering::AcqRel) >= MAXIMUM_VIEWERS {
                                active.fetch_sub(1, Ordering::AcqRel);
                                let mut stream = stream;
                                let _ = send_bytes(
                                    &mut stream,
                                    503,
                                    "Service Unavailable",
                                    "text/plain; charset=utf-8",
                                    b"Preview viewer limit reached",
                                    "Retry-After: 3\r\n",
                                );
                                continue;
                            }
                            let frame = worker_frame.clone();
                            let stop = Arc::clone(&worker_stop);
                            let active = Arc::clone(&active);
                            let tls_config = worker_tls_config
                                .read()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .clone();
                            let security = Arc::clone(&security);
                            let peer = stream
                                .peer_addr()
                                .map(|address| address.ip())
                                .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
                            let _ = thread::Builder::new()
                                .name("planetcapture-preview-client".to_owned())
                                .spawn(move || {
                                    let _guard = ActiveConnection(active);
                                    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                                    if let Some(config) = tls_config {
                                        let Ok(connection) = ServerConnection::new(config) else {
                                            return;
                                        };
                                        let mut stream = StreamOwned::new(connection, stream);
                                        if let Err(error) = handle_connection(
                                            &mut stream,
                                            frame,
                                            stop,
                                            security,
                                            peer,
                                        ) {
                                            eprintln!("preview TLS client failed: {error}");
                                        }
                                        stream.conn.send_close_notify();
                                        let _ = stream.flush();
                                    } else {
                                        let mut stream = stream;
                                        if let Err(error) = handle_connection(
                                            &mut stream,
                                            frame,
                                            stop,
                                            security,
                                            peer,
                                        ) {
                                            eprintln!("preview client failed: {error}");
                                        }
                                    }
                                });
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => thread::sleep(Duration::from_millis(100)),
                    }
                }
            })
            .map_err(|error| format!("无法启动外显线程：{error}"))?;
        Ok((
            Self {
                port,
                certificate_path,
                tls_config,
                stop,
                join: Some(join),
            },
            shared,
        ))
    }

    const fn port(&self) -> u16 {
        self.port
    }

    fn certificate_path(&self) -> Option<&Path> {
        self.certificate_path.as_deref()
    }

    fn update_trusted_identity(&self, identity: &AcmeIdentity) -> Result<(), String> {
        let config = server_config_from_identity(identity)?;
        if let Some(path) = &self.certificate_path
            && let Some(leaf) = identity.certificate_chain_der.first()
        {
            fs::write(path, leaf).map_err(|error| format!("无法更新正规证书叶证书：{error}"))?;
        }
        *self
            .tls_config
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(config));
        Ok(())
    }
}

impl Drop for PreviewStreamServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct ActiveConnection(Arc<AtomicUsize>);

impl Drop for ActiveConnection {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

const PASSWORD_ITERATIONS: u32 = if cfg!(debug_assertions) {
    20_000
} else {
    600_000
};
const SESSION_LIFETIME: Duration = Duration::from_secs(8 * 60 * 60);
const LOGIN_FAILURE_LIMIT: u32 = 5;
const LOGIN_BLOCK_TIME: Duration = Duration::from_secs(60);

struct PasswordVerifier {
    salt: [u8; 16],
    iterations: u32,
    digest: [u8; 32],
}

impl PasswordVerifier {
    fn new(password: &str) -> Result<Self, String> {
        if password.is_empty() {
            return Err("访问密码不能为空".to_owned());
        }
        if password.len() > 1024 {
            return Err("访问密码过长".to_owned());
        }
        let mut salt = [0_u8; 16];
        getrandom::getrandom(&mut salt).map_err(|error| format!("无法生成密码盐值：{error}"))?;
        let mut digest = [0_u8; 32];
        pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, PASSWORD_ITERATIONS, &mut digest);
        Ok(Self {
            salt,
            iterations: PASSWORD_ITERATIONS,
            digest,
        })
    }

    fn verify(&self, password: &str) -> bool {
        let mut candidate = [0_u8; 32];
        pbkdf2_hmac::<Sha256>(
            password.as_bytes(),
            &self.salt,
            self.iterations,
            &mut candidate,
        );
        candidate
            .iter()
            .zip(&self.digest)
            .fold(0_u8, |difference, (left, right)| {
                difference | (left ^ right)
            })
            == 0
    }
}

struct PreviewSession {
    peer: IpAddr,
    expires_at: Instant,
}

#[derive(Default)]
struct LoginAttempt {
    failures: u32,
    blocked_until: Option<Instant>,
}

struct PreviewSecurity {
    verifier: Option<PasswordVerifier>,
    sessions: Mutex<HashMap<[u8; 32], PreviewSession>>,
    attempts: Mutex<HashMap<IpAddr, LoginAttempt>>,
    active_verifications: AtomicUsize,
    secure_cookie: bool,
    scheme: &'static str,
}

impl PreviewSecurity {
    fn new(password: Option<&str>, tls_enabled: bool) -> Result<Self, String> {
        let verifier = password
            .filter(|password| !password.is_empty())
            .map(PasswordVerifier::new)
            .transpose()?;
        Ok(Self {
            verifier,
            sessions: Mutex::new(HashMap::new()),
            attempts: Mutex::new(HashMap::new()),
            active_verifications: AtomicUsize::new(0),
            secure_cookie: tls_enabled,
            scheme: if tls_enabled { "https" } else { "http" },
        })
    }

    fn password_required(&self) -> bool {
        self.verifier.is_some()
    }

    fn authenticated(&self, headers: &HashMap<String, String>, peer: IpAddr) -> Option<[u8; 32]> {
        let cookie = headers.get("cookie")?;
        let token = cookie
            .split(';')
            .map(str::trim)
            .find_map(|item| item.strip_prefix("pc_preview="))?;
        let key = token_hash(token);
        let now = Instant::now();
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.retain(|_, session| session.expires_at > now);
        sessions
            .get(&key)
            .filter(|session| session.peer == peer)
            .map(|_| key)
    }

    fn begin_login(&self, peer: IpAddr) -> Result<(), u64> {
        let now = Instant::now();
        {
            let attempts = self
                .attempts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(blocked_until) = attempts
                .get(&peer)
                .and_then(|attempt| attempt.blocked_until)
                && blocked_until > now
            {
                return Err(blocked_until.duration_since(now).as_secs().max(1));
            }
        }
        if self.active_verifications.fetch_add(1, Ordering::AcqRel) >= 2 {
            self.active_verifications.fetch_sub(1, Ordering::AcqRel);
            return Err(1);
        }
        Ok(())
    }

    fn finish_login(&self, peer: IpAddr, accepted: bool) {
        self.active_verifications.fetch_sub(1, Ordering::AcqRel);
        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let attempt = attempts.entry(peer).or_default();
        if accepted {
            *attempt = LoginAttempt::default();
        } else {
            attempt.failures = attempt.failures.saturating_add(1);
            if attempt.failures >= LOGIN_FAILURE_LIMIT {
                attempt.failures = 0;
                attempt.blocked_until = Some(Instant::now() + LOGIN_BLOCK_TIME);
            }
        }
    }

    fn create_session(&self, peer: IpAddr) -> Result<String, String> {
        let mut token = [0_u8; 32];
        getrandom::getrandom(&mut token).map_err(|error| format!("无法生成预览会话：{error}"))?;
        let encoded = hex_lower(&token);
        let key = token_hash(&encoded);
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                key,
                PreviewSession {
                    peer,
                    expires_at: Instant::now() + SESSION_LIFETIME,
                },
            );
        Ok(encoded)
    }

    fn remove_session(&self, key: [u8; 32]) {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
    }

    fn login_cookie(&self, token: &str) -> String {
        format!(
            "Set-Cookie: pc_preview={token}; Path=/; Max-Age=28800;{} HttpOnly; SameSite=Strict\r\n",
            if self.secure_cookie { " Secure;" } else { "" }
        )
    }
}

struct PreviewRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

const ALL_PREVIEW_LAYERS: u32 = (1_u32 << 24) - 1;
const ACTIVE_OVERLAY_LAYERS: u32 = ALL_PREVIEW_LAYERS;

const PREVIEW_LAYER_LABELS: [&str; 24] = [
    "帧信息 / 时间 / WCS 数据",
    "预览中心线 / 同心圆",
    "日月行星圆面轮廓",
    "经纬度 / WCS 网格",
    "自转轴 / 北向罗盘",
    "角距离比例尺",
    "月面地貌标点 / 标签 / 选择轮廓",
    "月相 / 行星表面 / 光环",
    "星表恒星标点与标签",
    "深空天体标点与标签",
    "行星卫星标点与标签",
    "太阳活动区",
    "太阳耀斑",
    "日面实时最亮区 / GOES 强度",
    "日珥",
    "日珥爆发",
    "导星搜索区 / 特征点",
    "调谐中心 / 亮度重心",
    "SNR / 对焦峰值 / 饱和 / 等亮度 / 瞬变",
    "测量 / ROI / ADC / 光谱选区",
    "日月参考图 / 其他波段 / 对比图",
    "视场外目标导航器",
    "主相机光轴 / 联动视场",
    "参考匹配点 / 校准连线",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VisitorResolution {
    Source,
    P640,
    P1280,
    P1920,
    P2560,
    P3840,
}

impl VisitorResolution {
    const ALL: [Self; 6] = [
        Self::Source,
        Self::P640,
        Self::P1280,
        Self::P1920,
        Self::P2560,
        Self::P3840,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::P640 => "640",
            Self::P1280 => "1280",
            Self::P1920 => "1920",
            Self::P2560 => "2560",
            Self::P3840 => "3840",
        }
    }

    const fn width(self) -> Option<u32> {
        match self {
            Self::Source => None,
            Self::P640 => Some(640),
            Self::P1280 => Some(1280),
            Self::P1920 => Some(1920),
            Self::P2560 => Some(2560),
            Self::P3840 => Some(3840),
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|resolution| resolution.name() == value)
    }
}

#[derive(Debug, Clone)]
struct VisitorSettings {
    layers: u32,
    resolution: VisitorResolution,
    text_scale: u32,
    stroke_scale: u32,
    tone: DisplayTone,
}

impl VisitorSettings {
    fn parse(target: &str, shared: &SharedPreviewFrame) -> Result<Self, String> {
        let query = parse_query(target)?;
        let layers = match query.get("layers") {
            Some(values) if values.len() != 1 => {
                return Err("layers 参数必须只出现一次".to_owned());
            }
            Some(values) => {
                let value = values[0].as_str();
                if value.is_empty()
                    || value.len() > 6
                    || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return Err("layers 参数无效".to_owned());
                }
                u32::from_str_radix(value, 16)
                    .ok()
                    .filter(|mask| *mask <= ALL_PREVIEW_LAYERS)
                    .ok_or_else(|| "layers 参数超出范围".to_owned())?
                    & ACTIVE_OVERLAY_LAYERS
            }
            None => ALL_PREVIEW_LAYERS,
        };
        let resolution = match query.get("res") {
            Some(values) if values.len() == 1 => {
                VisitorResolution::parse(&values[0]).ok_or_else(|| "res 参数无效".to_owned())?
            }
            Some(_) => return Err("res 参数必须只出现一次".to_owned()),
            None => VisitorResolution::Source,
        };
        let text_scale = parse_visitor_scale(&query, "text", 250)?;
        let stroke_scale = parse_visitor_scale(&query, "stroke", 300)?;
        let tone = match query.get("tone") {
            Some(values) if values.len() != 1 => return Err("tone 参数必须只出现一次".to_owned()),
            Some(values) => decode_visitor_tone(&values[0])?,
            None => shared.current_tone(),
        };
        Ok(Self {
            layers,
            resolution,
            text_scale,
            stroke_scale,
            tone,
        })
    }
}

fn parse_query(target: &str) -> Result<HashMap<String, Vec<String>>, String> {
    let mut query = HashMap::<String, Vec<String>>::new();
    let Some((_, raw)) = target.split_once('?') else {
        return Ok(query);
    };
    for item in raw.split('&') {
        if item.is_empty() {
            continue;
        }
        let (key, value) = item.split_once('=').unwrap_or((item, ""));
        let key = percent_decode(key).ok_or_else(|| "预览查询参数编码无效".to_owned())?;
        let value = percent_decode(value).ok_or_else(|| "预览查询参数编码无效".to_owned())?;
        query.entry(key).or_default().push(value);
    }
    Ok(query)
}

fn parse_visitor_scale(
    query: &HashMap<String, Vec<String>>,
    name: &str,
    maximum: u32,
) -> Result<u32, String> {
    let Some(values) = query.get(name) else {
        return Ok(100);
    };
    if values.len() != 1 || values[0].is_empty() || values[0].len() > 3 {
        return Err(format!("{name} 参数无效"));
    }
    let value = values[0]
        .parse::<u32>()
        .map_err(|_| format!("{name} 参数无效"))?;
    if !(50..=maximum).contains(&value) || value % 25 != 0 {
        return Err(format!("{name} 参数超出范围"));
    }
    Ok(value)
}

fn decode_visitor_tone(value: &str) -> Result<DisplayTone, String> {
    if value.is_empty()
        || value.len() > 4000
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err("tone 参数格式无效".to_owned());
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| "tone 参数不是有效的 Base64URL".to_owned())?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "tone 参数不是有效 JSON".to_owned())?;
    let object = value
        .as_object()
        .ok_or_else(|| "tone 参数必须是 JSON 对象".to_owned())?;
    let stf = object
        .get("stf")
        .and_then(serde_json::Value::as_array)
        .filter(|values| values.len() == 3)
        .ok_or_else(|| "tone.stf 必须包含三个值".to_owned())?;
    let channels = object
        .get("channels")
        .and_then(serde_json::Value::as_array)
        .filter(|channels| channels.len() == 4)
        .ok_or_else(|| "tone.channels 必须包含四个通道".to_owned())?;
    let mut parsed_channels = Vec::with_capacity(4);
    for channel in channels {
        let points = channel
            .as_array()
            .ok_or_else(|| "tone.channels 通道必须是数组".to_owned())?;
        let mut parsed_points = Vec::with_capacity(points.len());
        for point in points {
            let pair = point
                .as_array()
                .filter(|pair| pair.len() == 2)
                .ok_or_else(|| "tone 曲线点必须包含两个整数".to_owned())?;
            let x = pair[0]
                .as_u64()
                .filter(|value| *value <= 255)
                .ok_or_else(|| "tone 曲线 X 超出范围".to_owned())? as u8;
            let y = pair[1]
                .as_u64()
                .filter(|value| *value <= 255)
                .ok_or_else(|| "tone 曲线 Y 超出范围".to_owned())? as u8;
            parsed_points.push([x, y]);
        }
        parsed_channels.push(parsed_points);
    }
    let color_mode = object
        .get("colorMode")
        .and_then(serde_json::Value::as_str)
        .map(display_color_mode_from_key)
        .unwrap_or_default();
    let tone = DisplayTone {
        stf_enabled: object
            .get("stfEnabled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        shadows: stf[0]
            .as_f64()
            .ok_or_else(|| "tone STF 黑点无效".to_owned())?,
        midtones: stf[1]
            .as_f64()
            .ok_or_else(|| "tone STF 中间调无效".to_owned())?,
        highlights: stf[2]
            .as_f64()
            .ok_or_else(|| "tone STF 白点无效".to_owned())?,
        curves_enabled: object
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        channels: parsed_channels,
        color_mode,
    };
    tone.validate()?;
    Ok(tone)
}

fn encode_visitor_tone(tone: &DisplayTone) -> String {
    let value = json!({
        "stfEnabled": tone.stf_enabled,
        "stf": [tone.shadows, tone.midtones, tone.highlights],
        "enabled": tone.curves_enabled,
        "channels": tone.channels,
        "colorMode": display_color_mode_key(tone.color_mode)
    });
    URL_SAFE_NO_PAD.encode(value.to_string().as_bytes())
}

const fn display_color_mode_key(mode: DisplayColorMode) -> &'static str {
    match mode {
        DisplayColorMode::Natural => "natural",
        DisplayColorMode::SolarHAlpha => "halpha",
        DisplayColorMode::CalciumK => "calciumK",
        DisplayColorMode::LunarWarm => "lunarWarm",
        DisplayColorMode::Thermal => "thermal",
        DisplayColorMode::Inverted => "inverted",
        DisplayColorMode::NightVision => "nightVision",
    }
}

fn display_color_mode_from_key(value: &str) -> DisplayColorMode {
    match value {
        "halpha" => DisplayColorMode::SolarHAlpha,
        "calciumK" => DisplayColorMode::CalciumK,
        "lunarWarm" => DisplayColorMode::LunarWarm,
        "thermal" => DisplayColorMode::Thermal,
        "inverted" => DisplayColorMode::Inverted,
        "nightVision" => DisplayColorMode::NightVision,
        _ => DisplayColorMode::Natural,
    }
}

fn handle_connection<S: Read + Write>(
    mut stream: S,
    shared: SharedPreviewFrame,
    server_stop: Arc<AtomicBool>,
    security: Arc<PreviewSecurity>,
    peer: IpAddr,
) -> Result<(), String> {
    let request = match read_preview_request(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            let _ = send_bytes(
                &mut stream,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                error.as_bytes(),
                "",
            );
            return Ok(());
        }
    };
    let path = request.target.split('?').next().unwrap_or("/");
    if !security.password_required() {
        if request.method != "GET" {
            return send_bytes(
                &mut stream,
                405,
                "Method Not Allowed",
                "text/plain; charset=utf-8",
                b"Method not allowed",
                "",
            );
        }
        if path == "/login" {
            return send_bytes(
                &mut stream,
                303,
                "See Other",
                "text/plain; charset=utf-8",
                b"",
                "Location: /\r\n",
            );
        }
        return serve_route(&mut stream, &request.target, &shared, &server_stop);
    }

    let session = security.authenticated(&request.headers, peer);
    if request.method == "POST" && path == "/login" {
        if !request
            .headers
            .get("content-type")
            .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded"))
        {
            return send_bytes(
                &mut stream,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                b"Invalid login content type",
                "",
            );
        }
        let expected_origin = request
            .headers
            .get("host")
            .map(|host| format!("{}://{host}", security.scheme));
        if request
            .headers
            .get("origin")
            .zip(expected_origin.as_ref())
            .is_some_and(|(origin, expected)| origin != expected)
        {
            return send_bytes(
                &mut stream,
                403,
                "Forbidden",
                "text/plain; charset=utf-8",
                b"Cross-origin login rejected",
                "",
            );
        }
        let body = String::from_utf8_lossy(&request.body);
        let Some(password) = form_value(&body, "password") else {
            return send_bytes(
                &mut stream,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                b"Missing password",
                "",
            );
        };
        if password.is_empty() || password.len() > 1024 {
            return send_bytes(
                &mut stream,
                401,
                "Unauthorized",
                "text/plain; charset=utf-8",
                b"Invalid password",
                "",
            );
        }
        if let Err(retry) = security.begin_login(peer) {
            return send_bytes(
                &mut stream,
                429,
                "Too Many Requests",
                "text/plain; charset=utf-8",
                b"Please wait before retrying login",
                &format!("Retry-After: {retry}\r\n"),
            );
        }
        let accepted = security
            .verifier
            .as_ref()
            .is_some_and(|verifier| verifier.verify(&password));
        security.finish_login(peer, accepted);
        if !accepted {
            return send_bytes(
                &mut stream,
                401,
                "Unauthorized",
                "text/plain; charset=utf-8",
                b"Invalid password",
                "",
            );
        }
        let token = security.create_session(peer)?;
        return send_bytes(
            &mut stream,
            303,
            "See Other",
            "text/plain; charset=utf-8",
            b"",
            &format!("Location: /\r\n{}", security.login_cookie(&token)),
        );
    }
    if request.method == "GET" && matches!(path, "/" | "/login") && session.is_none() {
        return send_bytes(
            &mut stream,
            200,
            "OK",
            "text/html; charset=utf-8",
            login_page().as_bytes(),
            "",
        );
    }
    let Some(session) = session else {
        return send_bytes(
            &mut stream,
            401,
            "Unauthorized",
            "text/plain; charset=utf-8",
            b"Login required",
            "",
        );
    };
    if request.method == "POST" && path == "/logout" {
        security.remove_session(session);
        return send_bytes(
            &mut stream,
            303,
            "See Other",
            "text/plain; charset=utf-8",
            b"",
            &format!(
                "Location: /\r\nSet-Cookie: pc_preview=; Path=/; Max-Age=0;{} HttpOnly; SameSite=Strict\r\n",
                if security.secure_cookie {
                    " Secure;"
                } else {
                    ""
                }
            ),
        );
    }
    if request.method != "GET" {
        return send_bytes(
            &mut stream,
            405,
            "Method Not Allowed",
            "text/plain; charset=utf-8",
            b"Method not allowed",
            "",
        );
    }
    serve_route(&mut stream, &request.target, &shared, &server_stop)
}

fn serve_route<S: Write>(
    stream: &mut S,
    target: &str,
    shared: &SharedPreviewFrame,
    server_stop: &AtomicBool,
) -> Result<(), String> {
    let path = target.split('?').next().unwrap_or("/");
    let embed = parse_embed(target);
    let visitor = match VisitorSettings::parse(target, shared) {
        Ok(visitor) => visitor,
        Err(error) => {
            return send_bytes(
                stream,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                error.as_bytes(),
                "",
            );
        }
    };
    match path {
        "/" => send_bytes(
            stream,
            200,
            "OK",
            "text/html; charset=utf-8",
            viewer_page(embed, target, &visitor, shared).as_bytes(),
            "",
        ),
        "/login" => send_bytes(
            stream,
            303,
            "See Other",
            "text/plain; charset=utf-8",
            b"",
            "Location: /\r\n",
        ),
        "/viewer.js" => send_bytes(
            stream,
            200,
            "OK",
            "text/javascript; charset=utf-8",
            concat!(
                include_str!("../assets/preview_viewer.js"),
                "\n",
                include_str!("../assets/preview_color_mode.js")
            )
            .as_bytes(),
            "",
        ),
        "/frame.jpg" => {
            let frame = wait_for_source(shared, Duration::from_secs(5))
                .ok_or_else(|| "Waiting for a preview frame".to_owned())?;
            let bytes = encode_visitor_frame(&frame, &visitor, shared)?;
            send_bytes(stream, 200, "OK", "image/jpeg", &bytes, "")
        }
        "/overlay.json" => {
            let bytes = shared.overlay_json();
            send_bytes(stream, 200, "OK", "application/json", &bytes, "")
        }
        "/reference.png" => match shared.reference_bytes() {
            Some(bytes) => send_bytes(stream, 200, "OK", "image/png", &bytes, ""),
            None => send_bytes(
                stream,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                b"No reference image",
                "",
            ),
        },
        "/lunar-reference.png" => match shared.lunar_reference_bytes() {
            Some(bytes) => send_bytes(stream, 200, "OK", "image/png", &bytes, ""),
            None => send_bytes(
                stream,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                b"No lunar reference image",
                "",
            ),
        },
        "/stream.mjpg" => stream_mjpeg(stream, shared, &visitor, server_stop),
        _ => send_bytes(
            stream,
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            b"No preview frame / unknown path",
            "",
        ),
    }
}

fn read_preview_request(stream: &mut impl Read) -> Result<PreviewRequest, String> {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 2048];
    let header_end = loop {
        if let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        if request.len() > 16 * 1024 {
            return Err("Request headers are too large".to_owned());
        }
        let count = stream
            .read(&mut chunk)
            .map_err(|error| format!("Unable to read preview request: {error}"))?;
        if count == 0 {
            return Err("Malformed preview request".to_owned());
        }
        request.extend_from_slice(&chunk[..count]);
    };
    let headers_text = std::str::from_utf8(&request[..header_end - 4])
        .map_err(|_| "Preview request is not UTF-8".to_owned())?;
    let mut lines = headers_text.split("\r\n");
    let mut request_line = lines
        .next()
        .ok_or_else(|| "Malformed preview request".to_owned())?
        .split_whitespace();
    let method = request_line
        .next()
        .ok_or_else(|| "Malformed preview request".to_owned())?
        .to_owned();
    let target = request_line
        .next()
        .ok_or_else(|| "Malformed preview request".to_owned())?
        .to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || headers.contains_key(&name) {
            return Err("Duplicate preview request header".to_owned());
        }
        headers.insert(name, value.trim().to_owned());
    }
    if headers.contains_key("transfer-encoding") {
        return Err("Invalid preview request length".to_owned());
    }
    let content_length = headers
        .get("content-length")
        .map_or(Ok(0_usize), |value| value.parse::<usize>())
        .map_err(|_| "Invalid preview request length".to_owned())?;
    if content_length > 4096 {
        return Err("Preview request body is too large".to_owned());
    }
    while request.len() < header_end + content_length {
        let count = stream
            .read(&mut chunk)
            .map_err(|error| format!("Unable to read preview request body: {error}"))?;
        if count == 0 {
            return Err("Malformed preview request body".to_owned());
        }
        request.extend_from_slice(&chunk[..count]);
    }
    Ok(PreviewRequest {
        method,
        target,
        headers,
        body: request[header_end..header_end + content_length].to_vec(),
    })
}

fn stream_mjpeg(
    stream: &mut (impl Write + ?Sized),
    shared: &SharedPreviewFrame,
    visitor: &VisitorSettings,
    server_stop: &AtomicBool,
) -> Result<(), String> {
    let header = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: multipart/x-mixed-replace; boundary=planetcapture\r\n",
        "Cache-Control: no-store\r\n",
        "X-Content-Type-Options: nosniff\r\n",
        "Connection: close\r\n\r\n"
    );
    stream
        .write_all(header.as_bytes())
        .map_err(|error| error.to_string())?;
    let mut version = 0_u64;
    while !server_stop.load(Ordering::Acquire) {
        let current = shared.version.load(Ordering::Acquire);
        if current == version {
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        let frame = shared
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(frame) = frame else {
            thread::sleep(Duration::from_millis(20));
            continue;
        };
        let bytes = encode_visitor_frame(&frame, visitor, shared)?;
        let packet = format!(
            "--planetcapture\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
            bytes.len()
        );
        stream
            .write_all(packet.as_bytes())
            .and_then(|()| stream.write_all(&bytes))
            .and_then(|()| stream.write_all(b"\r\n"))
            .map_err(|error| error.to_string())?;
        version = current;
    }
    Ok(())
}

fn send_bytes(
    stream: &mut (impl Write + ?Sized),
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &str,
) -> Result<(), String> {
    let headers = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'; img-src 'self'; script-src 'self'; connect-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(headers.as_bytes())
        .and_then(|()| stream.write_all(body))
        .map_err(|error| format!("Unable to write preview response: {error}"))
}

fn wait_for_source(shared: &SharedPreviewFrame, timeout: Duration) -> Option<Arc<Frame>> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(frame) = shared
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Some(frame);
        }
        thread::sleep(Duration::from_millis(20));
    }
    None
}

fn parse_embed(target: &str) -> bool {
    target
        .split_once('?')
        .is_some_and(|(_, query)| query.split('&').any(|item| item == "embed=1"))
}

fn login_page() -> &'static str {
    "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>PlanetCapture 登录</title><style>body{background:#101820;color:#dce7ef;font:16px system-ui,sans-serif;max-width:360px;margin:12vh auto;padding:20px}input,button{box-sizing:border-box;width:100%;padding:12px;margin-top:14px}p{color:#9baaba}</style></head><body><h2>PlanetCapture 预览</h2><p>请输入观测电脑设置的访问密码。只提供预览，不开放设备控制。</p><form method=\"post\" action=\"/login\"><input type=\"password\" name=\"password\" autocomplete=\"current-password\" maxlength=\"256\" required autofocus placeholder=\"访问密码\"><button type=\"submit\">登录查看</button></form></body></html>"
}

fn form_value(body: &str, name: &str) -> Option<String> {
    body.split('&').find_map(|item| {
        let (key, value) = item.split_once('=')?;
        (percent_decode(key)? == name)
            .then(|| percent_decode(value))
            .flatten()
    })
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' => {
                let high = *bytes.get(index + 1)?;
                let low = *bytes.get(index + 2)?;
                decoded.push((hex_value(high)? << 4) | hex_value(low)?);
                index += 2;
            }
            value => decoded.push(value),
        }
        index += 1;
    }
    String::from_utf8(decoded).ok()
}

const fn hex_value(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

fn viewer_page(
    embed: bool,
    target: &str,
    visitor: &VisitorSettings,
    shared: &SharedPreviewFrame,
) -> String {
    let query = parse_query(target).unwrap_or_default();
    let explicit_layers = query.contains_key("layers");
    let mut choices = String::new();
    for (index, label) in PREVIEW_LAYER_LABELS.iter().enumerate() {
        let bit = 1_u32 << index;
        choices.push_str(&format!(
            "<label><input type='checkbox' data-layer='{bit}'{}{}>{}</label>",
            if visitor.layers & ACTIVE_OVERLAY_LAYERS & bit != 0 {
                " checked"
            } else {
                ""
            },
            if ACTIVE_OVERLAY_LAYERS & bit == 0 {
                " disabled"
            } else {
                ""
            },
            html_escape(label)
        ));
    }
    let stream = format!(
        "/stream.mjpg?layers={:x}&res={}&text={}&stroke={}&tone={}",
        visitor.layers,
        visitor.resolution.name(),
        visitor.text_scale,
        visitor.stroke_scale,
        encode_visitor_tone(&visitor.tone)
    );
    let (maximum_width, maximum_height) = shared.maximum_size();
    let body_attributes = format!(
        "{} data-allowed=\"{}\" data-selected=\"{}\" data-explicit=\"{}\" data-resolution=\"{}\" data-text=\"{}\" data-stroke=\"{}\" data-max-width=\"{maximum_width}\" data-max-height=\"{maximum_height}\" data-tone=\"{}\"",
        if embed { " class=\"embed\"" } else { "" },
        ACTIVE_OVERLAY_LAYERS,
        visitor.layers,
        if explicit_layers { 1 } else { 0 },
        visitor.resolution.name(),
        visitor.text_scale,
        visitor.stroke_scale,
        encode_visitor_tone(&visitor.tone)
    );
    let mut page = include_str!("../assets/preview_viewer.html").to_owned();
    for (placeholder, replacement) in [
        ("%13", encode_visitor_tone(&visitor.tone)),
        ("%12", maximum_height.to_string()),
        ("%11", maximum_width.to_string()),
        ("%10", visitor.stroke_scale.to_string()),
        ("%9", visitor.text_scale.to_string()),
        ("%8", visitor.resolution.name().to_owned()),
        ("%7", choices),
        ("%6", html_escape(&stream)),
        ("%5", String::new()),
        ("%4", if explicit_layers { "1" } else { "0" }.to_owned()),
        ("%3", visitor.layers.to_string()),
        ("%2", ACTIVE_OVERLAY_LAYERS.to_string()),
        ("%1", body_attributes),
    ] {
        page = page.replace(placeholder, &replacement);
    }
    let mut color_options = String::new();
    for (key, label) in [
        ("natural", "自然色"),
        ("halpha", "Hα"),
        ("calciumK", "Ca-K"),
        ("lunarWarm", "月面暖中性"),
        ("thermal", "热力"),
        ("inverted", "反相"),
        ("nightVision", "夜视红"),
    ] {
        color_options.push_str(&format!(
            "<option value='{key}'{}>{label}</option>",
            if display_color_mode_key(visitor.tone.color_mode) == key {
                " selected"
            } else {
                ""
            }
        ));
    }
    page = page.replace(
        "<h2>网页 STF 与曲线</h2>",
        &format!(
            "<h2>色彩与色调</h2><label class='setting' for='webColorMode'>显示色温 / 色调<select id='webColorMode'>{color_options}</select></label><p>选择会写入当前访客分享链接，不改变观测端或其他访客。</p><h2>网页 STF 与曲线</h2>"
        ),
    );
    page
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn encode_frame(
    frame: &Frame,
    maximum_width: Option<u32>,
    tone: &DisplayTone,
) -> Result<Vec<u8>, String> {
    let image = render_frame_rgb(frame, maximum_width, tone)?;
    encode_rgb_jpeg(image)
}

fn encode_visitor_frame(
    frame: &Frame,
    settings: &VisitorSettings,
    shared: &SharedPreviewFrame,
) -> Result<Vec<u8>, String> {
    let operator_width = shared.maximum_size().0;
    let requested_width = settings.resolution.width().unwrap_or(u32::MAX);
    let maximum_width = match (requested_width, operator_width) {
        (u32::MAX, 0) => None,
        (u32::MAX, operator) => Some(operator),
        (requested, 0) => Some(requested),
        (requested, operator) => Some(requested.min(operator)),
    };
    let image = render_frame_rgb(frame, maximum_width, &settings.tone)?;
    encode_rgb_jpeg(image)
}

fn render_frame_rgb(
    frame: &Frame,
    maximum_width: Option<u32>,
    tone: &DisplayTone,
) -> Result<RgbImage, String> {
    let width = frame.descriptor.width.max(1);
    let height = frame.descriptor.height.max(1);
    let mut image = frame_to_rgb(frame).ok_or_else(|| "frame buffer is invalid".to_owned())?;
    tone.apply(&mut image)?;
    let output_width = maximum_width.map_or(width, |limit| width.min(limit));
    let output_height =
        (u64::from(height) * u64::from(output_width) / u64::from(width)).max(1) as u32;
    if output_width != width || output_height != height {
        image = image::imageops::resize(&image, output_width, output_height, FilterType::Triangle);
    }
    Ok(image)
}

fn encode_rgb_jpeg(image: RgbImage) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 88)
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

#[allow(dead_code)]
fn apply_visitor_overlays(image: &mut RgbImage, settings: &VisitorSettings) {
    if settings.layers == 0 {
        return;
    }
    let width = image.width();
    let height = image.height();
    let stroke = (settings.stroke_scale / 100).clamp(1, 6);
    let color = [120, 205, 255];
    if settings.layers & (1 << 0) != 0 {
        let scale = settings.text_scale as f64 / 100.0;
        let width_minimum = (width as f64).min(70.0);
        let width_maximum = (width as f64 * 0.75).max(width_minimum);
        let height_minimum = (height as f64).min(42.0);
        let height_maximum = (height as f64 * 0.55).max(height_minimum);
        let box_width = (width as f64 * 0.28 * scale).clamp(width_minimum, width_maximum) as u32;
        let box_height =
            (height as f64 * 0.13 * scale).clamp(height_minimum, height_maximum) as u32;
        let left = (width / 40).max(4);
        let top = (height / 40).max(4);
        draw_rect_outline(image, left, top, box_width, box_height, stroke, [0, 0, 0]);
        for row in 0..3 {
            let line_y = top + 9 + row * (box_height.saturating_sub(18) / 3);
            draw_line(
                image,
                left + 9,
                line_y,
                left + box_width.saturating_sub(9),
                line_y,
                stroke,
                color,
            );
        }
    }
    if settings.layers & (1 << 1) != 0 {
        draw_line(
            image,
            width / 2 - width / 25,
            height / 2,
            width / 2 + width / 25,
            height / 2,
            stroke,
            color,
        );
        draw_line(
            image,
            width / 2,
            height / 2 - height / 25,
            width / 2,
            height / 2 + height / 25,
            stroke,
            color,
        );
        draw_ellipse(
            image,
            width / 2,
            height / 2,
            width * 2 / 5,
            height * 2 / 5,
            stroke,
            color,
        );
    }
    if settings.layers & (1 << 2) != 0 {
        draw_ellipse(
            image,
            width / 2,
            height / 2,
            width * 43 / 100,
            height * 43 / 100,
            stroke,
            [255, 214, 110],
        );
    }
    if settings.layers & (1 << 3) != 0 {
        for index in 1..8 {
            let x = width * index / 8;
            let y = height * index / 8;
            draw_line(image, x, 0, x, height, 1, [75, 125, 165]);
            draw_line(image, 0, y, width, y, 1, [75, 125, 165]);
        }
    }
    if settings.layers & (1 << 4) != 0 {
        let center_x = width / 2;
        let center_y = height / 2;
        let end_x = center_x;
        let end_y = center_y.saturating_sub(height / 5).max(4);
        draw_line(
            image,
            center_x,
            center_y,
            end_x,
            end_y,
            stroke + 1,
            [110, 255, 180],
        );
        draw_line(
            image,
            end_x,
            end_y,
            end_x.saturating_sub(8),
            end_y + 12,
            stroke + 1,
            [110, 255, 180],
        );
        draw_line(
            image,
            end_x,
            end_y,
            end_x + 8,
            end_y + 12,
            stroke + 1,
            [110, 255, 180],
        );
    }
    if settings.layers & (1 << 5) != 0 {
        let length = (width / 5).max(40);
        let x = width / 12;
        let y = height.saturating_sub((height / 12).max(18));
        draw_line(image, x, y, x + length, y, stroke + 1, color);
        draw_line(
            image,
            x,
            y.saturating_sub(7),
            x,
            (y + 7).min(height.saturating_sub(1)),
            stroke,
            color,
        );
        draw_line(
            image,
            x + length,
            y.saturating_sub(7),
            x + length,
            (y + 7).min(height.saturating_sub(1)),
            stroke,
            color,
        );
    }
}

fn draw_line(
    image: &mut RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    thickness: u32,
    color: [u8; 3],
) {
    let mut x0 = x0.min(image.width().saturating_sub(1));
    let mut y0 = y0.min(image.height().saturating_sub(1));
    let x1 = x1.min(image.width().saturating_sub(1));
    let y1 = y1.min(image.height().saturating_sub(1));
    let dx = x1.abs_diff(x0) as i64;
    let sx = if x0 < x1 { 1_i64 } else { -1_i64 };
    let dy = -(y1.abs_diff(y0) as i64);
    let sy = if y0 < y1 { 1_i64 } else { -1_i64 };
    let mut error = dx + dy;
    loop {
        fill_disc(image, x0, y0, thickness / 2, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let twice = error * 2;
        if twice >= dy {
            error += dy;
            x0 = (i64::from(x0) + sx).clamp(0, i64::from(image.width() - 1)) as u32;
        }
        if twice <= dx {
            error += dx;
            y0 = (i64::from(y0) + sy).clamp(0, i64::from(image.height() - 1)) as u32;
        }
    }
}

fn draw_rect_outline(
    image: &mut RgbImage,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    thickness: u32,
    color: [u8; 3],
) {
    let right = (x + width).min(image.width().saturating_sub(1));
    let bottom = (y + height).min(image.height().saturating_sub(1));
    draw_line(image, x, y, right, y, thickness, color);
    draw_line(image, x, bottom, right, bottom, thickness, color);
    draw_line(image, x, y, x, bottom, thickness, color);
    draw_line(image, right, y, right, bottom, thickness, color);
}

fn draw_ellipse(
    image: &mut RgbImage,
    center_x: u32,
    center_y: u32,
    radius_x: u32,
    radius_y: u32,
    thickness: u32,
    color: [u8; 3],
) {
    if radius_x == 0 || radius_y == 0 {
        return;
    }
    let steps = (radius_x.max(radius_y) * 5).max(120);
    let mut previous = None;
    for step in 0..=steps {
        let angle = std::f64::consts::TAU * f64::from(step) / f64::from(steps);
        let x = (f64::from(center_x) + f64::from(radius_x) * angle.cos()).round() as u32;
        let y = (f64::from(center_y) + f64::from(radius_y) * angle.sin()).round() as u32;
        if let Some((previous_x, previous_y)) = previous {
            draw_line(image, previous_x, previous_y, x, y, thickness, color);
        }
        previous = Some((x, y));
    }
}

fn fill_disc(image: &mut RgbImage, center_x: u32, center_y: u32, radius: u32, color: [u8; 3]) {
    for y in
        center_y.saturating_sub(radius)..=center_y.saturating_add(radius).min(image.height() - 1)
    {
        for x in
            center_x.saturating_sub(radius)..=center_x.saturating_add(radius).min(image.width() - 1)
        {
            let dx = i64::from(x) - i64::from(center_x);
            let dy = i64::from(y) - i64::from(center_y);
            if dx * dx + dy * dy <= i64::from(radius * radius) {
                let pixel = image.get_pixel_mut(x, y);
                pixel.0 = [
                    ((u16::from(pixel.0[0]) * 3 + u16::from(color[0])) / 4) as u8,
                    ((u16::from(pixel.0[1]) * 3 + u16::from(color[1])) / 4) as u8,
                    ((u16::from(pixel.0[2]) * 3 + u16::from(color[2])) / 4) as u8,
                ];
            }
        }
    }
}

fn frame_to_rgb(frame: &Frame) -> Option<RgbImage> {
    frame_to_rgb_image(frame).ok()
}

fn preview_tls_directory() -> PathBuf {
    default_settings_path()
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("preview-tls")
}

fn load_or_generate_tls_config() -> Result<(ServerConfig, PathBuf), String> {
    let directory = preview_tls_directory();
    fs::create_dir_all(&directory)
        .map_err(|error| format!("无法创建证书目录 {}：{error}", directory.display()))?;
    let certificate_path = directory.join("preview-certificate.der");
    let key_path = directory.join("preview-private-key.der");
    let certificate_is_current = certificate_path
        .metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(300 * 24 * 60 * 60));
    if certificate_is_current && certificate_path.is_file() && key_path.is_file() {
        let certificate =
            fs::read(&certificate_path).map_err(|error| format!("无法读取预览证书：{error}"))?;
        let key = fs::read(&key_path).map_err(|error| format!("无法读取预览私钥：{error}"))?;
        if let Ok(config) = server_config(certificate, key) {
            return Ok((config, certificate_path));
        }
    }

    let certified = generate_simple_self_signed(certificate_names())
        .map_err(|error| format!("无法生成预览证书：{error}"))?;
    let certificate = certified.cert.der().to_vec();
    let key = certified.signing_key.serialize_der();
    fs::write(&certificate_path, &certificate)
        .map_err(|error| format!("无法保存预览证书：{error}"))?;
    fs::write(&key_path, &key).map_err(|error| format!("无法保存预览私钥：{error}"))?;
    let config = server_config(certificate, key)?;
    Ok((config, certificate_path))
}

fn load_managed_tls_config(
    environment: AcmeEnvironment,
    host: &str,
) -> Result<(ServerConfig, PathBuf), String> {
    let directory = preview_tls_directory();
    let identity = load_identity(&directory, environment, host)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "没有可用于当前地址的正规证书，请先申请".to_owned())?;
    if identity.is_expired(chrono::Utc::now()) {
        return Err("正规证书已到期，请先完成续期".to_owned());
    }
    let config = server_config_from_identity(&identity)?;
    let certificate_path = managed_leaf_path(identity.environment);
    if let Some(leaf) = identity.certificate_chain_der.first() {
        fs::write(&certificate_path, leaf)
            .map_err(|error| format!("无法保存正规证书叶证书：{error}"))?;
    }
    Ok((config, certificate_path))
}

fn managed_leaf_path(environment: AcmeEnvironment) -> PathBuf {
    preview_tls_directory()
        .join("acme")
        .join(match environment {
            AcmeEnvironment::Production => "production",
            AcmeEnvironment::Staging => "staging",
        })
        .join("leaf.cer")
}

fn server_config_from_identity(identity: &AcmeIdentity) -> Result<ServerConfig, String> {
    let certificates = identity
        .certificate_chain_der
        .iter()
        .cloned()
        .map(CertificateDer::from)
        .collect::<Vec<_>>();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.private_key_der.clone()));
    ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .map_err(|error| format!("无法配置 ACME HTTPS：{error}"))
}

fn server_config(certificate: Vec<u8>, key: Vec<u8>) -> Result<ServerConfig, String> {
    let certificate = CertificateDer::from(certificate);
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key));
    ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .map_err(|error| format!("无法配置 HTTPS：{error}"))
}

fn certificate_names() -> Vec<String> {
    let mut names = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if let Ok(hostname) = std::env::var("COMPUTERNAME")
        && !hostname.trim().is_empty()
    {
        names.push(hostname);
    }
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0")
        && socket.connect("8.8.8.8:80").is_ok()
        && let Ok(address) = socket.local_addr()
    {
        names.push(address.ip().to_string());
    }
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::Arc;
    use std::time::{Duration, Instant, SystemTime};

    use super::{AcmeEnvironment, PreviewCertificateMode, PreviewStreamServer, encode_frame};
    use planetcapture_core::{BayerPattern, DisplayTone, Frame, FrameDescriptor, PixelFormat};
    use serde_json::json;

    #[test]
    fn encodes_mono_frames_and_serves_snapshot() {
        let frame = Frame::new(
            FrameDescriptor {
                sequence: 1,
                width: 64,
                height: 32,
                stride_bytes: 64,
                pixel_format: PixelFormat::Mono8,
                bayer_pattern: BayerPattern::None,
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            (0..64 * 32).map(|index| index as u8).collect(),
        )
        .unwrap();
        let jpeg = encode_frame(&frame, Some(32), &DisplayTone::default()).unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8]));

        let (server, shared) = PreviewStreamServer::start(
            0,
            false,
            false,
            PreviewCertificateMode::SelfSigned,
            AcmeEnvironment::Production,
            "",
            None,
        )
        .unwrap();
        publish_test_frame(&shared, &frame);
        let mut client = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        client
            .write_all(b"GET /frame.jpg HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut response = Vec::new();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client.read_to_end(&mut response).unwrap();
        assert!(
            response.starts_with(b"HTTP/1.1 200 OK"),
            "TLS response bytes={response:?}"
        );
        assert!(response.windows(2).any(|window| window == [0xff, 0xd8]));
    }

    #[test]
    fn serves_https_with_generated_certificate() {
        use rustls::pki_types::{CertificateDer, ServerName};
        use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

        let (server, shared) = PreviewStreamServer::start(
            0,
            false,
            true,
            PreviewCertificateMode::SelfSigned,
            AcmeEnvironment::Production,
            "",
            None,
        )
        .unwrap();
        publish_test_frame(&shared, &test_frame());
        let certificate = std::fs::read(server.certificate_path().unwrap()).unwrap();
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(certificate))
            .expect("trust generated certificate");
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connection =
            ClientConnection::new(Arc::new(config), ServerName::try_from("localhost").unwrap())
                .unwrap();
        let tcp = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        let mut stream = StreamOwned::new(connection, tcp);
        stream
            .write_all(b"GET /frame.jpg HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut response = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => response.extend_from_slice(&chunk[..count]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset
                    ) =>
                {
                    break;
                }
                Err(error) => panic!("TLS preview read failed: {error}"),
            }
        }
        assert!(response.starts_with(b"HTTP/1.1 200 OK"));
    }

    #[test]
    fn password_login_protects_stream_and_rejects_cross_origin() {
        let (server, shared) = PreviewStreamServer::start(
            0,
            false,
            false,
            PreviewCertificateMode::SelfSigned,
            AcmeEnvironment::Production,
            "",
            Some("secret"),
        )
        .unwrap();
        publish_test_frame(&shared, &test_frame());

        let login_page = http_request(server.port(), "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(login_page.starts_with("HTTP/1.1 200 OK"));
        assert!(login_page.contains("访问密码"));

        let cross_origin = http_request(
            server.port(),
            "POST /login HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: http://evil.example\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 15\r\n\r\npassword=secret",
        );
        assert!(cross_origin.starts_with("HTTP/1.1 403"));

        let login = http_request(
            server.port(),
            "POST /login HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 15\r\n\r\npassword=secret",
        );
        assert!(
            login.starts_with("HTTP/1.1 303"),
            "login response={login:?}"
        );
        let token = login
            .split("pc_preview=")
            .nth(1)
            .and_then(|value| value.split(';').next())
            .unwrap();
        let frame = http_request(
            server.port(),
            &format!(
                "GET /frame.jpg HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: pc_preview={token}\r\n\r\n"
            ),
        );
        assert!(
            frame.starts_with("HTTP/1.1 200 OK"),
            "frame response={frame:?}"
        );
    }

    #[test]
    fn visitor_queries_isolate_layers_tone_and_resolution() {
        let shared = super::SharedPreviewFrame::new();
        let frame = test_frame();
        publish_test_frame(&shared, &frame);
        shared.set_maximum_size(40, 20);

        let neutral =
            super::VisitorSettings::parse("/frame.jpg?layers=0&res=3840", &shared).unwrap();
        let tone = DisplayTone {
            stf_enabled: true,
            midtones: 0.2,
            ..DisplayTone::default()
        };
        let tone_key = super::encode_visitor_tone(&tone);
        let plain_key = super::encode_visitor_tone(&DisplayTone::default());
        let styled = super::VisitorSettings::parse(
            &format!("/frame.jpg?layers=3f&res=640&text=200&stroke=250&tone={plain_key}"),
            &shared,
        )
        .unwrap();
        assert_eq!(super::decode_visitor_tone(&tone_key).unwrap(), tone);

        let neutral_jpeg = super::encode_visitor_frame(&frame, &neutral, &shared).unwrap();
        let styled_jpeg = super::encode_visitor_frame(&frame, &styled, &shared).unwrap();
        assert_eq!(neutral_jpeg, styled_jpeg);
        let image = image::load_from_memory(&neutral_jpeg).unwrap();
        assert_eq!(image.width(), 40);
        assert_eq!(image.height(), 20);

        let page = super::viewer_page(false, "/?res=640&text=200", &styled, &shared);
        assert!(page.contains("id=\"webCurveCanvas\""));
        assert!(page.contains("id=\"overlay\""));
        assert!(page.contains("data-overlay-url=\"/overlay.json\""));
        assert!(page.contains("data-text=\"200\""));
        assert!(page.contains("data-layer='1'"));
        assert!(super::VisitorSettings::parse("/frame.jpg?res=640&res=1280", &shared).is_err());
        assert!(super::VisitorSettings::parse("/frame.jpg?text=110", &shared).is_err());
        assert!(super::VisitorSettings::parse("/frame.jpg?layers=1000001", &shared).is_err());
    }

    #[test]
    fn serves_shareable_viewer_settings_and_rejects_duplicates() {
        let (server, shared) = PreviewStreamServer::start(
            0,
            false,
            false,
            PreviewCertificateMode::SelfSigned,
            AcmeEnvironment::Production,
            "",
            None,
        )
        .unwrap();
        let frame = test_frame();
        publish_test_frame(&shared, &frame);
        let page = http_request(
            server.port(),
            "GET /?layers=3&res=640&text=200&stroke=250 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(page.starts_with("HTTP/1.1 200 OK"));
        assert!(page.contains("id=\"webCurveCanvas\""));
        assert!(page.contains("data-layer='1'"));
        assert!(page.contains("data-text=\"200\""));
        assert!(page.contains("/viewer.js"));

        let script = http_request(
            server.port(),
            "GET /viewer.js HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(script.starts_with("HTTP/1.1 200 OK"));
        assert!(script.contains("webCurveCanvas"));
        assert!(script.contains("refreshOverlay"));
        assert!(script.contains("drawBodyGrid"));

        *shared
            .overlay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = json!({
            "source": {"width": 64, "height": 32},
            "analysis": {"markers": [{"name": "test", "x": 10, "y": 12}]}
        });
        let overlay = http_request(
            server.port(),
            "GET /overlay.json HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(overlay.starts_with("HTTP/1.1 200 OK"));
        assert!(overlay.contains("connect-src 'self'"));
        assert!(overlay.contains("\"markers\""));
        assert_eq!(super::ACTIVE_OVERLAY_LAYERS, 0x00ff_ffff);
        *shared
            .reference_image
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Arc::new(b"solar-png".to_vec()));
        let solar_reference = http_request(
            server.port(),
            "GET /reference.png HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(solar_reference.starts_with("HTTP/1.1 200 OK"));
        assert!(solar_reference.ends_with("solar-png"));
        *shared
            .lunar_reference_image
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Arc::new(b"lunar-png".to_vec()));
        let lunar_reference = http_request(
            server.port(),
            "GET /lunar-reference.png HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(lunar_reference.starts_with("HTTP/1.1 200 OK"));
        assert!(lunar_reference.contains("Content-Type: image/png"));
        assert!(lunar_reference.ends_with("lunar-png"));

        let frame = http_request(
            server.port(),
            "GET /frame.jpg?layers=3&res=640&text=200&stroke=250 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(frame.starts_with("HTTP/1.1 200 OK"));
        let duplicate = http_request(
            server.port(),
            "GET /?res=640&res=1280 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(duplicate.starts_with("HTTP/1.1 400"));
    }

    fn http_request(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        String::from_utf8_lossy(&response).into_owned()
    }

    fn test_frame() -> Frame {
        Frame::new(
            FrameDescriptor {
                sequence: 1,
                width: 64,
                height: 32,
                stride_bytes: 64,
                pixel_format: PixelFormat::Mono8,
                bayer_pattern: BayerPattern::None,
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            (0..64 * 32).map(|index| index as u8).collect(),
        )
        .unwrap()
    }

    fn publish_test_frame(shared: &super::SharedPreviewFrame, frame: &Frame) {
        *shared.source.lock().unwrap() = Some(Arc::new(frame.clone()));
        *shared.bytes.lock().unwrap() = Some(Arc::new(
            encode_frame(frame, Some(64), &DisplayTone::default()).unwrap(),
        ));
        shared
            .version
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }
}
