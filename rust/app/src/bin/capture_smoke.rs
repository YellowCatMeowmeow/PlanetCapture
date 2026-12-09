use planetcapture_core::{
    CaptureEngine, CaptureLimits, RecordingStopReason, SerMetadata, SimulatorSettings,
    recording_start_time_ticks,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn main() -> Result<(), String> {
    let output = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| "usage: capture-smoke <output.ser|output.fits|output.avi>".to_owned())?;
    let frame_limit = std::env::args()
        .nth(2)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(12);
    let mut engine = CaptureEngine::start(SimulatorSettings {
        width: 640,
        height: 480,
        frames_per_second: 100.0,
    })?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while engine.latest_frame().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    if engine.latest_frame().is_none() {
        return Err("simulator did not produce a first frame".to_owned());
    }
    let (start_time_local, start_time_utc) = recording_start_time_ticks();
    engine.start_recording_with_limits(
        &output,
        SerMetadata {
            observer: "PlanetCapture Rust smoke".to_owned(),
            instrument: "Built-in simulator".to_owned(),
            telescope: String::new(),
            camera: "Built-in simulator".to_owned(),
            target: "Jupiter".to_owned(),
            filter: "L".to_owned(),
            session_note: "automated capture smoke test".to_owned(),
            exposure_microseconds: 10_000,
            gain: 0,
            binning: 1,
            start_time_local,
            start_time_utc,
        },
        CaptureLimits {
            maximum_frames: Some(frame_limit),
            ..Default::default()
        },
    )?;

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(result) = engine.poll_recording_completion() {
            let summary = result?;
            let reason = match summary.stop_reason {
                RecordingStopReason::FrameLimit => "frame-limit",
                RecordingStopReason::DurationLimit => "duration-limit",
                RecordingStopReason::ByteLimit => "byte-limit",
                RecordingStopReason::Manual => "manual",
                RecordingStopReason::InputClosed => "input-closed",
            };
            println!(
                "{}\tframes={}\tdropped={}\treason={}",
                summary.path.display(),
                summary.frames_written,
                summary.frames_dropped,
                reason
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("capture did not finish before timeout".to_owned())
}
