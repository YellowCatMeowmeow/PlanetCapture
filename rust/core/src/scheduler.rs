use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, NaiveDateTime};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservationScheduleSettings {
    pub earliest_local: String,
    pub latest_local: String,
    pub minimum_target_altitude: f64,
    pub maximum_sun_altitude: f64,
    pub maximum_moon_altitude: f64,
    pub minimum_minutes_to_meridian_flip: f64,
    pub use_mount_altitude: bool,
    pub require_manual_confirmation: bool,
}

impl Default for ObservationScheduleSettings {
    fn default() -> Self {
        let now = Local::now();
        Self {
            earliest_local: now.format("%Y-%m-%d %H:%M:%S").to_string(),
            latest_local: (now + chrono::Duration::hours(12))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            minimum_target_altitude: 20.0,
            maximum_sun_altitude: -6.0,
            maximum_moon_altitude: 90.0,
            minimum_minutes_to_meridian_flip: 15.0,
            use_mount_altitude: true,
            require_manual_confirmation: true,
        }
    }
}

impl ObservationScheduleSettings {
    pub fn constraints(&self) -> Result<ObservationConstraints, String> {
        let earliest_utc = parse_local_time(&self.earliest_local)?;
        let latest_utc = parse_local_time(&self.latest_local)?;
        if latest_utc <= earliest_utc {
            return Err("最晚时间必须晚于最早时间".to_owned());
        }
        for (value, label, minimum, maximum) in [
            (self.minimum_target_altitude, "目标最低高度", -90.0, 90.0),
            (self.maximum_sun_altitude, "太阳最高高度", -90.0, 90.0),
            (self.maximum_moon_altitude, "月球最高高度", -90.0, 90.0),
            (
                self.minimum_minutes_to_meridian_flip,
                "子午线安全窗口",
                0.0,
                1_440.0,
            ),
        ] {
            if !value.is_finite() || !(minimum..=maximum).contains(&value) {
                return Err(format!("{label}超出支持范围"));
            }
        }
        Ok(ObservationConstraints {
            earliest_utc: Some(earliest_utc),
            latest_utc: Some(latest_utc),
            minimum_target_altitude: self.minimum_target_altitude,
            maximum_sun_altitude: self.maximum_sun_altitude,
            maximum_moon_altitude: self.maximum_moon_altitude,
            minimum_minutes_to_meridian_flip: self.minimum_minutes_to_meridian_flip,
            require_manual_confirmation: self.require_manual_confirmation,
        })
    }
}

fn parse_local_time(value: &str) -> Result<SystemTime, String> {
    let trimmed = value.trim();
    if let Ok(parsed) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(UNIX_EPOCH + Duration::from_millis(parsed.timestamp_millis().max(0) as u64));
    }
    let naive = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S")
        .map_err(|_| "时间格式应为 YYYY-MM-DD HH:MM:SS 或 RFC 3339".to_owned())?;
    let local = naive
        .and_local_timezone(Local)
        .single()
        .ok_or_else(|| "本地时间无法唯一转换".to_owned())?;
    Ok(UNIX_EPOCH + Duration::from_millis(local.timestamp_millis().max(0) as u64))
}

#[derive(Debug, Clone)]
pub struct ObservationConstraints {
    pub earliest_utc: Option<SystemTime>,
    pub latest_utc: Option<SystemTime>,
    pub minimum_target_altitude: f64,
    pub maximum_sun_altitude: f64,
    pub maximum_moon_altitude: f64,
    pub minimum_minutes_to_meridian_flip: f64,
    pub require_manual_confirmation: bool,
}

impl Default for ObservationConstraints {
    fn default() -> Self {
        Self {
            earliest_utc: None,
            latest_utc: None,
            minimum_target_altitude: -90.0,
            maximum_sun_altitude: 90.0,
            maximum_moon_altitude: 90.0,
            minimum_minutes_to_meridian_flip: 0.0,
            require_manual_confirmation: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ObservationSample {
    pub utc: SystemTime,
    pub target_altitude: f64,
    pub sun_altitude: f64,
    pub moon_altitude: f64,
    pub minutes_to_meridian_flip: f64,
    pub manually_confirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleDecision {
    Ready,
    Waiting,
    NeedsConfirmation,
    Blocked,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleEvaluation {
    pub decision: ScheduleDecision,
    pub reason: String,
}

pub fn evaluate_observation_window(
    constraints: &ObservationConstraints,
    sample: &ObservationSample,
) -> ScheduleEvaluation {
    if !sample.target_altitude.is_finite()
        || !sample.sun_altitude.is_finite()
        || !sample.moon_altitude.is_finite()
        || !sample.minutes_to_meridian_flip.is_finite()
    {
        return evaluation(ScheduleDecision::Blocked, "Scheduler input is not finite");
    }
    if constraints
        .latest_utc
        .is_some_and(|latest| sample.utc > latest)
    {
        return evaluation(ScheduleDecision::Expired, "Observation window has ended");
    }
    if constraints
        .earliest_utc
        .is_some_and(|earliest| sample.utc < earliest)
    {
        return evaluation(
            ScheduleDecision::Waiting,
            "Waiting for observation start time",
        );
    }
    if sample.target_altitude < constraints.minimum_target_altitude {
        return evaluation(
            ScheduleDecision::Waiting,
            "Target altitude is below the limit",
        );
    }
    if sample.sun_altitude > constraints.maximum_sun_altitude {
        return evaluation(ScheduleDecision::Waiting, "Sun altitude is above the limit");
    }
    if sample.moon_altitude > constraints.maximum_moon_altitude {
        return evaluation(
            ScheduleDecision::Waiting,
            "Moon altitude is above the limit",
        );
    }
    if sample.minutes_to_meridian_flip < constraints.minimum_minutes_to_meridian_flip {
        return evaluation(
            ScheduleDecision::Blocked,
            "Meridian flip safety window is too short",
        );
    }
    if constraints.require_manual_confirmation && !sample.manually_confirmed {
        return evaluation(
            ScheduleDecision::NeedsConfirmation,
            "Manual confirmation is required",
        );
    }
    evaluation(
        ScheduleDecision::Ready,
        "Observation constraints are satisfied",
    )
}

fn evaluation(decision: ScheduleDecision, reason: &str) -> ScheduleEvaluation {
    ScheduleEvaluation {
        decision,
        reason: reason.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::{
        ObservationConstraints, ObservationSample, ScheduleDecision, evaluate_observation_window,
    };

    #[test]
    fn evaluates_time_altitude_and_confirmation_constraints() {
        let now = UNIX_EPOCH + Duration::from_secs(1000);
        let constraints = ObservationConstraints {
            earliest_utc: Some(now),
            latest_utc: Some(now + Duration::from_secs(2 * 60 * 60)),
            minimum_target_altitude: 30.0,
            maximum_sun_altitude: -6.0,
            maximum_moon_altitude: 20.0,
            minimum_minutes_to_meridian_flip: 20.0,
            require_manual_confirmation: true,
        };
        let mut sample = ObservationSample {
            utc: now + Duration::from_secs(60 * 60),
            target_altitude: 45.0,
            sun_altitude: -12.0,
            moon_altitude: 10.0,
            minutes_to_meridian_flip: 60.0,
            manually_confirmed: false,
        };
        assert_eq!(
            evaluate_observation_window(&constraints, &sample).decision,
            ScheduleDecision::NeedsConfirmation
        );
        sample.manually_confirmed = true;
        assert_eq!(
            evaluate_observation_window(&constraints, &sample).decision,
            ScheduleDecision::Ready
        );
        sample.sun_altitude = 1.0;
        assert_eq!(
            evaluate_observation_window(&constraints, &sample).decision,
            ScheduleDecision::Waiting
        );
    }
}
