use chrono::{DateTime, Utc};
#[derive(Debug, Clone, PartialEq)]
pub struct MountTarget {
    pub id: String,
    pub display_name: String,
    pub right_ascension_hours: f64,
    pub declination_degrees: f64,
    pub solar_warning: bool,
}

pub fn mount_target_catalog(utc: DateTime<Utc>, coordinates_of_date: bool) -> Vec<MountTarget> {
    let (sun_ra, sun_dec) = sun_coordinates(utc);
    let mut targets = vec![
        MountTarget {
            id: "SUN".to_owned(),
            display_name: "太阳（动态坐标）".to_owned(),
            right_ascension_hours: sun_ra,
            declination_degrees: sun_dec,
            solar_warning: true,
        },
        target("POLARIS", "北极星", 2.530_301, 89.264_109),
        target("SIRIUS", "天狼星", 6.752_481, -16.716_116),
        target("VEGA", "织女星", 18.615_649, 38.783_689),
        target("BETELGEUSE", "参宿四", 5.919_529, 7.407_064),
        target("RIGEL", "参宿七", 5.242_298, -8.201_640),
        target("M31", "M31 仙女座星系", 0.712_306, 41.269_065),
        target("M42", "M42 猎户座大星云", 5.588_139, -5.391_111),
        target("M13", "M13 武仙座球状星团", 16.694_896, 36.461_319),
        target("M45", "M45 昴星团", 3.790_000, 24.116_700),
    ];
    if coordinates_of_date {
        for item in &mut targets {
            if item.id == "SUN" {
                continue;
            }
            let (ra, dec) =
                precess_j2000(item.right_ascension_hours, item.declination_degrees, utc);
            item.right_ascension_hours = ra;
            item.declination_degrees = dec;
        }
    }
    targets
}

pub fn find_mount_target(
    id: &str,
    utc: DateTime<Utc>,
    coordinates_of_date: bool,
) -> Option<MountTarget> {
    mount_target_catalog(utc, coordinates_of_date)
        .into_iter()
        .find(|target| target.id.eq_ignore_ascii_case(id))
}

pub fn parse_horizons_coordinates(bytes: &[u8]) -> Option<(f64, f64)> {
    let document: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let text = document.get("result")?.as_str()?;
    let begin = text.find("$$SOE")?;
    let end = text[begin + 5..].find("$$EOE")? + begin + 5;
    let header = text[..begin]
        .lines()
        .rev()
        .find(|line| line.contains("R.A.") && line.contains("DEC"))?;
    let columns = header.split(',').collect::<Vec<_>>();
    let ra_column = columns
        .iter()
        .position(|name| name.trim().contains("R.A."))?;
    let dec_column = columns
        .iter()
        .position(|name| name.trim().starts_with("DEC"))?;
    for row in text[begin + 5..end]
        .lines()
        .filter(|row| !row.trim().is_empty())
    {
        let fields = row.split(',').collect::<Vec<_>>();
        let Some(ra) = fields
            .get(ra_column)
            .and_then(|value| value.trim().parse::<f64>().ok())
        else {
            continue;
        };
        let Some(dec) = fields
            .get(dec_column)
            .and_then(|value| value.trim().parse::<f64>().ok())
        else {
            continue;
        };
        if (0.0..360.0).contains(&ra) && (-90.0..=90.0).contains(&dec) {
            return Some((ra / 15.0, dec));
        }
    }
    None
}

fn target(id: &str, name: &str, ra: f64, dec: f64) -> MountTarget {
    MountTarget {
        id: id.to_owned(),
        display_name: name.to_owned(),
        right_ascension_hours: ra,
        declination_degrees: dec,
        solar_warning: false,
    }
}

fn julian_date(utc: DateTime<Utc>) -> f64 {
    2_440_587.5 + utc.timestamp_millis() as f64 / 86_400_000.0
}

fn sun_coordinates(utc: DateTime<Utc>) -> (f64, f64) {
    let days = julian_date(utc) - 2_451_545.0;
    let mean_longitude = wrap_degrees(280.460 + 0.985_647_4 * days);
    let anomaly = wrap_degrees(357.528 + 0.985_600_3 * days).to_radians();
    let ecliptic_longitude =
        wrap_degrees(mean_longitude + 1.915 * anomaly.sin() + 0.020 * (2.0 * anomaly).sin())
            .to_radians();
    let obliquity = (23.439 - 0.000_000_4 * days).to_radians();
    (
        wrap_degrees(
            (obliquity.cos() * ecliptic_longitude.sin())
                .atan2(ecliptic_longitude.cos())
                .to_degrees(),
        ) / 15.0,
        (obliquity.sin() * ecliptic_longitude.sin())
            .asin()
            .to_degrees(),
    )
}

fn precess_j2000(ra_hours: f64, dec_degrees: f64, utc: DateTime<Utc>) -> (f64, f64) {
    let centuries = (julian_date(utc) - 2_451_545.0) / 36_525.0;
    let zeta =
        ((2_306.218_1 * centuries + 0.301_88 * centuries.powi(2) + 0.017_998 * centuries.powi(3))
            / 3_600.0)
            .to_radians();
    let z =
        ((2_306.218_1 * centuries + 1.094_68 * centuries.powi(2) + 0.018_203 * centuries.powi(3))
            / 3_600.0)
            .to_radians();
    let theta =
        ((2_004.310_9 * centuries - 0.426_65 * centuries.powi(2) - 0.041_833 * centuries.powi(3))
            / 3_600.0)
            .to_radians();
    let ra = (ra_hours * 15.0).to_radians();
    let dec = dec_degrees.to_radians();
    let a = dec.cos() * (ra + zeta).sin();
    let b = theta.cos() * dec.cos() * (ra + zeta).cos() - theta.sin() * dec.sin();
    let c = theta.sin() * dec.cos() * (ra + zeta).cos() + theta.cos() * dec.sin();
    (
        wrap_degrees((a.atan2(b) + z).to_degrees()) / 15.0,
        c.clamp(-1.0, 1.0).asin().to_degrees(),
    )
}

fn wrap_degrees(value: f64) -> f64 {
    value.rem_euclid(360.0)
}

#[test]
fn parses_horizons_first_observer_row() {
    let input = "{\"result\":\"Date__, R.A.___, DEC_____\\n$$SOE\\n2026-Dec-08 12:00, 123.5, -4.25\\n$$EOE\\n\"}";
    let (ra, dec) = parse_horizons_coordinates(input.as_bytes()).unwrap();
    assert!((ra - 123.5 / 15.0).abs() < 1e-9);
    assert!((dec + 4.25).abs() < 1e-9);
}

#[test]
fn catalog_contains_dynamic_sun_and_precessed_stars() {
    let utc = DateTime::parse_from_rfc3339("2026-12-08T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let catalog = mount_target_catalog(utc, true);
    assert_eq!(catalog.len(), 10);
    assert!(catalog[0].solar_warning);
    assert!((-23.5..=23.5).contains(&catalog[0].declination_degrees));
    assert!(
        (catalog[1].right_ascension_hours - 2.530_301).abs() > 0.0
            || (catalog[1].declination_degrees - 89.264_109).abs() > 0.0
    );
}
