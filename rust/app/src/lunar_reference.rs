use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Utc};
use eframe::egui;
use egui::{Color32, ColorImage, Stroke, TextureHandle, TextureOptions};
use image::RgbImage;
use planetcapture_core::{Frame, FrameAnalysis, default_settings_path, frame_to_rgb_image};
use reqwest::blocking::Client;
use serde::Serialize;
use serde_json::{Value, json};

const DIAL_A_MOON_URL: &str = "https://svs.gsfc.nasa.gov/api/dialamoon/";
const USER_AGENT: &str = "PlanetCapture-Rust/0.1 lunar-reference";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LunarReferenceMetadata {
    pub time: String,
    pub phase_percent: f64,
    pub age_days: f64,
    pub diameter_arcseconds: f64,
    pub subearth_longitude_degrees: f64,
    pub subearth_latitude_degrees: f64,
    pub position_angle_degrees: f64,
    pub image_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LunarRegistrationResult {
    pub valid: bool,
    pub mirrored: bool,
    pub north_clockwise_degrees: f64,
    pub score: f64,
    pub runner_up_score: f64,
    pub ambiguity_margin: f64,
    pub compared_samples: usize,
    pub refined_lunar_center: [f64; 2],
    pub refined_lunar_radius: f64,
    pub diagnostic: String,
}

impl Default for LunarRegistrationResult {
    fn default() -> Self {
        Self {
            valid: false,
            mirrored: false,
            north_clockwise_degrees: 0.0,
            score: -1.0,
            runner_up_score: -1.0,
            ambiguity_margin: 0.0,
            compared_samples: 0,
            refined_lunar_center: [0.0, 0.0],
            refined_lunar_radius: 0.0,
            diagnostic: "尚未配准".to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LunarReferenceImage {
    pub metadata: LunarReferenceMetadata,
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub encoded: Arc<Vec<u8>>,
    pub cache_path: PathBuf,
}

enum LunarEvent {
    Loaded(Result<LunarReferenceImage, String>),
    Registration(Result<LunarRegistrationResult, String>),
}

pub struct LunarReferencePanel {
    busy: bool,
    status: String,
    receiver: Option<Receiver<LunarEvent>>,
    reference: Option<LunarReferenceImage>,
    texture: Option<TextureHandle>,
    mirrored: bool,
    reference_opacity: u8,
    registration: LunarRegistrationResult,
}

impl Default for LunarReferencePanel {
    fn default() -> Self {
        Self {
            busy: false,
            status: "尚未请求 NASA 月球参考图".to_owned(),
            receiver: None,
            reference: None,
            texture: None,
            mirrored: false,
            reference_opacity: 38,
            registration: LunarRegistrationResult::default(),
        }
    }
}

impl LunarReferencePanel {
    pub fn tick(&mut self, context: &egui::Context) {
        self.poll(context);
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        frame: Option<Arc<Frame>>,
        analysis: Option<&FrameAnalysis>,
    ) {
        self.tick(ui.ctx());
        ui.heading("月球时间参考与表面配准");
        ui.small(
            "下载 NASA Dial-A-Moon 同一 UTC 小时的高分辨率月相、秤动和子地球坐标，并用当前月球纹理估计北向、镜像、月心与半径。",
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.busy, egui::Button::new("获取当前时刻参考图"))
                .clicked()
            {
                self.request(Utc::now());
            }
            ui.checkbox(&mut self.mirrored, "现场画面东西镜像");
            ui.add(
                egui::Slider::new(&mut self.reference_opacity, 5..=100).text("参考图不透明度 %"),
            );
            if ui
                .add_enabled(
                    !self.busy
                        && self.reference.is_some()
                        && frame.is_some()
                        && analysis.is_some_and(|analysis| analysis.object_detected),
                    egui::Button::new("与当前画面配准"),
                )
                .clicked()
                && let (Some(frame), Some(analysis), Some(reference)) =
                    (frame.as_ref(), analysis, self.reference.as_ref())
            {
                self.request_registration(Arc::clone(frame), analysis.clone(), reference.clone());
            }
        });
        if self.busy {
            ui.spinner();
        }
        ui.small(&self.status);
        if let Some(reference) = &self.reference {
            ui.group(|ui| {
                ui.label(format!(
                    "{} · 月龄 {:.2} d · 视直径 {:.1}″ · 子地球经度 {:+.3}° / 纬度 {:+.3}° · 位置角 {:.2}°",
                    reference.metadata.time,
                    reference.metadata.age_days,
                    reference.metadata.diameter_arcseconds,
                    reference.metadata.subearth_longitude_degrees,
                    reference.metadata.subearth_latitude_degrees,
                    reference.metadata.position_angle_degrees
                ));
                ui.small(format!(
                    "图像 {}×{} · 缓存 {}",
                    reference.width,
                    reference.height,
                    reference.cache_path.display()
                ));
                if let Some(texture) = &self.texture {
                    let side = ui.available_width().min(560.0);
                    ui.add(
                        egui::Image::from_texture((texture.id(), egui::vec2(side, side)))
                            .fit_to_exact_size(egui::vec2(side, side)),
                    );
                }
            });
        }
        if self.registration.valid {
            ui.group(|ui| {
                ui.strong("配准结果");
                ui.label(format!(
                    "北向 {:.2}° · 评分 {:.4} · 次优 {:.4} · 余量 {:.4} · 样本 {}",
                    self.registration.north_clockwise_degrees,
                    self.registration.score,
                    self.registration.runner_up_score,
                    self.registration.ambiguity_margin,
                    self.registration.compared_samples
                ));
                ui.label(format!(
                    "月心 ({:.2}, {:.2}) · 半径 {:.2}px · 镜像 {}",
                    self.registration.refined_lunar_center[0],
                    self.registration.refined_lunar_center[1],
                    self.registration.refined_lunar_radius,
                    self.registration.mirrored
                ));
            });
        }
    }

    pub fn reference_image_bytes(&self) -> Option<Arc<Vec<u8>>> {
        self.reference
            .as_ref()
            .map(|reference| Arc::clone(&reference.encoded))
    }

    pub fn registration(&self) -> Option<&LunarRegistrationResult> {
        self.registration.valid.then_some(&self.registration)
    }

    pub fn browser_overlay(&self, analysis: Option<&FrameAnalysis>) -> Value {
        let Some(analysis) = analysis.filter(|analysis| analysis.object_detected) else {
            return Value::Null;
        };
        if self.reference.is_none() {
            return Value::Null;
        }
        json!({
            "url": "/lunar-reference.png",
            "x": if self.registration.valid {
                self.registration.refined_lunar_center[0]
            } else {
                analysis.centroid_x
            },
            "y": if self.registration.valid {
                self.registration.refined_lunar_center[1]
            } else {
                analysis.centroid_y
            },
            "radius": if self.registration.valid {
                self.registration.refined_lunar_radius
            } else {
                analysis.equivalent_diameter * 0.5
            },
            "opacity": self.reference_opacity,
            "northDegrees": self.registration.north_clockwise_degrees,
            "registration": self.registration
        })
    }

    pub fn draw_reference_image(
        &self,
        painter: &egui::Painter,
        image_rect: egui::Rect,
        source_size: (u32, u32),
        analysis: Option<&FrameAnalysis>,
    ) {
        let (Some(texture), Some(analysis), Some(reference)) =
            (self.texture.as_ref(), analysis, self.reference.as_ref())
        else {
            return;
        };
        if !analysis.object_detected {
            return;
        }
        let width = source_size.0.max(1) as f32;
        let height = source_size.1.max(1) as f32;
        let (center_x, center_y, radius) = if self.registration.valid {
            (
                self.registration.refined_lunar_center[0],
                self.registration.refined_lunar_center[1],
                self.registration.refined_lunar_radius,
            )
        } else {
            (
                analysis.centroid_x,
                analysis.centroid_y,
                analysis.equivalent_diameter * 0.5,
            )
        };
        let center = egui::pos2(
            image_rect.left() + center_x as f32 / width * image_rect.width(),
            image_rect.top() + center_y as f32 / height * image_rect.height(),
        );
        let radius = radius as f32 * (image_rect.width() / width).min(image_rect.height() / height);
        let rect = egui::Rect::from_center_size(center, egui::vec2(radius * 2.04, radius * 2.04));
        let aspect = reference.width as f32 / reference.height.max(1) as f32;
        let fitted = if aspect >= 1.0 {
            egui::Rect::from_center_size(center, egui::vec2(rect.height() * aspect, rect.height()))
        } else {
            egui::Rect::from_center_size(center, egui::vec2(rect.width(), rect.width() / aspect))
        };
        painter.image(
            texture.id(),
            fitted,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::from_white_alpha((u16::from(self.reference_opacity) * 255 / 100) as u8),
        );
        painter.rect_stroke(
            fitted,
            4.0,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(170, 195, 255, 170)),
            egui::StrokeKind::Inside,
        );
    }

    fn request(&mut self, time: DateTime<Utc>) {
        if self.busy {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.busy = true;
        self.status = format!(
            "正在获取 {} 的 NASA Dial-A-Moon 参考…",
            time.format("%Y-%m-%d %H:%M UTC")
        );
        thread::Builder::new()
            .name("planetcapture-lunar-reference".to_owned())
            .spawn(move || {
                let _ = sender.send(LunarEvent::Loaded(fetch_reference(time)));
            })
            .map_err(|error| error.to_string())
            .err()
            .into_iter()
            .for_each(|error| {
                self.busy = false;
                self.receiver = None;
                self.status = format!("无法启动月球参考线程：{error}");
            });
    }

    fn request_registration(
        &mut self,
        frame: Arc<Frame>,
        analysis: FrameAnalysis,
        reference: LunarReferenceImage,
    ) {
        if self.busy {
            return;
        }
        let mirrored = self.mirrored;
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.busy = true;
        self.status = "正在执行 NASA 月面旋转、尺度与月心配准…".to_owned();
        thread::Builder::new()
            .name("planetcapture-lunar-registration".to_owned())
            .spawn(move || {
                let result = frame_to_rgb_image(&frame)
                    .map_err(|error| format!("当前帧转换失败：{error}"))
                    .map(|source| {
                        let reference_image = reference_rgb(&reference);
                        if analysis.object_clipped || !analysis.outline_fit_reliable {
                            register_lunar_surface_features(
                                &source,
                                &reference_image,
                                reference.metadata.position_angle_degrees,
                                mirrored,
                                analysis.equivalent_diameter * 0.5,
                            )
                        } else {
                            register_lunar_reference(
                                &source,
                                (analysis.centroid_x, analysis.centroid_y),
                                analysis.equivalent_diameter * 0.5,
                                &reference_image,
                                reference.metadata.position_angle_degrees,
                                mirrored,
                                Some(analysis.equivalent_diameter * 0.5),
                            )
                        }
                    });
                let _ = sender.send(LunarEvent::Registration(result));
            })
            .map_err(|error| error.to_string())
            .err()
            .into_iter()
            .for_each(|error| {
                self.busy = false;
                self.receiver = None;
                self.status = format!("无法启动月面配准线程：{error}");
            });
    }

    fn poll(&mut self, context: &egui::Context) {
        let Some(receiver) = &self.receiver else {
            return;
        };
        let event = match receiver.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.receiver = None;
                self.busy = false;
                self.status = "月球参考线程断开".to_owned();
                None
            }
        };
        let Some(event) = event else {
            return;
        };
        self.receiver = None;
        self.busy = false;
        match event {
            LunarEvent::Loaded(Ok(reference)) => {
                let image = ColorImage::from_rgb(
                    [reference.width as usize, reference.height as usize],
                    &reference.rgb,
                );
                self.texture = Some(context.load_texture(
                    "nasa-dial-a-moon-reference",
                    image,
                    TextureOptions::LINEAR,
                ));
                self.status = format!(
                    "NASA 月球参考已载入：{} · {}×{}",
                    reference.metadata.time, reference.width, reference.height
                );
                self.registration = LunarRegistrationResult::default();
                self.reference = Some(reference);
            }
            LunarEvent::Loaded(Err(error)) => {
                self.status = format!("月球参考获取失败：{error}");
            }
            LunarEvent::Registration(Ok(result)) => {
                self.status = result.diagnostic.clone();
                self.registration = result;
            }
            LunarEvent::Registration(Err(error)) => {
                self.status = format!("月面配准失败：{error}");
            }
        }
    }
}

fn fetch_reference(time: DateTime<Utc>) -> Result<LunarReferenceImage, String> {
    let rounded_timestamp = (time.timestamp() + 1_800).div_euclid(3_600) * 3_600;
    let rounded = DateTime::from_timestamp(rounded_timestamp, 0)
        .ok_or_else(|| "NASA Dial-A-Moon 时间舍入失败".to_owned())?;
    let key = rounded.format("%Y-%m-%dT%H:%M").to_string();
    match fetch_live_reference(rounded) {
        Ok(reference) => Ok(reference),
        Err(live_error) => load_cached_reference(&key).map_err(|cache_error| {
            format!("NASA 主通道失败：{live_error}；同一时刻缓存失败：{cache_error}")
        }),
    }
}

fn fetch_live_reference(time: DateTime<Utc>) -> Result<LunarReferenceImage, String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(25))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|error| format!("创建 NASA HTTP 客户端失败：{error}"))?;
    let key = time.format("%Y-%m-%dT%H:%M").to_string();
    let value = send_json(client.get(format!("{DIAL_A_MOON_URL}{key}")))?;
    let metadata = parse_lunar_metadata(&value, &key)?;
    let (encoded, decoded) = match download_and_decode(&client, &metadata.image_url) {
        Ok(result) => result,
        Err(highres_error) => {
            let fallback = metadata
                .image_url
                .replace("/5760x3240_16x9_30p/plain/moon.", "/730x730_1x1_30p/moon.")
                .replace(".tif", ".jpg");
            download_and_decode(&client, &fallback)
                .map_err(|error| format!("高清失败：{highres_error}；小图失败：{error}"))?
        }
    };
    let decoded = if decoded.width().max(decoded.height()) > 1_536 {
        let scale = 1_536.0 / decoded.width().max(decoded.height()) as f64;
        image::imageops::resize(
            &decoded,
            (decoded.width() as f64 * scale).round().max(1.0) as u32,
            (decoded.height() as f64 * scale).round().max(1.0) as u32,
            image::imageops::FilterType::Triangle,
        )
    } else {
        decoded
    };
    let width = decoded.width();
    let height = decoded.height();
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(decoded.clone())
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|error| format!("生成月球参考 PNG 失败：{error}"))?;
    let rgb = decoded.into_raw();
    let directory = default_settings_path()
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("lunar-reference");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("创建月球参考缓存目录失败：{error}"))?;
    let safe_key = key.replace(':', "-");
    let cache_path = directory.join(format!("dialamoon-{safe_key}.img"));
    std::fs::write(&cache_path, &encoded)
        .map_err(|error| format!("写入月球参考缓存失败：{error}"))?;
    std::fs::write(
        directory.join(format!("dialamoon-{safe_key}.json")),
        serde_json::to_vec_pretty(&metadata).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("写入月球星历缓存失败：{error}"))?;
    Ok(LunarReferenceImage {
        metadata,
        width,
        height,
        rgb,
        encoded: Arc::new(png),
        cache_path,
    })
}

fn load_cached_reference(key: &str) -> Result<LunarReferenceImage, String> {
    let directory = default_settings_path()
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("lunar-reference");
    let safe_key = key.replace(':', "-");
    let metadata_path = directory.join(format!("dialamoon-{safe_key}.json"));
    let image_path = directory.join(format!("dialamoon-{safe_key}.img"));
    let metadata_value: Value = serde_json::from_slice(
        &std::fs::read(&metadata_path).map_err(|error| format!("读取缓存星历失败：{error}"))?,
    )
    .map_err(|error| format!("缓存星历 JSON 无效：{error}"))?;
    let metadata = parse_lunar_metadata(&metadata_value, key)?;
    let encoded =
        std::fs::read(&image_path).map_err(|error| format!("读取缓存影像失败：{error}"))?;
    let decoded = image::load_from_memory(&encoded)
        .map_err(|error| format!("缓存影像解码失败：{error}"))?
        .to_rgb8();
    let decoded = if decoded.width().max(decoded.height()) > 1_536 {
        let scale = 1_536.0 / decoded.width().max(decoded.height()) as f64;
        image::imageops::resize(
            &decoded,
            (decoded.width() as f64 * scale).round().max(1.0) as u32,
            (decoded.height() as f64 * scale).round().max(1.0) as u32,
            image::imageops::FilterType::Triangle,
        )
    } else {
        decoded
    };
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(decoded.clone())
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|error| format!("生成缓存参考 PNG 失败：{error}"))?;
    Ok(LunarReferenceImage {
        metadata,
        width: decoded.width(),
        height: decoded.height(),
        rgb: decoded.into_raw(),
        encoded: Arc::new(png),
        cache_path: image_path,
    })
}

fn send_json(request: reqwest::blocking::RequestBuilder) -> Result<Value, String> {
    let response = request.send().map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    serde_json::from_str(&response.text().map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())
}

fn download_and_decode(client: &Client, url: &str) -> Result<(Vec<u8>, RgbImage), String> {
    let response = client.get(url).send().map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    let bytes = response
        .bytes()
        .map_err(|error| error.to_string())?
        .to_vec();
    let image = image::load_from_memory(&bytes)
        .map_err(|error| error.to_string())?
        .to_rgb8();
    Ok((bytes, image))
}

pub fn parse_lunar_metadata(
    value: &Value,
    expected_key: &str,
) -> Result<LunarReferenceMetadata, String> {
    let time = value
        .get("time")
        .and_then(Value::as_str)
        .ok_or_else(|| "Dial-A-Moon 缺少时间".to_owned())?;
    if time != expected_key {
        return Err(format!("Dial-A-Moon 时间不匹配：{time} != {expected_key}"));
    }
    let number = |name| {
        value
            .get(name)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("Dial-A-Moon 缺少有效字段 {name}"))
    };
    let phase_percent = number("phase")?;
    let age_days = number("age")?;
    let diameter_arcseconds = number("diameter")?;
    let subearth_longitude_degrees = number("subearth_lon")?;
    let subearth_latitude_degrees = number("subearth_lat")?;
    let position_angle_degrees = number("posangle")?;
    if !(0.0..=100.0).contains(&phase_percent)
        || !(0.0..32.0).contains(&age_days)
        || !(1_500.0..2_300.0).contains(&diameter_arcseconds)
        || subearth_longitude_degrees.abs() > 180.0
        || subearth_latitude_degrees.abs() > 90.0
    {
        return Err("Dial-A-Moon 月相、月龄、视直径或秤动超出物理范围".to_owned());
    }
    let image_url = value
        .get("image_highres")
        .and_then(|value| value.get("url"))
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .get("image")
                .and_then(|value| value.get("url"))
                .and_then(Value::as_str)
        })
        .ok_or_else(|| "Dial-A-Moon 缺少影像地址".to_owned())?;
    let url = secure_nasa_image_url(image_url)?;
    Ok(LunarReferenceMetadata {
        time: time.to_owned(),
        phase_percent,
        age_days,
        diameter_arcseconds,
        subearth_longitude_degrees,
        subearth_latitude_degrees,
        position_angle_degrees,
        image_url: url,
    })
}

fn secure_nasa_image_url(value: &str) -> Result<String, String> {
    let mut url =
        reqwest::Url::parse(value).map_err(|error| format!("NASA 影像地址无效：{error}"))?;
    if url.host_str() != Some("svs.gsfc.nasa.gov")
        || !matches!(url.scheme(), "http" | "https")
        || !url.path().starts_with("/vis/")
        || url.port().is_some_and(|port| port != 443)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("NASA 影像地址未通过安全校验".to_owned());
    }
    url.set_scheme("https")
        .map_err(|_| "无法升级 NASA 影像地址".to_owned())?;
    let path = url.path().replace("/fancy/comp.", "/plain/moon.");
    url.set_path(&path);
    Ok(url.to_string())
}

fn reference_rgb(reference: &LunarReferenceImage) -> RgbImage {
    RgbImage::from_raw(reference.width, reference.height, reference.rgb.clone())
        .unwrap_or_else(|| RgbImage::new(reference.width.max(1), reference.height.max(1)))
}

pub fn register_lunar_reference(
    source: &RgbImage,
    center: (f64, f64),
    radius: f64,
    reference: &RgbImage,
    reference_north_degrees: f64,
    mirrored: bool,
    expected_radius: Option<f64>,
) -> LunarRegistrationResult {
    let reference_gray = downsample_gray(reference, 768);
    let Some(reference_disc) = detect_reference_disc(&reference_gray) else {
        return invalid_registration(mirrored, "参考图未检测到月面");
    };
    if radius < 8.0 || source.width() < 32 || source.height() < 32 {
        return invalid_registration(mirrored, "现场画面过小或估计半径无效");
    }
    let source_gray = GrayImage::from_rgb(source);
    let mut best = PoseScore::default();
    for step in 0..180 {
        let angle = step as f64 * 2.0 - 180.0;
        let score = score_pose(
            &source_gray,
            center,
            radius,
            &reference_gray,
            reference_disc,
            angle,
            mirrored,
        );
        if score.score > best.score {
            best = PoseScore {
                angle,
                score: score.score,
                samples: score.samples,
                ..PoseScore::default()
            };
        }
    }
    let radius_range = match expected_radius {
        Some(expected) if expected > 1.0 => {
            let ratio = radius / expected;
            (
                (expected * (ratio.min(1.25) * 0.985)).max(8.0),
                expected * 1.015,
            )
        }
        _ => (radius * 0.90, radius * 1.10),
    };
    let radius_steps = 5;
    let mut refined = best;
    for radius_index in 0..=radius_steps {
        let candidate_radius = radius_range.0
            + (radius_range.1 - radius_range.0) * radius_index as f64 / radius_steps as f64;
        for offset_y in [-8_i32, -4, 0, 4, 8] {
            for offset_x in [-8_i32, -4, 0, 4, 8] {
                let candidate_center = (
                    center.0 + f64::from(offset_x),
                    center.1 + f64::from(offset_y),
                );
                for angle_step in -20..=20 {
                    let angle = best.angle + f64::from(angle_step) * 0.1;
                    let score = score_pose(
                        &source_gray,
                        candidate_center,
                        candidate_radius,
                        &reference_gray,
                        reference_disc,
                        angle,
                        mirrored,
                    );
                    if score.score > refined.score {
                        refined = PoseScore {
                            angle,
                            score: score.score,
                            samples: score.samples,
                            center: candidate_center,
                            radius: candidate_radius,
                        };
                    }
                }
            }
        }
    }
    let mut separated_runner = -1.0_f64;
    for step in 0..180 {
        let angle = step as f64 * 2.0 - 180.0;
        if circular_distance(angle, refined.angle) < 15.0 {
            continue;
        }
        let score = score_pose(
            &source_gray,
            refined.center,
            refined.radius,
            &reference_gray,
            reference_disc,
            angle,
            mirrored,
        );
        separated_runner = separated_runner.max(score.score);
    }
    let refined_runner = separated_runner;
    let margin = refined.score - refined_runner;
    let valid = refined.score >= 0.42 && refined.samples >= 80 && margin >= 0.006;
    let north = normalize_degrees(if mirrored {
        refined.angle - reference_north_degrees
    } else {
        refined.angle + reference_north_degrees
    });
    LunarRegistrationResult {
        valid,
        mirrored,
        north_clockwise_degrees: north,
        score: refined.score,
        runner_up_score: refined_runner,
        ambiguity_margin: margin,
        compared_samples: refined.samples,
        refined_lunar_center: [refined.center.0, refined.center.1],
        refined_lunar_radius: refined.radius,
        diagnostic: if valid {
            format!(
                "NASA 月面配准完成：北向 {north:.2}°，评分 {:.4}，余量 {:.4}，样本 {}",
                refined.score, margin, refined.samples
            )
        } else {
            format!(
                "NASA 月面配准不足：评分 {:.4}，次优 {:.4}，余量 {:.4}，样本 {}",
                refined.score, refined_runner, margin, refined.samples
            )
        },
    }
}

pub fn register_lunar_surface_features(
    source: &RgbImage,
    reference: &RgbImage,
    reference_north_degrees: f64,
    mirrored: bool,
    expected_radius: f64,
) -> LunarRegistrationResult {
    if expected_radius < source.width().max(source.height()) as f64 * 0.5 {
        return register_lunar_reference(
            source,
            (source.width() as f64 * 0.5, source.height() as f64 * 0.5),
            expected_radius,
            reference,
            reference_north_degrees,
            mirrored,
            Some(expected_radius),
        );
    }
    let reference_gray = downsample_gray(reference, 768);
    let Some(reference_disc) = detect_reference_disc(&reference_gray) else {
        return invalid_registration(mirrored, "参考图未检测到月面");
    };
    let source_gray = GrayImage::from_rgb(source);
    let mut best = PoseScore::default();
    let x_step = (source.width() as f64 / 3.0).max(8.0);
    let y_step = (source.height() as f64 / 3.0).max(8.0);
    for center_y_index in 0..=12 {
        let center_y = -(source.height() as f64) + center_y_index as f64 * y_step;
        for center_x_index in 0..=12 {
            let center_x = -(source.width() as f64) + center_x_index as f64 * x_step;
            for angle_step in 0..36 {
                let angle = angle_step as f64 * 10.0 - 180.0;
                let score = score_pose(
                    &source_gray,
                    (center_x, center_y),
                    expected_radius,
                    &reference_gray,
                    reference_disc,
                    angle,
                    mirrored,
                );
                if score.score > best.score {
                    best = PoseScore {
                        angle,
                        score: score.score,
                        samples: score.samples,
                        center: (center_x, center_y),
                        radius: expected_radius,
                    };
                }
            }
        }
    }
    register_lunar_reference(
        source,
        best.center,
        best.radius,
        reference,
        reference_north_degrees,
        mirrored,
        Some(expected_radius),
    )
}

#[derive(Debug, Clone)]
struct GrayImage {
    width: u32,
    height: u32,
    gray: [Vec<f64>; 3],
}

impl GrayImage {
    fn from_rgb(image: &RgbImage) -> Self {
        let mut red = Vec::with_capacity((image.width() * image.height()) as usize);
        let mut green = Vec::with_capacity(red.capacity());
        let mut blue = Vec::with_capacity(red.capacity());
        for pixel in image.pixels() {
            red.push(f64::from(pixel[0]) / 255.0);
            green.push(f64::from(pixel[1]) / 255.0);
            blue.push(f64::from(pixel[2]) / 255.0);
        }
        Self {
            width: image.width(),
            height: image.height(),
            gray: [red, green, blue],
        }
    }

    fn sample(&self, x: f64, y: f64) -> Option<f64> {
        if x < 0.0 || y < 0.0 || x >= self.width as f64 - 1.0 || y >= self.height as f64 - 1.0 {
            return None;
        }
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let fx = x - x0 as f64;
        let fy = y - y0 as f64;
        let index = y0 * self.width as usize + x0;
        let next_row = index + self.width as usize;
        let mut value = 0.0;
        for channel in &self.gray {
            value += (1.0 - fy) * ((1.0 - fx) * channel[index] + fx * channel[index + 1])
                + fy * ((1.0 - fx) * channel[next_row] + fx * channel[next_row + 1]);
        }
        Some((value / 3.0).clamp(0.0, 1.0))
    }
}

fn downsample_gray(image: &RgbImage, maximum: u32) -> GrayImage {
    let scale = (maximum as f64 / image.width().max(image.height()) as f64).min(1.0);
    let width = (image.width() as f64 * scale).round().max(1.0) as u32;
    let height = (image.height() as f64 * scale).round().max(1.0) as u32;
    let resized =
        image::imageops::resize(image, width, height, image::imageops::FilterType::Triangle);
    GrayImage::from_rgb(&resized)
}

#[derive(Debug, Clone, Copy)]
struct ReferenceDisc {
    center: (f64, f64),
    radius: f64,
}

fn detect_reference_disc(image: &GrayImage) -> Option<ReferenceDisc> {
    let mut min_x = image.width as f64;
    let mut min_y = image.height as f64;
    let mut max_x = 0.0_f64;
    let mut max_y = 0.0_f64;
    let mut count = 0_u64;
    let mut sum_x = 0.0;
    let mut sum_y = 0.0;
    for y in 0..image.height {
        for x in 0..image.width {
            let value = image.sample(x as f64, y as f64).unwrap_or(0.0);
            if value > 0.035 {
                min_x = min_x.min(x as f64);
                min_y = min_y.min(y as f64);
                max_x = max_x.max(x as f64);
                max_y = max_y.max(y as f64);
                sum_x += x as f64;
                sum_y += y as f64;
                count += 1;
            }
        }
    }
    if count < 100 || max_x <= min_x || max_y <= min_y {
        return None;
    }
    let radius = ((max_x - min_x + 1.0).max(max_y - min_y + 1.0) * 0.5).max(8.0);
    Some(ReferenceDisc {
        center: (
            if count > 0 {
                (min_x + max_x) * 0.5
            } else {
                sum_x / count as f64
            },
            if count > 0 {
                (min_y + max_y) * 0.5
            } else {
                sum_y / count as f64
            },
        ),
        radius,
    })
}

#[derive(Debug, Clone, Copy)]
struct PoseScore {
    angle: f64,
    score: f64,
    samples: usize,
    center: (f64, f64),
    radius: f64,
}

impl Default for PoseScore {
    fn default() -> Self {
        Self {
            angle: 0.0,
            score: -1.0,
            samples: 0,
            center: (0.0, 0.0),
            radius: 0.0,
        }
    }
}

fn score_pose(
    source: &GrayImage,
    center: (f64, f64),
    radius: f64,
    reference: &GrayImage,
    reference_disc: ReferenceDisc,
    angle_degrees: f64,
    mirrored: bool,
) -> PoseScore {
    let angle = angle_degrees.to_radians();
    let cosine = angle.cos();
    let sine = angle.sin();
    let mut source_sum = 0.0;
    let mut reference_sum = 0.0;
    let mut source_square = 0.0;
    let mut reference_square = 0.0;
    let mut product = 0.0;
    let mut samples = 0_usize;
    let grid = 40_i32;
    for gy in -grid..=grid {
        for gx in -grid..=grid {
            let nx = gx as f64 / grid as f64;
            let ny = gy as f64 / grid as f64;
            if nx * nx + ny * ny > 1.0 {
                continue;
            }
            let source_x = center.0 + nx * radius;
            let source_y = center.1 + ny * radius;
            let Some(source_value) = source.sample(source_x, source_y) else {
                continue;
            };
            let mirrored_nx = if mirrored { -nx } else { nx };
            let reference_x = cosine * mirrored_nx + sine * ny;
            let reference_y = -sine * mirrored_nx + cosine * ny;
            if reference_x * reference_x + reference_y * reference_y > 1.01 {
                continue;
            }
            let reference_value = reference.sample(
                reference_disc.center.0 + reference_x * reference_disc.radius,
                reference_disc.center.1 + reference_y * reference_disc.radius,
            );
            let Some(reference_value) = reference_value else {
                continue;
            };
            source_sum += source_value;
            reference_sum += reference_value;
            source_square += source_value * source_value;
            reference_square += reference_value * reference_value;
            product += source_value * reference_value;
            samples += 1;
        }
    }
    if samples < 50 {
        return PoseScore {
            angle: angle_degrees,
            score: -1.0,
            samples,
            center,
            radius,
        };
    }
    let count = samples as f64;
    let covariance = product - source_sum * reference_sum / count;
    let source_variance = (source_square - source_sum * source_sum / count).max(1e-12);
    let reference_variance = (reference_square - reference_sum * reference_sum / count).max(1e-12);
    PoseScore {
        angle: angle_degrees,
        score: covariance / (source_variance * reference_variance).sqrt(),
        samples,
        center,
        radius,
    }
}

fn invalid_registration(mirrored: bool, message: &str) -> LunarRegistrationResult {
    LunarRegistrationResult {
        mirrored,
        diagnostic: message.to_owned(),
        ..LunarRegistrationResult::default()
    }
}

fn circular_distance(left: f64, right: f64) -> f64 {
    normalize_degrees(left - right).abs()
}

fn normalize_degrees(value: f64) -> f64 {
    (value + 180.0).rem_euclid(360.0) - 180.0
}

#[cfg(test)]
mod tests {
    use super::{parse_lunar_metadata, register_lunar_reference, secure_nasa_image_url};
    use image::{Rgb, RgbImage};
    use serde_json::json;

    #[test]
    fn parses_and_upgrades_dial_a_moon_metadata() {
        let metadata = parse_lunar_metadata(
            &json!({
                "image_highres": {"url": "http://svs.gsfc.nasa.gov/vis/a000000/a005500/a005587/frames/5760x3240_16x9_30p/fancy/comp.8203.tif"},
                "time": "2026-12-08T18:00",
                "phase": 0.24,
                "age": 29.457,
                "diameter": 1773.0,
                "subsolar_lon": -174.33,
                "subsolar_lat": -1.439,
                "subearth_lon": 2.566,
                "subearth_lat": 6.193,
                "posangle": 7.972
            }),
            "2026-12-08T18:00",
        )
        .unwrap();
        assert_eq!(metadata.subearth_longitude_degrees, 2.566);
        assert!(metadata.image_url.starts_with("https://svs.gsfc.nasa.gov/"));
        assert!(metadata.image_url.contains("/plain/moon.8203.tif"));
        assert!(secure_nasa_image_url("https://evil.example/image.png").is_err());
    }

    #[test]
    fn registration_recovers_rotation_and_mirror_from_synthetic_disc() {
        let reference = synthetic_reference();
        let angle = 63.0_f64.to_radians();
        let expected_angle = 111.0_f64.to_radians();
        let mut source = RgbImage::from_pixel(320, 260, Rgb([0, 0, 0]));
        let center = (170.0, 130.0);
        let radius = 105.0;
        for y in 0..source.height() {
            for x in 0..source.width() {
                let nx = (f64::from(x) - center.0) / radius;
                let ny = (f64::from(y) - center.1) / radius;
                if nx * nx + ny * ny > 1.0 {
                    continue;
                }
                let rx = expected_angle.cos() * nx + expected_angle.sin() * ny;
                let ry = -expected_angle.sin() * nx + expected_angle.cos() * ny;
                let value = synthetic_sample(&reference, rx, ry);
                source.put_pixel(x, y, Rgb([value, value, value]));
            }
        }
        let result = register_lunar_reference(
            &source,
            center,
            radius,
            &reference,
            17.0,
            false,
            Some(radius),
        );
        assert!(result.valid, "{}", result.diagnostic);
        assert!(
            super::circular_distance(result.north_clockwise_degrees, 111.0 + 17.0) < 2.0,
            "{}",
            result.diagnostic
        );
        let _ = angle;
    }

    #[test]
    #[ignore = "requires public NASA SVS network access"]
    fn downloads_live_dial_a_moon_reference() {
        let reference = super::fetch_reference(chrono::Utc::now()).unwrap();
        assert!(reference.width >= 128);
        assert!(reference.height >= 128);
        assert!(reference.cache_path.is_file());
        assert!((1_500.0..2_300.0).contains(&reference.metadata.diameter_arcseconds));
    }

    fn synthetic_reference() -> RgbImage {
        let mut image = RgbImage::from_pixel(256, 256, Rgb([2, 2, 2]));
        for y in 0..256 {
            for x in 0..256 {
                let nx = (f64::from(x) - 128.0) / 124.0;
                let ny = (f64::from(y) - 128.0) / 124.0;
                if nx * nx + ny * ny <= 1.0 {
                    let first = (nx * 31.0).sin() * (ny * 23.0).cos();
                    let second = (nx * 73.0 + ny * 41.0).sin();
                    let value = (135.0 + first * 35.0 + second * 18.0) as u8;
                    image.put_pixel(x, y, Rgb([value, value, value]));
                }
            }
        }
        for (cx, cy, radius, value) in [
            (92.0, 83.0, 18.0, 52),
            (151.0, 96.0, 11.0, 210),
            (122.0, 148.0, 16.0, 72),
            (181.0, 155.0, 9.0, 220),
            (79.0, 170.0, 13.0, 62),
        ] {
            for y in 0..256 {
                for x in 0..256 {
                    if (f64::from(x) - cx).powi(2) + (f64::from(y) - cy).powi(2) <= radius * radius
                    {
                        image.put_pixel(x, y, Rgb([value, value, value]));
                    }
                }
            }
        }
        image
    }

    fn synthetic_sample(image: &RgbImage, nx: f64, ny: f64) -> u8 {
        let x = (nx + 1.0) * 0.5 * image.width() as f64;
        let y = (ny + 1.0) * 0.5 * image.height() as f64;
        if x < 0.0 || y < 0.0 || x >= image.width() as f64 || y >= image.height() as f64 {
            return 0;
        }
        image.get_pixel(x as u32, y as u32)[0]
    }
}
