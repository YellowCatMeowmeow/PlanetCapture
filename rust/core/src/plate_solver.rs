use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlateSolverKind {
    Astap,
    PlateSolve3,
}

#[derive(Debug, Clone)]
pub struct PlateSolveRequest {
    pub image_path: PathBuf,
    pub hint_right_ascension_hours: Option<f64>,
    pub hint_declination_degrees: Option<f64>,
    pub field_width_degrees: f64,
    pub field_height_degrees: f64,
    pub search_radius_degrees: f64,
    pub downsample: i32,
    pub maximum_stars: u32,
    pub blind: bool,
    pub catalog_directory: PathBuf,
}

#[derive(Debug, Clone)]
pub struct PlateSolverProcess {
    pub executable: PathBuf,
    pub arguments: Vec<String>,
    pub result_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlateSolveResult {
    pub success: bool,
    pub right_ascension_hours: f64,
    pub declination_degrees: f64,
    pub pixel_scale_arcseconds: f64,
    pub rotation_degrees: f64,
    pub mirrored: bool,
    pub matched_stars: u32,
    pub method: String,
    pub warning: String,
    pub error: String,
}

impl Default for PlateSolveResult {
    fn default() -> Self {
        Self {
            success: false,
            right_ascension_hours: 0.0,
            declination_degrees: 0.0,
            pixel_scale_arcseconds: 0.0,
            rotation_degrees: 0.0,
            mirrored: false,
            matched_stars: 0,
            method: String::new(),
            warning: String::new(),
            error: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlateImagePoint {
    pub x_pixels: f64,
    pub y_pixels: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlateImageTranslation {
    pub x_pixels: f64,
    pub y_pixels: f64,
    pub matched_points: u32,
    pub rms_pixels: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlateSkyCoordinate {
    pub right_ascension_hours: f64,
    pub declination_degrees: f64,
}

pub fn build_plate_solver_process(
    kind: PlateSolverKind,
    executable: impl AsRef<Path>,
    request: &PlateSolveRequest,
) -> Result<PlateSolverProcess, String> {
    if request.image_path.as_os_str().is_empty() {
        return Err("plate solve image path is empty".to_owned());
    }
    let image = request.image_path.to_string_lossy().into_owned();
    let mut result_path = request.image_path.clone();
    let arguments = match kind {
        PlateSolverKind::Astap => {
            result_path.set_extension("ini");
            let mut arguments = vec![
                "-f".to_owned(),
                image,
                "-r".to_owned(),
                format!("{:.8}", request.search_radius_degrees.max(0.1)),
                "-s".to_owned(),
                request.maximum_stars.max(20).to_string(),
            ];
            if !request.catalog_directory.as_os_str().is_empty() {
                arguments.push("-d".to_owned());
                arguments.push(request.catalog_directory.to_string_lossy().into_owned());
            }
            if request.field_height_degrees > 0.0 {
                arguments.push("-fov".to_owned());
                arguments.push(format!("{:.8}", request.field_height_degrees));
            }
            if !request.blind
                && let (Some(ra), Some(dec)) = (
                    request.hint_right_ascension_hours,
                    request.hint_declination_degrees,
                )
            {
                arguments.extend([
                    "-ra".to_owned(),
                    format!("{ra:.10}"),
                    "-spd".to_owned(),
                    format!("{:.10}", dec + 90.0),
                ]);
            }
            arguments.extend([
                "-z".to_owned(),
                request.downsample.max(0).to_string(),
                "-wcs".to_owned(),
                "-log".to_owned(),
            ]);
            arguments
        }
        PlateSolverKind::PlateSolve3 => {
            let ra = request
                .hint_right_ascension_hours
                .ok_or_else(|| "PlateSolve3 requires an RA hint".to_owned())?;
            let dec = request
                .hint_declination_degrees
                .ok_or_else(|| "PlateSolve3 requires a Dec hint".to_owned())?;
            if request.field_width_degrees <= 0.0 || request.field_height_degrees <= 0.0 {
                return Err("PlateSolve3 requires positive field dimensions".to_owned());
            }
            result_path = request.image_path.with_file_name(format!(
                "{}_PS3.txt",
                request
                    .image_path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("image")
            ));
            vec![
                image,
                (ra * 15.0).to_radians().to_string(),
                dec.to_radians().to_string(),
                request.field_width_degrees.to_radians().to_string(),
                request.field_height_degrees.to_radians().to_string(),
            ]
        }
    };
    Ok(PlateSolverProcess {
        executable: executable.as_ref().to_path_buf(),
        arguments,
        result_path,
    })
}

pub fn parse_astap_result(text: &str) -> PlateSolveResult {
    let values = key_values(text);
    let read = |key: &str| {
        values
            .get(key)
            .and_then(|value| value.split_whitespace().next())
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite())
    };
    let mut result = PlateSolveResult {
        success: values.get("PLTSOLVD").is_some_and(|value| truthy(value)),
        rotation_degrees: read("CROTA2")
            .or_else(|| read("CROTA1"))
            .or_else(|| read("CROTA"))
            .unwrap_or(0.0),
        pixel_scale_arcseconds: read("CDELT1")
            .or_else(|| read("CDELT2"))
            .map_or(0.0, f64::abs)
            * 3600.0,
        matched_stars: read("PLTSOLVDN")
            .map_or(0, |value| value.round().clamp(0.0, u32::MAX as f64) as u32),
        method: "ASTAP".to_owned(),
        warning: values.get("WARNING").cloned().unwrap_or_default(),
        error: values.get("ERROR").cloned().unwrap_or_default(),
        ..Default::default()
    };
    if let Some(ra_degrees) = read("CRVAL1") {
        result.right_ascension_hours = (ra_degrees / 15.0).rem_euclid(24.0);
    }
    if let Some(dec) = read("CRVAL2") {
        result.declination_degrees = dec;
    }
    if let (Some(cd11), Some(cd12), Some(cd21), Some(cd22)) =
        (read("CD1_1"), read("CD1_2"), read("CD2_1"), read("CD2_2"))
    {
        let determinant = cd11 * cd22 - cd12 * cd21;
        result.mirrored = determinant < 0.0;
        result.rotation_degrees = if result.mirrored {
            (-cd21).atan2(cd11).to_degrees()
        } else {
            cd21.atan2(-cd11).to_degrees()
        };
        if result.pixel_scale_arcseconds <= 0.0 {
            result.pixel_scale_arcseconds = cd11.hypot(cd21) * 3600.0;
        }
    }
    if !result.success {
        if result.error.is_empty() {
            result.error = "ASTAP did not find a solution".to_owned();
        }
    } else if !valid_solution(&result) {
        result.success = false;
        result.error = "ASTAP returned an incomplete or invalid WCS solution".to_owned();
    }
    result
}

pub fn parse_plate_solve3_result(text: &str) -> PlateSolveResult {
    let values = key_values(text);
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let mut result = PlateSolveResult {
        success: values
            .get("PLATESOLVE_WAS_SUCCESSFUL")
            .is_some_and(|value| truthy(value))
            || lines.first().is_some_and(|line| truthy(line)),
        method: "PlateSolve3".to_owned(),
        ..Default::default()
    };
    let center = values
        .get("RA,DEC")
        .map(|value| numbers(value))
        .filter(|values| values.len() >= 2)
        .or_else(|| {
            lines
                .get(1)
                .map(|line| numbers(line))
                .filter(|values| values.len() >= 2)
        });
    if let Some(center) = center {
        result.right_ascension_hours = (center[0].to_degrees() / 15.0).rem_euclid(24.0);
        result.declination_degrees = center[1].to_degrees();
    }
    let scale_rotation = values
        .get("IMSCALE,ROT")
        .map(|value| numbers(value))
        .filter(|values| values.len() >= 2)
        .or_else(|| lines.get(2).map(|line| numbers(line)));
    if let Some(scale_rotation) = scale_rotation.filter(|values| values.len() >= 2) {
        if scale_rotation[0] > 0.0 {
            result.pixel_scale_arcseconds = 206_264.806_247_096_36 / scale_rotation[0];
        }
        result.rotation_degrees = scale_rotation[1];
    }
    if let Some(summary) = lines
        .iter()
        .rev()
        .map(|line| numbers(line))
        .find(|values| values.len() == 5)
    {
        result.matched_stars = summary[4].round().clamp(0.0, u32::MAX as f64) as u32;
    }
    if !result.success {
        result.error = "PlateSolve3 did not find a solution".to_owned();
    } else if !valid_solution(&result) {
        result.success = false;
        result.error = "PlateSolve3 returned an incomplete or invalid WCS solution".to_owned();
    }
    result
}

pub fn estimate_plate_image_translation(
    reference: &[PlateImagePoint],
    current: &[PlateImagePoint],
    maximum_shift_pixels: f64,
    match_tolerance_pixels: f64,
) -> Option<PlateImageTranslation> {
    if reference.len() < 3
        || current.len() < 3
        || !maximum_shift_pixels.is_finite()
        || maximum_shift_pixels <= 0.0
        || !match_tolerance_pixels.is_finite()
        || match_tolerance_pixels <= 0.0
    {
        return None;
    }
    let reference = &reference[..reference.len().min(32)];
    let current = &current[..current.len().min(32)];
    let required = 5_usize.min(3.max(reference.len().min(current.len()) / 4));
    let tolerance_squared = match_tolerance_pixels.powi(2);
    let mut best: Option<PlateImageTranslation> = None;
    let mut runner_up = None;
    for origin in reference {
        for destination in current {
            let dx = destination.x_pixels - origin.x_pixels;
            let dy = destination.y_pixels - origin.y_pixels;
            if dx.hypot(dy) > maximum_shift_pixels {
                continue;
            }
            let mut used = vec![false; current.len()];
            let mut offsets = Vec::new();
            let mut separation_squared = 0.0_f64;
            for point in reference {
                let mut nearest = None;
                let mut nearest_squared = tolerance_squared;
                for (index, candidate) in current.iter().enumerate() {
                    if used[index] {
                        continue;
                    }
                    let error_x = candidate.x_pixels - point.x_pixels - dx;
                    let error_y = candidate.y_pixels - point.y_pixels - dy;
                    let squared = error_x * error_x + error_y * error_y;
                    if squared < nearest_squared {
                        nearest_squared = squared;
                        nearest = Some(index);
                    }
                }
                if let Some(index) = nearest {
                    used[index] = true;
                    offsets.push((
                        current[index].x_pixels - point.x_pixels,
                        current[index].y_pixels - point.y_pixels,
                    ));
                    if offsets.len() > 1 {
                        separation_squared = separation_squared.max(
                            (point.x_pixels - origin.x_pixels).powi(2)
                                + (point.y_pixels - origin.y_pixels).powi(2),
                        );
                    }
                }
            }
            if offsets.len() < required || separation_squared < 1600.0 {
                continue;
            }
            let median_x = median(offsets.iter().map(|offset| offset.0).collect());
            let median_y = median(offsets.iter().map(|offset| offset.1).collect());
            let error_squared = offsets
                .iter()
                .map(|offset| (offset.0 - median_x).powi(2) + (offset.1 - median_y).powi(2))
                .sum::<f64>();
            let candidate = PlateImageTranslation {
                x_pixels: median_x,
                y_pixels: median_y,
                matched_points: offsets.len() as u32,
                rms_pixels: (error_squared / offsets.len() as f64).sqrt(),
            };
            let better = |left: PlateImageTranslation, right: PlateImageTranslation| {
                left.matched_points > right.matched_points
                    || (left.matched_points == right.matched_points
                        && left.rms_pixels < right.rms_pixels)
            };
            if best.is_none_or(|existing| better(candidate, existing)) {
                if let Some(existing) = best
                    && (candidate.x_pixels - existing.x_pixels)
                        .hypot(candidate.y_pixels - existing.y_pixels)
                        > 2.0 * match_tolerance_pixels
                {
                    runner_up = Some(existing);
                }
                best = Some(candidate);
            } else if let Some(existing) = best
                && (candidate.x_pixels - existing.x_pixels)
                    .hypot(candidate.y_pixels - existing.y_pixels)
                    > 2.0 * match_tolerance_pixels
                && runner_up.is_none_or(|runner| better(candidate, runner))
            {
                runner_up = Some(candidate);
            }
        }
    }
    let best = best?;
    if best.rms_pixels > match_tolerance_pixels * 0.65
        || runner_up.is_some_and(|runner| {
            runner.matched_points + 1 >= best.matched_points
                && runner.rms_pixels <= best.rms_pixels + match_tolerance_pixels * 0.25
        })
    {
        return None;
    }
    Some(best)
}

pub fn propagate_plate_solution_by_mount_delta(
    anchor: &PlateSolveResult,
    anchor_ra_hours: f64,
    anchor_dec_degrees: f64,
    current_ra_hours: f64,
    current_dec_degrees: f64,
) -> PlateSolveResult {
    let mut result = anchor.clone();
    let delta_ra = angular_remainder(current_ra_hours - anchor_ra_hours, 24.0);
    result.right_ascension_hours = (anchor.right_ascension_hours + delta_ra).rem_euclid(24.0);
    result.declination_degrees =
        (anchor.declination_degrees + current_dec_degrees - anchor_dec_degrees).clamp(-90.0, 90.0);
    result.method = format!("{} + mount delta", anchor.method);
    result
}

pub fn detect_external_mount_motion(
    previous_ra_hours: f64,
    previous_dec_degrees: f64,
    current_ra_hours: f64,
    current_dec_degrees: f64,
    elapsed_seconds: f64,
) -> bool {
    if !previous_ra_hours.is_finite()
        || !previous_dec_degrees.is_finite()
        || !current_ra_hours.is_finite()
        || !current_dec_degrees.is_finite()
        || !elapsed_seconds.is_finite()
        || !(0.0..10.0).contains(&elapsed_seconds)
        || elapsed_seconds <= 0.0
    {
        return false;
    }
    let ra_degrees = angular_remainder(current_ra_hours - previous_ra_hours, 24.0)
        * 15.0
        * ((current_dec_degrees + previous_dec_degrees) * std::f64::consts::PI / 360.0).cos();
    let movement = ra_degrees.hypot(current_dec_degrees - previous_dec_degrees);
    movement > (0.01_f64).max(0.005 + elapsed_seconds * 0.0063)
}

pub fn project_equatorial_to_image(
    solution: &PlateSolveResult,
    width_pixels: f64,
    height_pixels: f64,
    right_ascension_hours: f64,
    declination_degrees: f64,
) -> Option<PlateImagePoint> {
    if !valid_solution(solution)
        || width_pixels <= 0.0
        || height_pixels <= 0.0
        || !right_ascension_hours.is_finite()
        || !(-90.0..=90.0).contains(&declination_degrees)
    {
        return None;
    }
    let ra0 = (solution.right_ascension_hours * 15.0).to_radians();
    let dec0 = solution.declination_degrees.to_radians();
    let ra = (right_ascension_hours * 15.0).to_radians();
    let dec = declination_degrees.to_radians();
    let delta_ra = angular_remainder(ra - ra0, 2.0 * std::f64::consts::PI);
    let cos_distance = dec0.sin() * dec.sin() + dec0.cos() * dec.cos() * delta_ra.cos();
    if cos_distance <= 0.0 {
        return None;
    }
    let east = dec.cos() * delta_ra.sin() / cos_distance * 206_264.806_247_096_36
        / solution.pixel_scale_arcseconds;
    let north = (dec0.cos() * dec.sin() - dec0.sin() * dec.cos() * delta_ra.cos()) / cos_distance
        * 206_264.806_247_096_36
        / solution.pixel_scale_arcseconds;
    let rotation = solution.rotation_degrees.to_radians();
    let mut x = -east * rotation.cos() + north * rotation.sin();
    let y = -east * rotation.sin() - north * rotation.cos();
    if solution.mirrored {
        x = -x;
    }
    Some(PlateImagePoint {
        x_pixels: width_pixels * 0.5 + x,
        y_pixels: height_pixels * 0.5 + y,
    })
}

pub fn unproject_image_to_equatorial(
    solution: &PlateSolveResult,
    width_pixels: f64,
    height_pixels: f64,
    image_x: f64,
    image_y: f64,
) -> Option<PlateSkyCoordinate> {
    if !valid_solution(solution)
        || width_pixels <= 0.0
        || height_pixels <= 0.0
        || !image_x.is_finite()
        || !image_y.is_finite()
    {
        return None;
    }
    let mut screen_x = image_x - width_pixels * 0.5;
    let screen_y = image_y - height_pixels * 0.5;
    if solution.mirrored {
        screen_x = -screen_x;
    }
    let rotation = solution.rotation_degrees.to_radians();
    let east_pixels = -rotation.cos() * screen_x - rotation.sin() * screen_y;
    let north_pixels = rotation.sin() * screen_x - rotation.cos() * screen_y;
    let xi = east_pixels * solution.pixel_scale_arcseconds / 206_264.806_247_096_36;
    let eta = north_pixels * solution.pixel_scale_arcseconds / 206_264.806_247_096_36;
    let rho = xi.hypot(eta);
    let ra0 = (solution.right_ascension_hours * 15.0).to_radians();
    let dec0 = solution.declination_degrees.to_radians();
    if rho < 1e-15 {
        return Some(PlateSkyCoordinate {
            right_ascension_hours: solution.right_ascension_hours,
            declination_degrees: solution.declination_degrees,
        });
    }
    let distance = rho.atan();
    let sin_distance = distance.sin();
    let cos_distance = distance.cos();
    let dec = (cos_distance * dec0.sin() + eta * sin_distance * dec0.cos() / rho)
        .clamp(-1.0, 1.0)
        .asin();
    let ra = ra0
        + (xi * sin_distance)
            .atan2(rho * dec0.cos() * cos_distance - eta * dec0.sin() * sin_distance);
    Some(PlateSkyCoordinate {
        right_ascension_hours: ra.rem_euclid(2.0 * std::f64::consts::PI).to_degrees() / 15.0,
        declination_degrees: dec.to_degrees(),
    })
}

fn valid_solution(solution: &PlateSolveResult) -> bool {
    solution.success
        && solution.right_ascension_hours.is_finite()
        && (0.0..24.0).contains(&solution.right_ascension_hours)
        && solution.declination_degrees.is_finite()
        && (-90.0..=90.0).contains(&solution.declination_degrees)
        && solution.pixel_scale_arcseconds.is_finite()
        && solution.pixel_scale_arcseconds > 0.0
        && solution.rotation_degrees.is_finite()
}

fn key_values(text: &str) -> std::collections::HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with(['#', ';', '[']) {
                return None;
            }
            line.split_once('=')
                .or_else(|| line.split_once(':'))
                .map(|(key, value)| (key.trim().to_ascii_uppercase(), value.trim().to_owned()))
        })
        .collect()
}

fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_uppercase().as_str(),
        "T" | "TRUE" | "1" | "YES"
    )
}

fn numbers(text: &str) -> Vec<f64> {
    text.split(|character: char| {
        character.is_ascii_whitespace() || character == ',' || character == ';'
    })
    .filter_map(|value| value.parse::<f64>().ok())
    .collect()
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    values[values.len() / 2]
}

fn angular_remainder(value: f64, divisor: f64) -> f64 {
    value - (value / divisor).round() * divisor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_astap_wcs_and_round_trips_projection() {
        let result = parse_astap_result(
            "PLTSOLVD=T\nCRVAL1=120\nCRVAL2=20\nCDELT1=-0.001\nCDELT2=0.001\nCROTA2=12\nPLTSOLVDN=42\n",
        );
        assert!(result.success);
        assert!((result.right_ascension_hours - 8.0).abs() < 1e-9);
        let point = project_equatorial_to_image(&result, 1000.0, 800.0, 8.0, 20.0).unwrap();
        assert!((point.x_pixels - 500.0).abs() < 1e-6);
        assert!((point.y_pixels - 400.0).abs() < 1e-6);
        let sky =
            unproject_image_to_equatorial(&result, 1000.0, 800.0, point.x_pixels, point.y_pixels)
                .unwrap();
        assert!((sky.right_ascension_hours - 8.0).abs() < 1e-9);
        assert!((sky.declination_degrees - 20.0).abs() < 1e-9);
    }

    #[test]
    fn translation_requires_consistent_star_motion() {
        let reference = (0..8)
            .map(|index| PlateImagePoint {
                x_pixels: 100.0 + index as f64 * 40.0,
                y_pixels: 120.0 + (index % 2) as f64 * 50.0,
            })
            .collect::<Vec<_>>();
        let current = reference
            .iter()
            .map(|point| PlateImagePoint {
                x_pixels: point.x_pixels + 12.0,
                y_pixels: point.y_pixels - 7.0,
            })
            .collect::<Vec<_>>();
        let translation =
            estimate_plate_image_translation(&reference, &current, 40.0, 2.0).unwrap();
        assert!((translation.x_pixels - 12.0).abs() < 1e-9);
        assert!((translation.y_pixels + 7.0).abs() < 1e-9);
    }
}
