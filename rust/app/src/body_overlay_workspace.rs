use chrono::Utc;
use eframe::egui;
use egui::{Color32, Pos2, Stroke};
use planetcapture_core::{
    FrameAnalysis, MountTarget, PlateSolveResult, SolarFeatureMarker, localized_lunar_type_name,
    lunar_features, lunar_type_color, mount_target_catalog, project_body_coordinate,
    project_equatorial_to_image, project_solar_features, select_visible_lunar_features,
};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyKind {
    Solar,
    Lunar,
    Planet,
}

pub struct BodyOverlayWorkspace {
    body_kind: BodyKind,
    enabled: bool,
    show_grid: bool,
    show_rotation_axis: bool,
    show_coordinate_labels: bool,
    north_clockwise_degrees: f64,
    mirror_east: bool,
    observer_latitude_b0: f64,
    central_meridian_l0: f64,
    show_lunar_phase: bool,
    show_lunar_features: bool,
    lunar_feature_maximum_count: usize,
    lunar_feature_minimum_diameter: f64,
    lunar_illumination_percent: f64,
    lunar_bright_limb_degrees: f64,
    selected_lunar_feature: Option<usize>,
    show_active_regions: bool,
    show_flares: bool,
    show_prominences: bool,
    solar_features: Vec<SolarFeatureMarker>,
    solar_label: String,
    solar_longitude: f64,
    solar_latitude: f64,
    solar_flare: bool,
    show_planet_axis: bool,
    show_inner_planet_phase: bool,
    show_mars_features: bool,
    show_jupiter_bands: bool,
    show_jupiter_red_spot: bool,
    show_saturn_rings: bool,
    show_ice_giant_grid: bool,
    show_catalog_targets: bool,
    show_target_labels: bool,
    star_magnitude_limit: f64,
    show_satellites: bool,
    online_targets: Vec<MountTarget>,
    satellite_targets: Vec<MountTarget>,
    online_catalog_receiver: Option<Receiver<Result<Vec<MountTarget>, String>>>,
    online_catalog_status: String,
    online_catalog_key: Option<(u64, u64, u64, u64)>,
    online_catalog_retry_at: Instant,
}

pub struct OverlayDrawContext<'a> {
    pub image_rect: egui::Rect,
    pub source_size: (u32, u32),
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    pub analysis: Option<&'a FrameAnalysis>,
    pub plate_solution: Option<&'a PlateSolveResult>,
    pub selected_target: Option<&'a MountTarget>,
}

impl Default for BodyOverlayWorkspace {
    fn default() -> Self {
        Self {
            body_kind: BodyKind::Planet,
            enabled: true,
            show_grid: true,
            show_rotation_axis: true,
            show_coordinate_labels: true,
            north_clockwise_degrees: 0.0,
            mirror_east: false,
            observer_latitude_b0: 0.0,
            central_meridian_l0: 0.0,
            show_lunar_phase: true,
            show_lunar_features: true,
            lunar_feature_maximum_count: 24,
            lunar_feature_minimum_diameter: 40.0,
            lunar_illumination_percent: 100.0,
            lunar_bright_limb_degrees: 0.0,
            selected_lunar_feature: None,
            show_active_regions: true,
            show_flares: true,
            show_prominences: true,
            solar_features: Vec::new(),
            solar_label: String::new(),
            solar_longitude: 0.0,
            solar_latitude: 0.0,
            solar_flare: false,
            show_planet_axis: true,
            show_inner_planet_phase: true,
            show_mars_features: true,
            show_jupiter_bands: true,
            show_jupiter_red_spot: true,
            show_saturn_rings: true,
            show_ice_giant_grid: true,
            show_catalog_targets: true,
            show_target_labels: true,
            star_magnitude_limit: 8.0,
            show_satellites: true,
            online_targets: Vec::new(),
            satellite_targets: Vec::new(),
            online_catalog_receiver: None,
            online_catalog_status: "在线星表尚未请求".to_owned(),
            online_catalog_key: None,
            online_catalog_retry_at: Instant::now(),
        }
    }
}

impl BodyOverlayWorkspace {
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll_online_catalog();
        ui.heading("天体标注");
        ui.checkbox(&mut self.enabled, "启用天体标注");
        ui.horizontal(|ui| {
            ui.label("天体类型");
            ui.selectable_value(&mut self.body_kind, BodyKind::Solar, "太阳");
            ui.selectable_value(&mut self.body_kind, BodyKind::Lunar, "月球");
            ui.selectable_value(&mut self.body_kind, BodyKind::Planet, "行星");
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.show_grid, "经纬网");
            ui.checkbox(&mut self.show_rotation_axis, "自转轴 / 北向");
            ui.checkbox(&mut self.show_coordinate_labels, "坐标标签");
            ui.checkbox(&mut self.mirror_east, "画面东西镜像");
        });
        ui.horizontal(|ui| {
            ui.label("北向顺时针 °");
            ui.add(
                egui::DragValue::new(&mut self.north_clockwise_degrees)
                    .range(-360.0..=360.0)
                    .speed(0.1),
            );
            if ui.button("设为 0°").clicked() {
                self.north_clockwise_degrees = 0.0;
            }
        });
        match self.body_kind {
            BodyKind::Solar => self.solar_ui(ui),
            BodyKind::Lunar => self.lunar_ui(ui),
            BodyKind::Planet => self.planet_ui(ui),
        }
        ui.separator();
        ui.heading("星图与星表标注");
        ui.checkbox(&mut self.show_catalog_targets, "显示星表目标");
        ui.checkbox(&mut self.show_target_labels, "显示目标名称");
        ui.checkbox(&mut self.show_satellites, "显示行星卫星");
        ui.horizontal(|ui| {
            ui.label("恒星标签极限星等");
            ui.add(
                egui::DragValue::new(&mut self.star_magnitude_limit)
                    .range(0.0..=16.0)
                    .speed(0.1),
            );
        });
        ui.small(&self.online_catalog_status);
        ui.small(
            "星表目标按当前 ASTAP/PlateSolve3 WCS 投影到画面；没有解析结果时只显示图像中心参考线。",
        );
    }

    pub fn observe_plate_solution(&mut self, solution: &PlateSolveResult, width: u32, height: u32) {
        self.poll_online_catalog();
        if !solution.success
            || solution.pixel_scale_arcseconds <= 0.0
            || !self.enabled
            || !self.show_catalog_targets
            || self.online_catalog_receiver.is_some()
            || Instant::now() < self.online_catalog_retry_at
        {
            return;
        }
        let search_radius_arcseconds =
            (f64::from(width).hypot(f64::from(height)) * solution.pixel_scale_arcseconds * 0.56)
                .clamp(30.0, 7_200.0);
        let key = (
            (solution.right_ascension_hours * 1_000_000.0).round() as u64,
            (solution.declination_degrees * 1_000_000.0).round() as i64 as u64,
            (self.star_magnitude_limit * 10.0).round() as u64,
            (search_radius_arcseconds * 10.0).round() as u64,
        );
        if self.online_catalog_key == Some(key) {
            return;
        }
        self.online_catalog_key = Some(key);
        let (sender, receiver) = mpsc::channel();
        self.online_catalog_receiver = Some(receiver);
        self.online_catalog_status = "正在读取 HR、HIP 与 Gaia DR3 在线星表…".to_owned();
        let right_ascension_hours = solution.right_ascension_hours;
        let declination_degrees = solution.declination_degrees;
        let magnitude_limit = self.star_magnitude_limit;
        std::thread::Builder::new()
            .name("planetcapture-online-stars".to_owned())
            .spawn(move || {
                let result = fetch_online_star_catalog(
                    right_ascension_hours,
                    declination_degrees,
                    search_radius_arcseconds,
                    magnitude_limit,
                );
                let _ = sender.send(result);
            })
            .map_err(|error| error.to_string())
            .err()
            .into_iter()
            .for_each(|error| {
                self.online_catalog_receiver = None;
                self.online_catalog_status = format!("无法启动在线星表线程：{error}");
            });
    }

    pub fn set_satellite_targets(&mut self, targets: Vec<MountTarget>) {
        self.satellite_targets = targets;
    }

    pub fn browser_overlay(
        &self,
        analysis: Option<&FrameAnalysis>,
        plate_solution: Option<&PlateSolveResult>,
        selected_target: Option<&MountTarget>,
    ) -> serde_json::Value {
        let body = analysis.filter(|_| self.enabled).and_then(|analysis| {
            if !analysis.object_detected || analysis.equivalent_diameter <= 1.0 {
                return None;
            }
            let center = (analysis.centroid_x, analysis.centroid_y);
            let radius = analysis.equivalent_diameter * 0.5;
            let kind = match self.body_kind {
                BodyKind::Solar => "solar",
                BodyKind::Lunar => "lunar",
                BodyKind::Planet => "planet",
            };
            let solar_features = if self.body_kind == BodyKind::Solar {
                project_solar_features(
                    &self.solar_features,
                    self.north_clockwise_degrees,
                    self.mirror_east,
                    center,
                    radius,
                )
                .into_iter()
                .filter(|(feature, _, _)| {
                    (feature.flare && self.show_flares)
                        || (!feature.flare && self.show_active_regions)
                })
                .map(|(feature, x, y)| {
                    serde_json::json!({
                        "name": feature.label,
                        "x": x,
                        "y": y,
                        "flare": feature.flare,
                        "color": if feature.flare { [255, 120, 85] } else { [255, 215, 100] }
                    })
                })
                .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let features = if self.body_kind == BodyKind::Lunar && self.show_lunar_features {
                select_visible_lunar_features(
                    self.lunar_feature_minimum_diameter,
                    self.lunar_feature_maximum_count,
                    self.north_clockwise_degrees,
                    self.mirror_east,
                    center,
                    radius,
                )
                .into_iter()
                .filter_map(|marker| {
                    let feature = lunar_features().get(marker.catalog_index)?;
                    Some(serde_json::json!({
                        "name": feature.display_name(),
                        "type": localized_lunar_type_name(&feature.type_code),
                        "x": marker.x,
                        "y": marker.y,
                        "color": lunar_type_color(&feature.type_code),
                        "diameter": feature.diameter_kilometers
                    }))
                })
                .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            Some(serde_json::json!({
                "enabled": self.enabled,
                "kind": kind,
                "detected": true,
                "center": [analysis.centroid_x, analysis.centroid_y],
                "radius": radius,
                "northDegrees": self.north_clockwise_degrees,
                "mirrorEast": self.mirror_east,
                "showGrid": self.show_grid,
                "showAxis": self.show_rotation_axis,
                "features": features,
                "solarFeatures": solar_features,
                "phase": {
                    "illumination": self.lunar_illumination_percent / 100.0,
                    "brightLimb": self.lunar_bright_limb_degrees,
                    "enabled": self.show_lunar_phase
                },
                "planet": {
                    "axis": self.show_planet_axis,
                    "innerPhase": self.show_inner_planet_phase,
                    "marsFeatures": self.show_mars_features,
                    "jupiterBands": self.show_jupiter_bands,
                    "jupiterRedSpot": self.show_jupiter_red_spot,
                    "saturnRings": self.show_saturn_rings,
                    "iceGiantGrid": self.show_ice_giant_grid
                }
            }))
        });
        let reference = analysis
            .filter(|_| {
                self.enabled
                    && self.body_kind == BodyKind::Lunar
                    && self.selected_lunar_feature.is_some()
            })
            .and_then(|analysis| {
                let feature = lunar_features().get(self.selected_lunar_feature?)?;
                let center = (analysis.centroid_x, analysis.centroid_y);
                let radius = analysis.equivalent_diameter * 0.5;
                let outlines = feature
                    .boundary_parts
                    .iter()
                    .filter_map(|part| {
                        let points = part
                            .iter()
                            .filter_map(|point| {
                                let projected = project_body_coordinate(
                                    point[0],
                                    point[1],
                                    self.north_clockwise_degrees,
                                    self.mirror_east,
                                );
                                projected.visible.then_some([
                                    center.0 + projected.x * radius,
                                    center.1 + projected.y * radius,
                                ])
                            })
                            .collect::<Vec<_>>();
                        (points.len() > 1).then_some(points)
                    })
                    .collect::<Vec<_>>();
                Some(serde_json::json!({
                    "name": feature.display_name(),
                    "outlines": outlines,
                    "markers": [{
                        "name": feature.display_name(),
                        "x": center.0,
                        "y": center.1,
                        "color": lunar_type_color(&feature.type_code)
                    }]
                }))
            });

        let mut catalog = Vec::new();
        let mut deep_sky = Vec::new();
        let mut satellites = Vec::new();
        let mut offscreen_targets = Vec::new();
        if self.enabled
            && (self.show_catalog_targets || self.show_satellites)
            && let Some(solution) = plate_solution.filter(|solution| solution.success)
            && let Some(analysis) = analysis
        {
            if self.show_catalog_targets {
                for target in self.catalog_targets() {
                    let Some(point) = project_equatorial_to_image(
                        solution,
                        analysis.width as f64,
                        analysis.height as f64,
                        target.right_ascension_hours,
                        target.declination_degrees,
                    ) else {
                        continue;
                    };
                    let selected = selected_target.is_some_and(|selected| {
                        selected.id == target.id || selected.display_name == target.display_name
                    });
                    if point.x_pixels < 0.0
                        || point.y_pixels < 0.0
                        || point.x_pixels > analysis.width as f64
                        || point.y_pixels > analysis.height as f64
                    {
                        offscreen_targets.push(serde_json::json!({
                            "name": target.display_name,
                            "x": point.x_pixels.clamp(16.0, analysis.width as f64 - 16.0),
                            "y": point.y_pixels.clamp(16.0, analysis.height as f64 - 16.0),
                            "selected": selected
                        }));
                        continue;
                    }
                    let value = serde_json::json!({
                        "name": if self.show_target_labels { target.display_name.as_str() } else { "" },
                        "x": point.x_pixels,
                        "y": point.y_pixels,
                        "selected": selected
                    });
                    if target.id.starts_with('M') {
                        deep_sky.push(value);
                    } else {
                        catalog.push(value);
                    }
                }
            }
            if self.show_satellites {
                for target in &self.satellite_targets {
                    let Some(point) = project_equatorial_to_image(
                        solution,
                        analysis.width as f64,
                        analysis.height as f64,
                        target.right_ascension_hours,
                        target.declination_degrees,
                    ) else {
                        continue;
                    };
                    if point.x_pixels < 0.0
                        || point.y_pixels < 0.0
                        || point.x_pixels > analysis.width as f64
                        || point.y_pixels > analysis.height as f64
                    {
                        continue;
                    }
                    satellites.push(serde_json::json!({
                        "name": if self.show_target_labels {
                            target.display_name.as_str()
                        } else {
                            ""
                        },
                        "x": point.x_pixels,
                        "y": point.y_pixels,
                        "color": [110, 235, 225]
                    }));
                }
            }
        }
        serde_json::json!({
            "enabled": self.enabled,
            "body": body,
            "catalog": catalog,
            "deepSky": deep_sky,
            "satellites": satellites,
            "offscreenTargets": offscreen_targets,
            "reference": reference
        })
    }

    fn poll_online_catalog(&mut self) {
        let Some(receiver) = &self.online_catalog_receiver else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(targets)) => {
                self.online_catalog_status = format!(
                    "在线星表已载入 {} 个目标，最暗 {:.1} 等",
                    targets.len(),
                    self.star_magnitude_limit
                );
                self.online_targets = targets;
                self.online_catalog_receiver = None;
            }
            Ok(Err(error)) => {
                self.online_catalog_status = format!("在线星表读取失败，保留内置目录：{error}");
                self.online_catalog_receiver = None;
                self.online_catalog_key = None;
                self.online_catalog_retry_at = Instant::now() + Duration::from_secs(60);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.online_catalog_status = "在线星表线程意外结束".to_owned();
                self.online_catalog_receiver = None;
                self.online_catalog_key = None;
                self.online_catalog_retry_at = Instant::now() + Duration::from_secs(60);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn catalog_targets(&self) -> Vec<MountTarget> {
        let mut targets = mount_target_catalog(Utc::now(), false);
        targets.extend(self.online_targets.iter().cloned());
        targets
    }

    pub fn apply_lunar_registration(&mut self, north_clockwise_degrees: f64, mirrored: bool) {
        if !north_clockwise_degrees.is_finite() {
            return;
        }
        self.body_kind = BodyKind::Lunar;
        self.north_clockwise_degrees = north_clockwise_degrees;
        self.mirror_east = mirrored;
    }

    pub fn apply_solar_registration(&mut self, north_clockwise_degrees: f64, mirrored: bool) {
        if !north_clockwise_degrees.is_finite() {
            return;
        }
        self.body_kind = BodyKind::Solar;
        self.north_clockwise_degrees = north_clockwise_degrees;
        self.mirror_east = mirrored;
    }

    pub fn is_solar_active(&self) -> bool {
        self.enabled && self.body_kind == BodyKind::Solar
    }

    pub fn is_lunar_active(&self) -> bool {
        self.enabled && self.body_kind == BodyKind::Lunar
    }

    fn solar_ui(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("太阳观测信息");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.show_active_regions, "活动区");
                ui.checkbox(&mut self.show_flares, "耀斑");
                ui.checkbox(&mut self.show_prominences, "日珥");
                ui.label("B0");
                ui.add(
                    egui::DragValue::new(&mut self.observer_latitude_b0)
                        .range(-7.5..=7.5)
                        .speed(0.01),
                );
                ui.label("L0");
                ui.add(
                    egui::DragValue::new(&mut self.central_meridian_l0)
                        .range(-180.0..=180.0)
                        .speed(0.1),
                );
            });
            ui.horizontal(|ui| {
                ui.label("名称");
                ui.add(egui::TextEdit::singleline(&mut self.solar_label).desired_width(130.0));
                ui.label("经度");
                ui.add(
                    egui::DragValue::new(&mut self.solar_longitude)
                        .range(-90.0..=90.0)
                        .speed(0.1),
                );
                ui.label("纬度");
                ui.add(
                    egui::DragValue::new(&mut self.solar_latitude)
                        .range(-90.0..=90.0)
                        .speed(0.1),
                );
                ui.checkbox(&mut self.solar_flare, "耀斑");
                if ui.button("添加").clicked() && !self.solar_label.trim().is_empty() {
                    self.solar_features.push(SolarFeatureMarker {
                        label: self.solar_label.trim().to_owned(),
                        longitude_degrees: self.solar_longitude,
                        latitude_degrees: self.solar_latitude,
                        flare: self.solar_flare,
                    });
                    self.solar_label.clear();
                }
            });
            let mut remove = None;
            for (index, feature) in self.solar_features.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "{} · {:.2}° / {:.2}°{}",
                        feature.label,
                        feature.longitude_degrees,
                        feature.latitude_degrees,
                        if feature.flare { " · 耀斑" } else { "" }
                    ));
                    if ui.small_button("删除").clicked() {
                        remove = Some(index);
                    }
                });
            }
            if let Some(index) = remove {
                self.solar_features.remove(index);
            }
        });
    }

    fn lunar_ui(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("月球观测信息");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.show_lunar_phase, "月相与明暗界线");
                ui.checkbox(&mut self.show_lunar_features, "月面地貌");
                ui.label("全月基准上限");
                ui.add(egui::DragValue::new(&mut self.lunar_feature_maximum_count).range(1..=600));
                ui.label("最小特征直径 km");
                ui.add(
                    egui::DragValue::new(&mut self.lunar_feature_minimum_diameter)
                        .range(0.0..=2500.0)
                        .speed(1.0),
                );
            });
            ui.horizontal(|ui| {
                ui.label("照明 %");
                ui.add(
                    egui::DragValue::new(&mut self.lunar_illumination_percent)
                        .range(0.0..=100.0)
                        .speed(1.0),
                );
                ui.label("亮缘角度 °");
                ui.add(
                    egui::DragValue::new(&mut self.lunar_bright_limb_degrees)
                        .range(0.0..=360.0)
                        .speed(1.0),
                );
            });
            ui.small("目录来自内置 USGS / IAU WGS 9087 项。放大预览后会自动提高标签密度。");
            if let Some(index) = self.selected_lunar_feature
                && let Some(feature) = lunar_features().get(index)
            {
                ui.separator();
                ui.strong(feature.display_name());
                ui.label(format!(
                    "{} · 中心 {:.3}°E / {:+.3}° · 直径 {:.2} km",
                    localized_lunar_type_name(&feature.type_code),
                    feature.longitude_degrees,
                    feature.latitude_degrees,
                    feature.diameter_kilometers
                ));
                ui.label(format!(
                    "{} {} · LAC {}",
                    feature.approval, feature.approval_date, feature.quadrangle
                ));
                ui.small(&feature.origin);
                if let Some(url) = (!feature.source_url.is_empty()).then_some(&feature.source_url) {
                    ui.hyperlink_to("IAU 资料", url);
                }
                if ui.button("关闭资料卡").clicked() {
                    self.selected_lunar_feature = None;
                }
            }
        });
    }

    fn planet_ui(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("行星观测信息");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.show_planet_axis, "自转轴");
                ui.checkbox(&mut self.show_inner_planet_phase, "水星 / 金星相位");
                ui.checkbox(&mut self.show_mars_features, "火星地貌");
                ui.checkbox(&mut self.show_jupiter_bands, "木星条带");
                ui.checkbox(&mut self.show_jupiter_red_spot, "木星大红斑");
                ui.checkbox(&mut self.show_saturn_rings, "土星光环");
                ui.checkbox(&mut self.show_ice_giant_grid, "冰巨星经纬网");
            });
            ui.small(
                "行星细节是构图与方向辅助；精确中央经度、天平动和大红斑经度仍以外部历表为准。",
            );
        });
    }

    pub fn draw_preview(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        context: OverlayDrawContext<'_>,
    ) {
        if !self.enabled {
            return;
        }
        self.draw_celestial_targets(painter, &context);
        let Some(analysis) = context.analysis else {
            return;
        };
        if !analysis.object_detected || analysis.equivalent_diameter <= 1.0 {
            return;
        }
        let source_width = context.source_size.0.max(1) as f32;
        let source_height = context.source_size.1.max(1) as f32;
        let center = pixel_to_screen(
            analysis.centroid_x as f32,
            analysis.centroid_y as f32,
            source_width,
            source_height,
            context.image_rect,
            context.flip_horizontal,
            context.flip_vertical,
        );
        let radius = (analysis.equivalent_diameter as f32 * 0.5)
            * (context.image_rect.width() / source_width)
                .min(context.image_rect.height() / source_height);
        if radius < 12.0 {
            return;
        }
        let body_center = (f64::from(center.x), f64::from(center.y));
        let body_radius = radius as f64;
        match self.body_kind {
            BodyKind::Lunar => {
                self.draw_lunar_grid(painter, &context, body_center, body_radius);
                self.draw_lunar_features(ui, painter, &context, body_center, body_radius);
                if self.show_lunar_phase {
                    self.draw_lunar_phase(painter, center, radius);
                }
            }
            BodyKind::Solar => {
                self.draw_body_grid(painter, center, radius);
                let projected = project_solar_features(
                    &self.solar_features,
                    self.north_clockwise_degrees,
                    self.mirror_east,
                    body_center,
                    body_radius,
                );
                for (feature, x, y) in projected {
                    if (feature.flare && !self.show_flares)
                        || (!feature.flare && !self.show_active_regions)
                    {
                        continue;
                    }
                    let position = egui::pos2(x as f32, y as f32);
                    let color = if feature.flare {
                        Color32::from_rgb(255, 120, 85)
                    } else {
                        Color32::from_rgb(255, 215, 100)
                    };
                    painter.circle_stroke(
                        position,
                        if feature.flare { 7.0 } else { 5.0 },
                        Stroke::new(1.5, color),
                    );
                    painter.text(
                        position + egui::vec2(7.0, -7.0),
                        egui::Align2::LEFT_BOTTOM,
                        &feature.label,
                        egui::FontId::proportional(11.0),
                        color,
                    );
                }
            }
            BodyKind::Planet => self.draw_planet_details(painter, center, radius),
        }
        if self.show_rotation_axis {
            draw_north_axis(painter, center, radius, self.north_clockwise_degrees);
        }
    }

    fn draw_body_grid(&self, painter: &egui::Painter, center: Pos2, radius: f32) {
        if !self.show_grid {
            return;
        }
        let color = Stroke::new(1.0, Color32::from_rgba_unmultiplied(90, 160, 210, 150));
        for latitude in (-60..=60).step_by(30) {
            let mut previous = None;
            for longitude in (-180..=180).step_by(4) {
                let projected = project_body_coordinate(
                    f64::from(longitude),
                    f64::from(latitude),
                    self.north_clockwise_degrees,
                    self.mirror_east,
                );
                let current = projected.visible.then_some(egui::pos2(
                    center.x + projected.x as f32 * radius,
                    center.y + projected.y as f32 * radius,
                ));
                if let (Some(previous), Some(current)) = (previous, current) {
                    painter.line_segment([previous, current], color);
                }
                previous = current;
            }
        }
        for longitude in (-150..=150).step_by(30) {
            let mut previous = None;
            for latitude in (-88..=88).step_by(4) {
                let projected = project_body_coordinate(
                    f64::from(longitude),
                    f64::from(latitude),
                    self.north_clockwise_degrees,
                    self.mirror_east,
                );
                let current = projected.visible.then_some(egui::pos2(
                    center.x + projected.x as f32 * radius,
                    center.y + projected.y as f32 * radius,
                ));
                if let (Some(previous), Some(current)) = (previous, current) {
                    painter.line_segment([previous, current], color);
                }
                previous = current;
            }
        }
    }

    fn draw_lunar_grid(
        &self,
        painter: &egui::Painter,
        _context: &OverlayDrawContext<'_>,
        center: (f64, f64),
        radius: f64,
    ) {
        if self.show_grid {
            self.draw_body_grid(
                painter,
                egui::pos2(center.0 as f32, center.1 as f32),
                radius as f32,
            );
        }
    }

    fn draw_lunar_features(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        context: &OverlayDrawContext<'_>,
        center: (f64, f64),
        radius: f64,
    ) {
        if !self.show_lunar_features || radius < 30.0 {
            return;
        }
        let density_scale = (180.0 / radius).clamp(0.25, 4.0);
        let minimum = self.lunar_feature_minimum_diameter * density_scale;
        let labels = select_visible_lunar_features(
            minimum,
            self.lunar_feature_maximum_count,
            self.north_clockwise_degrees,
            self.mirror_east,
            center,
            radius,
        );
        let mut hit_regions = Vec::with_capacity(labels.len());
        for marker in labels {
            let Some(feature) = lunar_features().get(marker.catalog_index) else {
                continue;
            };
            let color = lunar_type_color(&feature.type_code);
            let color = Color32::from_rgb(color[0], color[1], color[2]);
            let position = egui::pos2(marker.x as f32, marker.y as f32);
            painter.circle_filled(position, 2.5, color);
            painter.circle_stroke(position, 5.0, Stroke::new(1.0, color));
            painter.text(
                position + egui::vec2(6.0, -6.0),
                egui::Align2::LEFT_BOTTOM,
                feature.display_name(),
                egui::FontId::proportional(10.5),
                color,
            );
            hit_regions.push((marker.catalog_index, position));
        }
        let pointer = ui.input(|input| input.pointer.interact_pos());
        if ui.input(|input| input.pointer.primary_clicked())
            && let Some(pointer) = pointer
            && let Some((index, _)) = hit_regions
                .iter()
                .find(|(_, position)| position.distance(pointer) <= 10.0)
        {
            self.selected_lunar_feature = Some(*index);
            self.body_kind = BodyKind::Lunar;
        }
        if let Some(index) = self.selected_lunar_feature
            && let Some(feature) = lunar_features().get(index)
        {
            let color = lunar_type_color(&feature.type_code);
            let color = Color32::from_rgb(color[0], color[1], color[2]);
            for part in &feature.boundary_parts {
                let mut screen = Vec::with_capacity(part.len());
                for point in part {
                    let projected = project_body_coordinate(
                        point[0],
                        point[1],
                        self.north_clockwise_degrees,
                        self.mirror_east,
                    );
                    if projected.visible {
                        screen.push(egui::pos2(
                            center.0 as f32 + projected.x as f32 * radius as f32,
                            center.1 as f32 + projected.y as f32 * radius as f32,
                        ));
                    }
                }
                if screen.len() > 1 {
                    painter.add(egui::Shape::line(screen, Stroke::new(2.0, color)));
                }
            }
            let panel = egui::Rect::from_min_size(
                context
                    .image_rect
                    .left_top()
                    .min(egui::pos2(center.0 as f32, center.1 as f32))
                    + egui::vec2(10.0, 10.0),
                egui::vec2(300.0, 88.0),
            );
            painter.rect_filled(panel, 6.0, Color32::from_rgba_unmultiplied(8, 14, 22, 225));
            painter.rect_stroke(
                panel,
                6.0,
                Stroke::new(1.0, color),
                egui::StrokeKind::Inside,
            );
            painter.text(
                panel.left_top() + egui::vec2(8.0, 7.0),
                egui::Align2::LEFT_TOP,
                format!(
                    "{} · {}",
                    feature.display_name(),
                    localized_lunar_type_name(&feature.type_code)
                ),
                egui::FontId::proportional(13.0),
                color,
            );
            painter.text(
                panel.left_top() + egui::vec2(8.0, 30.0),
                egui::Align2::LEFT_TOP,
                format!(
                    "{:.3}°E / {:+.3}° · 直径 {:.2} km · LAC {}",
                    feature.longitude_degrees,
                    feature.latitude_degrees,
                    feature.diameter_kilometers,
                    feature.quadrangle
                ),
                egui::FontId::proportional(11.0),
                Color32::from_rgb(205, 218, 230),
            );
            painter.text(
                panel.left_top() + egui::vec2(8.0, 53.0),
                egui::Align2::LEFT_TOP,
                format!("{} · {}", feature.approval, feature.approval_date),
                egui::FontId::proportional(10.5),
                Color32::from_rgb(165, 184, 202),
            );
        }
    }

    fn draw_lunar_phase(&self, painter: &egui::Painter, center: Pos2, radius: f32) {
        let illuminated = (self.lunar_illumination_percent / 100.0).clamp(0.0, 1.0);
        let angle = self.lunar_bright_limb_degrees.to_radians() as f32;
        let direction = egui::vec2(angle.sin(), -angle.cos());
        let midpoint = center + direction * radius;
        let terminator_width = ((std::f32::consts::PI * illuminated as f32).cos()).abs() * radius;
        painter.line_segment(
            [
                midpoint - egui::vec2(angle.cos(), angle.sin()) * terminator_width,
                midpoint + egui::vec2(angle.cos(), angle.sin()) * terminator_width,
            ],
            Stroke::new(1.2, Color32::from_rgba_unmultiplied(240, 225, 170, 150)),
        );
    }

    fn draw_planet_details(&self, painter: &egui::Painter, center: Pos2, radius: f32) {
        if self.show_jupiter_bands {
            for fraction in [-0.62, -0.38, -0.12, 0.16, 0.42, 0.68] {
                let y = center.y + fraction * radius;
                let half_width = (radius.powi(2) - (fraction * radius).powi(2))
                    .sqrt()
                    .max(1.0);
                painter.line_segment(
                    [
                        egui::pos2(center.x - half_width, y),
                        egui::pos2(center.x + half_width, y),
                    ],
                    Stroke::new(1.2, Color32::from_rgba_unmultiplied(235, 184, 120, 145)),
                );
            }
        }
        if self.show_jupiter_red_spot {
            let spot = center + egui::vec2(radius * 0.28, radius * 0.16);
            painter.circle_stroke(
                spot,
                radius * 0.11,
                Stroke::new(1.5, Color32::from_rgb(230, 105, 75)),
            );
        }
        if self.show_saturn_rings {
            painter.add(egui::Shape::ellipse_stroke(
                center,
                egui::vec2(radius * 1.7, radius * 0.42),
                Stroke::new(1.5, Color32::from_rgba_unmultiplied(225, 202, 145, 180)),
            ));
            painter.add(egui::Shape::ellipse_stroke(
                center,
                egui::vec2(radius * 1.35, radius * 0.31),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(190, 165, 110, 150)),
            ));
        }
        if self.show_inner_planet_phase {
            painter.add(egui::Shape::ellipse_stroke(
                center,
                egui::vec2(radius * 0.42, radius),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(215, 230, 250, 140)),
            ));
        }
        if self.show_mars_features {
            painter.line_segment(
                [
                    center - egui::vec2(radius * 0.4, radius * 0.1),
                    center + egui::vec2(radius * 0.5, radius * 0.23),
                ],
                Stroke::new(2.0, Color32::from_rgba_unmultiplied(180, 95, 65, 160)),
            );
        }
        if self.show_ice_giant_grid {
            for fraction in [-0.5, 0.0, 0.5] {
                let y = center.y + fraction * radius;
                let half_width = (radius.powi(2) - (fraction * radius).powi(2))
                    .sqrt()
                    .max(1.0);
                painter.line_segment(
                    [
                        egui::pos2(center.x - half_width, y),
                        egui::pos2(center.x + half_width, y),
                    ],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(115, 190, 235, 140)),
                );
            }
        }
    }

    fn draw_celestial_targets(&self, painter: &egui::Painter, context: &OverlayDrawContext<'_>) {
        if !self.show_catalog_targets {
            return;
        }
        let Some(solution) = context.plate_solution.filter(|solution| solution.success) else {
            return;
        };
        for target in self.catalog_targets() {
            let Some(point) = project_equatorial_to_image(
                solution,
                f64::from(context.source_size.0),
                f64::from(context.source_size.1),
                target.right_ascension_hours,
                target.declination_degrees,
            ) else {
                continue;
            };
            if point.x_pixels < 0.0
                || point.y_pixels < 0.0
                || point.x_pixels > f64::from(context.source_size.0)
                || point.y_pixels > f64::from(context.source_size.1)
            {
                continue;
            }
            let position = pixel_to_screen(
                point.x_pixels as f32,
                point.y_pixels as f32,
                context.source_size.0 as f32,
                context.source_size.1 as f32,
                context.image_rect,
                context.flip_horizontal,
                context.flip_vertical,
            );
            let selected = context.selected_target.is_some_and(|selected| {
                selected.display_name == target.display_name || selected.id == target.id
            });
            let color = if selected {
                Color32::from_rgb(255, 220, 90)
            } else {
                Color32::from_rgb(115, 195, 255)
            };
            painter.circle_stroke(
                position,
                if selected { 8.0 } else { 5.0 },
                Stroke::new(1.5, color),
            );
            if self.show_target_labels {
                painter.text(
                    position + egui::vec2(7.0, -7.0),
                    egui::Align2::LEFT_BOTTOM,
                    &target.display_name,
                    egui::FontId::proportional(11.0),
                    color,
                );
            }
        }
        if self.show_satellites {
            for target in &self.satellite_targets {
                let Some(point) = project_equatorial_to_image(
                    solution,
                    f64::from(context.source_size.0),
                    f64::from(context.source_size.1),
                    target.right_ascension_hours,
                    target.declination_degrees,
                ) else {
                    continue;
                };
                if point.x_pixels < 0.0
                    || point.y_pixels < 0.0
                    || point.x_pixels > f64::from(context.source_size.0)
                    || point.y_pixels > f64::from(context.source_size.1)
                {
                    continue;
                }
                let position = pixel_to_screen(
                    point.x_pixels as f32,
                    point.y_pixels as f32,
                    context.source_size.0 as f32,
                    context.source_size.1 as f32,
                    context.image_rect,
                    context.flip_horizontal,
                    context.flip_vertical,
                );
                let color = Color32::from_rgb(255, 200, 106);
                painter.circle_stroke(position, 5.0, Stroke::new(1.5, color));
                if self.show_target_labels {
                    painter.text(
                        position + egui::vec2(7.0, -7.0),
                        egui::Align2::LEFT_BOTTOM,
                        &target.display_name,
                        egui::FontId::proportional(11.0),
                        color,
                    );
                }
            }
        }
    }
}

fn fetch_online_star_catalog(
    right_ascension_hours: f64,
    declination_degrees: f64,
    radius_arcseconds: f64,
    magnitude_limit: f64,
) -> Result<Vec<MountTarget>, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(18))
        .user_agent("PlanetCapture-Rust/0.1 celestial-catalog")
        .build()
        .map_err(|error| error.to_string())?;
    let specifications = [
        (
            "V/50/catalog",
            "HR,Name,HD,SAO,_RAJ2000,_DEJ2000,Vmag",
            "Vmag",
            180,
            0_u8,
        ),
        (
            "I/239/hip_main",
            "HIP,HD,RAICRS,DEICRS,Vmag",
            "Vmag",
            180,
            1_u8,
        ),
        (
            "I/355/gaiadr3",
            "Source,RA_ICRS,DE_ICRS,Gmag",
            "Gmag",
            240,
            2_u8,
        ),
    ];
    let mut targets = Vec::new();
    let mut errors = Vec::new();
    for (source, output, magnitude_field, maximum, kind) in specifications {
        let url = format!(
            "https://vizier.cfa.harvard.edu/viz-bin/asu-tsv?-source={source}&-c={:.8}+{:.8}&-c.rs={radius_arcseconds:.1}&-out={output}&-sort={magnitude_field}&-out.max={maximum}&{magnitude_field}=<{:.1}",
            right_ascension_hours * 15.0,
            declination_degrees,
            (magnitude_limit + 0.5).min(20.0),
        );
        let response = client
            .get(url)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::text);
        match response {
            Ok(text) => {
                targets.extend(parse_vizier_stars(&text, kind));
            }
            Err(error) => errors.push(format!("{source}: {error}")),
        }
    }
    if targets.is_empty() && !errors.is_empty() {
        return Err(errors.join("；"));
    }
    targets.sort_by(|left, right| {
        left.right_ascension_hours
            .total_cmp(&right.right_ascension_hours)
            .then_with(|| {
                left.declination_degrees
                    .total_cmp(&right.declination_degrees)
            })
    });
    targets.dedup_by(|left, right| {
        let ra_delta = (left.right_ascension_hours - right.right_ascension_hours)
            .abs()
            .min(24.0 - (left.right_ascension_hours - right.right_ascension_hours).abs());
        ra_delta < 2.0 / 54_000.0
            && (left.declination_degrees - right.declination_degrees).abs() < 2.0 / 3_600.0
    });
    Ok(targets)
}

fn parse_vizier_stars(text: &str, kind: u8) -> Vec<MountTarget> {
    let lines = text.lines().collect::<Vec<_>>();
    let mut header: Option<Vec<String>> = None;
    let mut targets = Vec::new();
    for raw in lines {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields = raw
            .split('\t')
            .map(|field| field.trim().to_owned())
            .collect::<Vec<_>>();
        if header.is_none() {
            if fields.iter().any(|field| {
                matches!(
                    field.as_str(),
                    "RAICRS" | "RA_ICRS" | "_RAJ2000" | "DEICRS" | "DE_ICRS" | "_DEJ2000"
                )
            }) {
                header = Some(fields);
            }
            continue;
        }
        let columns = header.as_ref().expect("header installed");
        let column = |names: &[&str]| {
            columns
                .iter()
                .position(|value| names.iter().any(|name| value == name))
        };
        let Some(ra_column) = column(&["RAICRS", "RA_ICRS", "_RAJ2000"]) else {
            continue;
        };
        let Some(dec_column) = column(&["DEICRS", "DE_ICRS", "_DEJ2000"]) else {
            continue;
        };
        let Some(magnitude_column) = column(&["Vmag", "Gmag"]) else {
            continue;
        };
        if fields.len() <= ra_column.max(dec_column).max(magnitude_column) {
            continue;
        }
        let Ok(ra_degrees) = fields[ra_column].parse::<f64>() else {
            continue;
        };
        let Ok(dec_degrees) = fields[dec_column].parse::<f64>() else {
            continue;
        };
        let Ok(magnitude) = fields[magnitude_column].parse::<f64>() else {
            continue;
        };
        if !ra_degrees.is_finite()
            || !dec_degrees.is_finite()
            || !magnitude.is_finite()
            || !(0.0..360.0).contains(&ra_degrees)
            || !(-90.0..=90.0).contains(&dec_degrees)
        {
            continue;
        }
        let value = |names: &[&str]| {
            column(names)
                .and_then(|index| fields.get(index))
                .filter(|value| !value.is_empty())
                .cloned()
        };
        let (id, label) = match kind {
            0 => {
                let name = value(&["Name"]);
                let hr = value(&["HR"]);
                let hd = value(&["HD"]);
                let sao = value(&["SAO"]);
                let mut label = name.or_else(|| hr.map(|value| format!("HR {value}")));
                if let Some(hd) = hd {
                    let base = label.get_or_insert_with(String::new);
                    if !base.is_empty() {
                        base.push_str(" · ");
                    }
                    base.push_str(&format!("HD {hd}"));
                } else if let Some(sao) = sao {
                    let base = label.get_or_insert_with(String::new);
                    if !base.is_empty() {
                        base.push_str(" · ");
                    }
                    base.push_str(&format!("SAO {sao}"));
                }
                let Some(label) = label.filter(|value| !value.is_empty()) else {
                    continue;
                };
                (format!("ONLINE-HR-{}-{}", ra_degrees, dec_degrees), label)
            }
            1 => {
                let Some(hip) = value(&["HIP"]) else {
                    continue;
                };
                let label = if let Some(hd) = value(&["HD"]) {
                    format!("HIP {hip} · HD {hd}")
                } else {
                    format!("HIP {hip}")
                };
                (format!("ONLINE-HIP-{hip}"), label)
            }
            _ => {
                let Some(source) = value(&["Source"]) else {
                    continue;
                };
                (
                    format!("ONLINE-GAIA-{source}"),
                    format!("Gaia DR3 {source}"),
                )
            }
        };
        targets.push(MountTarget {
            id,
            display_name: format!("{label} · {magnitude:.1}m"),
            right_ascension_hours: ra_degrees / 15.0,
            declination_degrees: dec_degrees,
            solar_warning: false,
        });
    }
    targets
}

fn pixel_to_screen(
    x: f32,
    y: f32,
    source_width: f32,
    source_height: f32,
    image_rect: egui::Rect,
    flip_horizontal: bool,
    flip_vertical: bool,
) -> Pos2 {
    let source_width = source_width.max(1.0);
    let source_height = source_height.max(1.0);
    let normalized_x = if flip_horizontal {
        1.0 - x / source_width
    } else {
        x / source_width
    };
    let normalized_y = if flip_vertical {
        1.0 - y / source_height
    } else {
        y / source_height
    };
    egui::pos2(
        image_rect.left() + normalized_x * image_rect.width(),
        image_rect.top() + normalized_y * image_rect.height(),
    )
}

fn draw_north_axis(painter: &egui::Painter, center: Pos2, radius: f32, angle_degrees: f64) {
    let angle = angle_degrees.to_radians() as f32;
    let direction = egui::vec2(angle.sin(), -angle.cos());
    let start = center - direction * radius * 1.08;
    let end = center + direction * radius * 1.08;
    painter.line_segment(
        [start, end],
        Stroke::new(1.5, Color32::from_rgba_unmultiplied(120, 230, 180, 190)),
    );
    painter.text(
        end,
        egui::Align2::CENTER_BOTTOM,
        "N",
        egui::FontId::monospace(12.0),
        Color32::from_rgb(120, 230, 180),
    );
}

#[cfg(test)]
mod tests {
    use super::{fetch_online_star_catalog, parse_vizier_stars};

    #[test]
    fn parses_vizier_named_hip_and_gaia_tsv_rows() {
        let named = parse_vizier_stars(
            "# comment\nHR\tName\tHD\tSAO\t_RAJ2000\t_DEJ2000\tVmag\n---\t---\t---\t---\t---\t---\t---\n2491\tSirius\t48915\t151881\t101.287155\t-16.716116\t-1.46\n",
            0,
        );
        assert_eq!(named.len(), 1);
        assert!(named[0].display_name.contains("Sirius"));
        let hip = parse_vizier_stars(
            "HIP\tHD\tRAICRS\tDEICRS\tVmag\n32349\t48915\t101.287155\t-16.716116\t-1.46\n",
            1,
        );
        assert_eq!(hip[0].id, "ONLINE-HIP-32349");
        let gaia = parse_vizier_stars(
            "Source\tRA_ICRS\tDE_ICRS\tGmag\n12345\t10.0\t20.0\t11.2\n",
            2,
        );
        assert_eq!(gaia[0].id, "ONLINE-GAIA-12345");
    }

    #[test]
    #[ignore = "requires public CDS VizieR network access"]
    fn downloads_live_vizier_star_catalogs() {
        let stars = fetch_online_star_catalog(0.712, 41.269, 1_800.0, 14.0).unwrap();
        assert!(!stars.is_empty());
        assert!(stars.len() <= 600);
    }
}
