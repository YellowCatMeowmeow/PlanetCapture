use std::f64::consts::PI;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GuideDirection {
    North,
    #[default]
    South,
    East,
    West,
}

impl GuideDirection {
    pub const fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::South => Self::North,
            Self::East => Self::West,
            Self::West => Self::East,
        }
    }

    pub const fn as_ascom_code(self) -> i32 {
        match self {
            Self::North => 0,
            Self::South => 1,
            Self::East => 2,
            Self::West => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GuideDriftPattern {
    Circle,
    Horizontal,
    Vertical,
    #[default]
    Diamond,
}

#[derive(Debug, Clone)]
pub struct GuideDriftPath {
    pattern: GuideDriftPattern,
    radius: f64,
    speed: f64,
    distance: f64,
    last_sample: Option<Instant>,
}

impl Default for GuideDriftPath {
    fn default() -> Self {
        Self {
            pattern: GuideDriftPattern::Circle,
            radius: 0.0,
            speed: 0.0,
            distance: 0.0,
            last_sample: None,
        }
    }
}

impl GuideDriftPath {
    pub fn start(
        &mut self,
        pattern: GuideDriftPattern,
        radius: f64,
        pixels_per_second: f64,
        horizontal_room: f64,
        vertical_room: f64,
    ) {
        self.pattern = pattern;
        self.radius = radius.max(0.0);
        if pattern != GuideDriftPattern::Vertical {
            self.radius = self.radius.min(horizontal_room.max(0.0));
        }
        if pattern != GuideDriftPattern::Horizontal {
            self.radius = self.radius.min(vertical_room.max(0.0));
        }
        self.speed = pixels_per_second.max(0.0);
        self.distance = 0.0;
        self.pause();
    }

    pub fn pause(&mut self) {
        self.last_sample = None;
    }

    pub fn advance(&mut self, sample_time: Instant, maximum_gap_seconds: f64) {
        if let Some(previous) = self.last_sample
            && sample_time > previous
        {
            let elapsed = sample_time.duration_since(previous).as_secs_f64();
            if elapsed <= maximum_gap_seconds && self.radius > 0.0 {
                self.distance += elapsed * self.speed;
                let lap = self.period_seconds() * self.speed;
                if lap > 0.0 && self.distance >= self.radius + lap {
                    self.distance = self.radius + (self.distance - self.radius).rem_euclid(lap);
                }
            }
        }
        self.last_sample = Some(sample_time);
    }

    pub fn offset(&self) -> (f64, f64) {
        if self.radius <= 0.0 {
            return (0.0, 0.0);
        }
        if matches!(
            self.pattern,
            GuideDriftPattern::Horizontal | GuideDriftPattern::Vertical
        ) {
            let along = self.radius
                - ((self.distance + self.radius).rem_euclid(4.0 * self.radius) - 2.0 * self.radius)
                    .abs();
            return if self.pattern == GuideDriftPattern::Horizontal {
                (along, 0.0)
            } else {
                (0.0, along)
            };
        }
        if self.distance < self.radius {
            return (self.distance, 0.0);
        }
        let along = (self.distance - self.radius) / self.radius;
        if self.pattern == GuideDriftPattern::Circle {
            return (self.radius * along.cos(), self.radius * along.sin());
        }
        const VERTICES: [(f64, f64); 5] =
            [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0), (1.0, 0.0)];
        let edge = (along / 2.0_f64.sqrt()).rem_euclid(4.0);
        let index = edge.floor() as usize;
        let fraction = edge - index as f64;
        (
            self.radius * lerp(VERTICES[index].0, VERTICES[index + 1].0, fraction),
            self.radius * lerp(VERTICES[index].1, VERTICES[index + 1].1, fraction),
        )
    }

    pub const fn radius(&self) -> f64 {
        self.radius
    }

    pub fn period_seconds(&self) -> f64 {
        if self.speed <= 0.0 {
            return 0.0;
        }
        let length = match self.pattern {
            GuideDriftPattern::Circle => 2.0 * PI * self.radius,
            GuideDriftPattern::Diamond => 4.0 * self.radius * 2.0_f64.sqrt(),
            GuideDriftPattern::Horizontal | GuideDriftPattern::Vertical => 4.0 * self.radius,
        };
        length / self.speed
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GuidingSettings {
    pub right_ascension_aggressiveness: f64,
    pub declination_aggressiveness: f64,
    pub minimum_move_pixels: f64,
    pub milliseconds_per_pixel: f64,
    pub maximum_pulse_milliseconds: u32,
    pub stop_threshold_factor: f64,
    pub activation_samples: u32,
}

impl Default for GuidingSettings {
    fn default() -> Self {
        Self {
            right_ascension_aggressiveness: 0.7,
            declination_aggressiveness: 0.7,
            minimum_move_pixels: 0.5,
            milliseconds_per_pixel: 60.0,
            maximum_pulse_milliseconds: 1_000,
            stop_threshold_factor: 0.65,
            activation_samples: 2,
        }
    }
}

impl GuidingSettings {
    pub fn validate(self) -> Result<Self, GuidingControllerError> {
        if !self.right_ascension_aggressiveness.is_finite()
            || !self.declination_aggressiveness.is_finite()
            || !self.minimum_move_pixels.is_finite()
            || !self.milliseconds_per_pixel.is_finite()
            || !(0.0..=1.0).contains(&self.right_ascension_aggressiveness)
            || !(0.0..=1.0).contains(&self.declination_aggressiveness)
            || self.minimum_move_pixels < 0.0
            || self.milliseconds_per_pixel <= 0.0
            || self.maximum_pulse_milliseconds == 0
            || !(0.0..1.0).contains(&self.stop_threshold_factor)
            || self.activation_samples == 0
        {
            Err(GuidingControllerError(
                "invalid guiding controller settings".to_owned(),
            ))
        } else {
            Ok(self)
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GuideMeasurement {
    pub x: f64,
    pub y: f64,
    pub target_x: f64,
    pub target_y: f64,
    pub valid: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GuideAxisCorrection {
    pub error_pixels: f64,
    pub direction: GuideDirection,
    pub pulse_milliseconds: u32,
    pub correcting: bool,
    pub waiting_for_confirmation: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GuideCorrection {
    pub right_ascension: GuideAxisCorrection,
    pub declination: GuideAxisCorrection,
    pub valid: bool,
}

impl GuideCorrection {
    pub const fn needs_pulse(self) -> bool {
        self.right_ascension.pulse_milliseconds > 0 || self.declination.pulse_milliseconds > 0
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct AxisState {
    correcting: bool,
    outside_samples: u32,
}

#[derive(Debug, Clone, Default)]
pub struct GuidingController {
    settings: GuidingSettings,
    right_ascension_state: AxisState,
    declination_state: AxisState,
}

impl GuidingController {
    pub fn new(settings: GuidingSettings) -> Result<Self, GuidingControllerError> {
        Ok(Self {
            settings: settings.validate()?,
            right_ascension_state: AxisState::default(),
            declination_state: AxisState::default(),
        })
    }

    pub fn set_settings(
        &mut self,
        settings: GuidingSettings,
    ) -> Result<(), GuidingControllerError> {
        self.settings = settings.validate()?;
        Ok(())
    }

    pub const fn settings(&self) -> GuidingSettings {
        self.settings
    }

    pub fn reset(&mut self) {
        self.right_ascension_state = AxisState::default();
        self.declination_state = AxisState::default();
    }

    pub fn compute(&mut self, measurement: GuideMeasurement) -> GuideCorrection {
        if !measurement.valid
            || !measurement.x.is_finite()
            || !measurement.y.is_finite()
            || !measurement.target_x.is_finite()
            || !measurement.target_y.is_finite()
        {
            return GuideCorrection::default();
        }
        GuideCorrection {
            valid: true,
            right_ascension: correction_for(
                measurement.x - measurement.target_x,
                self.settings.right_ascension_aggressiveness,
                GuideDirection::West,
                GuideDirection::East,
                self.settings,
                &mut self.right_ascension_state,
            ),
            declination: correction_for(
                measurement.y - measurement.target_y,
                self.settings.declination_aggressiveness,
                GuideDirection::South,
                GuideDirection::North,
                self.settings,
                &mut self.declination_state,
            ),
        }
    }
}

pub fn project_guide_displacement(
    dx: f64,
    dy: f64,
    orientation_degrees: f64,
    mirror_east: bool,
) -> (f64, f64) {
    let angle = orientation_degrees * PI / 180.0;
    let east_sign = if mirror_east { -1.0 } else { 1.0 };
    let north_x = angle.sin();
    let north_y = -angle.cos();
    let east_x = angle.cos() * east_sign;
    let east_y = angle.sin() * east_sign;
    (-(dx * east_x + dy * east_y), -(dx * north_x + dy * north_y))
}

fn correction_for(
    error: f64,
    aggressiveness: f64,
    positive_direction: GuideDirection,
    negative_direction: GuideDirection,
    settings: GuidingSettings,
    state: &mut AxisState,
) -> GuideAxisCorrection {
    let mut result = GuideAxisCorrection {
        error_pixels: error,
        direction: if error > 0.0 {
            positive_direction
        } else {
            negative_direction
        },
        ..Default::default()
    };
    let magnitude = error.abs();
    let stop_threshold = settings.minimum_move_pixels * settings.stop_threshold_factor;
    if !state.correcting {
        if magnitude <= settings.minimum_move_pixels {
            state.outside_samples = 0;
            return result;
        }
        state.outside_samples = (state.outside_samples + 1).min(settings.activation_samples);
        if state.outside_samples < settings.activation_samples {
            result.waiting_for_confirmation = true;
            return result;
        }
        state.correcting = true;
    } else if magnitude <= stop_threshold {
        *state = AxisState::default();
        return result;
    }
    result.correcting = true;
    let effective_error = (magnitude - stop_threshold).max(0.0);
    let requested = effective_error * settings.milliseconds_per_pixel * aggressiveness;
    result.pulse_milliseconds = requested
        .round()
        .clamp(0.0, f64::from(settings.maximum_pulse_milliseconds))
        as u32;
    if effective_error > 0.0 && aggressiveness > 0.0 && result.pulse_milliseconds == 0 {
        result.pulse_milliseconds = 1;
    }
    result
}

fn lerp(left: f64, right: f64, factor: f64) -> f64 {
    left + (right - left) * factor
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("{0}")]
pub struct GuidingControllerError(pub String);

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        GuideDirection, GuideDriftPath, GuideDriftPattern, GuideMeasurement, GuidingController,
        GuidingSettings, project_guide_displacement,
    };

    #[test]
    fn confirms_then_applies_bounded_hysteresis_corrections() {
        let mut controller = GuidingController::new(GuidingSettings {
            right_ascension_aggressiveness: 0.5,
            declination_aggressiveness: 1.0,
            minimum_move_pixels: 0.5,
            milliseconds_per_pixel: 100.0,
            maximum_pulse_milliseconds: 300,
            ..Default::default()
        })
        .unwrap();
        let first = controller.compute(GuideMeasurement {
            x: 12.0,
            y: 7.0,
            target_x: 10.0,
            target_y: 10.0,
            valid: true,
        });
        assert!(first.right_ascension.waiting_for_confirmation);
        assert!(first.declination.waiting_for_confirmation);
        let second = controller.compute(GuideMeasurement {
            x: 12.0,
            y: 7.0,
            target_x: 10.0,
            target_y: 10.0,
            valid: true,
        });
        assert_eq!(second.right_ascension.direction, GuideDirection::West);
        assert_eq!(second.declination.direction, GuideDirection::North);
        assert_eq!(second.right_ascension.pulse_milliseconds, 84);
        assert_eq!(second.declination.pulse_milliseconds, 268);
        let hysteresis = controller.compute(GuideMeasurement {
            x: 10.4,
            y: 9.6,
            target_x: 10.0,
            target_y: 10.0,
            valid: true,
        });
        assert!(hysteresis.right_ascension.pulse_milliseconds > 0);
        assert!(hysteresis.declination.pulse_milliseconds > 0);
    }

    #[test]
    fn drift_path_starts_at_lock_and_stays_bounded() {
        let start = Instant::now();
        let mut path = GuideDriftPath::default();
        path.start(GuideDriftPattern::Horizontal, 4.0, 2.0, 10.0, 10.0);
        path.advance(start, 5.0);
        assert_eq!(path.offset(), (0.0, 0.0));
        path.advance(start + Duration::from_secs(1), 5.0);
        assert_eq!(path.offset(), (2.0, 0.0));
        let period = path.period_seconds();
        path.advance(start + Duration::from_secs_f64(2.0 + period), 5.0);
        let (x, y) = path.offset();
        assert!(x.hypot(y) <= 4.000_001);
    }

    #[test]
    fn projects_screen_motion_into_rotated_sky_axes() {
        let (east, north) = project_guide_displacement(1.0, 0.0, 90.0, false);
        assert!(east.abs() < 1e-12);
        assert!((north + 1.0).abs() < 1e-12);
    }
}
