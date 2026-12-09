use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Instant, SystemTime};

use crate::camera::{CameraCapabilities, CameraDriverInfo, CameraSettings, IntegerRange, Roi};
use crate::driver::{CameraDriver, CameraDriverError, CameraDriverStatistics, FrameSink};
use crate::frame::{Frame, FrameDescriptor, PixelFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FfmpegSource {
    Uvc,
    Network,
}

pub struct FfmpegCameraDriver {
    source: FfmpegSource,
    camera_id: String,
    target: String,
    display_name: String,
    connected: bool,
    streaming: bool,
    settings: CameraSettings,
    capabilities: CameraCapabilities,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    join: Option<JoinHandle<()>>,
    dropped_frames: Arc<AtomicU64>,
    last_error: Arc<Mutex<String>>,
}

impl FfmpegCameraDriver {
    pub fn uvc(camera_id: impl Into<String>) -> Result<Self, String> {
        let camera_id = camera_id.into();
        let device = decode_uvc_id(&camera_id)?;
        Ok(Self::new(
            FfmpegSource::Uvc,
            camera_id,
            device.clone(),
            format!("UVC · {device}"),
        ))
    }

    pub fn network(url: impl Into<String>) -> Result<Self, String> {
        let url = url.into();
        let parsed = url.to_ascii_lowercase();
        if ![
            "rtsp://", "rtsps://", "http://", "https://", "rtmp://", "rtmps://", "udp://", "tcp://",
        ]
        .iter()
        .any(|prefix| parsed.starts_with(prefix))
        {
            return Err(
                "network camera URL must use RTSP, RTSP over TLS, HTTP(S), RTMP or UDP/TCP"
                    .to_owned(),
            );
        }
        Ok(Self::new(
            FfmpegSource::Network,
            format!("network:{url}"),
            url.clone(),
            format!("网络相机 · {url}"),
        ))
    }

    pub fn available_uvc_cameras() -> Result<Vec<CameraDriverInfo>, String> {
        let ffmpeg = ffmpeg_path()?;
        let output = no_window_command(&ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "info",
                "-f",
                "dshow",
                "-list_devices",
                "true",
                "-i",
                "dummy",
            ])
            .output()
            .map_err(|error| format!("unable to enumerate DirectShow devices: {error}"))?;
        let log = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let mut result = Vec::new();
        for line in log.lines().filter(|line| line.contains("(video)")) {
            let Some(first) = line.find('"') else {
                continue;
            };
            let Some(second) = line[first + 1..].find('"') else {
                continue;
            };
            let name = &line[first + 1..first + 1 + second];
            if name.is_empty() {
                continue;
            }
            result.push(CameraDriverInfo {
                id: encode_uvc_id(name),
                display_name: name.to_owned(),
                driver_name: "FFmpeg DirectShow".to_owned(),
            });
        }
        result.sort_by(|left, right| left.display_name.cmp(&right.display_name));
        result.dedup_by(|left, right| left.id == right.id);
        Ok(result)
    }

    fn new(source: FfmpegSource, camera_id: String, target: String, display_name: String) -> Self {
        Self {
            source,
            camera_id,
            target,
            display_name,
            connected: false,
            streaming: false,
            settings: CameraSettings {
                exposure_microseconds: 33_333,
                gain: 0,
                roi: Roi {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                },
                binning: 1,
                pixel_format: PixelFormat::Bgr24,
                requested_frames_per_second: 30.0,
            },
            capabilities: CameraCapabilities {
                exposure_microseconds: IntegerRange {
                    minimum: 1,
                    maximum: 60_000_000,
                    step: 1,
                    default_value: 33_333,
                },
                gain: IntegerRange {
                    minimum: 0,
                    maximum: 0,
                    step: 1,
                    default_value: 0,
                },
                roi: Roi {
                    x: 0,
                    y: 0,
                    width: 4096,
                    height: 2160,
                },
                pixel_formats: vec![PixelFormat::Bgr24],
                binning_modes: vec![1],
                pixel_size_micrometers: 0.0,
                supports_cooling: false,
                supports_usb_bandwidth: false,
                ..Default::default()
            },
            stop: Arc::new(AtomicBool::new(false)),
            child: Arc::new(Mutex::new(None)),
            join: None,
            dropped_frames: Arc::new(AtomicU64::new(0)),
            last_error: Arc::new(Mutex::new(String::new())),
        }
    }

    fn command(&self) -> Result<Command, String> {
        let ffmpeg = ffmpeg_path()?;
        let mut command = no_window_command(&ffmpeg);
        command.args(["-hide_banner", "-loglevel", "error"]);
        match self.source {
            FfmpegSource::Uvc => {
                command.args([
                    "-f",
                    "dshow",
                    "-rtbufsize",
                    "256M",
                    "-framerate",
                    &self.settings.requested_frames_per_second.to_string(),
                    "-video_size",
                    &format!(
                        "{}x{}",
                        self.settings.roi.width.max(1),
                        self.settings.roi.height.max(1)
                    ),
                    "-i",
                    &format!("video={}", self.target),
                ]);
            }
            FfmpegSource::Network => {
                if self.target.to_ascii_lowercase().starts_with("rtsp") {
                    command.args(["-rtsp_transport", "tcp"]);
                }
                command.args(["-i", &self.target]);
            }
        }
        command.args([
            "-an",
            "-vf",
            &format!(
                "scale={}:{},fps={}",
                self.settings.roi.width.max(1),
                self.settings.roi.height.max(1),
                self.settings.requested_frames_per_second.max(0.1)
            ),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgr24",
            "pipe:1",
        ]);
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        Ok(command)
    }
}

impl CameraDriver for FfmpegCameraDriver {
    fn info(&self) -> CameraDriverInfo {
        CameraDriverInfo {
            id: self.camera_id.clone(),
            display_name: self.display_name.clone(),
            driver_name: "FFmpeg".to_owned(),
        }
    }

    fn enumerate(&self) -> Vec<CameraDriverInfo> {
        match self.source {
            FfmpegSource::Uvc => Self::available_uvc_cameras().unwrap_or_default(),
            FfmpegSource::Network => vec![self.info()],
        }
    }

    fn connect(&mut self, camera_id: &str) -> Result<(), CameraDriverError> {
        if camera_id != self.camera_id {
            return Err(CameraDriverError(format!(
                "FFmpeg camera id does not match: {camera_id}"
            )));
        }
        ffmpeg_path().map_err(CameraDriverError)?;
        self.connected = true;
        Ok(())
    }

    fn disconnect(&mut self) {
        self.stop_streaming();
        self.connected = false;
    }

    fn is_connected(&self) -> bool {
        self.connected
    }

    fn capabilities(&self) -> CameraCapabilities {
        self.capabilities.clone()
    }

    fn settings(&self) -> CameraSettings {
        self.settings.clone()
    }

    fn apply_settings(
        &mut self,
        requested: &CameraSettings,
    ) -> Result<CameraSettings, CameraDriverError> {
        if requested.roi.width == 0
            || requested.roi.height == 0
            || requested.roi.width > self.capabilities.roi.width
            || requested.roi.height > self.capabilities.roi.height
            || requested.binning != 1
            || !requested.requested_frames_per_second.is_finite()
            || requested.requested_frames_per_second <= 0.0
            || requested.requested_frames_per_second > 240.0
        {
            return Err(CameraDriverError(
                "FFmpeg camera format is outside the supported range".to_owned(),
            ));
        }
        if self.streaming {
            return Err(CameraDriverError(
                "stop the network/UVC preview before changing format".to_owned(),
            ));
        }
        self.settings = requested.clone();
        self.settings.binning = 1;
        self.settings.pixel_format = PixelFormat::Bgr24;
        Ok(self.settings.clone())
    }

    fn start_streaming(&mut self, sink: FrameSink) -> Result<(), CameraDriverError> {
        if !self.connected {
            return Err(CameraDriverError(
                "FFmpeg camera is not connected".to_owned(),
            ));
        }
        if self.streaming {
            return Err(CameraDriverError(
                "FFmpeg camera is already streaming".to_owned(),
            ));
        }
        let mut command = self.command().map_err(CameraDriverError)?;
        let mut child = command
            .spawn()
            .map_err(|error| CameraDriverError(format!("unable to start FFmpeg: {error}")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| CameraDriverError("FFmpeg did not expose video output".to_owned()))?;
        self.stop.store(false, Ordering::Release);
        self.dropped_frames.store(0, Ordering::Relaxed);
        *self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(child);
        let descriptor = FrameDescriptor {
            sequence: 0,
            width: self.settings.roi.width,
            height: self.settings.roi.height,
            stride_bytes: self.settings.roi.width.saturating_mul(3),
            pixel_format: PixelFormat::Bgr24,
            bayer_pattern: Default::default(),
            received_at: Instant::now(),
            utc_received_at: SystemTime::now(),
        };
        let frame_bytes = descriptor
            .required_bytes()
            .ok_or_else(|| CameraDriverError("FFmpeg frame size overflow".to_owned()))?;
        let stop = Arc::clone(&self.stop);
        let child = Arc::clone(&self.child);
        let dropped = Arc::clone(&self.dropped_frames);
        let last_error = Arc::clone(&self.last_error);
        let join = thread::Builder::new()
            .name("planetcapture-ffmpeg-camera".to_owned())
            .spawn(move || {
                read_ffmpeg_frames(
                    stdout,
                    sink,
                    descriptor,
                    frame_bytes,
                    stop,
                    child,
                    dropped,
                    last_error,
                );
            })
            .map_err(|error| {
                CameraDriverError(format!("unable to start camera thread: {error}"))
            })?;
        self.join = Some(join);
        self.streaming = true;
        Ok(())
    }

    fn stop_streaming(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(mut child) = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.streaming = false;
    }

    fn is_streaming(&self) -> bool {
        self.streaming
    }

    fn statistics(&self) -> CameraDriverStatistics {
        CameraDriverStatistics {
            frames_dropped_by_driver: self.dropped_frames.load(Ordering::Relaxed),
            frames_dropped_by_sdk: 0,
            last_error: self
                .last_error
                .lock()
                .map(|error| error.clone())
                .unwrap_or_default(),
        }
    }
}

impl Drop for FfmpegCameraDriver {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[allow(clippy::too_many_arguments)]
fn read_ffmpeg_frames(
    mut stdout: std::process::ChildStdout,
    sink: FrameSink,
    mut descriptor: FrameDescriptor,
    frame_bytes: usize,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    dropped: Arc<AtomicU64>,
    last_error: Arc<Mutex<String>>,
) {
    let mut buffer = vec![0_u8; frame_bytes];
    while !stop.load(Ordering::Acquire) {
        if let Err(error) = stdout.read_exact(&mut buffer) {
            if !stop.load(Ordering::Acquire) {
                *last_error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    format!("FFmpeg video read stopped: {error}");
            }
            break;
        }
        descriptor.sequence = descriptor.sequence.saturating_add(1);
        descriptor.received_at = Instant::now();
        descriptor.utc_received_at = SystemTime::now();
        let frame = Frame {
            descriptor: descriptor.clone(),
            data: Arc::from(buffer.clone()),
        };
        if sink.try_send(Arc::new(frame)).is_err() {
            dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    if let Some(mut process) = child
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        let _ = process.kill();
        let _ = process.wait();
    }
}

fn ffmpeg_path() -> Result<PathBuf, String> {
    static PATH: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    PATH.get_or_init(find_ffmpeg)
        .clone()
        .map_err(|error| error.to_owned())
}

fn find_ffmpeg() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("PLANETCAPTURE_FFMPEG").map(PathBuf::from)
        && path.is_file()
    {
        return Ok(path);
    }
    for candidate in [
        std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|parent| parent.join("ffmpeg.exe"))),
        std::env::current_exe().ok().and_then(|path| {
            path.parent()
                .map(|parent| parent.join("tools").join("ffmpeg.exe"))
        }),
        Path::new(r"C:\ffmpeg\bin\ffmpeg.exe")
            .is_file()
            .then(|| PathBuf::from(r"C:\ffmpeg\bin\ffmpeg.exe")),
    ]
    .into_iter()
    .flatten()
    {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path) {
            let candidate = directory.join("ffmpeg.exe");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    let root = Path::new(r"C:\ffmpeg");
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("bin").join("ffmpeg.exe");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(
        "FFmpeg was not found. Set PLANETCAPTURE_FFMPEG or place ffmpeg.exe beside the application."
            .to_owned(),
    )
}

fn encode_uvc_id(device: &str) -> String {
    format!(
        "uvc:{}",
        device
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

fn decode_uvc_id(camera_id: &str) -> Result<String, String> {
    let encoded = camera_id
        .strip_prefix("uvc:")
        .ok_or_else(|| "invalid UVC camera id".to_owned())?;
    if encoded.len() % 2 != 0 {
        return Err("invalid UVC camera id".to_owned());
    }
    let mut bytes = Vec::with_capacity(encoded.len() / 2);
    for index in (0..encoded.len()).step_by(2) {
        bytes.push(
            u8::from_str_radix(&encoded[index..index + 2], 16)
                .map_err(|_| "invalid UVC camera id".to_owned())?,
        );
    }
    String::from_utf8(bytes).map_err(|_| "invalid UVC camera name encoding".to_owned())
}

#[cfg(windows)]
fn no_window_command(executable: &Path) -> Command {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new(executable);
    command.creation_flags(0x0800_0000);
    command
}

#[cfg(not(windows))]
fn no_window_command(executable: &Path) -> Command {
    Command::new(executable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uvc_ids_round_trip_unicode_names() {
        let id = encode_uvc_id("行星相机 USB");
        assert_eq!(decode_uvc_id(&id).unwrap(), "行星相机 USB");
    }

    #[test]
    fn network_driver_rejects_unknown_schemes() {
        assert!(FfmpegCameraDriver::network("file:///tmp/video.mp4").is_err());
        assert!(FfmpegCameraDriver::network("rtsp://127.0.0.1/live").is_ok());
    }
}
