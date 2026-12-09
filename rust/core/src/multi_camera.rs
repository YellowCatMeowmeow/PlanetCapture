use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct CameraTimingSeries {
    pub started_utc: SystemTime,
    pub frame_times: Vec<SystemTime>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MultiCameraSyncSummary {
    pub camera_count: usize,
    pub compared_frames: usize,
    pub maximum_start_skew: Duration,
    pub maximum_frame_skew: Duration,
    pub mean_frame_skew: Duration,
    pub within_tolerance: bool,
}

pub fn analyze_multi_camera_timing(
    cameras: &BTreeMap<String, CameraTimingSeries>,
    tolerance: Duration,
) -> MultiCameraSyncSummary {
    let mut result = MultiCameraSyncSummary {
        camera_count: cameras.len(),
        ..Default::default()
    };
    if cameras.is_empty() {
        return result;
    }
    result.maximum_start_skew = span(cameras.values().map(|series| series.started_utc));
    let common_frames = cameras
        .values()
        .map(|series| series.frame_times.len())
        .min()
        .unwrap_or(0);
    let mut total_skew = 0_u128;
    for index in 0..common_frames {
        let skew = span(cameras.values().map(|series| series.frame_times[index]));
        result.maximum_frame_skew = result.maximum_frame_skew.max(skew);
        total_skew += skew.as_nanos();
    }
    result.compared_frames = common_frames;
    if common_frames > 0 {
        result.mean_frame_skew = Duration::from_nanos((total_skew / common_frames as u128) as u64);
    }
    result.within_tolerance = cameras.len() >= 2
        && common_frames > 0
        && result.maximum_start_skew <= tolerance
        && result.maximum_frame_skew <= tolerance;
    result
}

fn span(mut times: impl Iterator<Item = SystemTime>) -> Duration {
    let Some(first) = times.next() else {
        return Duration::ZERO;
    };
    let mut minimum = timestamp_ns(first);
    let mut maximum = minimum;
    for time in times {
        let value = timestamp_ns(time);
        minimum = minimum.min(value);
        maximum = maximum.max(value);
    }
    let difference = maximum.saturating_sub(minimum);
    let nanoseconds = u64::try_from(difference).unwrap_or(u64::MAX);
    Duration::from_nanos(nanoseconds)
}

fn timestamp_ns(time: SystemTime) -> i128 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(error) => -(error.duration().as_nanos() as i128),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_start_and_frame_skew() {
        let base = UNIX_EPOCH + Duration::from_secs(100);
        let cameras = BTreeMap::from([
            (
                "main".to_owned(),
                CameraTimingSeries {
                    started_utc: base,
                    frame_times: vec![
                        base + Duration::from_millis(10),
                        base + Duration::from_millis(20),
                    ],
                },
            ),
            (
                "guide".to_owned(),
                CameraTimingSeries {
                    started_utc: base + Duration::from_millis(2),
                    frame_times: vec![
                        base + Duration::from_millis(12),
                        base + Duration::from_millis(22),
                    ],
                },
            ),
        ]);
        let summary = analyze_multi_camera_timing(&cameras, Duration::from_millis(3));
        assert_eq!(summary.camera_count, 2);
        assert_eq!(summary.compared_frames, 2);
        assert_eq!(summary.maximum_start_skew, Duration::from_millis(2));
        assert_eq!(summary.maximum_frame_skew, Duration::from_millis(2));
        assert_eq!(summary.mean_frame_skew, Duration::from_millis(2));
        assert!(summary.within_tolerance);
    }
}
