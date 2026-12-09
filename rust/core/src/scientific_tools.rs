use std::f64::consts::PI;

use crate::frame::{Frame, PixelFormat};

const ARCSECONDS_PER_RADIAN: f64 = 206_264.806_247_096_36;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpectrumAxis {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy)]
pub struct SpectrumExtractionSettings {
    pub axis: SpectrumAxis,
    pub trace_center: u32,
    pub aperture_width: u32,
    pub background_gap: u32,
    pub background_width: u32,
    pub smoothing_radius: u32,
    pub subtract_background: bool,
    pub calibration_pixel0: f64,
    pub calibration_wavelength0_nanometers: f64,
    pub calibration_pixel1: f64,
    pub calibration_wavelength1_nanometers: f64,
    pub peak_sigma: f64,
    pub maximum_peaks: u32,
}

impl Default for SpectrumExtractionSettings {
    fn default() -> Self {
        Self {
            axis: SpectrumAxis::Horizontal,
            trace_center: 0,
            aperture_width: 15,
            background_gap: 5,
            background_width: 10,
            smoothing_radius: 2,
            subtract_background: true,
            calibration_pixel0: 0.0,
            calibration_wavelength0_nanometers: 400.0,
            calibration_pixel1: 639.0,
            calibration_wavelength1_nanometers: 700.0,
            peak_sigma: 2.5,
            maximum_peaks: 12,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectrumPeak {
    pub pixel: u32,
    pub wavelength_nanometers: f64,
    pub intensity: f64,
    pub signal_to_noise: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpectrumProfile {
    pub sequence: u64,
    pub axis: SpectrumAxis,
    pub wavelengths_nanometers: Vec<f64>,
    pub intensity: Vec<f64>,
    pub background: Vec<f64>,
    pub peaks: Vec<SpectrumPeak>,
    pub minimum: f64,
    pub maximum: f64,
    pub integrated_flux: f64,
}

impl Default for SpectrumProfile {
    fn default() -> Self {
        Self {
            sequence: 0,
            axis: SpectrumAxis::Horizontal,
            wavelengths_nanometers: Vec::new(),
            intensity: Vec::new(),
            background: Vec::new(),
            peaks: Vec::new(),
            minimum: 0.0,
            maximum: 0.0,
            integrated_flux: 0.0,
        }
    }
}

pub fn extract_spectrum(
    frame: &Frame,
    settings: &SpectrumExtractionSettings,
) -> Result<SpectrumProfile, String> {
    validate_frame(frame)?;
    if settings.aperture_width == 0
        || settings.maximum_peaks > 100
        || !settings.peak_sigma.is_finite()
        || settings.peak_sigma < 0.0
        || !settings.calibration_pixel0.is_finite()
        || !settings.calibration_pixel1.is_finite()
        || !settings.calibration_wavelength0_nanometers.is_finite()
        || !settings.calibration_wavelength1_nanometers.is_finite()
    {
        return Err("invalid spectrum extraction settings".to_owned());
    }
    let dispersion_length = if settings.axis == SpectrumAxis::Horizontal {
        frame.descriptor.width
    } else {
        frame.descriptor.height
    };
    let cross_length = if settings.axis == SpectrumAxis::Horizontal {
        frame.descriptor.height
    } else {
        frame.descriptor.width
    };
    let center = if settings.trace_center == 0 {
        cross_length / 2
    } else {
        settings.trace_center.min(cross_length - 1)
    };
    let half = settings.aperture_width / 2;
    let aperture_begin = center.saturating_sub(half);
    let aperture_end = cross_length.min(aperture_begin + settings.aperture_width);
    let mut result = SpectrumProfile {
        sequence: frame.descriptor.sequence,
        axis: settings.axis,
        intensity: vec![0.0; dispersion_length as usize],
        background: vec![0.0; dispersion_length as usize],
        wavelengths_nanometers: vec![0.0; dispersion_length as usize],
        ..Default::default()
    };
    for dispersion in 0..dispersion_length {
        let mut aperture_sum = 0.0;
        let mut aperture_count = 0_u32;
        for cross in aperture_begin..aperture_end {
            let (x, y) = axis_coordinates(settings.axis, dispersion, cross);
            aperture_sum += luma_at(frame, x, y);
            aperture_count += 1;
        }
        let lower_end = aperture_begin.saturating_sub(settings.background_gap);
        let lower_begin = lower_end.saturating_sub(settings.background_width);
        let upper_begin = cross_length.min(aperture_end + settings.background_gap);
        let upper_end = cross_length.min(upper_begin + settings.background_width);
        let mut background_sum = 0.0;
        let mut background_count = 0_u32;
        for cross in lower_begin..lower_end {
            let (x, y) = axis_coordinates(settings.axis, dispersion, cross);
            background_sum += luma_at(frame, x, y);
            background_count += 1;
        }
        for cross in upper_begin..upper_end {
            let (x, y) = axis_coordinates(settings.axis, dispersion, cross);
            background_sum += luma_at(frame, x, y);
            background_count += 1;
        }
        let aperture_mean = if aperture_count == 0 {
            0.0
        } else {
            aperture_sum / f64::from(aperture_count)
        };
        let background_mean = if background_count == 0 {
            0.0
        } else {
            background_sum / f64::from(background_count)
        };
        let index = dispersion as usize;
        result.background[index] = background_mean;
        result.intensity[index] = aperture_mean
            - if settings.subtract_background {
                background_mean
            } else {
                0.0
            };
        result.wavelengths_nanometers[index] = wavelength_at(settings, f64::from(dispersion));
    }
    if settings.smoothing_radius > 0 && !result.intensity.is_empty() {
        let source = result.intensity.clone();
        for (index, value) in result.intensity.iter_mut().enumerate() {
            let begin = index.saturating_sub(settings.smoothing_radius as usize);
            let end = source
                .len()
                .min(index + settings.smoothing_radius as usize + 1);
            *value = source[begin..end].iter().sum::<f64>() / (end - begin) as f64;
        }
    }
    result.minimum = result
        .intensity
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    result.maximum = result
        .intensity
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    if result.intensity.is_empty() {
        result.minimum = 0.0;
        result.maximum = 0.0;
    }
    result.integrated_flux = result.intensity.iter().map(|value| value.max(0.0)).sum();
    result.peaks = find_spectrum_peaks(&result, settings.peak_sigma, settings.maximum_peaks);
    Ok(result)
}

#[derive(Debug, Default)]
pub struct SpectrumAccumulator {
    count: u64,
    average: SpectrumProfile,
}

impl SpectrumAccumulator {
    pub fn reset(&mut self) {
        self.count = 0;
        self.average = SpectrumProfile::default();
    }

    pub fn add(&mut self, profile: &SpectrumProfile) -> SpectrumProfile {
        if profile.intensity.is_empty() {
            return self.average.clone();
        }
        if self.count == 0
            || self.average.intensity.len() != profile.intensity.len()
            || self.average.axis != profile.axis
        {
            self.average = profile.clone();
            self.average.peaks.clear();
            self.count = 1;
            return self.average.clone();
        }
        self.count += 1;
        let weight = 1.0 / self.count as f64;
        for index in 0..profile.intensity.len() {
            self.average.intensity[index] +=
                (profile.intensity[index] - self.average.intensity[index]) * weight;
            self.average.background[index] +=
                (profile.background[index] - self.average.background[index]) * weight;
        }
        self.average.sequence = profile.sequence;
        self.average.wavelengths_nanometers = profile.wavelengths_nanometers.clone();
        self.average.peaks = profile.peaks.clone();
        self.average.minimum = self
            .average
            .intensity
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        self.average.maximum = self
            .average
            .intensity
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        self.average.integrated_flux = self
            .average
            .intensity
            .iter()
            .map(|value| value.max(0.0))
            .sum();
        self.average.clone()
    }

    pub const fn count(&self) -> u64 {
        self.count
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PointSourceSettings {
    pub threshold_sigma: f64,
    pub maximum_sources: u32,
    pub minimum_separation_pixels: f64,
}

impl Default for PointSourceSettings {
    fn default() -> Self {
        Self {
            threshold_sigma: 4.0,
            maximum_sources: 30,
            minimum_separation_pixels: 10.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DetectedPointSource {
    pub x: f64,
    pub y: f64,
    pub peak: f64,
    pub integrated_brightness: f64,
    pub fwhm_pixels: f64,
    pub signal_to_noise: f64,
}

pub fn detect_point_sources(
    frame: &Frame,
    settings: PointSourceSettings,
) -> Result<Vec<DetectedPointSource>, String> {
    validate_frame(frame)?;
    if !settings.threshold_sigma.is_finite()
        || settings.threshold_sigma <= 0.0
        || settings.maximum_sources > 1_000
        || !settings.minimum_separation_pixels.is_finite()
        || settings.minimum_separation_pixels < 1.0
    {
        return Err("invalid point source detection settings".to_owned());
    }
    let pixels = u64::from(frame.descriptor.width) * u64::from(frame.descriptor.height);
    let stride = ((pixels as f64 / 250_000.0).sqrt().ceil() as u32).max(1);
    let mut sum = 0.0;
    let mut square_sum = 0.0;
    let mut count = 0_u64;
    for y in (0..frame.descriptor.height).step_by(stride as usize) {
        for x in (0..frame.descriptor.width).step_by(stride as usize) {
            let value = luma_at(frame, x, y);
            sum += value;
            square_sum += value * value;
            count += 1;
        }
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let mean = sum / count as f64;
    let sigma = (square_sum / count as f64 - mean * mean).max(0.0).sqrt();
    let threshold = mean + settings.threshold_sigma * sigma;
    let mut candidates = Vec::new();
    for y in (stride..frame.descriptor.height.saturating_sub(stride)).step_by(stride as usize) {
        for x in (stride..frame.descriptor.width.saturating_sub(stride)).step_by(stride as usize) {
            let peak = luma_at(frame, x, y);
            if peak < threshold {
                continue;
            }
            let mut local_maximum = true;
            for dy in -1_i32..=1 {
                for dx in -1_i32..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let sample_x = (x as i32 + dx * stride as i32) as u32;
                    let sample_y = (y as i32 + dy * stride as i32) as u32;
                    if luma_at(frame, sample_x, sample_y) > peak {
                        local_maximum = false;
                        break;
                    }
                }
                if !local_maximum {
                    break;
                }
            }
            if !local_maximum {
                continue;
            }
            let mut weight_sum = 0.0;
            let mut weighted_x = 0.0;
            let mut weighted_y = 0.0;
            let mut radius_square_sum = 0.0;
            for dy in -2_i32..=2 {
                for dx in -2_i32..=2 {
                    let sample_x = x as i32 + dx * stride as i32;
                    let sample_y = y as i32 + dy * stride as i32;
                    if sample_x < 0
                        || sample_y < 0
                        || sample_x >= frame.descriptor.width as i32
                        || sample_y >= frame.descriptor.height as i32
                    {
                        continue;
                    }
                    let weight = (luma_at(frame, sample_x as u32, sample_y as u32) - mean).max(0.0);
                    weight_sum += weight;
                    weighted_x += weight * f64::from(sample_x);
                    weighted_y += weight * f64::from(sample_y);
                    radius_square_sum +=
                        weight * f64::from(dx * dx + dy * dy) * f64::from(stride * stride);
                }
            }
            if weight_sum <= 0.0 {
                continue;
            }
            candidates.push(DetectedPointSource {
                x: weighted_x / weight_sum,
                y: weighted_y / weight_sum,
                peak,
                integrated_brightness: weight_sum,
                fwhm_pixels: 2.355 * (radius_square_sum / (2.0 * weight_sum)).sqrt(),
                signal_to_noise: if sigma > 1e-9 {
                    (peak - mean) / sigma
                } else {
                    0.0
                },
            });
        }
    }
    candidates.sort_by(|left, right| {
        right
            .integrated_brightness
            .partial_cmp(&left.integrated_brightness)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut result = Vec::new();
    for candidate in candidates {
        if result.iter().all(|existing: &DetectedPointSource| {
            (candidate.x - existing.x).hypot(candidate.y - existing.y)
                >= settings.minimum_separation_pixels
        }) {
            result.push(candidate);
        }
        if result.len() >= settings.maximum_sources as usize {
            break;
        }
    }
    Ok(result)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ObjectGeometryCalculation {
    pub diameter_pixels: f64,
    pub angular_diameter_arcseconds: f64,
    pub image_scale_arcseconds_per_pixel: f64,
    pub focal_length_millimeters: f64,
    pub focal_ratio: f64,
    pub field_width_arcminutes: f64,
    pub field_height_arcminutes: f64,
    pub one_pixel_relative_uncertainty_percent: f64,
}

pub fn calculate_object_geometry(
    diameter_pixels: f64,
    angular_diameter_arcseconds: f64,
    pixel_size_micrometers: f64,
    aperture_millimeters: f64,
    frame_width: u32,
    frame_height: u32,
) -> Result<ObjectGeometryCalculation, String> {
    if !diameter_pixels.is_finite()
        || diameter_pixels <= 0.0
        || !angular_diameter_arcseconds.is_finite()
        || angular_diameter_arcseconds <= 0.0
        || !pixel_size_micrometers.is_finite()
        || pixel_size_micrometers <= 0.0
        || !aperture_millimeters.is_finite()
        || aperture_millimeters <= 0.0
        || frame_width == 0
        || frame_height == 0
    {
        return Err("object geometry inputs must be finite and positive".to_owned());
    }
    let image_scale = angular_diameter_arcseconds / diameter_pixels;
    let focal_length = 206.264_806_247_096_36 * pixel_size_micrometers / image_scale;
    Ok(ObjectGeometryCalculation {
        diameter_pixels,
        angular_diameter_arcseconds,
        image_scale_arcseconds_per_pixel: image_scale,
        focal_length_millimeters: focal_length,
        focal_ratio: focal_length / aperture_millimeters,
        field_width_arcminutes: image_scale * f64::from(frame_width) / 60.0,
        field_height_arcminutes: image_scale * f64::from(frame_height) / 60.0,
        one_pixel_relative_uncertainty_percent: 100.0 / diameter_pixels,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct IntensityProfileSettings {
    pub axis: SpectrumAxis,
    pub center: u32,
    pub strip_width: u32,
    pub smoothing_radius: u32,
}

impl Default for IntensityProfileSettings {
    fn default() -> Self {
        Self {
            axis: SpectrumAxis::Horizontal,
            center: 0,
            strip_width: 3,
            smoothing_radius: 1,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct IntensityProfile {
    pub sequence: u64,
    pub axis: SpectrumAxis,
    pub positions_pixels: Vec<f64>,
    pub intensity: Vec<f64>,
    pub minimum: f64,
    pub maximum: f64,
    pub mean: f64,
    pub peak_position_pixels: f64,
}

pub fn extract_intensity_profile(
    frame: &Frame,
    settings: IntensityProfileSettings,
) -> Result<IntensityProfile, String> {
    validate_frame(frame)?;
    if settings.strip_width == 0
        || settings.strip_width > 10_000
        || settings.smoothing_radius > 10_000
    {
        return Err("invalid intensity profile settings".to_owned());
    }
    let profile_length = if settings.axis == SpectrumAxis::Horizontal {
        frame.descriptor.width
    } else {
        frame.descriptor.height
    };
    let cross_length = if settings.axis == SpectrumAxis::Horizontal {
        frame.descriptor.height
    } else {
        frame.descriptor.width
    };
    let center = if settings.center == 0 {
        cross_length / 2
    } else {
        settings.center.min(cross_length - 1)
    };
    let begin = center.saturating_sub(settings.strip_width / 2);
    let end = cross_length.min(begin + settings.strip_width);
    let mut result = IntensityProfile {
        sequence: frame.descriptor.sequence,
        axis: settings.axis,
        positions_pixels: (0..profile_length).map(f64::from).collect(),
        intensity: vec![0.0; profile_length as usize],
        ..Default::default()
    };
    for position in 0..profile_length {
        let mut sum = 0.0;
        let mut count = 0_u32;
        for cross in begin..end {
            let (x, y) = axis_coordinates(settings.axis, position, cross);
            sum += luma_at(frame, x, y);
            count += 1;
        }
        result.intensity[position as usize] = if count == 0 {
            0.0
        } else {
            sum / f64::from(count)
        };
    }
    if settings.smoothing_radius > 0 {
        let source = result.intensity.clone();
        for (index, value) in result.intensity.iter_mut().enumerate() {
            let start = index.saturating_sub(settings.smoothing_radius as usize);
            let stop = source
                .len()
                .min(index + settings.smoothing_radius as usize + 1);
            *value = source[start..stop].iter().sum::<f64>() / (stop - start) as f64;
        }
    }
    result.minimum = result
        .intensity
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    result.maximum = result
        .intensity
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    result.mean = if result.intensity.is_empty() {
        0.0
    } else {
        result.intensity.iter().sum::<f64>() / result.intensity.len() as f64
    };
    if let Some((index, _)) = result.intensity.iter().enumerate().max_by(|left, right| {
        left.1
            .partial_cmp(right.1)
            .unwrap_or(std::cmp::Ordering::Equal)
    }) {
        result.peak_position_pixels = index as f64;
    }
    Ok(result)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SensorCharacterization {
    pub system_gain_electrons_per_adu: f64,
    pub read_noise_electrons: f64,
    pub estimated_full_well_electrons: f64,
    pub dynamic_range_stops: f64,
    pub usable_levels: f64,
}

pub fn calculate_sensor_characterization(
    bias_mean_adu: f64,
    bias_difference_variance_adu_squared: f64,
    flat_mean_adu: f64,
    flat_difference_variance_adu_squared: f64,
    saturation_adu: f64,
    bit_depth: u32,
) -> Result<SensorCharacterization, String> {
    if !bias_mean_adu.is_finite()
        || bias_mean_adu < 0.0
        || !bias_difference_variance_adu_squared.is_finite()
        || bias_difference_variance_adu_squared < 0.0
        || !flat_mean_adu.is_finite()
        || flat_mean_adu <= bias_mean_adu
        || !flat_difference_variance_adu_squared.is_finite()
        || flat_difference_variance_adu_squared <= bias_difference_variance_adu_squared
        || !saturation_adu.is_finite()
        || saturation_adu <= bias_mean_adu
        || bit_depth == 0
        || bit_depth > 24
    {
        return Err("invalid photon-transfer sensor inputs".to_owned());
    }
    let signal_adu = flat_mean_adu - bias_mean_adu;
    let shot_difference_variance =
        flat_difference_variance_adu_squared - bias_difference_variance_adu_squared;
    let gain = 2.0 * signal_adu / shot_difference_variance;
    let read_noise = gain * (bias_difference_variance_adu_squared / 2.0).sqrt();
    let full_well = gain * (saturation_adu - bias_mean_adu);
    let dynamic_range = if read_noise > 0.0 {
        (full_well / read_noise).log2()
    } else {
        f64::from(bit_depth)
    };
    let digital_levels = 2_f64.powi(bit_depth as i32);
    Ok(SensorCharacterization {
        system_gain_electrons_per_adu: gain,
        read_noise_electrons: read_noise,
        estimated_full_well_electrons: full_well,
        dynamic_range_stops: dynamic_range.max(0.0),
        usable_levels: digital_levels.min(full_well / gain.max(1e-12)),
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AtmosphericDispersionCalculation {
    pub altitude_degrees: f64,
    pub zenith_distance_degrees: f64,
    pub refractivity_blue_parts_per_million: f64,
    pub refractivity_red_parts_per_million: f64,
    pub differential_refraction_arcseconds: f64,
    pub differential_refraction_pixels: f64,
}

#[allow(clippy::too_many_arguments)]
pub fn calculate_atmospheric_dispersion(
    altitude_degrees: f64,
    pressure_hectopascals: f64,
    temperature_celsius: f64,
    relative_humidity_percent: f64,
    blue_wavelength_nanometers: f64,
    red_wavelength_nanometers: f64,
    image_scale_arcseconds_per_pixel: f64,
) -> Result<AtmosphericDispersionCalculation, String> {
    if !altitude_degrees.is_finite()
        || altitude_degrees <= 0.0
        || altitude_degrees > 90.0
        || !pressure_hectopascals.is_finite()
        || pressure_hectopascals <= 0.0
        || !temperature_celsius.is_finite()
        || temperature_celsius <= -273.15
        || !relative_humidity_percent.is_finite()
        || !(0.0..=100.0).contains(&relative_humidity_percent)
        || !blue_wavelength_nanometers.is_finite()
        || blue_wavelength_nanometers < 300.0
        || !red_wavelength_nanometers.is_finite()
        || red_wavelength_nanometers > 1_100.0
        || blue_wavelength_nanometers >= red_wavelength_nanometers
        || !image_scale_arcseconds_per_pixel.is_finite()
        || image_scale_arcseconds_per_pixel <= 0.0
    {
        return Err("invalid atmospheric dispersion inputs".to_owned());
    }
    let density_scale = pressure_hectopascals / 1_013.25 * 288.15 / (273.15 + temperature_celsius);
    let humidity_scale = 1.0 - 0.0006 * relative_humidity_percent;
    let blue =
        dry_air_refractivity_ppm(blue_wavelength_nanometers) * density_scale * humidity_scale;
    let red = dry_air_refractivity_ppm(red_wavelength_nanometers) * density_scale * humidity_scale;
    let zenith_distance = 90.0 - altitude_degrees;
    let differential =
        (blue - red).abs() * 1e-6 * zenith_distance.to_radians().tan() * ARCSECONDS_PER_RADIAN;
    Ok(AtmosphericDispersionCalculation {
        altitude_degrees,
        zenith_distance_degrees: zenith_distance,
        refractivity_blue_parts_per_million: blue,
        refractivity_red_parts_per_million: red,
        differential_refraction_arcseconds: differential,
        differential_refraction_pixels: differential / image_scale_arcseconds_per_pixel,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct BrightTransientSettings {
    pub baseline_frames: u32,
    pub threshold_sigma: f64,
    pub minimum_delta_adu: f64,
    pub minimum_noise_adu: f64,
    pub minimum_cluster_samples: u32,
    pub maximum_active_samples: u32,
    pub maximum_negative_to_positive_ratio: f64,
    pub cooldown_frames: u32,
    pub maximum_grid_width: u32,
    pub maximum_grid_height: u32,
}

impl Default for BrightTransientSettings {
    fn default() -> Self {
        Self {
            baseline_frames: 30,
            threshold_sigma: 7.0,
            minimum_delta_adu: 30.0,
            minimum_noise_adu: 3.0,
            minimum_cluster_samples: 2,
            maximum_active_samples: 32,
            maximum_negative_to_positive_ratio: 0.25,
            cooldown_frames: 20,
            maximum_grid_width: 192,
            maximum_grid_height: 144,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BrightTransientResult {
    pub baseline_ready: bool,
    pub detected: bool,
    pub baseline_samples: u32,
    pub event_count: u64,
    pub sequence: u64,
    pub x: f64,
    pub y: f64,
    pub delta_adu: f64,
    pub significance_sigma: f64,
    pub common_brightness_shift_adu: f64,
    pub positive_active_samples: u32,
    pub negative_active_samples: u32,
    pub rejected_as_motion_or_broad_change: bool,
}

#[derive(Debug, Default)]
pub struct BrightTransientDetector {
    frame_width: u32,
    frame_height: u32,
    step_x: u32,
    step_y: u32,
    grid_width: u32,
    grid_height: u32,
    baseline_samples: u32,
    baseline_target: u32,
    cooldown_remaining: u32,
    event_count: u64,
    mean: Vec<f64>,
    variance_or_m2: Vec<f64>,
}

impl BrightTransientDetector {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn update(
        &mut self,
        frame: &Frame,
        settings: BrightTransientSettings,
    ) -> Result<BrightTransientResult, String> {
        validate_frame(frame)?;
        if settings.baseline_frames < 3
            || settings.baseline_frames > 10_000
            || !settings.threshold_sigma.is_finite()
            || !(2.0..=100.0).contains(&settings.threshold_sigma)
            || !settings.minimum_delta_adu.is_finite()
            || !(1.0..=255.0).contains(&settings.minimum_delta_adu)
            || !settings.minimum_noise_adu.is_finite()
            || settings.minimum_noise_adu <= 0.0
            || settings.minimum_cluster_samples == 0
            || settings.minimum_cluster_samples > 9
            || settings.maximum_active_samples < settings.minimum_cluster_samples
            || !settings.maximum_negative_to_positive_ratio.is_finite()
            || !(0.0..=10.0).contains(&settings.maximum_negative_to_positive_ratio)
            || settings.maximum_grid_width < 8
            || settings.maximum_grid_height < 8
        {
            return Err("invalid bright transient detection settings".to_owned());
        }
        let requested_step_x = frame
            .descriptor
            .width
            .div_ceil(settings.maximum_grid_width)
            .max(1);
        let requested_step_y = frame
            .descriptor
            .height
            .div_ceil(settings.maximum_grid_height)
            .max(1);
        if self.frame_width != frame.descriptor.width
            || self.frame_height != frame.descriptor.height
            || self.step_x != requested_step_x
            || self.step_y != requested_step_y
            || self.baseline_target != settings.baseline_frames
        {
            self.reset();
            self.frame_width = frame.descriptor.width;
            self.frame_height = frame.descriptor.height;
            self.step_x = requested_step_x;
            self.step_y = requested_step_y;
            self.grid_width = self.frame_width.div_ceil(self.step_x);
            self.grid_height = self.frame_height.div_ceil(self.step_y);
            self.baseline_target = settings.baseline_frames;
            self.mean = vec![0.0; (self.grid_width * self.grid_height) as usize];
            self.variance_or_m2 = vec![0.0; self.mean.len()];
        }
        let mut result = BrightTransientResult {
            event_count: self.event_count,
            sequence: frame.descriptor.sequence,
            ..Default::default()
        };
        let mut current = vec![0.0; self.mean.len()];
        for grid_y in 0..self.grid_height {
            let y = (self.frame_height - 1).min(grid_y * self.step_y + self.step_y / 2);
            for grid_x in 0..self.grid_width {
                let x = (self.frame_width - 1).min(grid_x * self.step_x + self.step_x / 2);
                current[(grid_y * self.grid_width + grid_x) as usize] = luma_at(frame, x, y);
            }
        }
        if self.baseline_samples < self.baseline_target {
            self.baseline_samples += 1;
            let count = f64::from(self.baseline_samples);
            for index in 0..current.len() {
                let delta = current[index] - self.mean[index];
                self.mean[index] += delta / count;
                let delta_after = current[index] - self.mean[index];
                self.variance_or_m2[index] += delta * delta_after;
            }
            if self.baseline_samples == self.baseline_target {
                let divisor = f64::from(self.baseline_samples - 1);
                for value in &mut self.variance_or_m2 {
                    *value /= divisor;
                }
            }
            result.baseline_samples = self.baseline_samples;
            result.baseline_ready = self.baseline_samples >= self.baseline_target;
            return Ok(result);
        }
        result.baseline_ready = true;
        result.baseline_samples = self.baseline_samples;
        let residual = current
            .iter()
            .zip(&self.mean)
            .map(|(current, mean)| current - mean)
            .collect::<Vec<_>>();
        let common_shift = median(&residual);
        result.common_brightness_shift_adu = common_shift;
        let mut centered = vec![0.0; residual.len()];
        let mut significance = vec![0.0; residual.len()];
        let mut best_index = 0;
        let mut best_significance = 0.0;
        let mut positive_active = 0;
        let mut negative_active = 0;
        for index in 0..current.len() {
            centered[index] = residual[index] - common_shift;
            let noise = settings
                .minimum_noise_adu
                .max(self.variance_or_m2[index].max(0.0).sqrt());
            significance[index] = centered[index] / noise;
            if centered[index] >= settings.minimum_delta_adu * 0.35
                && significance[index] >= settings.threshold_sigma * 0.35
            {
                positive_active += 1;
            } else if centered[index] <= -settings.minimum_delta_adu * 0.35
                && significance[index] <= -settings.threshold_sigma * 0.35
            {
                negative_active += 1;
            }
            if current[index] < 254.0
                && centered[index] >= settings.minimum_delta_adu
                && significance[index] > best_significance
            {
                best_significance = significance[index];
                best_index = index;
            }
        }
        result.positive_active_samples = positive_active;
        result.negative_active_samples = negative_active;
        let mut detected =
            best_significance >= settings.threshold_sigma && self.cooldown_remaining == 0;
        if detected {
            let allowed_negative = 2.max(
                (f64::from(positive_active) * settings.maximum_negative_to_positive_ratio).ceil()
                    as u32,
            );
            if positive_active > settings.maximum_active_samples
                || negative_active > allowed_negative
            {
                detected = false;
                result.rejected_as_motion_or_broad_change = true;
            }
        }
        if detected {
            let best_x = best_index as u32 % self.grid_width;
            let best_y = best_index as u32 / self.grid_width;
            let mut cluster_samples = 0;
            for dy in -1_i32..=1 {
                for dx in -1_i32..=1 {
                    let x = best_x as i32 + dx;
                    let y = best_y as i32 + dy;
                    if x < 0 || y < 0 || x >= self.grid_width as i32 || y >= self.grid_height as i32
                    {
                        continue;
                    }
                    let index = (y as u32 * self.grid_width + x as u32) as usize;
                    if centered[index] >= settings.minimum_delta_adu * 0.35
                        && significance[index] >= settings.threshold_sigma * 0.35
                    {
                        cluster_samples += 1;
                    }
                }
            }
            detected = cluster_samples >= settings.minimum_cluster_samples;
            if detected {
                self.event_count += 1;
                self.cooldown_remaining = settings.cooldown_frames;
                result.detected = true;
                result.event_count = self.event_count;
                result.x = (f64::from(self.frame_width) - 1.0)
                    .min(f64::from(best_x) * f64::from(self.step_x) + f64::from(self.step_x) * 0.5);
                result.y = (f64::from(self.frame_height) - 1.0)
                    .min(f64::from(best_y) * f64::from(self.step_y) + f64::from(self.step_y) * 0.5);
                result.delta_adu = centered[best_index];
                result.significance_sigma = best_significance;
            }
        }
        if self.cooldown_remaining > 0 {
            self.cooldown_remaining -= 1;
        }
        let alpha = 2.0 / (f64::from(self.baseline_target.max(30) * 10) + 1.0);
        for index in 0..current.len() {
            if result.detected && centered[index] > settings.minimum_delta_adu * 0.35 {
                continue;
            }
            let delta = current[index] - self.mean[index];
            self.mean[index] += alpha * delta;
            self.variance_or_m2[index] =
                (1.0 - alpha) * (self.variance_or_m2[index] + alpha * delta * delta);
        }
        Ok(result)
    }

    pub const fn event_count(&self) -> u64 {
        self.event_count
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SpectralScanSettings {
    pub start_wavelength_nanometers: f64,
    pub end_wavelength_nanometers: f64,
    pub step_nanometers: f64,
    pub exposure_milliseconds: f64,
    pub interval_milliseconds: f64,
    pub integrations_per_point: u32,
    pub bidirectional: bool,
}

impl Default for SpectralScanSettings {
    fn default() -> Self {
        Self {
            start_wavelength_nanometers: 400.0,
            end_wavelength_nanometers: 700.0,
            step_nanometers: 5.0,
            exposure_milliseconds: 20.0,
            interval_milliseconds: 50.0,
            integrations_per_point: 10,
            bidirectional: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectralScanPoint {
    pub index: u32,
    pub wavelength_nanometers: f64,
    pub reverse_pass: bool,
    pub elapsed_seconds: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpectralScanPlan {
    pub points: Vec<SpectralScanPoint>,
    pub total_integrations: u64,
    pub estimated_duration_seconds: f64,
    pub spectral_range_nanometers: f64,
}

pub fn plan_spectral_scan(settings: SpectralScanSettings) -> Result<SpectralScanPlan, String> {
    if !settings.start_wavelength_nanometers.is_finite()
        || !settings.end_wavelength_nanometers.is_finite()
        || !settings.step_nanometers.is_finite()
        || settings.step_nanometers <= 0.0
        || !settings.exposure_milliseconds.is_finite()
        || settings.exposure_milliseconds <= 0.0
        || !settings.interval_milliseconds.is_finite()
        || settings.interval_milliseconds < 0.0
        || settings.integrations_per_point == 0
        || settings.start_wavelength_nanometers < 1.0
        || settings.end_wavelength_nanometers <= settings.start_wavelength_nanometers
    {
        return Err("invalid spectral scan settings".to_owned());
    }
    let forward_count = (((settings.end_wavelength_nanometers
        - settings.start_wavelength_nanometers)
        / settings.step_nanometers)
        .floor() as u64)
        + 1;
    if forward_count > 100_000 {
        return Err("spectral scan contains too many points".to_owned());
    }
    let mut plan = SpectralScanPlan {
        spectral_range_nanometers: settings.end_wavelength_nanometers
            - settings.start_wavelength_nanometers,
        ..Default::default()
    };
    let point_seconds = f64::from(settings.integrations_per_point)
        * (settings.exposure_milliseconds + settings.interval_milliseconds)
        / 1_000.0;
    let mut append_point = |wavelength: f64, reverse| {
        let index = plan.points.len() as u32;
        plan.points.push(SpectralScanPoint {
            index,
            wavelength_nanometers: wavelength,
            reverse_pass: reverse,
            elapsed_seconds: f64::from(index) * point_seconds,
        });
    };
    for index in 0..forward_count {
        append_point(
            settings.end_wavelength_nanometers.min(
                settings.start_wavelength_nanometers + index as f64 * settings.step_nanometers,
            ),
            false,
        );
    }
    if settings.bidirectional && forward_count > 1 {
        for index in (0..forward_count - 1).rev() {
            append_point(
                settings.start_wavelength_nanometers + index as f64 * settings.step_nanometers,
                true,
            );
        }
    }
    plan.total_integrations = plan.points.len() as u64 * u64::from(settings.integrations_per_point);
    plan.estimated_duration_seconds = plan.points.len() as f64 * point_seconds;
    Ok(plan)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SpectralLineMeasurement {
    pub rest_wavelength_nanometers: f64,
    pub observed_wavelength_nanometers: f64,
    pub wavelength_shift_nanometers: f64,
    pub full_width_half_maximum_nanometers: f64,
    pub resolving_power: f64,
    pub velocity_resolution_kilometers_per_second: f64,
    pub radial_velocity_kilometers_per_second: f64,
}

pub fn analyze_spectral_line(
    rest_wavelength_nanometers: f64,
    observed_wavelength_nanometers: f64,
    full_width_half_maximum_nanometers: f64,
) -> Result<SpectralLineMeasurement, String> {
    if !rest_wavelength_nanometers.is_finite()
        || !observed_wavelength_nanometers.is_finite()
        || !full_width_half_maximum_nanometers.is_finite()
        || rest_wavelength_nanometers <= 0.0
        || observed_wavelength_nanometers <= 0.0
        || full_width_half_maximum_nanometers <= 0.0
        || full_width_half_maximum_nanometers > observed_wavelength_nanometers
    {
        return Err("invalid spectral line measurement".to_owned());
    }
    const SPEED_OF_LIGHT: f64 = 299_792.458;
    let ratio = observed_wavelength_nanometers / rest_wavelength_nanometers;
    let ratio_squared = ratio * ratio;
    let beta = (ratio_squared - 1.0) / (ratio_squared + 1.0);
    let resolving_power = observed_wavelength_nanometers / full_width_half_maximum_nanometers;
    Ok(SpectralLineMeasurement {
        rest_wavelength_nanometers,
        observed_wavelength_nanometers,
        wavelength_shift_nanometers: observed_wavelength_nanometers - rest_wavelength_nanometers,
        full_width_half_maximum_nanometers,
        resolving_power,
        velocity_resolution_kilometers_per_second: SPEED_OF_LIGHT / resolving_power,
        radial_velocity_kilometers_per_second: SPEED_OF_LIGHT * beta,
    })
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiskRadialProfile {
    pub sequence: u64,
    pub normalized_radius: Vec<f64>,
    pub intensity: Vec<f64>,
    pub center_mean: f64,
    pub mid_disk_mean: f64,
    pub limb_mean: f64,
    pub outside_mean: f64,
    pub limb_contrast: f64,
    pub strongest_edge_radius: f64,
    pub limb_azimuthal_non_uniformity_percent: f64,
    pub valid: bool,
}

pub fn analyze_disk_radial_profile(
    frame: &Frame,
    center_x: f64,
    center_y: f64,
    radius_pixels: f64,
    radial_bins: u32,
) -> Result<DiskRadialProfile, String> {
    validate_frame(frame)?;
    if !center_x.is_finite()
        || !center_y.is_finite()
        || !radius_pixels.is_finite()
        || radius_pixels < 2.0
        || !(8..=1_024).contains(&radial_bins)
    {
        return Err("invalid disk radial profile settings".to_owned());
    }
    let mut result = DiskRadialProfile {
        sequence: frame.descriptor.sequence,
        normalized_radius: vec![0.0; radial_bins as usize],
        intensity: vec![0.0; radial_bins as usize],
        ..Default::default()
    };
    let mut counts = vec![0_u64; radial_bins as usize];
    let mut limb_sectors = [0.0_f64; 8];
    let mut limb_sector_counts = [0_u64; 8];
    let total_pixels = u64::from(frame.descriptor.width) * u64::from(frame.descriptor.height);
    let stride = ((total_pixels as f64 / 150_000.0).sqrt().ceil() as u32).max(1);
    let mut center_sum = 0.0;
    let mut mid_sum = 0.0;
    let mut limb_sum = 0.0;
    let mut outside_sum = 0.0;
    let mut center_count = 0_u64;
    let mut mid_count = 0_u64;
    let mut limb_count = 0_u64;
    let mut outside_count = 0_u64;
    for y in (0..frame.descriptor.height).step_by(stride as usize) {
        for x in (0..frame.descriptor.width).step_by(stride as usize) {
            let dx = f64::from(x) - center_x;
            let dy = f64::from(y) - center_y;
            let normalized = dx.hypot(dy) / radius_pixels;
            if normalized > 1.3 {
                continue;
            }
            let value = luma_at(frame, x, y);
            let bin = ((normalized / 1.3 * f64::from(radial_bins)) as u32).min(radial_bins - 1);
            result.intensity[bin as usize] += value;
            counts[bin as usize] += 1;
            if normalized <= 0.25 {
                center_sum += value;
                center_count += 1;
            } else if (0.45..=0.65).contains(&normalized) {
                mid_sum += value;
                mid_count += 1;
            } else if (0.80..=0.98).contains(&normalized) {
                limb_sum += value;
                limb_count += 1;
                let angle = dy.atan2(dx).rem_euclid(2.0 * PI);
                let sector = (angle / (2.0 * PI) * 8.0) as usize;
                limb_sectors[sector.min(7)] += value;
                limb_sector_counts[sector.min(7)] += 1;
            } else if (1.05..=1.25).contains(&normalized) {
                outside_sum += value;
                outside_count += 1;
            }
        }
    }
    for bin in 0..radial_bins as usize {
        result.normalized_radius[bin] = (bin as f64 + 0.5) / f64::from(radial_bins) * 1.3;
        if counts[bin] > 0 {
            result.intensity[bin] /= counts[bin] as f64;
        }
    }
    if center_count == 0 || mid_count == 0 || limb_count == 0 || outside_count == 0 {
        return Ok(result);
    }
    result.center_mean = center_sum / center_count as f64;
    result.mid_disk_mean = mid_sum / mid_count as f64;
    result.limb_mean = limb_sum / limb_count as f64;
    result.outside_mean = outside_sum / outside_count as f64;
    result.limb_contrast = (result.limb_mean - result.outside_mean) / result.limb_mean.max(1.0);
    let mut strongest_gradient = 0.0;
    for bin in 1..radial_bins as usize {
        if counts[bin] == 0 || counts[bin - 1] == 0 {
            continue;
        }
        let gradient = (result.intensity[bin] - result.intensity[bin - 1]).abs();
        if gradient > strongest_gradient {
            strongest_gradient = gradient;
            result.strongest_edge_radius = result.normalized_radius[bin];
        }
    }
    let sector_means = limb_sectors
        .iter()
        .zip(limb_sector_counts)
        .filter_map(|(sum, count)| (count > 0).then_some(*sum / count as f64))
        .collect::<Vec<_>>();
    let sector_mean = mean(&sector_means);
    let sector_variance = sector_means
        .iter()
        .map(|value| (value - sector_mean).powi(2))
        .sum::<f64>()
        / sector_means.len() as f64;
    result.limb_azimuthal_non_uniformity_percent = if sector_mean <= 0.0 {
        0.0
    } else {
        sector_variance.sqrt() / sector_mean * 100.0
    };
    result.valid = sector_means.len() >= 6 && strongest_gradient > 0.0;
    Ok(result)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnnularSymmetryMeasurement {
    pub sequence: u64,
    pub background_mean: f64,
    pub photocenter_x: f64,
    pub photocenter_y: f64,
    pub offset_x: f64,
    pub offset_y: f64,
    pub offset_pixels: f64,
    pub offset_percent_radius: f64,
    pub annular_signal_mean: f64,
    pub annular_non_uniformity_percent: f64,
    pub valid: bool,
}

pub fn analyze_annular_symmetry(
    frame: &Frame,
    center_x: f64,
    center_y: f64,
    radius_pixels: f64,
    inner_radius_fraction: f64,
    outer_radius_fraction: f64,
) -> Result<AnnularSymmetryMeasurement, String> {
    validate_frame(frame)?;
    if !center_x.is_finite()
        || !center_y.is_finite()
        || !radius_pixels.is_finite()
        || radius_pixels < 3.0
        || !inner_radius_fraction.is_finite()
        || !outer_radius_fraction.is_finite()
        || inner_radius_fraction < 0.0
        || outer_radius_fraction <= inner_radius_fraction
        || outer_radius_fraction > 1.0
    {
        return Err("invalid annular symmetry settings".to_owned());
    }
    let mut result = AnnularSymmetryMeasurement {
        sequence: frame.descriptor.sequence,
        ..Default::default()
    };
    let total_pixels = u64::from(frame.descriptor.width) * u64::from(frame.descriptor.height);
    let stride = ((total_pixels as f64 / 150_000.0).sqrt().ceil() as u32).max(1);
    let mut background_sum = 0.0;
    let mut background_count = 0_u64;
    for y in (0..frame.descriptor.height).step_by(stride as usize) {
        for x in (0..frame.descriptor.width).step_by(stride as usize) {
            let radius = (f64::from(x) - center_x).hypot(f64::from(y) - center_y) / radius_pixels;
            if (1.05..=1.25).contains(&radius) {
                background_sum += luma_at(frame, x, y);
                background_count += 1;
            }
        }
    }
    if background_count == 0 {
        return Ok(result);
    }
    result.background_mean = background_sum / background_count as f64;
    let mut sector_signals = [0.0_f64; 16];
    let mut sector_samples = [0_u64; 16];
    let mut weighted_x = 0.0;
    let mut weighted_y = 0.0;
    let mut total_weight = 0.0;
    for y in (0..frame.descriptor.height).step_by(stride as usize) {
        for x in (0..frame.descriptor.width).step_by(stride as usize) {
            let dx = f64::from(x) - center_x;
            let dy = f64::from(y) - center_y;
            let normalized_radius = dx.hypot(dy) / radius_pixels;
            if normalized_radius > outer_radius_fraction {
                continue;
            }
            let signal = (luma_at(frame, x, y) - result.background_mean).max(0.0);
            weighted_x += f64::from(x) * signal;
            weighted_y += f64::from(y) * signal;
            total_weight += signal;
            if normalized_radius < inner_radius_fraction {
                continue;
            }
            let angle = dy.atan2(dx).rem_euclid(2.0 * PI);
            let sector = ((angle / (2.0 * PI) * 16.0) as usize).min(15);
            sector_signals[sector] += signal;
            sector_samples[sector] += 1;
        }
    }
    if total_weight <= 0.0 {
        return Ok(result);
    }
    result.photocenter_x = weighted_x / total_weight;
    result.photocenter_y = weighted_y / total_weight;
    result.offset_x = result.photocenter_x - center_x;
    result.offset_y = result.photocenter_y - center_y;
    result.offset_pixels = result.offset_x.hypot(result.offset_y);
    result.offset_percent_radius = result.offset_pixels / radius_pixels * 100.0;
    let sector_means = sector_signals
        .iter()
        .zip(sector_samples)
        .filter_map(|(sum, count)| (count > 0).then_some(*sum / count as f64))
        .collect::<Vec<_>>();
    if sector_means.len() < 12 {
        return Ok(result);
    }
    result.annular_signal_mean = mean(&sector_means);
    let square_sum = sector_means
        .iter()
        .map(|value| (value - result.annular_signal_mean).powi(2))
        .sum::<f64>();
    result.annular_non_uniformity_percent = if result.annular_signal_mean <= 0.0 {
        0.0
    } else {
        (square_sum / sector_means.len() as f64).sqrt() / result.annular_signal_mean * 100.0
    };
    result.valid = result.annular_signal_mean > 0.0;
    Ok(result)
}

pub fn celestial_pole_position_angle_degrees(
    target_right_ascension_hours: f64,
    target_declination_degrees: f64,
    pole_right_ascension_degrees: f64,
    pole_declination_degrees: f64,
) -> Result<f64, String> {
    if !target_right_ascension_hours.is_finite()
        || !target_declination_degrees.is_finite()
        || !pole_right_ascension_degrees.is_finite()
        || !pole_declination_degrees.is_finite()
        || !(-90.0..=90.0).contains(&target_declination_degrees)
        || !(-90.0..=90.0).contains(&pole_declination_degrees)
    {
        return Err("invalid celestial pole coordinates".to_owned());
    }
    let target_ra = target_right_ascension_hours * 15.0_f64.to_radians();
    let target_dec = target_declination_degrees.to_radians();
    let pole_ra = pole_right_ascension_degrees.to_radians();
    let pole_dec = pole_declination_degrees.to_radians();
    let delta_ra = angular_remainder(pole_ra - target_ra, 2.0 * PI);
    let east = delta_ra.sin();
    let north = pole_dec.tan() * target_dec.cos() - target_dec.sin() * delta_ra.cos();
    Ok(angular_remainder(east.atan2(north).to_degrees(), 360.0))
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LunarOrientationResult {
    pub valid: bool,
    pub north_clockwise_degrees: f64,
    pub mirrored: bool,
    pub score: f64,
    pub confidence: f64,
    pub matched_features: u32,
    pub visible_fraction: f64,
    pub partial_frame: bool,
}

pub fn estimate_lunar_orientation(
    frame: &Frame,
    center_x: f64,
    center_y: f64,
    radius_pixels: f64,
    mirrored: bool,
) -> Result<LunarOrientationResult, String> {
    validate_frame(frame)?;
    if !center_x.is_finite()
        || !center_y.is_finite()
        || !radius_pixels.is_finite()
        || radius_pixels < 35.0
    {
        return Err("invalid lunar orientation geometry".to_owned());
    }
    // Sparse, large and stable albedo features. Boundaries and low-contrast
    // optical terms are deliberately excluded.
    const LANDMARKS: [(f64, f64, f64, f64); 24] = [
        (-15.0, 32.8, -1.0, 1.35),
        (17.5, 28.0, -1.0, 1.15),
        (31.4, 8.5, -1.0, 1.25),
        (59.1, 17.0, -1.0, 1.15),
        (50.0, -7.8, -1.0, 0.95),
        (35.0, -15.0, -1.0, 0.90),
        (-15.0, -21.0, -1.0, 1.00),
        (-39.0, -24.0, -1.0, 1.00),
        (-45.0, 18.0, -1.0, 1.10),
        (-68.0, -5.0, -1.0, 0.75),
        (-11.22, -43.31, 1.0, 0.90),
        (-47.4, 23.7, 1.0, 0.75),
        (-20.08, 9.62, 1.0, 0.95),
        (-9.30, 51.60, -0.7, 0.70),
        (-38.01, 8.12, 1.0, 0.65),
        (-14.4, -58.4, 0.7, 0.70),
        (61.0, -8.9, -0.6, 0.65),
        (60.4, -25.3, -0.6, 0.65),
        (-39.9, -17.5, -0.7, 0.65),
        (-2.8, -13.4, -0.7, 0.60),
        (-1.8, -9.2, -0.7, 0.65),
        (-4.0, 29.7, -0.7, 0.60),
        (-11.3, 14.5, 1.0, 0.60),
        (-55.3, -44.4, -0.6, 0.55),
    ];
    let stride = (radius_pixels / 140.0).floor().max(1.0) as u32;
    let left = (center_x - radius_pixels).floor().max(0.0) as u32;
    let right = ((center_x + radius_pixels).ceil() as u32).min(frame.descriptor.width - 1);
    let top = (center_y - radius_pixels).floor().max(0.0) as u32;
    let bottom = ((center_y + radius_pixels).ceil() as u32).min(frame.descriptor.height - 1);
    let mut disk_sum = 0.0;
    let mut disk_square = 0.0;
    let mut disk_count = 0_u64;
    for y in (top..=bottom).step_by(stride as usize) {
        for x in (left..=right).step_by(stride as usize) {
            if (f64::from(x) - center_x).hypot(f64::from(y) - center_y) > radius_pixels * 0.93 {
                continue;
            }
            let value = luma_at(frame, x, y);
            disk_sum += value;
            disk_square += value * value;
            disk_count += 1;
        }
    }
    let mut result = LunarOrientationResult::default();
    if disk_count < 500 {
        return Ok(result);
    }
    let sampled_area = disk_count as f64 * f64::from(stride * stride);
    result.visible_fraction =
        (sampled_area / (PI * radius_pixels * radius_pixels * 0.93 * 0.93)).clamp(0.0, 1.0);
    result.partial_frame = result.visible_fraction < 0.97;
    let disk_mean = disk_sum / disk_count as f64;
    let disk_sigma = (disk_square / disk_count as f64 - disk_mean * disk_mean)
        .max(0.0)
        .sqrt();
    if disk_sigma < 2.0 {
        return Ok(result);
    }
    let local_contrast = |x: f64, y: f64| -> Option<f64> {
        let inner = (radius_pixels * 0.030).max(2.0);
        let annulus_inner = (inner + 1.0).max(radius_pixels * 0.060);
        let annulus_outer = (annulus_inner + 1.0).max(radius_pixels * 0.105);
        let sample_left = (x - annulus_outer).floor().max(0.0) as u32;
        let sample_right = ((x + annulus_outer).ceil() as u32).min(frame.descriptor.width - 1);
        let sample_top = (y - annulus_outer).floor().max(0.0) as u32;
        let sample_bottom = ((y + annulus_outer).ceil() as u32).min(frame.descriptor.height - 1);
        let sample_stride = ((radius_pixels / 90.0) as u32).max(1);
        let mut inner_sum = 0.0;
        let mut ring_sum = 0.0;
        let mut inner_count = 0_u32;
        let mut ring_count = 0_u32;
        for py in (sample_top..=sample_bottom).step_by(sample_stride as usize) {
            for px in (sample_left..=sample_right).step_by(sample_stride as usize) {
                let distance = (f64::from(px) - x).hypot(f64::from(py) - y);
                let value = luma_at(frame, px, py);
                if distance <= inner {
                    inner_sum += value;
                    inner_count += 1;
                } else if (annulus_inner..=annulus_outer).contains(&distance) {
                    ring_sum += value;
                    ring_count += 1;
                }
            }
        }
        let stride_squared = f64::from(sample_stride * sample_stride);
        let expected_inner = PI * inner * inner / stride_squared;
        let expected_ring =
            PI * (annulus_outer * annulus_outer - annulus_inner * annulus_inner) / stride_squared;
        if f64::from(inner_count) < (expected_inner * 0.42).max(3.0)
            || f64::from(ring_count) < (expected_ring * 0.42).max(8.0)
        {
            return None;
        }
        Some((inner_sum / f64::from(inner_count) - ring_sum / f64::from(ring_count)) / disk_sigma)
    };

    #[derive(Clone, Copy)]
    struct Candidate {
        angle: f64,
        mirrored: bool,
        score: f64,
        matched: u32,
    }
    let evaluate = |clockwise_degrees: f64, mirrored: bool| -> Candidate {
        let angle = clockwise_degrees.to_radians();
        let cosine = angle.cos();
        let sine = angle.sin();
        let mut weighted_score = 0.0;
        let mut weight_sum = 0.0;
        let mut matched = 0;
        for (longitude_degrees, latitude_degrees, contrast_sign, weight) in LANDMARKS {
            let longitude = longitude_degrees.to_radians();
            let latitude = latitude_degrees.to_radians();
            let mut x = latitude.cos() * longitude.sin();
            let y = -latitude.sin();
            if mirrored {
                x = -x;
            }
            let rotated_x = x * cosine - y * sine;
            let rotated_y = x * sine + y * cosine;
            if rotated_x.hypot(rotated_y) > 0.91 {
                continue;
            }
            let Some(contrast) = local_contrast(
                center_x + rotated_x * radius_pixels,
                center_y + rotated_y * radius_pixels,
            ) else {
                continue;
            };
            if contrast.abs() < 0.055 {
                continue;
            }
            weighted_score += contrast_sign * contrast * weight;
            weight_sum += weight;
            matched += 1;
        }
        Candidate {
            angle: clockwise_degrees,
            mirrored,
            score: if weight_sum > 0.0 {
                weighted_score / weight_sum
            } else {
                -1.0
            },
            matched,
        }
    };
    let mut coarse = (-90_i32..90)
        .map(|index| evaluate(f64::from(index * 2), mirrored))
        .collect::<Vec<_>>();
    coarse.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut best = *coarse
        .first()
        .ok_or_else(|| "lunar orientation is empty".to_owned())?;
    let mut angle = best.angle - 2.0;
    while angle <= best.angle + 2.000_1 {
        let refined = evaluate(angle, best.mirrored);
        if refined.score > best.score {
            best = refined;
        }
        angle += 0.1;
    }
    let runner_up = coarse
        .iter()
        .find(|candidate| angular_remainder(candidate.angle - best.angle, 360.0).abs() >= 12.0)
        .copied()
        .unwrap_or(Candidate {
            score: -1.0,
            ..best
        });
    let margin = best.score - runner_up.score;
    result.north_clockwise_degrees = angular_remainder(best.angle, 360.0);
    result.mirrored = best.mirrored;
    result.score = best.score;
    result.confidence = (margin / best.score.abs().max(0.15)).clamp(0.0, 1.0);
    result.matched_features = best.matched;
    let required_matches = if result.partial_frame { 4 } else { 8 };
    let required_score = if result.partial_frame { 0.13 } else { 0.10 };
    let required_margin = if result.partial_frame { 0.025 } else { 0.015 };
    result.valid = best.matched >= required_matches
        && best.score >= required_score
        && margin >= required_margin;
    Ok(result)
}

fn find_spectrum_peaks(
    profile: &SpectrumProfile,
    sigma_threshold: f64,
    maximum_peaks: u32,
) -> Vec<SpectrumPeak> {
    if profile.intensity.len() < 3 || maximum_peaks == 0 {
        return Vec::new();
    }
    let mean = mean(&profile.intensity);
    let sigma = (profile
        .intensity
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / profile.intensity.len() as f64)
        .sqrt();
    let threshold = mean + sigma_threshold * sigma;
    let mut candidates = Vec::new();
    for index in 1..profile.intensity.len() - 1 {
        let value = profile.intensity[index];
        if value < threshold
            || value < profile.intensity[index - 1]
            || value <= profile.intensity[index + 1]
        {
            continue;
        }
        candidates.push(SpectrumPeak {
            pixel: index as u32,
            wavelength_nanometers: profile.wavelengths_nanometers[index],
            intensity: value,
            signal_to_noise: if sigma > 1e-9 {
                (value - mean) / sigma
            } else {
                0.0
            },
        });
    }
    candidates.sort_by(|left, right| {
        right
            .intensity
            .partial_cmp(&left.intensity)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut selected = Vec::new();
    for candidate in candidates {
        if selected.iter().all(|existing: &SpectrumPeak| {
            (i64::from(candidate.pixel) - i64::from(existing.pixel)).abs() >= 5
        }) {
            selected.push(candidate);
        }
        if selected.len() >= maximum_peaks as usize {
            break;
        }
    }
    selected.sort_by_key(|peak| peak.pixel);
    selected
}

fn wavelength_at(settings: &SpectrumExtractionSettings, pixel: f64) -> f64 {
    let span = settings.calibration_pixel1 - settings.calibration_pixel0;
    if span.abs() < 1e-9 {
        return pixel;
    }
    settings.calibration_wavelength0_nanometers
        + (pixel - settings.calibration_pixel0)
            * (settings.calibration_wavelength1_nanometers
                - settings.calibration_wavelength0_nanometers)
            / span
}

fn dry_air_refractivity_ppm(wavelength_nanometers: f64) -> f64 {
    let wavelength_micrometers = wavelength_nanometers * 1e-3;
    let sigma_squared = 1.0 / wavelength_micrometers.powi(2);
    64.328 + 29_498.1 / (146.0 - sigma_squared) + 255.4 / (41.0 - sigma_squared)
}

fn luma_at(frame: &Frame, x: u32, y: u32) -> f64 {
    let row = y as usize * frame.descriptor.stride_bytes as usize;
    match frame.descriptor.pixel_format {
        PixelFormat::Mono8 | PixelFormat::Raw8 => f64::from(frame.data[row + x as usize]),
        PixelFormat::Mono16 | PixelFormat::Raw16 => {
            let offset = row + x as usize * 2;
            let value = u16::from_le_bytes([frame.data[offset], frame.data[offset + 1]]);
            f64::from(value) / 257.0
        }
        PixelFormat::Rgb24 | PixelFormat::Bgr24 => {
            let offset = row + x as usize * 3;
            let bgr = frame.descriptor.pixel_format == PixelFormat::Bgr24;
            let red = f64::from(frame.data[offset + usize::from(bgr) * 2]);
            let green = f64::from(frame.data[offset + 1]);
            let blue = f64::from(frame.data[offset + usize::from(!bgr) * 2]);
            0.2126 * red + 0.7152 * green + 0.0722 * blue
        }
    }
}

fn validate_frame(frame: &Frame) -> Result<(), String> {
    if frame.descriptor.width == 0
        || frame.descriptor.height == 0
        || frame
            .descriptor
            .required_bytes()
            .is_none_or(|required| frame.data.len() < required)
    {
        return Err("scientific analysis frame buffer is too small".to_owned());
    }
    Ok(())
}

const fn axis_coordinates(axis: SpectrumAxis, dispersion: u32, cross: u32) -> (u32, u32) {
    match axis {
        SpectrumAxis::Horizontal => (dispersion, cross),
        SpectrumAxis::Vertical => (cross, dispersion),
    }
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    sorted[sorted.len() / 2]
}

fn angular_remainder(value: f64, divisor: f64) -> f64 {
    value - (value / divisor).round() * divisor
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Instant, SystemTime};

    use crate::frame::{FrameDescriptor, PixelFormat};

    use super::*;

    fn frame(width: u32, height: u32, value: impl Fn(u32, u32) -> u8) -> Frame {
        let mut data = vec![0_u8; (width * height) as usize];
        for y in 0..height {
            for x in 0..width {
                data[(y * width + x) as usize] = value(x, y);
            }
        }
        Frame {
            descriptor: FrameDescriptor {
                sequence: 7,
                width,
                height,
                stride_bytes: width,
                pixel_format: PixelFormat::Mono8,
                bayer_pattern: Default::default(),
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            data: Arc::from(data),
        }
    }

    #[test]
    fn extracts_calibrated_spectrum_and_accumulates() {
        let image = frame(64, 32, |x, y| {
            if x == 32 && (10..22).contains(&y) {
                255
            } else {
                10
            }
        });
        let profile = extract_spectrum(&image, &SpectrumExtractionSettings::default()).unwrap();
        assert_eq!(profile.intensity.len(), 64);
        assert!((profile.wavelengths_nanometers[0] - 400.0).abs() < 1e-9);
        assert!(profile.maximum > 30.0);
        let mut accumulator = SpectrumAccumulator::default();
        accumulator.add(&profile);
        accumulator.add(&profile);
        assert_eq!(accumulator.count(), 2);
        assert_eq!(accumulator.add(&profile).intensity, profile.intensity);
    }

    #[test]
    fn detects_a_synthetic_point_source() {
        let image = frame(96, 96, |x, y| {
            if (x as i32 - 56).pow(2) + (y as i32 - 40).pow(2) < 9 {
                240
            } else {
                8
            }
        });
        let sources = detect_point_sources(
            &image,
            PointSourceSettings {
                threshold_sigma: 3.0,
                maximum_sources: 5,
                minimum_separation_pixels: 8.0,
            },
        )
        .unwrap();
        assert_eq!(sources.len(), 1);
        assert!((sources[0].x - 56.0).abs() < 2.0);
        assert!((sources[0].y - 40.0).abs() < 2.0);
    }

    #[test]
    fn spectral_scan_and_line_measurement_follow_original_formulas() {
        let scan = plan_spectral_scan(SpectralScanSettings {
            start_wavelength_nanometers: 500.0,
            end_wavelength_nanometers: 510.0,
            step_nanometers: 5.0,
            integrations_per_point: 2,
            bidirectional: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(scan.points.len(), 5);
        assert_eq!(scan.total_integrations, 10);
        let line = analyze_spectral_line(656.28, 656.38, 0.1).unwrap();
        assert!(line.wavelength_shift_nanometers > 0.0);
        assert!(line.radial_velocity_kilometers_per_second > 0.0);
        assert!((line.resolving_power - 6_563.8).abs() < 1e-6);
    }

    #[test]
    fn radial_and_annular_measurements_detect_a_centered_disk() {
        let image = frame(128, 128, |x, y| {
            if (x as f64 - 64.0).hypot(y as f64 - 64.0) <= 40.0 {
                180
            } else {
                20
            }
        });
        let radial = analyze_disk_radial_profile(&image, 64.0, 64.0, 40.0, 64).unwrap();
        assert!(radial.valid);
        assert!(radial.center_mean > radial.outside_mean);
        let annular = analyze_annular_symmetry(&image, 64.0, 64.0, 40.0, 0.45, 0.95).unwrap();
        assert!(annular.valid);
        assert!(annular.offset_pixels < 2.0);
    }

    #[test]
    fn calibrations_and_pole_angle_are_finite() {
        let geometry = calculate_object_geometry(120.0, 40.0, 2.9, 200.0, 1920, 1080).unwrap();
        assert!(geometry.focal_length_millimeters > 0.0);
        let dispersion =
            calculate_atmospheric_dispersion(20.0, 1_013.25, 20.0, 50.0, 450.0, 650.0, 0.3)
                .unwrap();
        assert!(dispersion.differential_refraction_arcseconds > 0.0);
        let angle = celestial_pole_position_angle_degrees(0.0, 44.0, 0.0, 66.0).unwrap();
        assert!(angle.is_finite());
        let sensor =
            calculate_sensor_characterization(100.0, 20.0, 1_000.0, 220.0, 16_000.0, 16).unwrap();
        assert!(sensor.system_gain_electrons_per_adu > 0.0);
        assert!(sensor.read_noise_electrons > 0.0);
    }

    #[test]
    fn bright_transient_detector_rejects_background_and_finds_a_flash() {
        let baseline = frame(32, 32, |_, _| 20);
        let flash = frame(32, 32, |x, y| {
            if (x as i32 - 16).abs() <= 1 && (y as i32 - 16).abs() <= 1 {
                180
            } else {
                20
            }
        });
        let settings = BrightTransientSettings {
            baseline_frames: 4,
            maximum_grid_width: 32,
            maximum_grid_height: 32,
            minimum_cluster_samples: 2,
            minimum_delta_adu: 20.0,
            minimum_noise_adu: 1.0,
            threshold_sigma: 5.0,
            ..Default::default()
        };
        let mut detector = BrightTransientDetector::default();
        for _ in 0..4 {
            let result = detector.update(&baseline, settings).unwrap();
            assert!(!result.detected);
        }
        let result = detector.update(&flash, settings).unwrap();
        assert!(result.baseline_ready);
        assert!(result.detected);
        assert_eq!(result.event_count, 1);
        assert!((result.x - 16.0).abs() <= 1.0);
        assert!((result.y - 16.0).abs() <= 1.0);
    }

    #[test]
    fn estimates_lunar_north_from_synthetic_landmarks_with_partial_crop() {
        let size = 400_u32;
        let center = 200.0;
        let radius = 160.0;
        let expected_angle = 34.0_f64;
        let mut pixels = vec![5_u8; (size * size) as usize];
        for y in 0..size {
            for x in 0..size {
                if (f64::from(x) - center).hypot(f64::from(y) - center) <= radius {
                    pixels[(y * size + x) as usize] = (174 + ((x * 7 + y * 11) % 9)) as u8;
                }
            }
        }
        let landmarks: [(f64, f64, bool); 12] = [
            (-15.0, 32.8, false),
            (17.5, 28.0, false),
            (31.4, 8.5, false),
            (59.1, 17.0, false),
            (50.0, -7.8, false),
            (35.0, -15.0, false),
            (-15.0, -21.0, false),
            (-39.0, -24.0, false),
            (-45.0, 18.0, false),
            (-68.0, -5.0, false),
            (-11.22, -43.31, true),
            (-47.4, 23.7, true),
        ];
        let radians = expected_angle.to_radians();
        for (longitude, latitude, bright) in landmarks {
            let longitude = longitude.to_radians();
            let latitude = latitude.to_radians();
            let x = -(latitude.cos() * longitude.sin());
            let y = -latitude.sin();
            let rotated_x = x * radians.cos() - y * radians.sin();
            let rotated_y = x * radians.sin() + y * radians.cos();
            let feature_x = (center + rotated_x * radius).round() as i32;
            let feature_y = (center + rotated_y * radius).round() as i32;
            for dy in -7_i32..=7 {
                for dx in -7_i32..=7 {
                    if dx * dx + dy * dy > 49 {
                        continue;
                    }
                    let x = feature_x + dx;
                    let y = feature_y + dy;
                    if (0..size as i32).contains(&x) && (0..size as i32).contains(&y) {
                        pixels[(y as u32 * size + x as u32) as usize] =
                            if bright { 245 } else { 65 };
                    }
                }
            }
        }
        let descriptor = FrameDescriptor {
            sequence: 5,
            width: size,
            height: size,
            stride_bytes: size,
            pixel_format: PixelFormat::Mono8,
            bayer_pattern: Default::default(),
            received_at: Instant::now(),
            utc_received_at: SystemTime::now(),
        };
        let full = Frame {
            descriptor: descriptor.clone(),
            data: Arc::from(pixels.clone()),
        };
        let orientation = estimate_lunar_orientation(&full, center, center, radius, true).unwrap();
        assert!(orientation.valid);
        assert!(orientation.mirrored);
        assert!(
            angular_remainder(orientation.north_clockwise_degrees - expected_angle, 360.0).abs()
                < 2.0
        );

        let partial_size = 260_u32;
        let crop_left = 80_u32;
        let crop_top = 70_u32;
        let mut partial_pixels = vec![0_u8; (partial_size * partial_size) as usize];
        for y in 0..partial_size {
            for x in 0..partial_size {
                partial_pixels[(y * partial_size + x) as usize] =
                    pixels[((y + crop_top) * size + x + crop_left) as usize];
            }
        }
        let partial = Frame {
            descriptor: FrameDescriptor {
                width: partial_size,
                height: partial_size,
                stride_bytes: partial_size,
                ..descriptor
            },
            data: Arc::from(partial_pixels),
        };
        let orientation = estimate_lunar_orientation(
            &partial,
            center - crop_left as f64,
            center - crop_top as f64,
            radius,
            true,
        )
        .unwrap();
        assert!(orientation.partial_frame);
        assert!(orientation.valid);
        assert!(
            angular_remainder(orientation.north_clockwise_degrees - expected_angle, 360.0).abs()
                < 2.5
        );
    }
}
