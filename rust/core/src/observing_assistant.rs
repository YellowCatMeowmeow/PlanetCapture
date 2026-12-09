use std::cmp::Ordering;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub struct SeeingTriggerSettings {
    pub quality_threshold: f64,
    pub consecutive_samples: u32,
    pub maximum_captures: u32,
    pub cooldown: Duration,
}

impl Default for SeeingTriggerSettings {
    fn default() -> Self {
        Self {
            quality_threshold: 50.0,
            consecutive_samples: 3,
            maximum_captures: 10,
            cooldown: Duration::from_secs(5),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeeingTriggerDecision {
    None,
    StartCapture,
    MaximumCapturesReached,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SeeingTriggerSnapshot {
    pub armed: bool,
    pub capture_in_progress: bool,
    pub consecutive_above_threshold: u32,
    pub captures_started: u32,
    pub cooldown_remaining: Duration,
}

pub struct SeeingTriggerController {
    settings: SeeingTriggerSettings,
    armed: bool,
    capture_in_progress: bool,
    consecutive_above_threshold: u32,
    captures_started: u32,
    cooldown_until: Instant,
}

impl Default for SeeingTriggerController {
    fn default() -> Self {
        Self {
            settings: SeeingTriggerSettings::default(),
            armed: false,
            capture_in_progress: false,
            consecutive_above_threshold: 0,
            captures_started: 0,
            cooldown_until: Instant::now(),
        }
    }
}

impl SeeingTriggerController {
    pub fn configure(&mut self, settings: SeeingTriggerSettings) -> Result<(), String> {
        if !settings.quality_threshold.is_finite()
            || !(0.0..=100.0).contains(&settings.quality_threshold)
            || settings.consecutive_samples == 0
            || settings.maximum_captures == 0
        {
            return Err("invalid seeing trigger settings".to_owned());
        }
        self.settings = settings;
        self.consecutive_above_threshold = 0;
        Ok(())
    }

    pub fn arm(&mut self, now: Instant) {
        self.armed = true;
        self.capture_in_progress = false;
        self.consecutive_above_threshold = 0;
        self.captures_started = 0;
        self.cooldown_until = now;
    }

    pub fn disarm(&mut self) {
        self.armed = false;
        self.consecutive_above_threshold = 0;
    }

    pub fn sample(
        &mut self,
        quality: f64,
        capture_available: bool,
        now: Instant,
    ) -> SeeingTriggerDecision {
        if !self.armed || self.capture_in_progress {
            return SeeingTriggerDecision::None;
        }
        if self.captures_started >= self.settings.maximum_captures {
            self.armed = false;
            self.consecutive_above_threshold = 0;
            return SeeingTriggerDecision::MaximumCapturesReached;
        }
        if !capture_available || now < self.cooldown_until || !quality.is_finite() {
            self.consecutive_above_threshold = 0;
            return SeeingTriggerDecision::None;
        }
        if quality < self.settings.quality_threshold {
            self.consecutive_above_threshold = 0;
            return SeeingTriggerDecision::None;
        }
        self.consecutive_above_threshold += 1;
        if self.consecutive_above_threshold < self.settings.consecutive_samples {
            return SeeingTriggerDecision::None;
        }
        self.consecutive_above_threshold = 0;
        self.captures_started += 1;
        self.capture_in_progress = true;
        SeeingTriggerDecision::StartCapture
    }

    pub fn capture_start_failed(&mut self) {
        if !self.capture_in_progress {
            return;
        }
        self.capture_in_progress = false;
        self.captures_started = self.captures_started.saturating_sub(1);
        self.consecutive_above_threshold = 0;
    }

    pub fn capture_finished(&mut self, now: Instant) -> bool {
        if !self.capture_in_progress {
            return false;
        }
        self.capture_in_progress = false;
        self.consecutive_above_threshold = 0;
        self.cooldown_until = now + self.settings.cooldown;
        if self.captures_started >= self.settings.maximum_captures {
            self.armed = false;
            return true;
        }
        false
    }

    pub fn snapshot(&self, now: Instant) -> SeeingTriggerSnapshot {
        SeeingTriggerSnapshot {
            armed: self.armed,
            capture_in_progress: self.capture_in_progress,
            consecutive_above_threshold: self.consecutive_above_threshold,
            captures_started: self.captures_started,
            cooldown_remaining: self.cooldown_until.saturating_duration_since(now),
        }
    }

    pub const fn settings(&self) -> SeeingTriggerSettings {
        self.settings
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SamplingCalculation {
    pub image_scale_arcseconds_per_pixel: f64,
    pub rayleigh_resolution_arcseconds: f64,
    pub nyquist_image_scale_arcseconds_per_pixel: f64,
    pub current_focal_ratio: f64,
    pub nyquist_focal_length_millimeters: f64,
    pub nyquist_focal_ratio: f64,
    pub sampling_ratio: f64,
}

pub fn calculate_sampling(
    pixel_size_micrometers: f64,
    focal_length_millimeters: f64,
    aperture_millimeters: f64,
    wavelength_nanometers: f64,
) -> Result<SamplingCalculation, String> {
    if !pixel_size_micrometers.is_finite()
        || pixel_size_micrometers <= 0.0
        || !focal_length_millimeters.is_finite()
        || focal_length_millimeters <= 0.0
        || !aperture_millimeters.is_finite()
        || aperture_millimeters <= 0.0
        || !wavelength_nanometers.is_finite()
        || wavelength_nanometers <= 0.0
    {
        return Err("sampling inputs must be finite positive values".to_owned());
    }
    const ARCSECONDS_PER_RADIAN: f64 = 206_264.806_247_096_36;
    let image_scale = 206.264_806_247_096_36 * pixel_size_micrometers / focal_length_millimeters;
    let rayleigh = 1.22 * (wavelength_nanometers * 1.0e-9) / (aperture_millimeters * 1.0e-3)
        * ARCSECONDS_PER_RADIAN;
    let nyquist_scale = rayleigh * 0.5;
    let nyquist_focal_length = 206.264_806_247_096_36 * pixel_size_micrometers / nyquist_scale;
    Ok(SamplingCalculation {
        image_scale_arcseconds_per_pixel: image_scale,
        rayleigh_resolution_arcseconds: rayleigh,
        nyquist_image_scale_arcseconds_per_pixel: nyquist_scale,
        current_focal_ratio: focal_length_millimeters / aperture_millimeters,
        nyquist_focal_length_millimeters: nyquist_focal_length,
        nyquist_focal_ratio: nyquist_focal_length / aperture_millimeters,
        sampling_ratio: nyquist_scale / image_scale,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct PreviewStabilizationSettings {
    pub smoothing_factor: f64,
    pub maximum_correction_pixels: f64,
    pub maximum_missing_samples: u32,
}

impl Default for PreviewStabilizationSettings {
    fn default() -> Self {
        Self {
            smoothing_factor: 0.35,
            maximum_correction_pixels: 120.0,
            maximum_missing_samples: 5,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PreviewStabilizationSnapshot {
    pub locked: bool,
    pub latest_measurement_valid: bool,
    pub correction_x: f64,
    pub correction_y: f64,
    pub missing_samples: u32,
}

pub struct PreviewStabilizer {
    settings: PreviewStabilizationSettings,
    locked: bool,
    latest_measurement_valid: bool,
    reference_x: f64,
    reference_y: f64,
    correction_x: f64,
    correction_y: f64,
    missing_samples: u32,
}

impl Default for PreviewStabilizer {
    fn default() -> Self {
        Self {
            settings: PreviewStabilizationSettings::default(),
            locked: false,
            latest_measurement_valid: false,
            reference_x: 0.0,
            reference_y: 0.0,
            correction_x: 0.0,
            correction_y: 0.0,
            missing_samples: 0,
        }
    }
}

impl PreviewStabilizer {
    pub fn configure(&mut self, settings: PreviewStabilizationSettings) -> Result<(), String> {
        if !settings.smoothing_factor.is_finite()
            || !(0.0..=1.0).contains(&settings.smoothing_factor)
            || settings.smoothing_factor <= 0.0
            || !settings.maximum_correction_pixels.is_finite()
            || settings.maximum_correction_pixels <= 0.0
            || settings.maximum_missing_samples == 0
        {
            return Err("invalid preview stabilization settings".to_owned());
        }
        self.settings = settings;
        self.reset();
        Ok(())
    }

    pub fn reset(&mut self) {
        self.locked = false;
        self.latest_measurement_valid = false;
        self.reference_x = 0.0;
        self.reference_y = 0.0;
        self.correction_x = 0.0;
        self.correction_y = 0.0;
        self.missing_samples = 0;
    }

    pub fn update(
        &mut self,
        measured_x: f64,
        measured_y: f64,
        valid: bool,
    ) -> PreviewStabilizationSnapshot {
        self.latest_measurement_valid = valid && measured_x.is_finite() && measured_y.is_finite();
        if !self.latest_measurement_valid {
            if self.locked {
                self.missing_samples += 1;
                if self.missing_samples > self.settings.maximum_missing_samples {
                    self.reset();
                }
            }
            return self.snapshot();
        }
        self.missing_samples = 0;
        if !self.locked {
            self.locked = true;
            self.reference_x = measured_x;
            self.reference_y = measured_y;
            self.correction_x = 0.0;
            self.correction_y = 0.0;
            return self.snapshot();
        }
        let desired_x = self.reference_x - measured_x;
        let desired_y = self.reference_y - measured_y;
        self.correction_x += self.settings.smoothing_factor * (desired_x - self.correction_x);
        self.correction_y += self.settings.smoothing_factor * (desired_y - self.correction_y);
        let magnitude = self.correction_x.hypot(self.correction_y);
        if magnitude > self.settings.maximum_correction_pixels {
            let scale = self.settings.maximum_correction_pixels / magnitude;
            self.correction_x *= scale;
            self.correction_y *= scale;
        }
        self.snapshot()
    }

    pub const fn snapshot(&self) -> PreviewStabilizationSnapshot {
        PreviewStabilizationSnapshot {
            locked: self.locked,
            latest_measurement_valid: self.latest_measurement_valid,
            correction_x: self.correction_x,
            correction_y: self.correction_y,
            missing_samples: self.missing_samples,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CaptureQualitySummary {
    pub sample_count: u64,
    pub minimum: f64,
    pub mean: f64,
    pub median: f64,
    pub percentile90: f64,
    pub maximum: f64,
    pub standard_deviation: f64,
    pub trend_per_100_samples: f64,
    pub average_saturated_fraction: f64,
}

pub fn summarize_capture_quality(
    quality_samples: &[f64],
    saturated_fractions: &[f64],
) -> CaptureQualitySummary {
    let mut valid = quality_samples
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect::<Vec<_>>();
    if valid.is_empty() {
        return CaptureQualitySummary::default();
    }
    let mean = valid.iter().sum::<f64>() / valid.len() as f64;
    let square_sum = valid
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>();
    let standard_deviation = (square_sum / valid.len() as f64).sqrt();
    let first = *valid.first().unwrap_or(&mean);
    let last = *valid.last().unwrap_or(&mean);
    valid.sort_by(|left, right| left.partial_cmp(right).unwrap_or(Ordering::Equal));
    let percentile = |fraction: f64| {
        let position = fraction * (valid.len().saturating_sub(1)) as f64;
        let lower = position.floor() as usize;
        let upper = position.ceil() as usize;
        let weight = position - lower as f64;
        valid[lower] * (1.0 - weight) + valid[upper] * weight
    };
    let saturation = saturated_fractions
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect::<Vec<_>>();
    CaptureQualitySummary {
        sample_count: valid.len() as u64,
        minimum: *valid.first().unwrap_or(&0.0),
        mean,
        median: percentile(0.5),
        percentile90: percentile(0.9),
        maximum: *valid.last().unwrap_or(&0.0),
        standard_deviation,
        trend_per_100_samples: if quality_samples.len() >= 2 {
            (last - first) * 100.0 / (valid.len().saturating_sub(1).max(1)) as f64
        } else {
            0.0
        },
        average_saturated_fraction: if saturation.is_empty() {
            0.0
        } else {
            saturation
                .iter()
                .map(|value| value.clamp(0.0, 1.0))
                .sum::<f64>()
                / saturation.len() as f64
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SolarSystemTarget {
    Generic,
    Sun,
    Moon,
    Mercury,
    Venus,
    Mars,
    Jupiter,
    Saturn,
    Uranus,
    Neptune,
}

impl SolarSystemTarget {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Generic => "Generic",
            Self::Sun => "Sun",
            Self::Moon => "Moon",
            Self::Mercury => "Mercury",
            Self::Venus => "Venus",
            Self::Mars => "Mars",
            Self::Jupiter => "Jupiter",
            Self::Saturn => "Saturn",
            Self::Uranus => "Uranus",
            Self::Neptune => "Neptune",
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PlanetaryCapturePlan {
    pub conservative_duration_seconds: f64,
    pub recommended_frames: u64,
    pub estimated_bytes: u64,
    pub estimated_write_megabytes_per_second: f64,
    pub estimated_size_gigabytes: f64,
}

pub fn plan_planetary_capture(
    target: SolarSystemTarget,
    frames_per_second: f64,
    bytes_per_frame: u64,
    requested_duration_seconds: f64,
) -> Result<PlanetaryCapturePlan, String> {
    if !frames_per_second.is_finite()
        || frames_per_second <= 0.0
        || bytes_per_frame == 0
        || !requested_duration_seconds.is_finite()
        || requested_duration_seconds < 0.0
    {
        return Err("invalid planetary capture planning inputs".to_owned());
    }
    let conservative_duration = match target {
        SolarSystemTarget::Jupiter => 120.0,
        SolarSystemTarget::Mars => 180.0,
        SolarSystemTarget::Saturn | SolarSystemTarget::Mercury | SolarSystemTarget::Venus => 240.0,
        SolarSystemTarget::Sun | SolarSystemTarget::Moon => 300.0,
        SolarSystemTarget::Uranus | SolarSystemTarget::Neptune => 600.0,
        SolarSystemTarget::Generic => 180.0,
    };
    let duration = if requested_duration_seconds > 0.0 {
        requested_duration_seconds.min(conservative_duration)
    } else {
        conservative_duration
    };
    let frames = (duration * frames_per_second).floor().max(1.0) as u64;
    let recommended_frames = frames.min(u64::MAX / bytes_per_frame);
    let bytes = recommended_frames.saturating_mul(bytes_per_frame);
    Ok(PlanetaryCapturePlan {
        conservative_duration_seconds: conservative_duration,
        recommended_frames,
        estimated_bytes: bytes,
        estimated_write_megabytes_per_second: frames_per_second * bytes_per_frame as f64 / 1e6,
        estimated_size_gigabytes: bytes as f64 / 1e9,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureLinkLimit {
    #[default]
    None,
    ExposureCadence,
    StorageThroughput,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CaptureLinkAssessment {
    pub requested_frames_per_second: f64,
    pub requested_megabytes_per_second: f64,
    pub exposure_duty_percent: f64,
    pub exposure_limited_frames_per_second: f64,
    pub storage_limited_frames_per_second: f64,
    pub sustainable_frames_per_second: f64,
    pub storage_headroom_percent: f64,
    pub limiting_factor: CaptureLinkLimit,
    pub storage_measured: bool,
    pub safe: bool,
}

pub fn assess_capture_link(
    frames_per_second: f64,
    bytes_per_frame: u64,
    exposure_microseconds: f64,
    safe_storage_megabytes_per_second: f64,
) -> Result<CaptureLinkAssessment, String> {
    if !frames_per_second.is_finite()
        || frames_per_second <= 0.0
        || bytes_per_frame == 0
        || !exposure_microseconds.is_finite()
        || exposure_microseconds <= 0.0
        || !safe_storage_megabytes_per_second.is_finite()
        || safe_storage_megabytes_per_second < 0.0
    {
        return Err("invalid capture link assessment inputs".to_owned());
    }
    let requested_megabytes = frames_per_second * bytes_per_frame as f64 / 1e6;
    let exposure_limited = 1e6 / exposure_microseconds;
    let storage_measured = safe_storage_megabytes_per_second > 0.0;
    let storage_limited = if storage_measured {
        safe_storage_megabytes_per_second * 1e6 / bytes_per_frame as f64
    } else {
        f64::INFINITY
    };
    let exposure_safe = frames_per_second <= exposure_limited * 1.001;
    let storage_safe = !storage_measured || frames_per_second <= storage_limited * 1.001;
    let limiting_factor =
        if !exposure_safe && (!storage_measured || exposure_limited <= storage_limited) {
            CaptureLinkLimit::ExposureCadence
        } else if !storage_safe {
            CaptureLinkLimit::StorageThroughput
        } else {
            CaptureLinkLimit::None
        };
    Ok(CaptureLinkAssessment {
        requested_frames_per_second: frames_per_second,
        requested_megabytes_per_second: requested_megabytes,
        exposure_duty_percent: exposure_microseconds * frames_per_second / 100.0,
        exposure_limited_frames_per_second: exposure_limited,
        storage_limited_frames_per_second: storage_limited,
        sustainable_frames_per_second: exposure_limited.min(storage_limited),
        storage_headroom_percent: if storage_measured {
            (safe_storage_megabytes_per_second - requested_megabytes)
                / safe_storage_megabytes_per_second
                * 100.0
        } else {
            0.0
        },
        limiting_factor,
        storage_measured,
        safe: exposure_safe && storage_safe,
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DerotationPlan {
    pub estimated_rotation_degrees_per_minute: f64,
    pub maximum_segment_seconds: f64,
    pub planned_rotation_degrees: f64,
    pub recommended_segments: u32,
}

pub fn plan_planetary_derotation(
    target: SolarSystemTarget,
    total_duration_seconds: f64,
    maximum_rotation_per_segment_degrees: f64,
) -> Result<DerotationPlan, String> {
    if !total_duration_seconds.is_finite()
        || total_duration_seconds <= 0.0
        || !maximum_rotation_per_segment_degrees.is_finite()
        || !(0.0..=30.0).contains(&maximum_rotation_per_segment_degrees)
        || maximum_rotation_per_segment_degrees <= 0.0
    {
        return Err("invalid derotation planning inputs".to_owned());
    }
    let period_minutes = match target {
        SolarSystemTarget::Sun => 25.38 * 24.0 * 60.0,
        SolarSystemTarget::Moon => 27.32 * 24.0 * 60.0,
        SolarSystemTarget::Mercury => 58.646 * 24.0 * 60.0,
        SolarSystemTarget::Venus => 243.0 * 24.0 * 60.0,
        SolarSystemTarget::Mars => 24.6229 * 60.0,
        SolarSystemTarget::Jupiter => 9.925 * 60.0,
        SolarSystemTarget::Saturn => 10.7 * 60.0,
        SolarSystemTarget::Uranus => 17.24 * 60.0,
        SolarSystemTarget::Neptune => 16.11 * 60.0,
        SolarSystemTarget::Generic => {
            return Ok(DerotationPlan {
                maximum_segment_seconds: total_duration_seconds,
                recommended_segments: 1,
                ..Default::default()
            });
        }
    };
    let rate = 360.0 / period_minutes;
    let maximum_segment_seconds = maximum_rotation_per_segment_degrees / rate * 60.0;
    Ok(DerotationPlan {
        estimated_rotation_degrees_per_minute: rate,
        maximum_segment_seconds,
        planned_rotation_degrees: rate * total_duration_seconds / 60.0,
        recommended_segments: (total_duration_seconds / maximum_segment_seconds)
            .ceil()
            .max(1.0) as u32,
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RecommendedRoi {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub margin_pixels: f64,
    pub valid: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn recommend_tracking_roi(
    sensor_width: u32,
    sensor_height: u32,
    centroid_x: f64,
    centroid_y: f64,
    target_diameter_pixels: f64,
    margin_factor: f64,
    alignment: u32,
    minimum_size: u32,
) -> RecommendedRoi {
    if sensor_width == 0
        || sensor_height == 0
        || !centroid_x.is_finite()
        || !centroid_y.is_finite()
        || !target_diameter_pixels.is_finite()
        || target_diameter_pixels <= 0.0
        || !margin_factor.is_finite()
        || margin_factor < 1.0
        || alignment == 0
        || minimum_size == 0
    {
        return RecommendedRoi::default();
    }
    let align_up = |value: f64| {
        let integral = value.ceil() as u64;
        (((integral + u64::from(alignment) - 1) / u64::from(alignment)) * u64::from(alignment))
            as u32
    };
    let fit_size = |requested: u32, available: u32| {
        let floor_aligned = available - available % alignment;
        let desired = requested.max(minimum_size);
        available.min(desired.min(if floor_aligned == 0 {
            available
        } else {
            floor_aligned
        }))
    };
    let requested = align_up(target_diameter_pixels * margin_factor);
    let width = fit_size(requested, sensor_width);
    let height = fit_size(requested, sensor_height);
    let align_coordinate = |value: f64, maximum: u32| {
        let clamped = value.floor().clamp(0.0, maximum as f64) as u32;
        maximum.min(clamped - clamped % alignment)
    };
    let x = align_coordinate(
        centroid_x - width as f64 * 0.5,
        sensor_width.saturating_sub(width),
    );
    let y = align_coordinate(
        centroid_y - height as f64 * 0.5,
        sensor_height.saturating_sub(height),
    );
    RecommendedRoi {
        x,
        y,
        width,
        height,
        margin_pixels: (width.min(height) as f64 - target_diameter_pixels).max(0.0) * 0.5,
        valid: width as f64 >= target_diameter_pixels && height as f64 >= target_diameter_pixels,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TargetDriftSnapshot {
    pub valid: bool,
    pub sample_count: u32,
    pub velocity_x_pixels_per_second: f64,
    pub velocity_y_pixels_per_second: f64,
    pub speed_pixels_per_second: f64,
    pub seconds_until_edge: f64,
}

#[derive(Debug, Clone, Copy)]
struct DriftSample {
    seconds: f64,
    x: f64,
    y: f64,
}

#[derive(Default)]
pub struct TargetDriftTracker {
    samples: VecDeque<DriftSample>,
    snapshot: TargetDriftSnapshot,
}

impl TargetDriftTracker {
    pub fn reset(&mut self) {
        self.samples.clear();
        self.snapshot = TargetDriftSnapshot::default();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        elapsed_seconds: f64,
        centroid_x: f64,
        centroid_y: f64,
        frame_width: u32,
        frame_height: u32,
        target_radius_pixels: f64,
        safety_margin_pixels: f64,
    ) -> TargetDriftSnapshot {
        if !elapsed_seconds.is_finite()
            || !centroid_x.is_finite()
            || !centroid_y.is_finite()
            || !target_radius_pixels.is_finite()
            || !safety_margin_pixels.is_finite()
            || frame_width == 0
            || frame_height == 0
            || target_radius_pixels < 0.0
            || safety_margin_pixels < 0.0
        {
            return self.snapshot;
        }
        if self
            .samples
            .back()
            .is_some_and(|sample| elapsed_seconds <= sample.seconds)
        {
            return self.snapshot;
        }
        self.samples.push_back(DriftSample {
            seconds: elapsed_seconds,
            x: centroid_x,
            y: centroid_y,
        });
        while self.samples.len() > 120
            || self
                .samples
                .front()
                .is_some_and(|first| elapsed_seconds - first.seconds > 30.0)
        {
            self.samples.pop_front();
        }
        self.snapshot = TargetDriftSnapshot {
            sample_count: self.samples.len() as u32,
            ..Default::default()
        };
        if self.samples.len() < 4
            || self.samples.back().is_none_or(|last| {
                self.samples
                    .front()
                    .is_none_or(|first| last.seconds - first.seconds < 0.5)
            })
        {
            return self.snapshot;
        }
        let count = self.samples.len() as f64;
        let mean_time = self
            .samples
            .iter()
            .map(|sample| sample.seconds)
            .sum::<f64>()
            / count;
        let mean_x = self.samples.iter().map(|sample| sample.x).sum::<f64>() / count;
        let mean_y = self.samples.iter().map(|sample| sample.y).sum::<f64>() / count;
        let mut time_variance = 0.0;
        let mut covariance_x = 0.0;
        let mut covariance_y = 0.0;
        for sample in &self.samples {
            let delta = sample.seconds - mean_time;
            time_variance += delta * delta;
            covariance_x += delta * (sample.x - mean_x);
            covariance_y += delta * (sample.y - mean_y);
        }
        if time_variance <= 1e-9 {
            return self.snapshot;
        }
        let velocity_x = covariance_x / time_variance;
        let velocity_y = covariance_y / time_variance;
        let latest = *self.samples.back().expect("sample count checked");
        let inset = target_radius_pixels + safety_margin_pixels;
        let mut seconds_until_edge = f64::INFINITY;
        let update_eta = |distance: f64, velocity: f64, eta: &mut f64| {
            if velocity > 1e-6 {
                *eta = eta.min((distance / velocity).max(0.0));
            }
        };
        update_eta(
            f64::from(frame_width) - inset - latest.x,
            velocity_x,
            &mut seconds_until_edge,
        );
        update_eta(latest.x - inset, -velocity_x, &mut seconds_until_edge);
        update_eta(
            f64::from(frame_height) - inset - latest.y,
            velocity_y,
            &mut seconds_until_edge,
        );
        update_eta(latest.y - inset, -velocity_y, &mut seconds_until_edge);
        self.snapshot = TargetDriftSnapshot {
            valid: true,
            sample_count: self.samples.len() as u32,
            velocity_x_pixels_per_second: velocity_x,
            velocity_y_pixels_per_second: velocity_y,
            speed_pixels_per_second: velocity_x.hypot(velocity_y),
            seconds_until_edge,
        };
        self.snapshot
    }

    pub const fn snapshot(&self) -> TargetDriftSnapshot {
        self.snapshot
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlatExposureState {
    Ready,
    TooDark,
    TooBright,
    Saturated,
}

#[derive(Debug, Clone, Copy)]
pub struct FlatExposureAdvice {
    pub state: FlatExposureState,
    pub measured_level_percent: f64,
    pub target_level_percent: f64,
    pub recommended_exposure_microseconds: f64,
    pub exposure_scale: f64,
}

#[allow(clippy::too_many_arguments)]
pub fn advise_flat_exposure(
    measured_mean_luma: f64,
    saturated_fraction: f64,
    current_exposure_microseconds: f64,
    target_level_percent: f64,
    tolerance_percent: f64,
    minimum_exposure_microseconds: f64,
    maximum_exposure_microseconds: f64,
) -> Result<FlatExposureAdvice, String> {
    if !measured_mean_luma.is_finite()
        || !(0.0..=255.0).contains(&measured_mean_luma)
        || !saturated_fraction.is_finite()
        || !(0.0..=1.0).contains(&saturated_fraction)
        || !current_exposure_microseconds.is_finite()
        || current_exposure_microseconds <= 0.0
        || !target_level_percent.is_finite()
        || !(0.0..100.0).contains(&target_level_percent)
        || !tolerance_percent.is_finite()
        || tolerance_percent < 0.0
        || minimum_exposure_microseconds <= 0.0
        || maximum_exposure_microseconds < minimum_exposure_microseconds
    {
        return Err("invalid flat exposure inputs".to_owned());
    }
    let measured_percent = measured_mean_luma / 255.0 * 100.0;
    let scale = (target_level_percent / measured_percent.max(0.1)).clamp(0.1, 10.0);
    let state = if saturated_fraction > 0.001 || measured_percent >= 95.0 {
        FlatExposureState::Saturated
    } else if measured_percent < target_level_percent - tolerance_percent {
        FlatExposureState::TooDark
    } else if measured_percent > target_level_percent + tolerance_percent {
        FlatExposureState::TooBright
    } else {
        FlatExposureState::Ready
    };
    Ok(FlatExposureAdvice {
        state,
        measured_level_percent: measured_percent,
        target_level_percent,
        recommended_exposure_microseconds: (current_exposure_microseconds * scale)
            .clamp(minimum_exposure_microseconds, maximum_exposure_microseconds),
        exposure_scale: scale,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeing_trigger_requires_consecutive_samples_and_cooldown() {
        let mut controller = SeeingTriggerController::default();
        controller
            .configure(SeeingTriggerSettings {
                quality_threshold: 50.0,
                consecutive_samples: 3,
                maximum_captures: 2,
                cooldown: Duration::from_secs(1),
            })
            .unwrap();
        let now = Instant::now();
        controller.arm(now);
        assert_eq!(
            controller.sample(60.0, true, now),
            SeeingTriggerDecision::None
        );
        assert_eq!(
            controller.sample(55.0, true, now),
            SeeingTriggerDecision::None
        );
        assert_eq!(
            controller.sample(70.0, true, now),
            SeeingTriggerDecision::StartCapture
        );
        assert!(!controller.capture_finished(now));
        assert_eq!(
            controller.sample(70.0, true, now),
            SeeingTriggerDecision::None
        );
        assert_eq!(
            controller.sample(70.0, true, now + Duration::from_secs(1)),
            SeeingTriggerDecision::None
        );
        let ready = now + Duration::from_secs(1);
        for _ in 0..3 {
            controller.sample(70.0, true, ready);
        }
        assert_eq!(controller.snapshot(ready).captures_started, 2);
    }

    #[test]
    fn sampling_tracking_roi_and_capture_link_are_bounded() {
        let sampling = calculate_sampling(2.9, 2_000.0, 200.0, 550.0).unwrap();
        assert!((sampling.image_scale_arcseconds_per_pixel - 0.299_084).abs() < 1e-5);
        assert!(sampling.nyquist_focal_length_millimeters > 1_700.0);

        let roi = recommend_tracking_roi(1920, 1080, 960.0, 540.0, 120.0, 1.8, 8, 64);
        assert!(roi.valid);
        assert_eq!(roi.x % 8, 0);
        assert_eq!(roi.y % 8, 0);

        let link = assess_capture_link(120.0, 1920 * 1080, 10_000.0, 1_000.0).unwrap();
        assert!(!link.safe);
        assert_eq!(link.limiting_factor, CaptureLinkLimit::ExposureCadence);
    }

    #[test]
    fn quality_summary_and_flat_exposure_match_original_rules() {
        let summary = summarize_capture_quality(&[10.0, 20.0, 30.0, 40.0], &[0.1, 0.2, 0.3, 0.4]);
        assert_eq!(summary.sample_count, 4);
        assert!((summary.median - 25.0).abs() < 1e-9);
        assert!((summary.average_saturated_fraction - 0.25).abs() < 1e-9);

        let advice = advise_flat_exposure(64.0, 0.0, 10_000.0, 50.0, 5.0, 1.0, 1e8).unwrap();
        assert_eq!(advice.state, FlatExposureState::TooDark);
        assert!((advice.recommended_exposure_microseconds - 19_921.875).abs() < 1e-3);
    }
}
