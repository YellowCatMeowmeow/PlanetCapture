use std::process::ExitCode;
use std::time::{Duration, Instant};

use planetcapture_core::{CameraDriver, FfmpegCameraDriver};

fn main() -> ExitCode {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if arguments.is_empty() || arguments[0] == "--help" || arguments[0] == "-h" {
        usage();
        return ExitCode::from(2);
    }
    if arguments[0] == "--uvc" {
        return probe_uvc(arguments.get(1).map(String::as_str));
    }
    probe_url(&arguments[0])
}

fn probe_uvc(selected_name: Option<&str>) -> ExitCode {
    let cameras = match FfmpegCameraDriver::available_uvc_cameras() {
        Ok(cameras) => cameras,
        Err(error) => {
            eprintln!("UVC enumeration failed: {error}");
            return ExitCode::FAILURE;
        }
    };
    if cameras.is_empty() {
        println!("No UVC/DirectShow video devices were found");
        return ExitCode::FAILURE;
    }
    for camera in &cameras {
        println!("{} · {}", camera.display_name, camera.id);
    }
    let selected = cameras
        .iter()
        .find(|camera| selected_name.is_none_or(|name| camera.display_name.contains(name)))
        .or_else(|| {
            (selected_name.is_none())
                .then_some(cameras.first())
                .flatten()
        });
    let Some(selected) = selected else {
        eprintln!("Requested UVC device was not found");
        return ExitCode::FAILURE;
    };
    probe_driver(
        FfmpegCameraDriver::uvc(selected.id.clone()),
        &selected.id,
        &selected.display_name,
    )
}

fn probe_url(url: &str) -> ExitCode {
    probe_driver(
        FfmpegCameraDriver::network(url.to_owned()),
        &format!("network:{url}"),
        url,
    )
}

fn probe_driver(driver: Result<FfmpegCameraDriver, String>, id: &str, label: &str) -> ExitCode {
    let mut driver = match driver {
        Ok(driver) => driver,
        Err(error) => {
            eprintln!("Unable to create FFmpeg camera: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = driver.connect(id) {
        eprintln!("Unable to connect {label}: {error}");
        return ExitCode::FAILURE;
    }
    let (sender, receiver) = crossbeam_channel::bounded(4);
    if let Err(error) = driver.start_streaming(sender) {
        eprintln!("Unable to start {label}: {error}");
        return ExitCode::FAILURE;
    }
    let started = Instant::now();
    let mut frames = 0_u64;
    while frames < 3 && started.elapsed() < Duration::from_secs(20) {
        if let Ok(frame) = receiver.recv_timeout(Duration::from_millis(500)) {
            frames += 1;
            println!(
                "frame {} · {}×{} · {} bytes",
                frames,
                frame.descriptor.width,
                frame.descriptor.height,
                frame.data.len()
            );
        }
    }
    driver.stop_streaming();
    let statistics = driver.statistics();
    println!(
        "captured={frames} dropped={} elapsed={:.3}s error={}",
        statistics.frames_dropped_by_driver,
        started.elapsed().as_secs_f64(),
        statistics.last_error
    );
    if frames == 3 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn usage() {
    eprintln!("Usage:");
    eprintln!("  planetcapture_ffmpeg_probe --uvc [device name fragment]");
    eprintln!("  planetcapture_ffmpeg_probe <rtsp/http/rtmp/udp URL>");
}
