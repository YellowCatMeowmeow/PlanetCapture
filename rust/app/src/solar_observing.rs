use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use eframe::egui;
use egui::{Color32, ColorImage, Stroke, TextureHandle, TextureOptions};
use planetcapture_core::{
    Frame, FrameAnalysis, default_settings_path, frame_to_rgb_image, project_body_coordinate,
};
use reqwest::blocking::Client;
use serde::Serialize;
use serde_json::{Value, json};

use crate::lunar_reference::{LunarRegistrationResult, register_lunar_reference};

const GOES_XRAY_URL: &str = "https://services.swpc.noaa.gov/json/goes/primary/xrays-6-hour.json";
const XRAY_FLARES_URL: &str =
    "https://services.swpc.noaa.gov/json/goes/primary/xray-flares-latest.json";
const SUVI_FLARES_URL: &str =
    "https://services.swpc.noaa.gov/json/goes/primary/suvi-flares-latest.json";
const SOLAR_REGIONS_URL: &str = "https://services.swpc.noaa.gov/json/solar_regions.json";
const HELIOVIEWER_CLOSEST_URL: &str = "https://api.helioviewer.org/v2/getClosestImage/";
const HELIOVIEWER_DOWNLOAD_URL: &str = "https://api.helioviewer.org/v2/downloadImage/";
const USER_AGENT: &str = "PlanetCapture-Rust/0.1 solar-observing";
const AUTO_REFRESH_INTERVAL: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SolarRegion {
    pub observed_date: String,
    pub number: u64,
    pub latitude_degrees: f64,
    pub longitude_degrees: f64,
    pub location: String,
    pub area: f64,
    pub spot_class: String,
    pub number_spots: u64,
    pub c_probability: u32,
    pub m_probability: u32,
    pub x_probability: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GoesFlux {
    pub time_tag: String,
    pub flux_watts_per_square_meter: f64,
    pub flare_class: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct XrayFlare {
    pub max_time: String,
    pub max_class: String,
    pub current_class: String,
    pub current_flux: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SuviFlareLocation {
    pub time_tag: String,
    pub latitude_degrees: f64,
    pub longitude_degrees: f64,
    pub x_pixels: Option<f64>,
    pub y_pixels: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SolarActivitySnapshot {
    pub goes: Option<GoesFlux>,
    pub latest_flare: Option<XrayFlare>,
    pub suvi_location: Option<SuviFlareLocation>,
    pub regions: Vec<SolarRegion>,
    pub fetched_at: Option<DateTime<Utc>>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SolarReferenceMetadata {
    pub id: String,
    pub name: String,
    pub date: String,
    pub width: u32,
    pub height: u32,
    pub reference_pixel_x: f64,
    pub reference_pixel_y: f64,
    pub solar_radius_pixels: f64,
    pub rotation_degrees: f64,
}

#[derive(Debug, Clone)]
pub struct SolarReferenceImage {
    pub metadata: SolarReferenceMetadata,
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub encoded: Arc<Vec<u8>>,
    pub cache_path: Option<PathBuf>,
}

enum SolarEvent {
    Activity(Result<SolarActivitySnapshot, String>),
    Reference(Result<SolarReferenceImage, String>),
    Registration(Result<LunarRegistrationResult, String>),
}

pub struct SolarObservingPanel {
    source_id: u32,
    north_clockwise_degrees: f64,
    mirror_east: bool,
    reference_opacity: u8,
    auto_refresh: bool,
    busy: bool,
    busy_label: String,
    last_refresh_at: Option<Instant>,
    receiver: Option<Receiver<SolarEvent>>,
    activity: SolarActivitySnapshot,
    reference: Option<SolarReferenceImage>,
    reference_texture: Option<TextureHandle>,
    registration: Option<LunarRegistrationResult>,
    status: String,
}

impl Default for SolarObservingPanel {
    fn default() -> Self {
        Self {
            source_id: 94,
            north_clockwise_degrees: 0.0,
            mirror_east: false,
            reference_opacity: 38,
            auto_refresh: true,
            busy: false,
            busy_label: String::new(),
            last_refresh_at: None,
            receiver: None,
            activity: SolarActivitySnapshot::default(),
            reference: None,
            reference_texture: None,
            registration: None,
            status: "太阳联网观测尚未刷新".to_owned(),
        }
    }
}

impl SolarObservingPanel {
    pub fn tick(&mut self, context: &egui::Context) {
        self.poll_events(context);
        if self.auto_refresh
            && !self.busy
            && self
                .last_refresh_at
                .is_none_or(|last| last.elapsed() >= AUTO_REFRESH_INTERVAL)
        {
            self.request_activity();
        }
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        frame: Option<Arc<Frame>>,
        analysis: Option<&FrameAnalysis>,
    ) {
        self.tick(ui.ctx());
        ui.heading("太阳联网观测");
        ui.small(
            "从 NOAA SWPC 获取 GOES 软 X 射线、耀斑定位和活动区；从 Helioviewer 获取与现场时刻最接近的 GONG、SDO、SUVI 参考图。",
        );
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.auto_refresh, "每 10 分钟自动刷新");
            if ui
                .add_enabled(!self.busy, egui::Button::new("刷新 NOAA 数据"))
                .clicked()
            {
                self.request_activity();
            }
            ui.label("参考图像源");
            egui::ComboBox::from_id_salt("solar-reference-source")
                .selected_text(reference_source_label(self.source_id))
                .show_ui(ui, |ui| {
                    for (id, label) in REFERENCE_SOURCES {
                        ui.selectable_value(&mut self.source_id, *id, *label);
                    }
                });
            if ui
                .add_enabled(!self.busy, egui::Button::new("获取当前时刻参考图"))
                .clicked()
            {
                self.request_reference();
            }
            if ui
                .add_enabled(
                    !self.busy
                        && self.reference.is_some()
                        && frame.is_some()
                        && analysis.is_some_and(|analysis| analysis.object_detected),
                    egui::Button::new("参考图与日面配准"),
                )
                .clicked()
                && let (Some(frame), Some(analysis), Some(reference)) =
                    (frame.as_ref(), analysis, self.reference.as_ref())
            {
                self.request_registration(Arc::clone(frame), analysis.clone(), reference.clone());
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("参考图北向顺时针 °");
            ui.add(
                egui::DragValue::new(&mut self.north_clockwise_degrees)
                    .range(-360.0..=360.0)
                    .speed(0.1),
            );
            ui.checkbox(&mut self.mirror_east, "参考图东西镜像");
            ui.add(
                egui::Slider::new(&mut self.reference_opacity, 5..=100).text("参考图不透明度 %"),
            );
        });
        if self.busy {
            ui.spinner();
            ui.small(&self.busy_label);
        } else {
            ui.small(&self.status);
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("solar-observing-scroll")
            .show(ui, |ui| {
                self.activity_ui(ui);
                self.reference_ui(ui);
            });
    }

    pub fn browser_overlay(&self, analysis: Option<&FrameAnalysis>) -> Value {
        let Some(analysis) = analysis.filter(|analysis| analysis.object_detected) else {
            return Value::Null;
        };
        let center = (analysis.centroid_x, analysis.centroid_y);
        let radius = analysis.equivalent_diameter * 0.5;
        let mut active_regions = self
            .activity
            .regions
            .iter()
            .filter_map(|region| {
                let projected = project_body_coordinate(
                    region.longitude_degrees,
                    region.latitude_degrees,
                    self.north_clockwise_degrees,
                    self.mirror_east,
                );
                projected.visible.then_some(json!({
                    "name": format!(
                        "AR {} · C{}% M{}% X{}%",
                        region.number,
                        region.c_probability,
                        region.m_probability,
                        region.x_probability
                    ),
                    "x": center.0 + projected.x * radius,
                    "y": center.1 + projected.y * radius,
                    "color": [255, 215, 100],
                    "kind": "activeRegion",
                    "region": region.number
                }))
            })
            .collect::<Vec<_>>();
        if let Some(location) = &self.activity.suvi_location {
            let projected = project_body_coordinate(
                location.longitude_degrees,
                location.latitude_degrees,
                self.north_clockwise_degrees,
                self.mirror_east,
            );
            if projected.visible {
                active_regions.push(json!({
                    "name": self.activity.latest_flare.as_ref().map_or_else(
                        || "SUVI 耀斑".to_owned(),
                        |flare| format!("耀斑 {}", flare.max_class)
                    ),
                    "x": center.0 + projected.x * radius,
                    "y": center.1 + projected.y * radius,
                    "color": [255, 112, 80],
                    "flare": true,
                    "kind": "flare"
                }));
            }
        }
        let brightest = self.activity.goes.as_ref().map(|goes| {
            json!({
                "name": goes.flare_class,
                "x": if analysis.feature_detected { analysis.feature_x } else { center.0 },
                "y": if analysis.feature_detected { analysis.feature_y } else { center.1 },
                "color": [255, 245, 155]
            })
        });
        json!({
            "solarFeatures": active_regions,
            "brightest": brightest,
            "goes": self.activity.goes.as_ref().map(|goes| {
                format!("GOES {} · {:.3e} W/m²", goes.flare_class, goes.flux_watts_per_square_meter)
            }),
            "latestFlare": self.activity.latest_flare,
            "regions": self.activity.regions,
            "opacity": self.reference_opacity
        })
    }

    pub fn reference_image_bytes(&self) -> Option<Arc<Vec<u8>>> {
        self.reference
            .as_ref()
            .map(|reference| Arc::clone(&reference.encoded))
    }

    pub fn registration(&self) -> Option<&LunarRegistrationResult> {
        self.registration
            .as_ref()
            .filter(|registration| registration.valid)
    }

    pub const fn projection_settings(&self) -> (f64, bool) {
        (self.north_clockwise_degrees, self.mirror_east)
    }

    pub fn draw_preview(
        &self,
        painter: &egui::Painter,
        image_rect: egui::Rect,
        source_size: (u32, u32),
        analysis: Option<&FrameAnalysis>,
    ) {
        let Some(analysis) = analysis.filter(|analysis| analysis.object_detected) else {
            return;
        };
        let width = source_size.0.max(1) as f32;
        let height = source_size.1.max(1) as f32;
        let center = egui::pos2(
            image_rect.left() + analysis.centroid_x as f32 / width * image_rect.width(),
            image_rect.top() + analysis.centroid_y as f32 / height * image_rect.height(),
        );
        let radius = analysis.equivalent_diameter as f32
            * 0.5
            * (image_rect.width() / width).min(image_rect.height() / height);
        for region in &self.activity.regions {
            let projected = project_body_coordinate(
                region.longitude_degrees,
                region.latitude_degrees,
                self.north_clockwise_degrees,
                self.mirror_east,
            );
            if !projected.visible {
                continue;
            }
            let position =
                center + egui::vec2(projected.x as f32 * radius, projected.y as f32 * radius);
            let color = Color32::from_rgb(255, 215, 100);
            painter.circle_stroke(position, 5.5, Stroke::new(1.2, color));
            painter.text(
                position + egui::vec2(7.0, -7.0),
                egui::Align2::LEFT_BOTTOM,
                format!(
                    "AR {} · C{} M{} X{}",
                    region.number, region.c_probability, region.m_probability, region.x_probability
                ),
                egui::FontId::proportional(10.5),
                color,
            );
        }
        if let Some(location) = &self.activity.suvi_location {
            let projected = project_body_coordinate(
                location.longitude_degrees,
                location.latitude_degrees,
                self.north_clockwise_degrees,
                self.mirror_east,
            );
            if projected.visible {
                let position =
                    center + egui::vec2(projected.x as f32 * radius, projected.y as f32 * radius);
                let color = Color32::from_rgb(255, 112, 80);
                painter.circle_stroke(position, 8.0, Stroke::new(1.8, color));
                let label = self.activity.latest_flare.as_ref().map_or_else(
                    || "SUVI 耀斑".to_owned(),
                    |flare| format!("耀斑 {}", flare.max_class),
                );
                painter.text(
                    position + egui::vec2(9.0, -8.0),
                    egui::Align2::LEFT_BOTTOM,
                    label,
                    egui::FontId::proportional(11.0),
                    color,
                );
            }
        }
        if let Some(goes) = &self.activity.goes {
            let source = if analysis.feature_detected {
                (
                    image_rect.left() + analysis.feature_x as f32 / width * image_rect.width(),
                    image_rect.top() + analysis.feature_y as f32 / height * image_rect.height(),
                )
            } else {
                (center.x, center.y)
            };
            let position = egui::pos2(source.0, source.1);
            let color = Color32::from_rgb(255, 245, 155);
            painter.circle_stroke(position, 6.0, Stroke::new(1.2, color));
            painter.text(
                position + egui::vec2(8.0, 12.0),
                egui::Align2::LEFT_TOP,
                format!("GOES {}", goes.flare_class),
                egui::FontId::proportional(10.5),
                color,
            );
        }
    }

    pub fn draw_reference_image(
        &self,
        painter: &egui::Painter,
        image_rect: egui::Rect,
        source_size: (u32, u32),
        analysis: Option<&FrameAnalysis>,
    ) {
        let (Some(texture), Some(analysis)) = (
            self.reference_texture.as_ref(),
            analysis.filter(|analysis| analysis.object_detected),
        ) else {
            return;
        };
        let width = source_size.0.max(1) as f32;
        let height = source_size.1.max(1) as f32;
        let center = egui::pos2(
            image_rect.left() + analysis.centroid_x as f32 / width * image_rect.width(),
            image_rect.top() + analysis.centroid_y as f32 / height * image_rect.height(),
        );
        let radius = analysis.equivalent_diameter as f32
            * 0.5
            * (image_rect.width() / width).min(image_rect.height() / height);
        let reference_rect =
            egui::Rect::from_center_size(center, egui::vec2(radius * 2.05, radius * 2.05));
        painter.image(
            texture.id(),
            reference_rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::from_white_alpha((u16::from(self.reference_opacity) * 255 / 100) as u8),
        );
        painter.rect_stroke(
            reference_rect,
            4.0,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(170, 190, 255, 170)),
            egui::StrokeKind::Inside,
        );
    }

    fn activity_ui(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("空间天气与活动区");
            if let Some(goes) = &self.activity.goes {
                ui.label(format!(
                    "GOES 0.1–0.8 nm：{} · {:.3e} W/m² · {}",
                    goes.flare_class, goes.flux_watts_per_square_meter, goes.time_tag
                ));
            } else {
                ui.label("GOES 软 X 射线：尚无数据");
            }
            if let Some(flare) = &self.activity.latest_flare {
                ui.label(format!(
                    "最新耀斑：{} · 峰值 {} · 当前 {} · {:.3e} W/m²",
                    flare.max_time, flare.max_class, flare.current_class, flare.current_flux
                ));
            }
            if let Some(location) = &self.activity.suvi_location {
                ui.label(format!(
                    "SUVI 定位：{:.2}° / {:.2}° · {}",
                    location.longitude_degrees, location.latitude_degrees, location.time_tag
                ));
            }
            for warning in &self.activity.warnings {
                ui.colored_label(Color32::from_rgb(255, 190, 90), warning);
            }
            if self.activity.regions.is_empty() {
                ui.small("当前数据中没有可见 NOAA 活动区。");
            } else {
                egui::Grid::new("solar-active-regions")
                    .striped(true)
                    .num_columns(7)
                    .show(ui, |ui| {
                        for heading in ["活动区", "位置", "面积", "黑子", "C", "M", "X"] {
                            ui.strong(heading);
                        }
                        ui.end_row();
                        for region in &self.activity.regions {
                            ui.label(format!("AR {}", region.number));
                            ui.label(&region.location);
                            ui.label(format!("{:.0}", region.area));
                            ui.label(region.number_spots.to_string());
                            ui.label(format!("{}%", region.c_probability));
                            ui.label(format!("{}%", region.m_probability));
                            ui.label(format!("{}%", region.x_probability));
                            ui.end_row();
                        }
                    });
            }
        });
    }

    fn reference_ui(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("Helioviewer 时间匹配参考图");
            let Some(reference) = &self.reference else {
                ui.small("尚未下载参考图。");
                return;
            };
            ui.label(format!(
                "{} · {} · {}×{} · 日面半径 {:.1}px",
                reference.metadata.name,
                reference.metadata.date,
                reference.width,
                reference.height,
                reference.metadata.solar_radius_pixels
            ));
            ui.small(format!(
                "Helioviewer 元数据 {}×{} · 参考像素 ({:.1}, {:.1}) · 旋转 {:.2}°",
                reference.metadata.width,
                reference.metadata.height,
                reference.metadata.reference_pixel_x,
                reference.metadata.reference_pixel_y,
                reference.metadata.rotation_degrees
            ));
            if let Some(texture) = &self.reference_texture {
                ui.add(
                    egui::Image::from_texture((texture.id(), egui::vec2(512.0, 512.0)))
                        .fit_to_exact_size(egui::vec2(
                            ui.available_width().min(512.0),
                            ui.available_width().min(512.0),
                        )),
                );
            }
            if let Some(path) = &reference.cache_path {
                ui.small(format!("缓存：{}", path.display()));
            }
        });
    }

    fn request_activity(&mut self) {
        if self.busy {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.busy = true;
        self.busy_label = "正在读取 NOAA GOES、SUVI 与活动区…".to_owned();
        thread::Builder::new()
            .name("planetcapture-solar-noaa".to_owned())
            .spawn(move || {
                let result = fetch_activity();
                let _ = sender.send(SolarEvent::Activity(result));
            })
            .map_err(|error| error.to_string())
            .err()
            .into_iter()
            .for_each(|error| {
                self.status = format!("无法启动 NOAA 请求线程：{error}");
                self.busy = false;
                self.receiver = None;
            });
    }

    fn request_reference(&mut self) {
        if self.busy {
            return;
        }
        let source_id = self.source_id;
        let observed_at = Utc::now();
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.busy = true;
        self.busy_label = format!(
            "正在获取 {} 在 {} 附近最接近的官方参考图…",
            reference_source_label(source_id),
            observed_at.format("%Y-%m-%d %H:%M UTC")
        );
        thread::Builder::new()
            .name("planetcapture-solar-reference".to_owned())
            .spawn(move || {
                let result = fetch_reference(source_id, observed_at);
                let _ = sender.send(SolarEvent::Reference(result));
            })
            .map_err(|error| error.to_string())
            .err()
            .into_iter()
            .for_each(|error| {
                self.status = format!("无法启动参考图线程：{error}");
                self.busy = false;
                self.receiver = None;
            });
    }

    fn request_registration(
        &mut self,
        frame: Arc<Frame>,
        analysis: FrameAnalysis,
        reference: SolarReferenceImage,
    ) {
        if self.busy {
            return;
        }
        let mirrored = self.mirror_east;
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.busy = true;
        self.busy_label = "正在用 Helioviewer 参考图配准日面北向…".to_owned();
        thread::Builder::new()
            .name("planetcapture-solar-registration".to_owned())
            .spawn(move || {
                let result = frame_to_rgb_image(&frame)
                    .map_err(|error| format!("当前帧转换失败：{error}"))
                    .map(|source| {
                        let reference_image = image::RgbImage::from_raw(
                            reference.width,
                            reference.height,
                            reference.rgb,
                        )
                        .unwrap_or_else(|| {
                            image::RgbImage::new(reference.width.max(1), reference.height.max(1))
                        });
                        register_lunar_reference(
                            &source,
                            (analysis.centroid_x, analysis.centroid_y),
                            analysis.equivalent_diameter * 0.5,
                            &reference_image,
                            0.0,
                            mirrored,
                            Some(analysis.equivalent_diameter * 0.5),
                        )
                    });
                let _ = sender.send(SolarEvent::Registration(result));
            })
            .map_err(|error| error.to_string())
            .err()
            .into_iter()
            .for_each(|error| {
                self.busy = false;
                self.receiver = None;
                self.status = format!("无法启动日面配准线程：{error}");
            });
    }

    fn poll_events(&mut self, context: &egui::Context) {
        let Some(receiver) = &self.receiver else {
            return;
        };
        let event = match receiver.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.receiver = None;
                self.busy = false;
                self.status = "请求线程已经结束，但没有返回结果".to_owned();
                None
            }
        };
        let Some(event) = event else {
            return;
        };
        self.receiver = None;
        self.busy = false;
        match event {
            SolarEvent::Activity(Ok(snapshot)) => {
                self.status = format!(
                    "NOAA 数据已刷新：{} 个活动区{}",
                    snapshot.regions.len(),
                    snapshot
                        .latest_flare
                        .as_ref()
                        .map_or_else(String::new, |flare| {
                            format!("，最新耀斑 {}", flare.max_class)
                        })
                );
                self.activity = snapshot;
                self.last_refresh_at = Some(Instant::now());
            }
            SolarEvent::Activity(Err(error)) => {
                self.status = format!("NOAA 数据刷新失败：{error}");
                self.last_refresh_at = Some(Instant::now());
            }
            SolarEvent::Reference(Ok(reference)) => {
                let image = ColorImage::from_rgb(
                    [reference.width as usize, reference.height as usize],
                    &reference.rgb,
                );
                self.reference_texture = Some(context.load_texture(
                    "solar-helioviewer-reference",
                    image,
                    TextureOptions::LINEAR,
                ));
                self.status = format!(
                    "参考图已获取：{} · {}",
                    reference.metadata.name, reference.metadata.date
                );
                self.reference = Some(reference);
            }
            SolarEvent::Reference(Err(error)) => {
                self.status = format!("参考图获取失败：{error}");
            }
            SolarEvent::Registration(Ok(result)) => {
                self.north_clockwise_degrees = result.north_clockwise_degrees;
                self.status = result.diagnostic.clone();
                self.registration = Some(result);
            }
            SolarEvent::Registration(Err(error)) => {
                self.status = format!("日面配准失败：{error}");
            }
        }
    }
}

const REFERENCE_SOURCES: &[(u32, &str)] = &[
    (94, "GONG Hα 6563 Å"),
    (8, "SDO AIA 94 Å"),
    (9, "SDO AIA 131 Å"),
    (10, "SDO AIA 171 Å"),
    (11, "SDO AIA 193 Å"),
    (12, "SDO AIA 211 Å"),
    (13, "SDO AIA 304 Å"),
    (14, "SDO AIA 335 Å"),
    (18, "SDO HMI 连续谱"),
    (19, "SDO HMI 磁图"),
    (2000, "GOES SUVI 94 Å"),
    (2001, "GOES SUVI 131 Å"),
    (2002, "GOES SUVI 171 Å"),
    (2003, "GOES SUVI 195 Å"),
    (2004, "GOES SUVI 284 Å"),
    (2005, "GOES SUVI 304 Å"),
];

fn reference_source_label(source_id: u32) -> &'static str {
    REFERENCE_SOURCES
        .iter()
        .find_map(|(id, label)| (*id == source_id).then_some(*label))
        .unwrap_or("未知参考图源")
}

fn fetch_activity() -> Result<SolarActivitySnapshot, String> {
    let client = service_client()?;
    let goes = send_json(client.get(GOES_XRAY_URL));
    let xray_flares = send_json(client.get(XRAY_FLARES_URL));
    let suvi_flares = send_json(client.get(SUVI_FLARES_URL));
    let regions = send_json(client.get(SOLAR_REGIONS_URL));
    let mut snapshot = SolarActivitySnapshot {
        fetched_at: Some(Utc::now()),
        ..Default::default()
    };
    match goes {
        Ok(value) => snapshot.goes = parse_goes(&value)?,
        Err(error) => snapshot
            .warnings
            .push(format!("GOES 曲线读取失败：{error}")),
    }
    match xray_flares {
        Ok(value) => snapshot.latest_flare = parse_xray_flares(&value)?,
        Err(error) => snapshot
            .warnings
            .push(format!("GOES 耀斑表读取失败：{error}")),
    }
    match suvi_flares {
        Ok(value) => snapshot.suvi_location = parse_suvi_flares(&value)?,
        Err(error) => snapshot
            .warnings
            .push(format!("SUVI 定位读取失败：{error}")),
    }
    match regions {
        Ok(value) => snapshot.regions = parse_solar_regions(&value)?,
        Err(error) => snapshot
            .warnings
            .push(format!("NOAA 活动区读取失败：{error}")),
    }
    if snapshot.goes.is_none() && snapshot.latest_flare.is_none() && snapshot.regions.is_empty() {
        return Err(snapshot.warnings.join("；"));
    }
    Ok(snapshot)
}

fn fetch_reference(
    source_id: u32,
    observed_at: DateTime<Utc>,
) -> Result<SolarReferenceImage, String> {
    let client = service_client()?;
    let date = observed_at.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let metadata_value = send_json(
        client
            .get(HELIOVIEWER_CLOSEST_URL)
            .query(&[("date", date), ("sourceId", source_id.to_string())]),
    )?;
    let metadata = parse_reference_metadata(&metadata_value, source_id)?;
    let bytes = send_bytes(client.get(HELIOVIEWER_DOWNLOAD_URL).query(&[
        ("id", metadata.id.clone()),
        ("width", "1024".to_owned()),
        ("type", "png".to_owned()),
    ]))?;
    let decoded = image::load_from_memory(&bytes)
        .map_err(|error| format!("参考图像解码失败：{error}"))?
        .to_rgb8();
    let width = decoded.width();
    let height = decoded.height();
    let rgb = decoded.into_raw();
    let encoded = Arc::new(bytes);
    let directory = default_settings_path()
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("solar-reference");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("无法创建参考图缓存目录：{error}"))?;
    let cache_path = directory.join(format!(
        "helioviewer-{}-{}.png",
        metadata.id,
        observed_at.format("%Y%m%dT%H%M%SZ")
    ));
    std::fs::write(&cache_path, encoded.as_slice())
        .map_err(|error| format!("无法写入参考图缓存：{error}"))?;
    Ok(SolarReferenceImage {
        metadata,
        width,
        height,
        rgb,
        encoded,
        cache_path: Some(cache_path),
    })
}

fn service_client() -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|error| format!("无法创建太阳观测 HTTP 客户端：{error}"))
}

fn send_json(request: reqwest::blocking::RequestBuilder) -> Result<Value, String> {
    let response = request
        .send()
        .map_err(|error| format!("HTTP 请求失败：{error}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    let body = response
        .text()
        .map_err(|error| format!("读取 JSON 响应失败：{error}"))?;
    serde_json::from_str(&body).map_err(|error| format!("JSON 解析失败：{error}"))
}

fn send_bytes(request: reqwest::blocking::RequestBuilder) -> Result<Vec<u8>, String> {
    let response = request
        .send()
        .map_err(|error| format!("HTTP 请求失败：{error}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    response
        .bytes()
        .map(|bytes| bytes.to_vec())
        .map_err(|error| format!("下载数据失败：{error}"))
}

pub fn parse_goes(value: &Value) -> Result<Option<GoesFlux>, String> {
    let values = value
        .as_array()
        .ok_or_else(|| "GOES 曲线不是数组".to_owned())?;
    let mut selected: Option<(String, f64)> = None;
    for item in values {
        if item.get("energy").and_then(Value::as_str) != Some("0.1-0.8nm") {
            continue;
        }
        let Some(time) = item.get("time_tag").and_then(Value::as_str) else {
            continue;
        };
        let Some(flux) = item.get("flux").and_then(Value::as_f64) else {
            continue;
        };
        if flux.is_finite()
            && flux > 0.0
            && selected
                .as_ref()
                .is_none_or(|(last, _)| time > last.as_str())
        {
            selected = Some((time.to_owned(), flux));
        }
    }
    Ok(selected.map(|(time_tag, flux)| GoesFlux {
        time_tag,
        flux_watts_per_square_meter: flux,
        flare_class: flare_class(flux),
    }))
}

pub fn parse_xray_flares(value: &Value) -> Result<Option<XrayFlare>, String> {
    let value = last_object(value).ok_or_else(|| "GOES 耀斑表没有记录".to_owned())?;
    let max_time = value
        .get("max_time")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let max_class = value
        .get("max_class")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let current_class = value
        .get("current_class")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let current_flux = value
        .get("current_int_xrlong")
        .and_then(Value::as_f64)
        .or_else(|| value.get("max_xrlong").and_then(Value::as_f64))
        .unwrap_or(0.0);
    if max_class.is_empty() && current_class.is_empty() {
        return Ok(None);
    }
    Ok(Some(XrayFlare {
        max_time,
        max_class,
        current_class,
        current_flux,
    }))
}

pub fn parse_suvi_flares(value: &Value) -> Result<Option<SuviFlareLocation>, String> {
    let Some(value) = last_object(value) else {
        return Ok(None);
    };
    let time_tag = value
        .get("time_tag")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let locations = value
        .get("flloc_stonyhurst")
        .and_then(Value::as_object)
        .ok_or_else(|| "SUVI 耀斑缺少 Stonyhurst 坐标".to_owned())?;
    let Some((wavelength, coordinates)) = locations.iter().next() else {
        return Ok(None);
    };
    let Some(latitude) = coordinates.get("lat").and_then(Value::as_f64) else {
        return Ok(None);
    };
    let Some(longitude) = coordinates.get("lon").and_then(Value::as_f64) else {
        return Ok(None);
    };
    let pixels = value
        .get("flloc_pix")
        .and_then(Value::as_object)
        .and_then(|pixels| pixels.get(wavelength));
    Ok(Some(SuviFlareLocation {
        time_tag,
        latitude_degrees: latitude,
        longitude_degrees: normalize_longitude(longitude),
        x_pixels: pixels
            .and_then(|value| value.get("x"))
            .and_then(Value::as_f64),
        y_pixels: pixels
            .and_then(|value| value.get("y"))
            .and_then(Value::as_f64),
    }))
}

pub fn parse_solar_regions(value: &Value) -> Result<Vec<SolarRegion>, String> {
    let values = value
        .as_array()
        .ok_or_else(|| "NOAA 活动区数据不是数组".to_owned())?;
    let latest_date = values
        .iter()
        .filter_map(|value| value.get("observed_date").and_then(Value::as_str))
        .max()
        .unwrap_or_default()
        .to_owned();
    let mut result = values
        .iter()
        .filter(|value| {
            value.get("observed_date").and_then(Value::as_str) == Some(latest_date.as_str())
        })
        .filter_map(|value| {
            Some(SolarRegion {
                observed_date: latest_date.clone(),
                number: value.get("region")?.as_u64()?,
                latitude_degrees: value.get("latitude")?.as_f64()?,
                longitude_degrees: value.get("longitude")?.as_f64()?,
                location: value
                    .get("location")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                area: value.get("area").and_then(Value::as_f64).unwrap_or(0.0),
                spot_class: value
                    .get("spot_class")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                number_spots: value
                    .get("number_spots")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                c_probability: value
                    .get("c_flare_probability")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32,
                m_probability: value
                    .get("m_flare_probability")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32,
                x_probability: value
                    .get("x_flare_probability")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32,
            })
        })
        .collect::<Vec<_>>();
    result.sort_by(|left, right| {
        right
            .area
            .total_cmp(&left.area)
            .then_with(|| left.number.cmp(&right.number))
    });
    Ok(result)
}

pub fn parse_reference_metadata(
    value: &Value,
    source_id: u32,
) -> Result<SolarReferenceMetadata, String> {
    let id = match value.get("id") {
        Some(Value::String(id)) => id.clone(),
        Some(Value::Number(id)) => id.to_string(),
        _ => String::new(),
    };
    if id.is_empty() {
        return Err("Helioviewer 没有返回图像编号".to_owned());
    }
    let width = value
        .get("width")
        .and_then(Value::as_f64)
        .unwrap_or(1024.0)
        .max(1.0);
    let height = value
        .get("height")
        .and_then(Value::as_f64)
        .unwrap_or(width)
        .max(1.0);
    Ok(SolarReferenceMetadata {
        id,
        name: value.get("name").and_then(Value::as_str).map_or_else(
            || reference_source_label(source_id).to_owned(),
            str::to_owned,
        ),
        date: value
            .get("date")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        width: width.round() as u32,
        height: height.round() as u32,
        reference_pixel_x: value
            .get("refPixelX")
            .and_then(Value::as_f64)
            .unwrap_or(width * 0.5),
        reference_pixel_y: value
            .get("refPixelY")
            .and_then(Value::as_f64)
            .unwrap_or(height * 0.5),
        solar_radius_pixels: value.get("rsun").and_then(Value::as_f64).unwrap_or(0.0),
        rotation_degrees: value.get("rotation").and_then(Value::as_f64).unwrap_or(0.0),
    })
}

pub fn flare_class(flux: f64) -> String {
    if !flux.is_finite() || flux <= 0.0 {
        return "0".to_owned();
    }
    let (prefix, threshold) = if flux >= 1e-4 {
        ('X', 1e-4)
    } else if flux >= 1e-5 {
        ('M', 1e-5)
    } else if flux >= 1e-6 {
        ('C', 1e-6)
    } else if flux >= 1e-7 {
        ('B', 1e-7)
    } else {
        ('A', 1e-8)
    };
    format!("{prefix}{:.1}", flux / threshold)
}

fn last_object(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    match value {
        Value::Array(values) => values.last()?.as_object(),
        Value::Object(value) => Some(value),
        _ => None,
    }
}

fn normalize_longitude(value: f64) -> f64 {
    (value + 180.0).rem_euclid(360.0) - 180.0
}

#[cfg(test)]
mod tests {
    use super::{
        flare_class, parse_goes, parse_reference_metadata, parse_solar_regions, parse_suvi_flares,
        parse_xray_flares,
    };
    use serde_json::json;

    #[test]
    fn parses_noaa_goes_and_flare_records() {
        let goes = parse_goes(&json!([
            {"time_tag": "2026-12-08T17:33:00Z", "flux": 4.4e-7, "energy": "0.1-0.8nm"},
            {"time_tag": "2026-12-08T17:35:00Z", "flux": 2.5e-6, "energy": "0.1-0.8nm"},
            {"time_tag": "2026-12-08T17:35:00Z", "flux": 9.0e-5, "energy": "0.05-0.4nm"}
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(goes.flare_class, "C2.5");
        let flare = parse_xray_flares(&json!({
            "max_time": "2026-12-08T15:05:00Z",
            "max_class": "C2.5",
            "current_class": "B4.5",
            "current_int_xrlong": 2.13e-3
        }))
        .unwrap()
        .unwrap();
        assert_eq!(flare.max_class, "C2.5");
        assert_eq!(flare_class(1.2e-5), "M1.2");
    }

    #[test]
    fn parses_suvi_and_latest_solar_regions() {
        let suvi = parse_suvi_flares(&json!({
            "time_tag": "2026-12-07T06:56:00Z",
            "flloc_stonyhurst": {"94": {"lat": 12.5, "lon": -34.0}},
            "flloc_pix": {"94": {"x": 1037.5, "y": 679.4}}
        }))
        .unwrap()
        .unwrap();
        assert_eq!(suvi.latitude_degrees, 12.5);
        assert_eq!(suvi.longitude_degrees, -34.0);
        let regions = parse_solar_regions(&json!([
            {"observed_date":"2026-12-07","region":1,"latitude":1,"longitude":2,"area":10},
            {"observed_date":"2026-12-08","region":4588,"latitude":-11,"longitude":7,"location":"S11E07","area":120,"number_spots":16,"c_flare_probability":25,"m_flare_probability":5,"x_flare_probability":1}
        ]))
        .unwrap();
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].number, 4588);
    }

    #[test]
    fn parses_helioviewer_metadata() {
        let metadata = parse_reference_metadata(
            &json!({
                "id": "194681632",
                "date": "2026-12-08 16:59:42",
                "name": "GONG H-alpha",
                "width": 2048,
                "height": 2048,
                "refPixelX": 1024.5,
                "refPixelY": 1024.5,
                "rsun": 899.95
            }),
            94,
        )
        .unwrap();
        assert_eq!(metadata.id, "194681632");
        assert_eq!(metadata.width, 2048);
        assert!((metadata.solar_radius_pixels - 899.95).abs() < 1e-9);
    }

    #[test]
    #[ignore = "requires public NOAA and Helioviewer network access"]
    fn downloads_live_noaa_and_helioviewer_products() {
        let activity = super::fetch_activity().unwrap();
        assert!(activity.goes.is_some());
        assert!(!activity.regions.is_empty());
        let reference = super::fetch_reference(94, chrono::Utc::now()).unwrap();
        assert!(reference.width >= 128);
        assert!(reference.height >= 128);
        assert!(
            reference
                .cache_path
                .as_deref()
                .is_some_and(std::path::Path::is_file)
        );
    }
}
