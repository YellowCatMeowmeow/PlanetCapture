use crate::camera::{
    CameraCapabilities, CameraControlDescriptor, CameraControlValue, CameraDriverInfo,
    CameraSettings, IntegerRange, Roi,
};
use crate::driver::{CameraDriver, CameraDriverError, CameraDriverStatistics, FrameSink};
use crate::frame::{BayerPattern, Frame, FrameDescriptor, PixelFormat};
use libloading::Library;
use std::ffi::{c_char, c_int, c_long, c_uchar};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const ASI_SUCCESS: c_int = 0;
const ASI_ERROR_TIMEOUT: c_int = 11;
const ASI_ERROR_CAMERA_REMOVED: c_int = 5;

#[repr(C)]
#[derive(Clone, Copy)]
struct AsiCameraInfo {
    name: [c_char; 64],
    camera_id: c_int,
    max_height: c_long,
    max_width: c_long,
    is_color_cam: c_int,
    bayer_pattern: c_int,
    supported_bins: [c_int; 16],
    supported_video_format: [c_int; 8],
    pixel_size: f64,
    mechanical_shutter: c_int,
    st4_port: c_int,
    is_cooler_cam: c_int,
    is_usb3_host: c_int,
    is_usb3_camera: c_int,
    elec_per_adu: f32,
    bit_depth: c_int,
    is_trigger_cam: c_int,
    unused: [c_char; 16],
}

impl Default for AsiCameraInfo {
    fn default() -> Self {
        // SAFETY: The SDK structure consists only of integer, float and
        // fixed-size character arrays, for which an all-zero value is valid.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AsiControlCaps {
    name: [c_char; 64],
    description: [c_char; 128],
    max_value: c_long,
    min_value: c_long,
    default_value: c_long,
    is_auto_supported: c_int,
    is_writable: c_int,
    control_type: c_int,
    unused: [c_char; 32],
}

impl Default for AsiControlCaps {
    fn default() -> Self {
        // SAFETY: The SDK control-capability structure is POD and all-zero is
        // a valid initial state before ASIGetControlCaps fills it.
        unsafe { std::mem::zeroed() }
    }
}

type GetCameraCount = unsafe extern "C" fn() -> c_int;
type GetCameraProperty = unsafe extern "C" fn(*mut AsiCameraInfo, c_int) -> c_int;
type OpenCamera = unsafe extern "C" fn(c_int) -> c_int;
type InitCamera = unsafe extern "C" fn(c_int) -> c_int;
type CloseCamera = unsafe extern "C" fn(c_int) -> c_int;
type GetControlCount = unsafe extern "C" fn(c_int, *mut c_int) -> c_int;
type GetControlCaps = unsafe extern "C" fn(c_int, c_int, *mut AsiControlCaps) -> c_int;
type GetControlValue = unsafe extern "C" fn(c_int, c_int, *mut c_long, *mut c_int) -> c_int;
type SetControlValue = unsafe extern "C" fn(c_int, c_int, c_long, c_int) -> c_int;
type SetRoi = unsafe extern "C" fn(c_int, c_int, c_int, c_int, c_int) -> c_int;
type SetStartPos = unsafe extern "C" fn(c_int, c_int, c_int) -> c_int;
type SetCameraMode = unsafe extern "C" fn(c_int, c_int) -> c_int;
type StartVideo = unsafe extern "C" fn(c_int) -> c_int;
type StopVideo = unsafe extern "C" fn(c_int) -> c_int;
type GetVideoData = unsafe extern "C" fn(c_int, *mut c_uchar, c_long, c_int) -> c_int;
type GetDroppedFrames = unsafe extern "C" fn(c_int, *mut c_int) -> c_int;

struct AsiSdk {
    _library: Library,
    get_camera_count: GetCameraCount,
    get_camera_property: GetCameraProperty,
    open_camera: OpenCamera,
    init_camera: InitCamera,
    close_camera: CloseCamera,
    get_control_count: GetControlCount,
    get_control_caps: GetControlCaps,
    get_control_value: GetControlValue,
    set_control_value: SetControlValue,
    set_roi: SetRoi,
    set_start_pos: SetStartPos,
    set_camera_mode: SetCameraMode,
    start_video: StartVideo,
    stop_video: StopVideo,
    get_video_data: GetVideoData,
    get_dropped_frames: GetDroppedFrames,
}

impl AsiSdk {
    fn load() -> Result<Self, CameraDriverError> {
        let path = find_sdk_path().ok_or_else(|| {
            CameraDriverError(
                "ASICamera2.dll was not found in PLANETCAPTURE_ZWO_DLL, PLANETCAPTURE_ZWO_SDK_ROOT, .tools, the executable directory, or PATH"
                    .to_owned(),
            )
        })?;
        // SAFETY: The library remains owned by AsiSdk for the lifetime of every
        // copied function pointer. Symbol signatures are checked against the
        // vendor ASI Camera 2 C ABI.
        unsafe {
            let library = Library::new(&path).map_err(|error| {
                CameraDriverError(format!("unable to load {}: {error}", path.display()))
            })?;
            let get_camera_count = load_symbol(&library, b"ASIGetNumOfConnectedCameras\0")?;
            let get_camera_property = load_symbol(&library, b"ASIGetCameraProperty\0")?;
            let open_camera = load_symbol(&library, b"ASIOpenCamera\0")?;
            let init_camera = load_symbol(&library, b"ASIInitCamera\0")?;
            let close_camera = load_symbol(&library, b"ASICloseCamera\0")?;
            let get_control_count = load_symbol(&library, b"ASIGetNumOfControls\0")?;
            let get_control_caps = load_symbol(&library, b"ASIGetControlCaps\0")?;
            let get_control_value = load_symbol(&library, b"ASIGetControlValue\0")?;
            let set_control_value = load_symbol(&library, b"ASISetControlValue\0")?;
            let set_roi = load_symbol(&library, b"ASISetROIFormat\0")?;
            let set_start_pos = load_symbol(&library, b"ASISetStartPos\0")?;
            let set_camera_mode = load_symbol(&library, b"ASISetCameraMode\0")?;
            let start_video = load_symbol(&library, b"ASIStartVideoCapture\0")?;
            let stop_video = load_symbol(&library, b"ASIStopVideoCapture\0")?;
            let get_video_data = load_symbol(&library, b"ASIGetVideoData\0")?;
            let get_dropped_frames = load_symbol(&library, b"ASIGetDroppedFrames\0")?;
            Ok(Self {
                _library: library,
                get_camera_count,
                get_camera_property,
                open_camera,
                init_camera,
                close_camera,
                get_control_count,
                get_control_caps,
                get_control_value,
                set_control_value,
                set_roi,
                set_start_pos,
                set_camera_mode,
                start_video,
                stop_video,
                get_video_data,
                get_dropped_frames,
            })
        }
    }
}

// SAFETY: Function pointers are immutable and the loaded DLL is retained by
// AsiSdk. libloading::Library is not moved out while calls are possible.
unsafe impl Send for AsiSdk {}
unsafe impl Sync for AsiSdk {}

pub struct ZwoDriver {
    sdk: Arc<AsiSdk>,
    descriptors: Vec<CameraDriverInfo>,
    info: AsiCameraInfo,
    capabilities: CameraCapabilities,
    controls: Vec<CameraControlDescriptor>,
    settings: CameraSettings,
    connected: bool,
    streaming: Arc<AtomicBool>,
    sdk_dropped: Arc<AtomicU64>,
    join: Option<JoinHandle<()>>,
    last_error: Arc<Mutex<String>>,
}

impl ZwoDriver {
    pub fn detect() -> Result<Self, CameraDriverError> {
        let sdk = Arc::new(AsiSdk::load()?);
        // SAFETY: The DLL is loaded and get_camera_count has the vendor ABI.
        let count = unsafe { (sdk.get_camera_count)() }.max(0);
        let mut descriptors = Vec::new();
        for index in 0..count {
            let mut info = AsiCameraInfo::default();
            // SAFETY: `info` is writable and index is within the SDK-reported count.
            let code = unsafe { (sdk.get_camera_property)(&mut info, index) };
            check(code, "ASIGetCameraProperty")?;
            descriptors.push(descriptor_from_info(&info));
        }
        Ok(Self {
            sdk,
            descriptors,
            info: AsiCameraInfo::default(),
            capabilities: CameraCapabilities::default(),
            controls: Vec::new(),
            settings: CameraSettings::default(),
            connected: false,
            streaming: Arc::new(AtomicBool::new(false)),
            sdk_dropped: Arc::new(AtomicU64::new(0)),
            join: None,
            last_error: Arc::new(Mutex::new(String::new())),
        })
    }

    pub fn available_cameras() -> Result<Vec<CameraDriverInfo>, CameraDriverError> {
        let driver = Self::detect()?;
        Ok(driver.descriptors.clone())
    }

    fn camera_index(&self) -> Result<c_int, CameraDriverError> {
        if self.connected {
            Ok(self.info.camera_id)
        } else {
            Err(CameraDriverError("ZWO camera is not connected".to_owned()))
        }
    }
}

impl CameraDriver for ZwoDriver {
    fn info(&self) -> CameraDriverInfo {
        if self.connected {
            descriptor_from_info(&self.info)
        } else {
            CameraDriverInfo {
                id: "zwo:none".to_owned(),
                display_name: "ZWO ASI".to_owned(),
                driver_name: "ZWO ASI SDK".to_owned(),
            }
        }
    }

    fn enumerate(&self) -> Vec<CameraDriverInfo> {
        self.descriptors.clone()
    }

    fn connect(&mut self, camera_id: &str) -> Result<(), CameraDriverError> {
        let index = camera_id
            .strip_prefix("zwo:")
            .and_then(|value| value.parse::<c_int>().ok())
            .ok_or_else(|| CameraDriverError("malformed ZWO camera id".to_owned()))?;
        let descriptor = self
            .descriptors
            .iter()
            .find(|descriptor| descriptor.id == format!("zwo:{index}"))
            .cloned()
            .ok_or_else(|| {
                CameraDriverError("selected ZWO camera is no longer connected".to_owned())
            })?;
        let mut info = AsiCameraInfo::default();
        // SAFETY: `info` is writable and `index` came from a prior enumeration.
        check(
            unsafe { (self.sdk.get_camera_property)(&mut info, index) },
            "ASIGetCameraProperty",
        )?;
        if info.camera_id != index {
            return Err(CameraDriverError(
                "ZWO SDK returned a different camera id".to_owned(),
            ));
        }
        // SAFETY: SDK calls use a camera id obtained from ASIGetCameraProperty.
        check(unsafe { (self.sdk.open_camera)(index) }, "ASIOpenCamera")?;
        let init_result = unsafe { (self.sdk.init_camera)(index) };
        if let Err(error) = check(init_result, "ASIInitCamera") {
            // SAFETY: The camera was opened immediately above.
            unsafe {
                let _ = (self.sdk.close_camera)(index);
            }
            return Err(error);
        }
        self.info = info;
        self.capabilities = capabilities_from_info(&info);
        self.controls = read_control_descriptors(&self.sdk, index)?;
        let (exposure_range, gain_range, current_exposure, current_gain) =
            read_control_ranges(&self.sdk, index)?;
        self.capabilities.exposure_microseconds = exposure_range;
        self.capabilities.gain = gain_range;
        self.settings = CameraSettings {
            exposure_microseconds: current_exposure,
            gain: current_gain,
            roi: Roi {
                x: 0,
                y: 0,
                width: info.max_width.max(1) as u32,
                height: info.max_height.max(1) as u32,
            },
            binning: 1,
            pixel_format: self
                .capabilities
                .pixel_formats
                .first()
                .copied()
                .unwrap_or(PixelFormat::Mono8),
            requested_frames_per_second: 30.0,
        };
        self.connected = true;
        self.descriptors.retain(|item| item.id == descriptor.id);
        Ok(())
    }

    fn disconnect(&mut self) {
        self.stop_streaming();
        if self.connected {
            // SAFETY: The camera is currently open.
            unsafe {
                let _ = (self.sdk.close_camera)(self.info.camera_id);
            }
            self.connected = false;
        }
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
        let index = self.camera_index()?;
        let layout_changed = requested.roi != self.settings.roi
            || requested.binning != self.settings.binning
            || requested.pixel_format != self.settings.pixel_format;
        if layout_changed && self.is_streaming() {
            return Err(CameraDriverError(
                "stop preview before changing ZWO ROI, binning or pixel format".to_owned(),
            ));
        }
        if !self
            .capabilities
            .pixel_formats
            .contains(&requested.pixel_format)
        {
            return Err(CameraDriverError(
                "pixel format is unsupported by this ZWO camera".to_owned(),
            ));
        }
        if !self.capabilities.binning_modes.contains(&requested.binning) {
            return Err(CameraDriverError(
                "binning is unsupported by this ZWO camera".to_owned(),
            ));
        }
        if requested.roi.x + requested.roi.width > self.capabilities.roi.width
            || requested.roi.y + requested.roi.height > self.capabilities.roi.height
        {
            return Err(CameraDriverError(
                "ZWO ROI is outside the sensor".to_owned(),
            ));
        }
        // SAFETY: All SDK calls use the connected camera id and validated settings.
        check(
            unsafe {
                (self.sdk.set_roi)(
                    index,
                    requested.roi.width as c_int,
                    requested.roi.height as c_int,
                    requested.binning as c_int,
                    image_type_code(requested.pixel_format, self.info.is_color_cam != 0)?,
                )
            },
            "ASISetROIFormat",
        )?;
        check(
            unsafe {
                (self.sdk.set_start_pos)(index, requested.roi.x as c_int, requested.roi.y as c_int)
            },
            "ASISetStartPos",
        )?;
        check(
            unsafe {
                (self.sdk.set_control_value)(index, 1, requested.exposure_microseconds as c_long, 0)
            },
            "ASISetControlValue(exposure)",
        )?;
        check(
            unsafe { (self.sdk.set_control_value)(index, 0, requested.gain as c_long, 0) },
            "ASISetControlValue(gain)",
        )?;
        self.settings = requested.clone();
        Ok(self.settings.clone())
    }

    fn start_streaming(&mut self, sink: FrameSink) -> Result<(), CameraDriverError> {
        let index = self.camera_index()?;
        if self.join.is_some() {
            return Err(CameraDriverError(
                "ZWO camera is already streaming".to_owned(),
            ));
        }
        let settings = self.settings.clone();
        let bytes_per_pixel = settings.pixel_format.bytes_per_pixel() as usize;
        let frame_bytes =
            settings.roi.width as usize * settings.roi.height as usize * bytes_per_pixel;
        // SAFETY: The camera is connected and the SDK call has no pointer arguments.
        check(
            unsafe { (self.sdk.set_camera_mode)(index, 0) },
            "ASISetCameraMode",
        )?;
        // SAFETY: The camera is connected and ROI was validated by apply_settings.
        check(
            unsafe { (self.sdk.start_video)(index) },
            "ASIStartVideoCapture",
        )?;
        self.streaming.store(true, Ordering::Release);
        self.sdk_dropped.store(0, Ordering::Relaxed);
        let sdk = Arc::clone(&self.sdk);
        let streaming = Arc::clone(&self.streaming);
        let sdk_dropped = Arc::clone(&self.sdk_dropped);
        let last_error = Arc::clone(&self.last_error);
        let camera_id = self.info.camera_id;
        let camera_bayer = bayer_pattern(self.info.bayer_pattern);
        let join = thread::Builder::new()
            .name("planetcapture-zwo-stream".to_owned())
            .spawn(move || {
                let mut buffer = vec![0_u8; frame_bytes];
                let mut sequence = 0_u64;
                let mut last_drop_poll = Instant::now();
                while streaming.load(Ordering::Acquire) {
                    // SAFETY: `buffer` is large enough for the validated ROI and
                    // remains valid for the duration of the SDK call.
                    let code = unsafe {
                        (sdk.get_video_data)(
                            camera_id,
                            buffer.as_mut_ptr(),
                            buffer.len() as c_long,
                            500,
                        )
                    };
                    if code == ASI_ERROR_TIMEOUT {
                        continue;
                    }
                    if let Err(error) = check(code, "ASIGetVideoData") {
                        if let Ok(mut target) = last_error.lock() {
                            *target = error.to_string();
                        }
                        if code == ASI_ERROR_CAMERA_REMOVED {
                            streaming.store(false, Ordering::Release);
                            break;
                        }
                        continue;
                    }
                    sequence = sequence.wrapping_add(1);
                    let descriptor = FrameDescriptor {
                        sequence,
                        width: settings.roi.width,
                        height: settings.roi.height,
                        stride_bytes: settings.roi.width * settings.pixel_format.bytes_per_pixel(),
                        pixel_format: settings.pixel_format,
                        bayer_pattern: camera_bayer,
                        received_at: Instant::now(),
                        utc_received_at: SystemTime::now(),
                    };
                    match Frame::new(descriptor, buffer.clone()) {
                        Ok(frame) => {
                            let _ = sink.try_send(Arc::new(frame));
                        }
                        Err(error) => {
                            if let Ok(mut target) = last_error.lock() {
                                *target = error.to_string();
                            }
                        }
                    }
                    if last_drop_poll.elapsed() >= Duration::from_secs(1) {
                        let mut dropped = 0;
                        // SAFETY: `dropped` is a valid writable integer pointer.
                        if unsafe { (sdk.get_dropped_frames)(camera_id, &mut dropped) }
                            == ASI_SUCCESS
                        {
                            sdk_dropped.store(dropped.max(0) as u64, Ordering::Relaxed);
                        }
                        last_drop_poll = Instant::now();
                    }
                }
            })
            .map_err(|error| CameraDriverError(format!("failed to start ZWO stream: {error}")))?;
        self.join = Some(join);
        Ok(())
    }

    fn stop_streaming(&mut self) {
        self.streaming.store(false, Ordering::Release);
        if self.connected {
            // SAFETY: The camera is connected. Stopping an already stopped
            // video stream is reported through the SDK return code.
            unsafe {
                let _ = (self.sdk.stop_video)(self.info.camera_id);
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    fn is_streaming(&self) -> bool {
        self.streaming.load(Ordering::Acquire)
    }

    fn statistics(&self) -> CameraDriverStatistics {
        CameraDriverStatistics {
            frames_dropped_by_driver: 0,
            frames_dropped_by_sdk: self.sdk_dropped.load(Ordering::Relaxed),
            last_error: self
                .last_error
                .lock()
                .map(|error| error.clone())
                .unwrap_or_default(),
        }
    }

    fn camera_controls(&self) -> Vec<CameraControlDescriptor> {
        if self.connected {
            self.controls.clone()
        } else {
            Vec::new()
        }
    }

    fn camera_control(&self, id: i32) -> Result<CameraControlValue, CameraDriverError> {
        let index = self.camera_index()?;
        if !self.controls.iter().any(|control| control.id == id) {
            return Err(CameraDriverError(format!(
                "unknown ZWO camera control {id}"
            )));
        }
        let mut value = 0 as c_long;
        let mut automatic = 0 as c_int;
        check(
            unsafe { (self.sdk.get_control_value)(index, id, &mut value, &mut automatic) },
            "ASIGetControlValue",
        )?;
        Ok(CameraControlValue {
            id,
            value: value as i64,
            automatic: automatic != 0,
        })
    }

    fn set_camera_control(
        &mut self,
        id: i32,
        value: i64,
        automatic: bool,
    ) -> Result<CameraControlValue, CameraDriverError> {
        let index = self.camera_index()?;
        let descriptor = self
            .controls
            .iter()
            .find(|control| control.id == id)
            .cloned()
            .ok_or_else(|| CameraDriverError(format!("unknown ZWO camera control {id}")))?;
        if !descriptor.writable {
            return Err(CameraDriverError(
                "ZWO camera control is read-only".to_owned(),
            ));
        }
        let requested = descriptor.range.clamp(value) as c_long;
        check(
            unsafe {
                (self.sdk.set_control_value)(
                    index,
                    id,
                    requested,
                    i32::from(automatic && descriptor.automatic_supported),
                )
            },
            "ASISetControlValue",
        )?;
        if descriptor.key == "exposure" {
            self.settings.exposure_microseconds = requested as i64;
        } else if descriptor.key == "gain" {
            self.settings.gain = requested as i64;
        }
        self.camera_control(id)
    }
}

impl Drop for ZwoDriver {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn descriptor_from_info(info: &AsiCameraInfo) -> CameraDriverInfo {
    CameraDriverInfo {
        id: format!("zwo:{}", info.camera_id),
        display_name: c_string(&info.name),
        driver_name: "ZWO ASI SDK".to_owned(),
    }
}

fn capabilities_from_info(info: &AsiCameraInfo) -> CameraCapabilities {
    let mut formats = Vec::new();
    for format in info.supported_video_format {
        if format < 0 {
            break;
        }
        let mapped = match format {
            0 if info.is_color_cam != 0 => PixelFormat::Raw8,
            0 => PixelFormat::Mono8,
            1 => PixelFormat::Rgb24,
            2 if info.is_color_cam != 0 => PixelFormat::Raw16,
            2 => PixelFormat::Mono16,
            3 => PixelFormat::Mono8,
            _ => continue,
        };
        if !formats.contains(&mapped) {
            formats.push(mapped);
        }
    }
    if formats.is_empty() {
        formats.push(PixelFormat::Mono8);
    }
    let mut binning = Vec::new();
    for value in info.supported_bins {
        if value <= 0 {
            break;
        }
        binning.push(value as u32);
    }
    if binning.is_empty() {
        binning.push(1);
    }
    CameraCapabilities {
        roi: Roi {
            x: 0,
            y: 0,
            width: info.max_width.max(1) as u32,
            height: info.max_height.max(1) as u32,
        },
        pixel_formats: formats,
        binning_modes: binning,
        pixel_size_micrometers: info.pixel_size,
        supports_cooling: info.is_cooler_cam != 0,
        bayer_pattern: if info.is_color_cam != 0 {
            bayer_pattern(info.bayer_pattern)
        } else {
            BayerPattern::None
        },
        roi_x_alignment: 8,
        roi_y_alignment: 2,
        roi_width_alignment: 8,
        roi_height_alignment: 2,
        ..Default::default()
    }
}

fn read_control_descriptors(
    sdk: &AsiSdk,
    camera_id: c_int,
) -> Result<Vec<CameraControlDescriptor>, CameraDriverError> {
    let mut count = 0;
    check(
        unsafe { (sdk.get_control_count)(camera_id, &mut count) },
        "ASIGetNumOfControls",
    )?;
    let mut controls = Vec::new();
    for index in 0..count.max(0) {
        let mut caps = AsiControlCaps::default();
        if check(
            unsafe { (sdk.get_control_caps)(camera_id, index, &mut caps) },
            "ASIGetControlCaps",
        )
        .is_err()
        {
            continue;
        }
        let mut control = CameraControlDescriptor {
            id: caps.control_type,
            key: zwo_control_key(caps.control_type).to_owned(),
            display_name: c_string(&caps.name),
            description: c_string(&caps.description),
            range: IntegerRange {
                minimum: caps.min_value as i64,
                maximum: caps.max_value as i64,
                step: 1,
                default_value: caps.default_value as i64,
            },
            unit: String::new(),
            display_scale: 1.0,
            display_decimals: 0,
            automatic_supported: caps.is_auto_supported != 0,
            writable: caps.is_writable != 0,
            visible_by_default: matches!(caps.control_type, 0 | 1 | 2 | 3 | 4 | 5 | 6 | 8 | 16),
            momentary: false,
        };
        match caps.control_type {
            1 | 11 | 28 => {
                control.unit = "ms".to_owned();
                control.display_scale = 0.001;
                control.display_decimals = 3;
            }
            8 => {
                control.unit = "°C".to_owned();
                control.display_scale = 0.1;
                control.display_decimals = 1;
            }
            6 | 15 | 22 | 23 => control.unit = "%".to_owned(),
            16 => control.unit = "°C".to_owned(),
            24 => control.momentary = true,
            _ => {}
        }
        controls.push(control);
    }
    Ok(controls)
}

const fn zwo_control_key(control_type: i32) -> &'static str {
    match control_type {
        0 => "gain",
        1 => "exposure",
        2 => "gamma",
        3 => "white_balance_red",
        4 => "white_balance_blue",
        5 => "offset",
        6 => "usb_bandwidth",
        7 => "overclock",
        8 => "temperature",
        9 => "flip",
        10 => "auto_max_gain",
        11 => "auto_max_exposure",
        12 => "auto_target_brightness",
        13 => "hardware_bin",
        14 => "high_speed",
        15 => "cooler_power",
        16 => "target_temperature",
        17 => "cooler_enabled",
        18 => "mono_bin",
        19 => "fan_enabled",
        20 => "pattern_adjust",
        21 => "anti_dew_heater",
        22 => "fan_power",
        23 => "power_led",
        24 => "usb_hub_reset",
        25 => "gps_support",
        26 => "gps_start_line",
        27 => "gps_end_line",
        28 => "rolling_interval",
        _ => "control",
    }
}

fn read_control_ranges(
    sdk: &AsiSdk,
    camera_id: c_int,
) -> Result<(IntegerRange, IntegerRange, i64, i64), CameraDriverError> {
    let mut count = 0;
    // SAFETY: `count` is writable and the camera was initialized above.
    check(
        unsafe { (sdk.get_control_count)(camera_id, &mut count) },
        "ASIGetNumOfControls",
    )?;
    let mut exposure = IntegerRange {
        minimum: 10,
        maximum: 60_000_000,
        step: 1,
        default_value: 10_000,
    };
    let mut gain = IntegerRange {
        minimum: 0,
        maximum: 5_000,
        step: 1,
        default_value: 0,
    };
    for index in 0..count.max(0) {
        let mut caps = AsiControlCaps::default();
        // SAFETY: `caps` is writable and `index` is within the SDK-reported count.
        if check(
            unsafe { (sdk.get_control_caps)(camera_id, index, &mut caps) },
            "ASIGetControlCaps",
        )
        .is_err()
        {
            continue;
        }
        let range = IntegerRange {
            minimum: caps.min_value as i64,
            maximum: caps.max_value as i64,
            step: 1,
            default_value: caps.default_value as i64,
        };
        if caps.control_type == 1 {
            exposure = range;
        } else if caps.control_type == 0 {
            gain = range;
        }
    }
    let read = |control_type: c_int, fallback: i64| {
        let mut value = fallback as c_long;
        let mut automatic = 0;
        // SAFETY: Both output pointers are writable and the camera is open.
        let code =
            unsafe { (sdk.get_control_value)(camera_id, control_type, &mut value, &mut automatic) };
        if code == ASI_SUCCESS {
            value as i64
        } else {
            fallback
        }
    };
    Ok((
        exposure,
        gain,
        read(1, exposure.default_value),
        read(0, gain.default_value),
    ))
}

fn image_type_code(format: PixelFormat, color: bool) -> Result<c_int, CameraDriverError> {
    match format {
        PixelFormat::Raw8 => Ok(0),
        PixelFormat::Rgb24 => Ok(1),
        PixelFormat::Raw16 => Ok(2),
        PixelFormat::Mono8 => Ok(if color { 3 } else { 0 }),
        PixelFormat::Mono16 if !color => Ok(2),
        PixelFormat::Mono16 | PixelFormat::Bgr24 => Err(CameraDriverError(
            "pixel format is unsupported by the ZWO SDK".to_owned(),
        )),
    }
}

fn bayer_pattern(code: c_int) -> BayerPattern {
    match code {
        0 => BayerPattern::Rggb,
        1 => BayerPattern::Bggr,
        2 => BayerPattern::Grbg,
        3 => BayerPattern::Gbrg,
        _ => BayerPattern::None,
    }
}

fn c_string(value: &[c_char]) -> String {
    let length = value
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(value.len());
    String::from_utf8_lossy(
        &value[..length]
            .iter()
            .map(|character| *character as u8)
            .collect::<Vec<_>>(),
    )
    .into_owned()
}

fn check(code: c_int, operation: &str) -> Result<(), CameraDriverError> {
    if code == ASI_SUCCESS {
        Ok(())
    } else {
        Err(CameraDriverError(format!(
            "{operation} failed with ZWO error code {code}"
        )))
    }
}

unsafe fn load_symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, CameraDriverError> {
    // SAFETY: Caller guarantees the symbol name and function type match the
    // vendor's documented C ABI. The copied pointer is tied to `library`, which
    // is retained by AsiSdk.
    unsafe {
        library
            .get::<T>(name)
            .map(|symbol| *symbol)
            .map_err(|error| {
                CameraDriverError(format!(
                    "missing ZWO symbol {}: {error}",
                    String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
                ))
            })
    }
}

fn find_sdk_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PLANETCAPTURE_ZWO_DLL") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(root) = std::env::var_os("PLANETCAPTURE_ZWO_SDK_ROOT") {
        let candidate = PathBuf::from(root).join("lib/x64/ASICamera2.dll");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Ok(executable) = std::env::current_exe()
        && let Some(parent) = executable.parent()
    {
        let candidate = parent.join("ASICamera2.dll");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest.ancestors().nth(2)?;
    let candidate =
        workspace.join(".tools/ZWO/ASI-SDK-1.41/windows/ASI SDK/lib/x64/ASICamera2.dll");
    if candidate.is_file() {
        return Some(candidate);
    }
    Some(PathBuf::from("ASICamera2.dll"))
}
