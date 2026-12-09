use std::collections::BTreeMap;
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum SafetyLevel {
    #[default]
    Unknown,
    Safe,
    Warning,
    Unsafe,
    Emergency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetyAction {
    StopRecording,
    StopGuiding,
    ParkMount,
    CloseCover,
    PowerOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeridianFlipMismatch {
    None,
    PastMeridianUnflipped,
    BeforeMeridianAlreadyFlipped,
    Unavailable,
}

#[derive(Debug, Clone)]
pub struct SafetyObservation {
    pub source: String,
    pub level: SafetyLevel,
    pub reason: String,
    pub observed_at: SystemTime,
}

impl SafetyObservation {
    pub fn new(source: impl Into<String>, level: SafetyLevel, reason: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            level,
            reason: reason.into(),
            observed_at: SystemTime::now(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SafetySnapshot {
    pub level: SafetyLevel,
    pub latched: bool,
    pub reason: String,
    pub required_actions: Vec<SafetyAction>,
}

#[derive(Debug, Clone)]
pub struct SafetyInterlock {
    observations: BTreeMap<String, SafetyObservation>,
    latched_level: SafetyLevel,
    latched_reason: String,
    shutdown_order: Vec<SafetyAction>,
}

impl Default for SafetyInterlock {
    fn default() -> Self {
        Self {
            observations: BTreeMap::new(),
            latched_level: SafetyLevel::Unknown,
            latched_reason: String::new(),
            shutdown_order: vec![
                SafetyAction::StopRecording,
                SafetyAction::StopGuiding,
                SafetyAction::ParkMount,
                SafetyAction::CloseCover,
                SafetyAction::PowerOff,
            ],
        }
    }
}

impl SafetyInterlock {
    pub fn observe(&mut self, observation: SafetyObservation) -> Result<(), String> {
        if observation.source.is_empty() {
            return Err("Safety observation source is empty".to_owned());
        }
        let level = observation.level;
        let reason = observation.reason.clone();
        self.observations
            .insert(observation.source.clone(), observation);
        if level >= SafetyLevel::Unsafe && level > self.latched_level {
            self.latched_level = level;
            self.latched_reason = reason;
        } else if level >= SafetyLevel::Unsafe && self.latched_reason.is_empty() {
            self.latched_reason = reason;
        }
        Ok(())
    }

    pub fn snapshot(&self) -> SafetySnapshot {
        let mut result = SafetySnapshot {
            level: self.latched_level,
            reason: String::new(),
            ..Default::default()
        };
        for observation in self.observations.values() {
            result.level = result.level.max(observation.level);
            if result.reason.is_empty() && observation.level == result.level {
                result.reason.clone_from(&observation.reason);
            }
        }
        if !self.latched_reason.is_empty() {
            result.reason.clone_from(&self.latched_reason);
        }
        result.latched = self.latched_level >= SafetyLevel::Unsafe;
        if result.level >= SafetyLevel::Unsafe {
            result.required_actions.clone_from(&self.shutdown_order);
        }
        result
    }

    pub fn acknowledge_and_reset(&mut self) -> bool {
        let all_safe = self
            .observations
            .values()
            .all(|observation| observation.level == SafetyLevel::Safe);
        if !all_safe {
            return false;
        }
        self.latched_level = if self.observations.is_empty() {
            SafetyLevel::Unknown
        } else {
            SafetyLevel::Safe
        };
        self.latched_reason.clear();
        true
    }

    pub fn set_shutdown_order(&mut self, actions: Vec<SafetyAction>) -> Result<(), String> {
        if actions.is_empty() {
            return Err("Safety shutdown order is empty".to_owned());
        }
        self.shutdown_order = actions;
        Ok(())
    }

    pub fn shutdown_order(&self) -> &[SafetyAction] {
        &self.shutdown_order
    }
}

pub fn evaluate_meridian_flip_mismatch(
    right_ascension_hours: f64,
    local_sidereal_hours: f64,
    ascom_side_of_pier: i32,
    transit_dead_band_hours: f64,
) -> MeridianFlipMismatch {
    if !right_ascension_hours.is_finite()
        || !local_sidereal_hours.is_finite()
        || !transit_dead_band_hours.is_finite()
        || !(0.0..24.0).contains(&right_ascension_hours)
        || !(0.0..24.0).contains(&local_sidereal_hours)
        || !(0.0..12.0).contains(&transit_dead_band_hours)
        || !matches!(ascom_side_of_pier, 0 | 1)
    {
        return MeridianFlipMismatch::Unavailable;
    }
    let hour_angle = wrap_to_signed_hours(local_sidereal_hours - right_ascension_hours);
    if hour_angle > transit_dead_band_hours && ascom_side_of_pier == 1 {
        MeridianFlipMismatch::PastMeridianUnflipped
    } else if hour_angle < -transit_dead_band_hours && ascom_side_of_pier == 0 {
        MeridianFlipMismatch::BeforeMeridianAlreadyFlipped
    } else {
        MeridianFlipMismatch::None
    }
}

fn wrap_to_signed_hours(value: f64) -> f64 {
    (value + 12.0).rem_euclid(24.0) - 12.0
}

#[cfg(test)]
mod tests {
    use super::{
        MeridianFlipMismatch, SafetyAction, SafetyInterlock, SafetyLevel, SafetyObservation,
        evaluate_meridian_flip_mismatch,
    };

    #[test]
    fn evaluates_meridian_pointing_states() {
        assert_eq!(
            evaluate_meridian_flip_mismatch(12.5, 12.0, 1, 0.1),
            MeridianFlipMismatch::None
        );
        assert_eq!(
            evaluate_meridian_flip_mismatch(11.5, 12.0, 0, 0.1),
            MeridianFlipMismatch::None
        );
        assert_eq!(
            evaluate_meridian_flip_mismatch(11.5, 12.0, 1, 0.1),
            MeridianFlipMismatch::PastMeridianUnflipped
        );
        assert_eq!(
            evaluate_meridian_flip_mismatch(12.5, 12.0, 0, 0.1),
            MeridianFlipMismatch::BeforeMeridianAlreadyFlipped
        );
        assert_eq!(
            evaluate_meridian_flip_mismatch(23.9, 0.2, 1, 0.1),
            MeridianFlipMismatch::PastMeridianUnflipped
        );
        assert_eq!(
            evaluate_meridian_flip_mismatch(12.0, 12.02, 0, 0.1),
            MeridianFlipMismatch::None
        );
        assert_eq!(
            evaluate_meridian_flip_mismatch(12.0, 12.0, -1, 0.1),
            MeridianFlipMismatch::Unavailable
        );
    }

    #[test]
    fn latches_emergency_until_acknowledged_with_safe_inputs() {
        let mut interlock = SafetyInterlock::default();
        interlock
            .observe(SafetyObservation::new("weather", SafetyLevel::Safe, "dry"))
            .unwrap();
        assert_eq!(interlock.snapshot().level, SafetyLevel::Safe);
        interlock
            .observe(SafetyObservation::new(
                "rain",
                SafetyLevel::Emergency,
                "rain detected",
            ))
            .unwrap();
        let emergency = interlock.snapshot();
        assert!(emergency.latched);
        assert_eq!(emergency.level, SafetyLevel::Emergency);
        assert_eq!(
            emergency.required_actions,
            vec![
                SafetyAction::StopRecording,
                SafetyAction::StopGuiding,
                SafetyAction::ParkMount,
                SafetyAction::CloseCover,
                SafetyAction::PowerOff,
            ]
        );
        interlock
            .observe(SafetyObservation::new(
                "rain",
                SafetyLevel::Safe,
                "dry again",
            ))
            .unwrap();
        assert!(interlock.snapshot().latched);
        assert!(interlock.acknowledge_and_reset());
        assert!(!interlock.snapshot().latched);
    }
}
