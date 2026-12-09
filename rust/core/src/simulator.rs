use crate::camera::{
    CameraCapabilities, CameraControlDescriptor, CameraControlValue, CameraDriverInfo,
    CameraSettings, IntegerRange, Roi,
};
use crate::driver::{CameraDriver, CameraDriverError, CameraDriverStatistics, FrameSink};
use crate::frame::{Frame, FrameDescriptor, PixelFormat};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SimulatorSettings {
    pub width: u32,
    pub height: u32,
    pub frames_per_second: f64,
}

impl Default for SimulatorSettings {
    fn default() -> Self {
        Self {
            width: 640,
            height: 480,
            frames_per_second: 30.0,
        }
    }
}

impl SimulatorSettings {
    pub fn driver_info(&self) -> CameraDriverInfo {
        CameraDriverInfo {
            id: "simulator:0".to_owned(),
            display_name: format!("PlanetCapture Simulator {}x{}", self.width, self.height),
            driver_name: "Rust Built-in Simulator".to_owned(),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.width == 0 || self.height == 0 {
            return Err("simulator dimensions must be non-zero".to_owned());
        }
        if !self.frames_per_second.is_finite() || !(0.1..=500.0).contains(&self.frames_per_second) {
            return Err("simulator frame rate must be in [0.1, 500]".to_owned());
        }
        Ok(())
    }
}

pub struct SimulatorDriver {
    settings: SimulatorSettings,
    camera_settings: CameraSettings,
    stop: Arc<AtomicBool>,
    produced: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    join: Option<JoinHandle<()>>,
    connected: bool,
    last_error: Arc<Mutex<String>>,
}

impl SimulatorDriver {
    pub fn new(settings: SimulatorSettings) -> Result<Self, String> {
        settings.validate()?;
        let camera_settings = CameraSettings {
            roi: Roi {
                x: 0,
                y: 0,
                width: settings.width,
                height: settings.height,
            },
            requested_frames_per_second: settings.frames_per_second,
            ..Default::default()
        };
        Ok(Self {
            settings,
            camera_settings,
            stop: Arc::new(AtomicBool::new(false)),
            produced: Arc::new(AtomicU64::new(0)),
            dropped: Arc::new(AtomicU64::new(0)),
            join: None,
            connected: false,
            last_error: Arc::new(Mutex::new(String::new())),
        })
    }
}

impl CameraDriver for SimulatorDriver {
    fn info(&self) -> CameraDriverInfo {
        self.settings.driver_info()
    }

    fn enumerate(&self) -> Vec<CameraDriverInfo> {
        vec![self.settings.driver_info()]
    }

    fn connect(&mut self, camera_id: &str) -> Result<(), CameraDriverError> {
        if camera_id != "simulator:0" && camera_id != "simulator" {
            return Err(CameraDriverError(format!(
                "unknown simulator camera id: {camera_id}"
            )));
        }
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
        CameraCapabilities {
            exposure_microseconds: IntegerRange {
                minimum: 10,
                maximum: 60_000_000,
                step: 1,
                default_value: 10_000,
            },
            gain: IntegerRange {
                minimum: 0,
                maximum: 5_000,
                step: 1,
                default_value: 0,
            },
            roi: Roi {
                x: 0,
                y: 0,
                width: self.settings.width,
                height: self.settings.height,
            },
            ..Default::default()
        }
    }

    fn settings(&self) -> CameraSettings {
        self.camera_settings.clone()
    }

    fn apply_settings(
        &mut self,
        requested: &CameraSettings,
    ) -> Result<CameraSettings, CameraDriverError> {
        let capabilities = self.capabilities();
        if !capabilities
            .exposure_microseconds
            .contains(requested.exposure_microseconds)
        {
            return Err(CameraDriverError(
                "exposure is outside the simulator range".to_owned(),
            ));
        }
        if !capabilities.gain.contains(requested.gain) {
            return Err(CameraDriverError(
                "gain is outside the simulator range".to_owned(),
            ));
        }
        self.camera_settings.exposure_microseconds = requested.exposure_microseconds;
        self.camera_settings.gain = requested.gain;
        self.camera_settings.binning = requested.binning;
        self.camera_settings.pixel_format = PixelFormat::Mono8;
        Ok(self.camera_settings.clone())
    }

    fn start_streaming(&mut self, sink: FrameSink) -> Result<(), CameraDriverError> {
        if !self.connected {
            return Err(CameraDriverError("simulator is not connected".to_owned()));
        }
        if self.join.is_some() {
            return Err(CameraDriverError(
                "simulator is already streaming".to_owned(),
            ));
        }
        self.stop.store(false, Ordering::Release);
        self.dropped.store(0, Ordering::Relaxed);
        self.produced.store(0, Ordering::Relaxed);
        let settings = self.settings.clone();
        let camera_settings = self.camera_settings.clone();
        let stop = Arc::clone(&self.stop);
        let produced = Arc::clone(&self.produced);
        let dropped = Arc::clone(&self.dropped);
        let last_error = Arc::clone(&self.last_error);
        let join = thread::Builder::new()
            .name("planetcapture-simulator".to_owned())
            .spawn(move || {
                run_simulator(
                    settings,
                    camera_settings,
                    sink,
                    stop,
                    produced,
                    dropped,
                    last_error,
                )
            })
            .map_err(|error| CameraDriverError(format!("failed to start simulator: {error}")))?;
        self.join = Some(join);
        Ok(())
    }

    fn stop_streaming(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    fn is_streaming(&self) -> bool {
        self.join.is_some()
    }

    fn statistics(&self) -> CameraDriverStatistics {
        CameraDriverStatistics {
            frames_dropped_by_driver: self.dropped.load(Ordering::Relaxed),
            frames_dropped_by_sdk: 0,
            last_error: self
                .last_error
                .lock()
                .map(|error| error.clone())
                .unwrap_or_default(),
        }
    }

    fn camera_controls(&self) -> Vec<CameraControlDescriptor> {
        let capabilities = self.capabilities();
        vec![
            CameraControlDescriptor {
                id: 0,
                key: "gain".to_owned(),
                display_name: "增益".to_owned(),
                description: "模拟相机增益".to_owned(),
                range: capabilities.gain,
                unit: String::new(),
                display_scale: 1.0,
                display_decimals: 0,
                automatic_supported: false,
                writable: true,
                visible_by_default: true,
                momentary: false,
            },
            CameraControlDescriptor {
                id: 1,
                key: "exposure".to_owned(),
                display_name: "曝光".to_owned(),
                description: "模拟相机曝光".to_owned(),
                range: IntegerRange {
                    minimum: capabilities.exposure_microseconds.minimum,
                    maximum: capabilities.exposure_microseconds.maximum,
                    step: capabilities.exposure_microseconds.step,
                    default_value: self.camera_settings.exposure_microseconds,
                },
                unit: "ms".to_owned(),
                display_scale: 0.001,
                display_decimals: 3,
                automatic_supported: false,
                writable: true,
                visible_by_default: true,
                momentary: false,
            },
            CameraControlDescriptor {
                id: 8,
                key: "temperature".to_owned(),
                display_name: "传感器温度".to_owned(),
                description: "模拟温度读数".to_owned(),
                range: IntegerRange {
                    minimum: -2_000,
                    maximum: 6_000,
                    step: 1,
                    default_value: 1_850,
                },
                unit: "°C".to_owned(),
                display_scale: 0.1,
                display_decimals: 1,
                automatic_supported: false,
                writable: false,
                visible_by_default: true,
                momentary: false,
            },
        ]
    }

    fn camera_control(&self, id: i32) -> Result<CameraControlValue, CameraDriverError> {
        match id {
            0 => Ok(CameraControlValue {
                id,
                value: self.camera_settings.gain,
                automatic: false,
            }),
            1 => Ok(CameraControlValue {
                id,
                value: self.camera_settings.exposure_microseconds,
                automatic: false,
            }),
            8 => Ok(CameraControlValue {
                id,
                value: 1_850,
                automatic: false,
            }),
            _ => Err(CameraDriverError(format!("unknown simulator control {id}"))),
        }
    }

    fn set_camera_control(
        &mut self,
        id: i32,
        value: i64,
        automatic: bool,
    ) -> Result<CameraControlValue, CameraDriverError> {
        if automatic {
            return Err(CameraDriverError(
                "simulator automatic control is unsupported".to_owned(),
            ));
        }
        let capabilities = self.capabilities();
        match id {
            0 => self.camera_settings.gain = capabilities.gain.clamp(value),
            1 => {
                self.camera_settings.exposure_microseconds =
                    capabilities.exposure_microseconds.clamp(value)
            }
            8 => {
                return Err(CameraDriverError(
                    "simulator temperature is read-only".to_owned(),
                ));
            }
            _ => {
                return Err(CameraDriverError(format!("unknown simulator control {id}")));
            }
        }
        self.camera_control(id)
    }
}

impl Drop for SimulatorDriver {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn run_simulator(
    simulator: SimulatorSettings,
    camera: CameraSettings,
    sink: FrameSink,
    stop: Arc<AtomicBool>,
    produced: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    last_error: Arc<Mutex<String>>,
) {
    let period = Duration::from_secs_f64(1.0 / simulator.frames_per_second);
    let mut next_frame = Instant::now();
    let mut sequence = 0_u64;
    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if now < next_frame {
            thread::sleep((next_frame - now).min(Duration::from_millis(5)));
            continue;
        }
        sequence = sequence.wrapping_add(1);
        let mut descriptor = FrameDescriptor::mono8(simulator.width, simulator.height, sequence);
        descriptor.received_at = Instant::now();
        descriptor.utc_received_at = std::time::SystemTime::now();
        let pixels = fill_test_pattern(
            simulator.width,
            simulator.height,
            sequence,
            camera.exposure_microseconds,
            camera.gain,
        );
        match Frame::new(descriptor, pixels) {
            Ok(frame) => {
                let frame = Arc::new(frame);
                produced.fetch_add(1, Ordering::Relaxed);
                if sink.try_send(frame).is_err() {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Err(error) => {
                if let Ok(mut target) = last_error.lock() {
                    *target = error.to_string();
                }
                break;
            }
        }
        next_frame += period;
        if next_frame + period < Instant::now() {
            next_frame = Instant::now() + period;
        }
    }
}

fn fill_test_pattern(
    width: u32,
    height: u32,
    sequence: u64,
    exposure_microseconds: i64,
    gain: i64,
) -> Vec<u8> {
    let mut pixels = vec![0_u8; width as usize * height as usize];
    let exposure_scale = (exposure_microseconds.max(1) as f64 / 10_000.0).clamp(0.02, 20.0);
    let gain_scale = 1.0 + gain.max(0) as f64 / 500.0;
    let brightness_scale = exposure_scale * gain_scale;
    let center_x = width as f64 * 0.5 + (sequence as f64 * 0.035).sin() * width as f64 * 0.08;
    let center_y = height as f64 * 0.5 + (sequence as f64 * 0.027).cos() * height as f64 * 0.06;
    let radius = width.min(height) as f64 * 0.28;
    for y in 0..height {
        for x in 0..width {
            let dx = x as f64 - center_x;
            let dy = y as f64 - center_y;
            let distance = (dx * dx + dy * dy).sqrt();
            let disk = if distance <= radius {
                105.0
                    + 75.0 * (distance / radius).cos()
                    + 20.0 * ((x as f64 * 0.08 + sequence as f64 * 0.09).sin())
            } else {
                8.0
            };
            let star = if (x * 37 + y * 19 + sequence as u32).is_multiple_of(997) {
                120.0
            } else {
                0.0
            };
            pixels[y as usize * width as usize + x as usize] =
                ((disk + star) * brightness_scale).clamp(0.0, 255.0) as u8;
        }
    }
    pixels
}
