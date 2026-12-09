use crate::camera::{CameraCapabilities, CameraSettings};

#[derive(Debug, Clone, Copy)]
pub struct AutoExposureSettings {
    pub target_luma: f64,
    pub tolerance: f64,
    pub saturation_limit: f64,
    pub maximum_scale_per_step: f64,
}

impl Default for AutoExposureSettings {
    fn default() -> Self {
        Self {
            target_luma: 140.0,
            tolerance: 0.05,
            saturation_limit: 0.01,
            maximum_scale_per_step: 2.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AutoExposureResult {
    pub requested: CameraSettings,
    pub changed: bool,
    pub saturation_protection: bool,
}

pub fn calculate_auto_exposure(
    current: &CameraSettings,
    capabilities: &CameraCapabilities,
    measured_mean_luma: f64,
    saturated_fraction: f64,
    settings: AutoExposureSettings,
) -> Result<AutoExposureResult, AutoExposureError> {
    if !measured_mean_luma.is_finite()
        || !saturated_fraction.is_finite()
        || !settings.target_luma.is_finite()
        || !settings.tolerance.is_finite()
        || !settings.saturation_limit.is_finite()
        || !settings.maximum_scale_per_step.is_finite()
        || measured_mean_luma < 0.0
        || saturated_fraction < 0.0
        || settings.target_luma <= 0.0
        || settings.target_luma > 255.0
        || !(0.0..=1.0).contains(&settings.tolerance)
        || !(0.0..=1.0).contains(&settings.saturation_limit)
        || settings.maximum_scale_per_step <= 1.0
    {
        return Err(AutoExposureError::InvalidInput);
    }

    let mut result = AutoExposureResult {
        requested: current.clone(),
        changed: false,
        saturation_protection: false,
    };
    let saturated = saturated_fraction > settings.saturation_limit;
    let denominator = measured_mean_luma.max(1.0);
    let mut scale = if saturated {
        0.5
    } else {
        settings.target_luma / denominator
    };
    scale = scale.clamp(
        1.0 / settings.maximum_scale_per_step,
        settings.maximum_scale_per_step,
    );
    let relative_error = (measured_mean_luma - settings.target_luma).abs() / settings.target_luma;
    if !saturated && relative_error <= settings.tolerance {
        return Ok(result);
    }

    let proposed_exposure = (current.exposure_microseconds as f64 * scale).round() as i64;
    result.requested.exposure_microseconds =
        capabilities.exposure_microseconds.clamp(proposed_exposure);
    result.changed = result.requested.exposure_microseconds != current.exposure_microseconds;
    result.saturation_protection = saturated;
    if !result.changed && !saturated {
        let normalized_error = (settings.target_luma - measured_mean_luma) / settings.target_luma;
        let gain_delta = (normalized_error
            * (capabilities.gain.maximum - capabilities.gain.minimum) as f64
            * 0.2)
            .round() as i64;
        result.requested.gain = capabilities
            .gain
            .clamp(current.gain.saturating_add(gain_delta));
        result.changed = result.requested.gain != current.gain;
    }
    Ok(result)
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AutoExposureError {
    #[error("invalid automatic exposure input")]
    InvalidInput,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::IntegerRange;

    #[test]
    fn brightens_dark_frames_with_a_bounded_step() {
        let current = CameraSettings {
            exposure_microseconds: 10_000,
            gain: 100,
            ..Default::default()
        };
        let capabilities = CameraCapabilities {
            exposure_microseconds: IntegerRange {
                minimum: 100,
                maximum: 100_000,
                step: 1,
                default_value: 10_000,
            },
            gain: IntegerRange {
                minimum: 0,
                maximum: 500,
                step: 1,
                default_value: 100,
            },
            ..Default::default()
        };
        let result =
            calculate_auto_exposure(&current, &capabilities, 70.0, 0.0, Default::default())
                .unwrap();
        assert!(result.changed);
        assert_eq!(result.requested.exposure_microseconds, 20_000);
    }

    #[test]
    fn protects_saturated_highlights() {
        let result = calculate_auto_exposure(
            &CameraSettings::default(),
            &CameraCapabilities::default(),
            150.0,
            0.1,
            Default::default(),
        )
        .unwrap();
        assert!(result.saturation_protection);
        assert_eq!(result.requested.exposure_microseconds, 5_000);
    }

    #[test]
    fn holds_within_the_tolerance_band() {
        let result = calculate_auto_exposure(
            &CameraSettings::default(),
            &CameraCapabilities::default(),
            138.0,
            0.0,
            Default::default(),
        )
        .unwrap();
        assert!(!result.changed);
    }
}
