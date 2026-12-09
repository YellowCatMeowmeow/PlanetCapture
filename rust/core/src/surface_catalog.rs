use flate2::read::GzDecoder;
use serde::Deserialize;
use std::io::Read;
use std::sync::OnceLock;

#[derive(Debug, Clone, Deserialize)]
pub struct LunarFeatureRecord {
    #[serde(rename = "n")]
    pub official_name: String,
    #[serde(rename = "c", default)]
    pub chinese_name: String,
    #[serde(rename = "t", default)]
    pub type_code: String,
    #[serde(rename = "td", default)]
    pub type_description: String,
    #[serde(rename = "x")]
    pub longitude_degrees: f64,
    #[serde(rename = "y")]
    pub latitude_degrees: f64,
    #[serde(rename = "d", default)]
    pub diameter_kilometers: f64,
    #[serde(rename = "o", default)]
    pub origin: String,
    #[serde(rename = "a", default)]
    pub approval: String,
    #[serde(rename = "ad", default)]
    pub approval_date: String,
    #[serde(rename = "q", default)]
    pub quadrangle: String,
    #[serde(rename = "u", default)]
    pub source_url: String,
    #[serde(rename = "g", default)]
    pub boundary_parts: Vec<Vec<[f64; 2]>>,
}

impl LunarFeatureRecord {
    pub fn display_name(&self) -> String {
        if self.chinese_name.is_empty() {
            self.official_name.clone()
        } else {
            format!("{} · {}", self.chinese_name, self.official_name)
        }
    }
}

#[derive(Debug, Deserialize)]
struct LunarFeatureFile {
    #[serde(default)]
    schema: u32,
    #[serde(rename = "featureCount", default)]
    feature_count: usize,
    #[serde(default)]
    features: Vec<LunarFeatureRecord>,
}

static LUNAR_FEATURES: OnceLock<Vec<LunarFeatureRecord>> = OnceLock::new();

pub fn lunar_features() -> &'static [LunarFeatureRecord] {
    LUNAR_FEATURES.get_or_init(|| {
        let mut json = String::new();
        GzDecoder::new(&include_bytes!("../assets/lunar_features.json.gz")[..])
            .read_to_string(&mut json)
            .expect("embedded lunar feature catalog must decompress");
        let file: LunarFeatureFile =
            serde_json::from_str(&json).expect("embedded lunar feature catalog must parse");
        assert_eq!(file.schema, 1);
        assert_eq!(file.feature_count, file.features.len());
        file.features
    })
}

pub const fn localized_lunar_type_name(type_code: &str) -> &'static str {
    match type_code.as_bytes() {
        b"AA" => "环形山",
        b"SF" => "附属环形山",
        b"ME" => "月海",
        b"OC" => "月洋",
        b"LC" => "月湖",
        b"SI" => "月湾",
        b"PA" => "月沼",
        b"MO" => "山／山脉",
        b"RI" => "月溪",
        b"VA" => "月谷",
        b"DO" => "皱脊",
        b"RU" => "月壁／峭壁",
        b"PR" => "月岬",
        b"CA" => "链坑",
        b"PL" => "平原",
        b"ST" => "着陆点",
        b"LF" => "宇航员命名特征",
        b"AL" => "反照率特征",
        _ => "其他地貌",
    }
}

pub const fn lunar_type_color(type_code: &str) -> [u8; 3] {
    match type_code.as_bytes() {
        b"AA" => [255, 189, 104],
        b"SF" => [217, 155, 88],
        b"ME" | b"OC" | b"LC" | b"SI" | b"PA" => [101, 186, 255],
        b"MO" => [117, 223, 145],
        b"RI" | b"VA" => [72, 213, 207],
        b"DO" | b"RU" | b"PR" => [200, 149, 255],
        b"CA" => [255, 135, 109],
        b"ST" | b"LF" => [243, 231, 107],
        _ => [216, 221, 227],
    }
}

pub const fn lunar_ranking_weight(type_code: &str) -> f64 {
    match type_code.as_bytes() {
        b"ME" | b"OC" | b"MO" | b"RI" | b"VA" | b"DO" | b"RU" => 1.35,
        b"SF" => 0.58,
        b"ST" | b"LF" => 0.70,
        _ => 1.0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjectedBodyPoint {
    pub x: f64,
    pub y: f64,
    pub visible: bool,
}

pub fn project_body_coordinate(
    longitude_degrees: f64,
    latitude_degrees: f64,
    north_clockwise_degrees: f64,
    mirrored: bool,
) -> ProjectedBodyPoint {
    let longitude = longitude_degrees.to_radians();
    let latitude = latitude_degrees.to_radians();
    let cos_latitude = latitude.cos();
    let x = cos_latitude * longitude.sin();
    let y = latitude.sin();
    let z = cos_latitude * longitude.cos();
    let angle = north_clockwise_degrees.to_radians();
    let rotated_x = x * angle.cos() - y * angle.sin();
    let rotated_y = x * angle.sin() + y * angle.cos();
    ProjectedBodyPoint {
        x: if mirrored { -rotated_x } else { rotated_x },
        y: rotated_y,
        visible: z >= -0.02,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LunarFeatureMarker {
    pub catalog_index: usize,
    pub x: f64,
    pub y: f64,
}

pub fn select_visible_lunar_features(
    minimum_diameter_kilometers: f64,
    maximum_count: usize,
    north_clockwise_degrees: f64,
    mirrored: bool,
    viewport_center: (f64, f64),
    viewport_radius: f64,
) -> Vec<LunarFeatureMarker> {
    let mut candidates = lunar_features()
        .iter()
        .enumerate()
        .filter_map(|(index, feature)| {
            if feature.diameter_kilometers + 1e-9 < minimum_diameter_kilometers {
                return None;
            }
            let projected = project_body_coordinate(
                feature.longitude_degrees,
                feature.latitude_degrees,
                north_clockwise_degrees,
                mirrored,
            );
            if !projected.visible {
                return None;
            }
            let x = viewport_center.0 + projected.x * viewport_radius;
            let y = viewport_center.1 + projected.y * viewport_radius;
            let inside = (x - viewport_center.0).powi(2) + (y - viewport_center.1).powi(2)
                <= viewport_radius.powi(2) * 1.05;
            inside.then_some((
                feature.diameter_kilometers * lunar_ranking_weight(&feature.type_code),
                LunarFeatureMarker {
                    catalog_index: index,
                    x,
                    y,
                },
            ))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| right.0.total_cmp(&left.0));
    candidates
        .into_iter()
        .take(maximum_count)
        .map(|(_, marker)| marker)
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct SolarFeatureMarker {
    pub label: String,
    pub longitude_degrees: f64,
    pub latitude_degrees: f64,
    pub flare: bool,
}

pub fn project_solar_features(
    features: &[SolarFeatureMarker],
    north_clockwise_degrees: f64,
    mirrored: bool,
    viewport_center: (f64, f64),
    viewport_radius: f64,
) -> Vec<(SolarFeatureMarker, f64, f64)> {
    features
        .iter()
        .filter_map(|feature| {
            let projected = project_body_coordinate(
                feature.longitude_degrees,
                feature.latitude_degrees,
                north_clockwise_degrees,
                mirrored,
            );
            projected.visible.then_some((
                feature.clone(),
                viewport_center.0 + projected.x * viewport_radius,
                viewport_center.1 + projected.y * viewport_radius,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalog_contains_full_iau_feature_set() {
        let features = lunar_features();
        assert_eq!(features.len(), 9_087);
        assert!(features.iter().any(|feature| {
            feature.official_name == "Mare Tranquillitatis" && feature.chinese_name == "静海"
        }));
        assert!(features.iter().any(|feature| {
            feature.official_name == "Montes Apenninus" && !feature.boundary_parts.is_empty()
        }));
    }

    #[test]
    fn orthographic_projection_rotates_mirrors_and_rejects_far_side() {
        let center = project_body_coordinate(0.0, 0.0, 0.0, false);
        assert!((center.x).abs() < 1e-12 && (center.y).abs() < 1e-12 && center.visible);
        let east = project_body_coordinate(20.0, 0.0, 0.0, false);
        assert!(east.x > 0.3);
        let mirrored = project_body_coordinate(20.0, 0.0, 0.0, true);
        assert!((mirrored.x + east.x).abs() < 1e-12);
        let far_side = project_body_coordinate(180.0, 0.0, 0.0, false);
        assert!(!far_side.visible);
    }

    #[test]
    fn feature_selection_respects_size_density_and_viewport() {
        let selected = select_visible_lunar_features(200.0, 8, 0.0, false, (100.0, 100.0), 90.0);
        assert!(!selected.is_empty());
        assert!(selected.len() <= 8);
        assert!(
            selected
                .iter()
                .all(|marker| { (marker.x - 100.0).hypot(marker.y - 100.0) <= 95.0 })
        );
    }
}
