use crate::camera::{
    CameraCapabilities, CameraControlDescriptor, CameraControlValue, CameraDriverInfo,
    CameraSettings, IntegerRange, Roi,
};
use crate::driver::{CameraDriver, CameraDriverError, CameraDriverStatistics, FrameSink};
use crate::frame::{BayerPattern, Frame, FrameDescriptor, PixelFormat};
use libloading::Library;
use std::ffi::{c_long, c_ushort, c_void};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const EVENT_IMAGE: u32 = 0x0004;
const EVENT_FRONT_OVERFLOW: u32 = 0x0010;
const EVENT_BACK_OVERFLOW: u32 = 0x0011;
const OPTION_RAW: u32 = 0x04;
const OPTION_BIT_DEPTH: u32 = 0x06;
const OPTION_FAN: u32 = 0x07;
const OPTION_TEC: u32 = 0x08;
const OPTION_RGB: u32 = 0x0c;
const OPTION_TEC_TARGET: u32 = 0x0f;
const OPTION_BLACK_LEVEL: u32 = 0x15;
const OPTION_CONVERSION_GAIN: u32 = 0x19;
const OPTION_AUTO_EXPOSURE_THRESHOLD: u32 = 0x29;
const OPTION_MAX_PRECISE_FRAME_RATE: u32 = 0x2c;
const OPTION_PRECISE_FRAME_RATE: u32 = 0x2d;
const OPTION_BANDWIDTH: u32 = 0x2e;
const OPTION_MIN_PRECISE_FRAME_RATE: u32 = 0x32;
const OPTION_DENOISE: u32 = 0x35;
const OPTION_HEAT_MAX: u32 = 0x36;
const OPTION_HEAT: u32 = 0x37;
const OPTION_LOW_NOISE: u32 = 0x38;
const OPTION_POWER: u32 = 0x39;
const OPTION_DEFECT_PIXEL: u32 = 0x40;
const FLAG_BIT_DEPTH_10: u64 = 0x0000_1000;
const FLAG_BIT_DEPTH_12: u64 = 0x0000_2000;
const FLAG_BIT_DEPTH_14: u64 = 0x0000_4000;
const FLAG_BIT_DEPTH_16: u64 = 0x0000_8000;
const FLAG_TEC: u64 = 0x0000_0080;
const FLAG_TEMPERATURE: u64 = 0x0000_0400;
const FLAG_FAN: u64 = 0x0001_0000;
const FLAG_TEC_ON_OFF: u64 = 0x0002_0000;
const FLAG_ISP: u64 = 0x0004_0000;
const FLAG_BLACK_LEVEL: u64 = 0x0040_0000;
const FLAG_CONVERSION_GAIN: u64 = 0x0400_0000;
const FLAG_CONVERSION_GAIN_HDR: u64 = 0x0000_0008_0000_0000;
const FLAG_PRECISE_FRAME_RATE: u64 = 0x0000_0040_0000_0000;
const FLAG_HEAT: u64 = 0x0000_0080_0000_0000;
const FLAG_LOW_NOISE: u64 = 0x0000_0100_0000_0000;

const CONTROL_EXPOSURE: i32 = 1;
const CONTROL_GAIN: i32 = 2;
const CONTROL_SPEED: i32 = 3;
const CONTROL_BRIGHTNESS: i32 = 10;
const CONTROL_CONTRAST: i32 = 11;
const CONTROL_GAMMA: i32 = 12;
const CONTROL_HUE: i32 = 13;
const CONTROL_SATURATION: i32 = 14;
const CONTROL_TEMPERATURE: i32 = 15;
const CONTROL_TINT: i32 = 16;
const CONTROL_HORIZONTAL_FLIP: i32 = 17;
const CONTROL_VERTICAL_FLIP: i32 = 18;
const CONTROL_MONOCHROME: i32 = 19;
const CONTROL_AUTO_EXPOSURE_TARGET: i32 = 20;
const CONTROL_SENSOR_TEMPERATURE: i32 = 21;
const CONTROL_BLACK_LEVEL: i32 = 22;
const CONTROL_BANDWIDTH: i32 = 23;
const CONTROL_PRECISE_FRAME_RATE: i32 = 24;
const CONTROL_FAN: i32 = 25;
const CONTROL_TEC: i32 = 26;
const CONTROL_TEC_TARGET: i32 = 27;
const CONTROL_HEAT: i32 = 28;
const CONTROL_LOW_NOISE: i32 = 29;
const CONTROL_DEFECT_PIXEL: i32 = 30;
const CONTROL_DENOISE: i32 = 31;
const CONTROL_CONVERSION_GAIN: i32 = 32;
const CONTROL_AUTO_EXPOSURE_THRESHOLD: i32 = 33;
const CONTROL_POWER: i32 = 34;
const CONTROL_WHITE_BALANCE_RED: i32 = 35;
const CONTROL_WHITE_BALANCE_GREEN: i32 = 36;
const CONTROL_WHITE_BALANCE_BLUE: i32 = 37;
const CONTROL_BLACK_BALANCE_RED: i32 = 38;
const CONTROL_BLACK_BALANCE_GREEN: i32 = 39;
const CONTROL_BLACK_BALANCE_BLUE: i32 = 40;
const CONTROL_AUTO_WHITE_BALANCE_ONCE: i32 = 41;
const CONTROL_AUTO_BLACK_BALANCE_ONCE: i32 = 42;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Resolution {
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ModelV2 {
    name: *const u16,
    flag: u64,
    max_speed: u32,
    preview: u32,
    still: u32,
    max_fan_speed: u32,
    io_control: u32,
    pixel_size_x: f32,
    pixel_size_y: f32,
    resolutions: [Resolution; 16],
}

impl Default for ModelV2 {
    fn default() -> Self {
        // SAFETY: This SDK model structure is POD and all-zero is a valid
        // initial value when a legacy enumeration omits the model pointer.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DeviceV2 {
    display_name: [u16; 64],
    id: [u16; 64],
    model: *const ModelV2,
}

impl Default for DeviceV2 {
    fn default() -> Self {
        // SAFETY: DeviceV2 is a POD structure filled by Toupcam_EnumV2.
        unsafe { std::mem::zeroed() }
    }
}

#[derive(Clone, Copy, Default)]
struct ToupTekModel {
    flags: u64,
    pixel_size_micrometers: f64,
    maximum_width: u32,
    maximum_height: u32,
    maximum_speed: u32,
    maximum_fan_speed: u32,
}

struct ToupTekDevice {
    display_name: String,
    id: [u16; 65],
    model: Option<ToupTekModel>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FrameInfoV3 {
    width: u32,
    height: u32,
    flag: u32,
    sequence: u32,
    timestamp: u64,
    shutter_sequence: u32,
    exposure_time: u32,
    exposure_gain: u16,
    black_level: u16,
}

impl Default for FrameInfoV3 {
    fn default() -> Self {
        // SAFETY: FrameInfoV3 is a POD structure filled by
        // Toupcam_PullImageV3.
        unsafe { std::mem::zeroed() }
    }
}

type EnumV2 = unsafe extern "system" fn(*mut DeviceV2) -> u32;
type OpenCamera = unsafe extern "system" fn(*const u16) -> *mut c_void;
type CloseCamera = unsafe extern "system" fn(*mut c_void);
type StartPull = unsafe extern "system" fn(*mut c_void, EventCallback, *mut c_void) -> c_long;
type StopPull = unsafe extern "system" fn(*mut c_void) -> c_long;
type PullImage =
    unsafe extern "system" fn(*mut c_void, *mut c_void, i32, i32, i32, *mut FrameInfoV3) -> c_long;
type PutOption = unsafe extern "system" fn(*mut c_void, u32, i32) -> c_long;
type GetRawFormat = unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> c_long;
type PutRoi = unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32) -> c_long;
type GetRoi =
    unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32, *mut u32, *mut u32) -> c_long;
type PutSize = unsafe extern "system" fn(*mut c_void, i32, i32) -> c_long;
type GetSize = unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> c_long;
type PutExposure = unsafe extern "system" fn(*mut c_void, u32) -> c_long;
type GetExposure = unsafe extern "system" fn(*mut c_void, *mut u32) -> c_long;
type ExposureRange = unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32, *mut u32) -> c_long;
type PutGain = unsafe extern "system" fn(*mut c_void, c_ushort) -> c_long;
type GetGain = unsafe extern "system" fn(*mut c_void, *mut c_ushort) -> c_long;
type GainRange =
    unsafe extern "system" fn(*mut c_void, *mut c_ushort, *mut c_ushort, *mut c_ushort) -> c_long;
type PutAutoExposure = unsafe extern "system" fn(*mut c_void, i32) -> c_long;
type GetAutoExposure = unsafe extern "system" fn(*mut c_void, *mut i32) -> c_long;
type PutAutoExposureTarget = unsafe extern "system" fn(*mut c_void, c_ushort) -> c_long;
type GetAutoExposureTarget = unsafe extern "system" fn(*mut c_void, *mut c_ushort) -> c_long;
type PutInt = unsafe extern "system" fn(*mut c_void, i32) -> c_long;
type GetInt = unsafe extern "system" fn(*mut c_void, *mut i32) -> c_long;
type PutSpeed = unsafe extern "system" fn(*mut c_void, c_ushort) -> c_long;
type GetSpeed = unsafe extern "system" fn(*mut c_void, *mut c_ushort) -> c_long;
type PutRealTime = unsafe extern "system" fn(*mut c_void, i32) -> c_long;
type PutTemperatureTint = unsafe extern "system" fn(*mut c_void, i32, i32) -> c_long;
type GetTemperatureTint = unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> c_long;
type GetTemperature = unsafe extern "system" fn(*mut c_void, *mut i16) -> c_long;
type WhiteBalanceOnceCallback = unsafe extern "system" fn(i32, i32, *mut c_void);
type BlackBalanceOnceCallback = unsafe extern "system" fn(*const u16, *mut c_void);
type WhiteBalanceOnce =
    unsafe extern "system" fn(*mut c_void, WhiteBalanceOnceCallback, *mut c_void) -> c_long;
type BlackBalanceOnce =
    unsafe extern "system" fn(*mut c_void, BlackBalanceOnceCallback, *mut c_void) -> c_long;
type PutWhiteBalance = unsafe extern "system" fn(*mut c_void, *mut i32) -> c_long;
type GetWhiteBalance = unsafe extern "system" fn(*mut c_void, *mut i32) -> c_long;
type PutBlackBalance = unsafe extern "system" fn(*mut c_void, *mut c_ushort) -> c_long;
type GetBlackBalance = unsafe extern "system" fn(*mut c_void, *mut c_ushort) -> c_long;
type GetOption = unsafe extern "system" fn(*mut c_void, u32, *mut i32) -> c_long;
type Flush = unsafe extern "system" fn(*mut c_void) -> c_long;
type EventCallback = unsafe extern "system" fn(u32, *mut c_void);

struct ToupTekSdk {
    _library: Library,
    enum_v2: EnumV2,
    open: OpenCamera,
    close: CloseCamera,
    start: StartPull,
    stop: StopPull,
    pull: PullImage,
    put_option: PutOption,
    get_raw: GetRawFormat,
    put_roi: PutRoi,
    _get_roi: GetRoi,
    put_size: PutSize,
    get_size: GetSize,
    put_exposure: PutExposure,
    _get_exposure: GetExposure,
    exposure_range: ExposureRange,
    put_gain: PutGain,
    _get_gain: GetGain,
    gain_range: GainRange,
    put_speed: Option<PutSpeed>,
    get_speed: Option<GetSpeed>,
    put_real_time: Option<PutRealTime>,
    put_auto_exposure: Option<PutAutoExposure>,
    get_auto_exposure: Option<GetAutoExposure>,
    put_auto_exposure_target: Option<PutAutoExposureTarget>,
    get_auto_exposure_target: Option<GetAutoExposureTarget>,
    put_brightness: Option<PutInt>,
    get_brightness: Option<GetInt>,
    put_contrast: Option<PutInt>,
    get_contrast: Option<GetInt>,
    put_gamma: Option<PutInt>,
    get_gamma: Option<GetInt>,
    put_hue: Option<PutInt>,
    get_hue: Option<GetInt>,
    put_saturation: Option<PutInt>,
    get_saturation: Option<GetInt>,
    put_temperature_tint: Option<PutTemperatureTint>,
    get_temperature_tint: Option<GetTemperatureTint>,
    put_horizontal_flip: Option<PutInt>,
    get_horizontal_flip: Option<GetInt>,
    put_vertical_flip: Option<PutInt>,
    get_vertical_flip: Option<GetInt>,
    put_monochrome: Option<PutInt>,
    get_monochrome: Option<GetInt>,
    get_temperature: Option<GetTemperature>,
    get_option: Option<GetOption>,
    white_balance_once: Option<WhiteBalanceOnce>,
    black_balance_once: Option<BlackBalanceOnce>,
    put_white_balance: Option<PutWhiteBalance>,
    get_white_balance: Option<GetWhiteBalance>,
    put_black_balance: Option<PutBlackBalance>,
    get_black_balance: Option<GetBlackBalance>,
    flush: Option<Flush>,
}

impl ToupTekSdk {
    fn load() -> Result<Self, CameraDriverError> {
        let path = find_runtime().ok_or_else(|| {
            CameraDriverError(
                "toupcam.dll was not found in PLANETCAPTURE_TOUPTEK_RUNTIME, the executable directory, N.I.N.A., ToupSky, or PATH"
                    .to_owned(),
            )
        })?;
        // SAFETY: The runtime stays loaded for all copied SDK function pointers.
        unsafe {
            let library = Library::new(&path).map_err(|error| {
                CameraDriverError(format!("unable to load {}: {error}", path.display()))
            })?;
            let enum_v2 = symbol(&library, b"Toupcam_EnumV2\0")?;
            let open = symbol(&library, b"Toupcam_Open\0")?;
            let close = symbol(&library, b"Toupcam_Close\0")?;
            let start = symbol(&library, b"Toupcam_StartPullModeWithCallback\0")?;
            let stop = symbol(&library, b"Toupcam_Stop\0")?;
            let pull = symbol(&library, b"Toupcam_PullImageV3\0")?;
            let put_option = symbol(&library, b"Toupcam_put_Option\0")?;
            let get_raw = symbol(&library, b"Toupcam_get_RawFormat\0")?;
            let put_roi = symbol(&library, b"Toupcam_put_Roi\0")?;
            let get_roi = symbol(&library, b"Toupcam_get_Roi\0")?;
            let put_size = symbol(&library, b"Toupcam_put_Size\0")?;
            let get_size = symbol(&library, b"Toupcam_get_Size\0")?;
            let put_exposure = symbol(&library, b"Toupcam_put_ExpoTime\0")?;
            let get_exposure = symbol(&library, b"Toupcam_get_ExpoTime\0")?;
            let exposure_range = symbol(&library, b"Toupcam_get_ExpTimeRange\0")?;
            let put_gain = symbol(&library, b"Toupcam_put_ExpoAGain\0")?;
            let get_gain = symbol(&library, b"Toupcam_get_ExpoAGain\0")?;
            let gain_range = symbol(&library, b"Toupcam_get_ExpoAGainRange\0")?;
            let put_speed = optional_symbol(&library, b"Toupcam_put_Speed\0");
            let get_speed = optional_symbol(&library, b"Toupcam_get_Speed\0");
            let put_real_time = optional_symbol(&library, b"Toupcam_put_RealTime\0");
            let put_auto_exposure = optional_symbol(&library, b"Toupcam_put_AutoExpoEnable\0");
            let get_auto_exposure = optional_symbol(&library, b"Toupcam_get_AutoExpoEnable\0");
            let put_auto_exposure_target =
                optional_symbol(&library, b"Toupcam_put_AutoExpoTarget\0");
            let get_auto_exposure_target =
                optional_symbol(&library, b"Toupcam_get_AutoExpoTarget\0");
            let put_brightness = optional_symbol(&library, b"Toupcam_put_Brightness\0");
            let get_brightness = optional_symbol(&library, b"Toupcam_get_Brightness\0");
            let put_contrast = optional_symbol(&library, b"Toupcam_put_Contrast\0");
            let get_contrast = optional_symbol(&library, b"Toupcam_get_Contrast\0");
            let put_gamma = optional_symbol(&library, b"Toupcam_put_Gamma\0");
            let get_gamma = optional_symbol(&library, b"Toupcam_get_Gamma\0");
            let put_hue = optional_symbol(&library, b"Toupcam_put_Hue\0");
            let get_hue = optional_symbol(&library, b"Toupcam_get_Hue\0");
            let put_saturation = optional_symbol(&library, b"Toupcam_put_Saturation\0");
            let get_saturation = optional_symbol(&library, b"Toupcam_get_Saturation\0");
            let put_temperature_tint = optional_symbol(&library, b"Toupcam_put_TempTint\0");
            let get_temperature_tint = optional_symbol(&library, b"Toupcam_get_TempTint\0");
            let put_horizontal_flip = optional_symbol(&library, b"Toupcam_put_HFlip\0");
            let get_horizontal_flip = optional_symbol(&library, b"Toupcam_get_HFlip\0");
            let put_vertical_flip = optional_symbol(&library, b"Toupcam_put_VFlip\0");
            let get_vertical_flip = optional_symbol(&library, b"Toupcam_get_VFlip\0");
            let put_monochrome = optional_symbol(&library, b"Toupcam_put_Chrome\0");
            let get_monochrome = optional_symbol(&library, b"Toupcam_get_Chrome\0");
            let get_temperature = optional_symbol(&library, b"Toupcam_get_Temperature\0");
            let get_option = optional_symbol(&library, b"Toupcam_get_Option\0");
            let white_balance_once = optional_symbol(&library, b"Toupcam_AwbOnce\0");
            let black_balance_once = optional_symbol(&library, b"Toupcam_AbbOnce\0");
            let put_white_balance = optional_symbol(&library, b"Toupcam_put_WhiteBalanceGain\0");
            let get_white_balance = optional_symbol(&library, b"Toupcam_get_WhiteBalanceGain\0");
            let put_black_balance = optional_symbol(&library, b"Toupcam_put_BlackBalance\0");
            let get_black_balance = optional_symbol(&library, b"Toupcam_get_BlackBalance\0");
            let flush = optional_symbol(&library, b"Toupcam_Flush\0");
            Ok(Self {
                _library: library,
                enum_v2,
                open,
                close,
                start,
                stop,
                pull,
                put_option,
                get_raw,
                put_roi,
                _get_roi: get_roi,
                put_size,
                get_size,
                put_exposure,
                _get_exposure: get_exposure,
                exposure_range,
                put_gain,
                _get_gain: get_gain,
                gain_range,
                put_speed,
                get_speed,
                put_real_time,
                put_auto_exposure,
                get_auto_exposure,
                put_auto_exposure_target,
                get_auto_exposure_target,
                put_brightness,
                get_brightness,
                put_contrast,
                get_contrast,
                put_gamma,
                get_gamma,
                put_hue,
                get_hue,
                put_saturation,
                get_saturation,
                put_temperature_tint,
                get_temperature_tint,
                put_horizontal_flip,
                get_horizontal_flip,
                put_vertical_flip,
                get_vertical_flip,
                put_monochrome,
                get_monochrome,
                get_temperature,
                get_option,
                white_balance_once,
                black_balance_once,
                put_white_balance,
                get_white_balance,
                put_black_balance,
                get_black_balance,
                flush,
            })
        }
    }
}

unsafe impl Send for ToupTekSdk {}
unsafe impl Sync for ToupTekSdk {}

struct CallbackState {
    pending_images: AtomicUsize,
    overflow_drops: AtomicU64,
    wake_mutex: Mutex<()>,
    wake: Condvar,
}

pub struct ToupTekDriver {
    sdk: Arc<ToupTekSdk>,
    descriptors: Vec<CameraDriverInfo>,
    devices: Vec<ToupTekDevice>,
    selected: Option<usize>,
    handle: usize,
    capabilities: CameraCapabilities,
    settings: CameraSettings,
    controls: Vec<CameraControlDescriptor>,
    bayer: BayerPattern,
    maximum_bit_depth: u32,
    model_flags: u64,
    maximum_speed: u32,
    requested_speed: u16,
    precise_frame_rate_supported: bool,
    bandwidth_supported: bool,
    requested_bandwidth: i32,
    requested_precise_frame_rate: i32,
    manual_exposure_pending: bool,
    callback: Arc<CallbackState>,
    stop: Arc<AtomicBool>,
    streaming: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    last_error: Arc<Mutex<String>>,
}

impl ToupTekDriver {
    pub fn detect() -> Result<Self, CameraDriverError> {
        let sdk = Arc::new(ToupTekSdk::load()?);
        let mut devices = vec![DeviceV2::default(); 16];
        // SAFETY: `devices` has the SDK-documented capacity and is writable.
        let count = unsafe { (sdk.enum_v2)(devices.as_mut_ptr()) }.min(16) as usize;
        devices.truncate(count);
        let devices: Vec<_> = devices
            .iter()
            .map(|device| ToupTekDevice {
                display_name: wide_to_string(&device.display_name),
                id: wide_c_string(&device.id),
                model: model_snapshot(device),
            })
            .collect();
        let descriptors = devices
            .iter()
            .map(|device| CameraDriverInfo {
                id: format!("touptek:{}", wide_to_string(&device.id)),
                display_name: device.display_name.clone(),
                driver_name: "ToupTek ToupCam SDK".to_owned(),
            })
            .collect();
        Ok(Self {
            sdk,
            descriptors,
            devices,
            selected: None,
            handle: 0,
            capabilities: CameraCapabilities::default(),
            settings: CameraSettings::default(),
            controls: Vec::new(),
            bayer: BayerPattern::None,
            maximum_bit_depth: 8,
            model_flags: 0,
            maximum_speed: 0,
            requested_speed: 0,
            precise_frame_rate_supported: false,
            bandwidth_supported: false,
            requested_bandwidth: 100,
            requested_precise_frame_rate: 0,
            manual_exposure_pending: false,
            callback: Arc::new(CallbackState {
                pending_images: AtomicUsize::new(0),
                overflow_drops: AtomicU64::new(0),
                wake_mutex: Mutex::new(()),
                wake: Condvar::new(),
            }),
            stop: Arc::new(AtomicBool::new(false)),
            streaming: Arc::new(AtomicBool::new(false)),
            join: None,
            last_error: Arc::new(Mutex::new(String::new())),
        })
    }

    pub fn available_cameras() -> Result<Vec<CameraDriverInfo>, CameraDriverError> {
        let driver = Self::detect()?;
        Ok(driver.descriptors.clone())
    }

    fn close_handle(&self, handle: usize) {
        if handle != 0 {
            // SAFETY: This integer came from `Toupcam_Open` and is closed once.
            unsafe { (self.sdk.close)(handle_pointer(handle)) };
        }
    }
}

impl CameraDriver for ToupTekDriver {
    fn info(&self) -> CameraDriverInfo {
        self.selected
            .and_then(|index| self.descriptors.get(index))
            .cloned()
            .unwrap_or(CameraDriverInfo {
                id: "touptek:none".to_owned(),
                display_name: "ToupTek ToupCam".to_owned(),
                driver_name: "ToupTek ToupCam SDK".to_owned(),
            })
    }

    fn enumerate(&self) -> Vec<CameraDriverInfo> {
        self.descriptors.clone()
    }

    fn connect(&mut self, camera_id: &str) -> Result<(), CameraDriverError> {
        let selected = self
            .descriptors
            .iter()
            .position(|descriptor| descriptor.id == camera_id)
            .ok_or_else(|| {
                CameraDriverError("selected ToupTek camera is no longer connected".to_owned())
            })?;
        let device = &self.devices[selected];
        // SAFETY: `device.id` is a NUL-terminated wide string owned by `self`.
        let handle = unsafe { (self.sdk.open)(device.id.as_ptr()) };
        if handle.is_null() {
            return Err(CameraDriverError("Toupcam_Open failed".to_owned()));
        }
        let handle = handle as usize;
        let model = device.model;
        let mut max_width = model.map_or(0, |model| model.maximum_width);
        let mut max_height = model.map_or(0, |model| model.maximum_height);
        if max_width == 0 || max_height == 0 {
            let mut width = 0;
            let mut height = 0;
            // SAFETY: Output pointers are valid and handle is open.
            if let Err(error) = check(
                unsafe { (self.sdk.get_size)(handle_pointer(handle), &mut width, &mut height) },
                "Toupcam_get_Size",
            ) {
                self.close_handle(handle);
                return Err(error);
            }
            max_width = width.max(1) as u32;
            max_height = height.max(1) as u32;
        }
        // SAFETY: handle is open.
        if let Err(error) = check(
            unsafe {
                (self.sdk.put_size)(handle_pointer(handle), max_width as i32, max_height as i32)
            },
            "Toupcam_put_Size",
        ) {
            self.close_handle(handle);
            return Err(error);
        }
        let mut raw = 0_u32;
        let mut bit_depth = 8_u32;
        // SAFETY: Output pointers are valid and handle is open.
        if let Err(error) = check(
            unsafe { (self.sdk.get_raw)(handle_pointer(handle), &mut raw, &mut bit_depth) },
            "Toupcam_get_RawFormat",
        ) {
            self.close_handle(handle);
            return Err(error);
        }
        let maximum_bit_depth = maximum_bit_depth(model, bit_depth);
        let bayer = map_bayer(raw);
        let color = bayer != BayerPattern::None;
        let mut pixel_formats = vec![if color && bit_depth > 8 {
            PixelFormat::Raw16
        } else if color {
            PixelFormat::Raw8
        } else if maximum_bit_depth > 8 {
            PixelFormat::Mono16
        } else {
            PixelFormat::Mono8
        }];
        if color {
            pixel_formats.push(PixelFormat::Rgb24);
        }
        let mut exposure_min = 1_u32;
        let mut exposure_max = 60_000_000_u32;
        let mut exposure_default = 10_000_u32;
        // SAFETY: Output pointers are valid and handle is open.
        let _ = unsafe {
            (self.sdk.exposure_range)(
                handle_pointer(handle),
                &mut exposure_min,
                &mut exposure_max,
                &mut exposure_default,
            )
        };
        let mut gain_min = 0_u16;
        let mut gain_max = 500_u16;
        let mut gain_default = 100_u16;
        // SAFETY: Output pointers are valid and handle is open.
        let _ = unsafe {
            (self.sdk.gain_range)(
                handle_pointer(handle),
                &mut gain_min,
                &mut gain_max,
                &mut gain_default,
            )
        };
        let (bandwidth_supported, detected_bandwidth) =
            self.sdk.get_option.map_or((false, 100), |get_option| {
                let mut bandwidth = 100;
                // SAFETY: The output pointer is valid and handle is open.
                let supported =
                    unsafe { get_option(handle_pointer(handle), OPTION_BANDWIDTH, &mut bandwidth) }
                        >= 0;
                if supported {
                    // SAFETY: The camera reported bandwidth option support.
                    let _ = unsafe {
                        (self.sdk.put_option)(
                            handle_pointer(handle),
                            OPTION_BANDWIDTH,
                            bandwidth.clamp(0, 100),
                        )
                    };
                }
                (supported, bandwidth.clamp(1, 100))
            });
        let exposure_range = IntegerRange {
            minimum: exposure_min as i64,
            maximum: exposure_max as i64,
            step: 1,
            default_value: exposure_default as i64,
        };
        let gain_range = IntegerRange {
            minimum: gain_min as i64,
            maximum: gain_max as i64,
            step: 1,
            default_value: gain_default as i64,
        };
        let controls = read_control_descriptors(
            &self.sdk,
            handle_pointer(handle),
            model,
            maximum_bit_depth,
            bayer,
            exposure_range,
            gain_range,
            bandwidth_supported,
            detected_bandwidth,
        );
        self.selected = Some(selected);
        self.handle = handle;
        self.bayer = bayer;
        self.controls = controls;
        self.maximum_bit_depth = maximum_bit_depth;
        self.model_flags = model.map_or(0, |model| model.flags);
        self.maximum_speed = model.map_or(0, |model| model.maximum_speed);
        self.requested_speed = self.maximum_speed.min(u16::MAX as u32) as u16;
        self.precise_frame_rate_supported =
            model.is_some_and(|model| model.flags & FLAG_PRECISE_FRAME_RATE != 0);
        self.bandwidth_supported = bandwidth_supported;
        self.requested_bandwidth = detected_bandwidth;
        self.requested_precise_frame_rate = 0;
        self.manual_exposure_pending = false;
        self.capabilities = CameraCapabilities {
            exposure_microseconds: exposure_range,
            gain: gain_range,
            roi: Roi {
                x: 0,
                y: 0,
                width: max_width,
                height: max_height,
            },
            pixel_formats,
            binning_modes: vec![1],
            pixel_size_micrometers: model.map_or(0.0, |model| model.pixel_size_micrometers),
            supports_cooling: model
                .is_some_and(|model| model.flags & (FLAG_TEC | FLAG_TEC_ON_OFF) != 0),
            supports_usb_bandwidth: bandwidth_supported,
            bayer_pattern: bayer,
            roi_x_alignment: 1,
            roi_y_alignment: 1,
            roi_width_alignment: 1,
            roi_height_alignment: 1,
        };
        self.settings = CameraSettings {
            exposure_microseconds: exposure_default as i64,
            gain: gain_default as i64,
            roi: self.capabilities.roi,
            binning: 1,
            pixel_format: self.capabilities.pixel_formats[0],
            requested_frames_per_second: 30.0,
        };
        Ok(())
    }

    fn disconnect(&mut self) {
        self.stop_streaming();
        if self.handle != 0 {
            self.close_handle(self.handle);
            self.handle = 0;
        }
        self.selected = None;
        self.controls.clear();
        self.model_flags = 0;
        self.maximum_speed = 0;
        self.requested_speed = 0;
        self.bandwidth_supported = false;
        self.requested_bandwidth = 100;
        self.requested_precise_frame_rate = 0;
        self.manual_exposure_pending = false;
    }

    fn is_connected(&self) -> bool {
        self.handle != 0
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
        if self.handle == 0 {
            return Err(CameraDriverError(
                "ToupTek camera is not connected".to_owned(),
            ));
        }
        let layout_changed = requested.roi != self.settings.roi
            || requested.binning != self.settings.binning
            || requested.pixel_format != self.settings.pixel_format;
        if layout_changed && self.is_streaming() {
            return Err(CameraDriverError(
                "stop preview before changing ToupTek ROI or pixel format".to_owned(),
            ));
        }
        if requested.binning != 1 {
            return Err(CameraDriverError(
                "the current ToupTek backend supports binning 1 only".to_owned(),
            ));
        }
        if !self
            .capabilities
            .pixel_formats
            .contains(&requested.pixel_format)
        {
            return Err(CameraDriverError(format!(
                "unsupported ToupTek pixel format {:?}",
                requested.pixel_format
            )));
        }
        let mut accepted = requested.clone();
        accepted.roi.x -= accepted.roi.x % 2;
        accepted.roi.y -= accepted.roi.y % 2;
        accepted.roi.width -= accepted.roi.width % 2;
        accepted.roi.height -= accepted.roi.height % 2;
        if accepted.roi.width == 0
            || accepted.roi.height == 0
            || accepted.roi.x + accepted.roi.width > self.capabilities.roi.width
            || accepted.roi.y + accepted.roi.height > self.capabilities.roi.height
        {
            return Err(CameraDriverError(
                "ToupTek ROI is outside the sensor".to_owned(),
            ));
        }
        accepted.exposure_microseconds = self
            .capabilities
            .exposure_microseconds
            .clamp(accepted.exposure_microseconds);
        accepted.gain = self.capabilities.gain.clamp(accepted.gain);
        let rgb = matches!(
            accepted.pixel_format,
            PixelFormat::Rgb24 | PixelFormat::Bgr24
        );
        let sixteen = matches!(
            accepted.pixel_format,
            PixelFormat::Mono16 | PixelFormat::Raw16
        );
        self.manual_exposure_pending = false;
        let auto_result = self.sdk.put_auto_exposure.map_or(0, |put_auto| {
            // SAFETY: handle is open.
            unsafe { put_auto(handle_pointer(self.handle), 0) }
        });
        let exposure_result = if auto_result >= 0 {
            // SAFETY: handle is open and the exposure was clamped.
            unsafe {
                (self.sdk.put_exposure)(
                    handle_pointer(self.handle),
                    accepted.exposure_microseconds as u32,
                )
            }
        } else {
            auto_result
        };
        let gain_result = if exposure_result >= 0 {
            // SAFETY: handle is open and the gain was clamped.
            unsafe { (self.sdk.put_gain)(handle_pointer(self.handle), accepted.gain as u16) }
        } else {
            exposure_result
        };
        if auto_result < 0 || exposure_result < 0 || gain_result < 0 {
            self.manual_exposure_pending = true;
        }
        // SAFETY: handle is open and option values are documented integers.
        check(
            unsafe {
                (self.sdk.put_option)(
                    handle_pointer(self.handle),
                    OPTION_RAW,
                    if rgb { 0 } else { 1 },
                )
            },
            "Toupcam_put_Option(RAW)",
        )?;
        check(
            unsafe {
                (self.sdk.put_option)(
                    handle_pointer(self.handle),
                    OPTION_BIT_DEPTH,
                    if sixteen { 1 } else { 0 },
                )
            },
            "Toupcam_put_Option(BITDEPTH)",
        )?;
        if rgb {
            check(
                unsafe { (self.sdk.put_option)(handle_pointer(self.handle), OPTION_RGB, 0) },
                "Toupcam_put_Option(RGB24)",
            )?;
        }
        check(
            unsafe {
                (self.sdk.put_roi)(
                    handle_pointer(self.handle),
                    accepted.roi.x,
                    accepted.roi.y,
                    accepted.roi.width,
                    accepted.roi.height,
                )
            },
            "Toupcam_put_Roi",
        )?;
        if self.bandwidth_supported {
            // SAFETY: handle is open and the bandwidth is a documented option.
            check(
                unsafe {
                    (self.sdk.put_option)(
                        handle_pointer(self.handle),
                        OPTION_BANDWIDTH,
                        self.requested_bandwidth,
                    )
                },
                "Toupcam_put_Option(BANDWIDTH)",
            )?;
            if let Some(get_option) = self.sdk.get_option {
                let mut applied = self.requested_bandwidth;
                // SAFETY: Output pointer is valid and the camera is open.
                let _ = unsafe {
                    get_option(handle_pointer(self.handle), OPTION_BANDWIDTH, &mut applied)
                };
                self.requested_bandwidth = applied.clamp(1, 100);
            }
        }
        if self.precise_frame_rate_supported {
            let mut minimum = 1;
            let mut maximum = 10;
            if let Some(get_option) = self.sdk.get_option {
                // SAFETY: Output pointers are valid and the camera is open.
                unsafe {
                    let _ = get_option(
                        handle_pointer(self.handle),
                        OPTION_MIN_PRECISE_FRAME_RATE,
                        &mut minimum,
                    );
                    let _ = get_option(
                        handle_pointer(self.handle),
                        OPTION_MAX_PRECISE_FRAME_RATE,
                        &mut maximum,
                    );
                }
            }
            maximum = maximum.max(minimum);
            let requested_tenths = (accepted.requested_frames_per_second.max(0.1) * 10.0)
                .round()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
            self.requested_precise_frame_rate = requested_tenths.clamp(minimum, maximum);
            accepted.requested_frames_per_second =
                self.requested_precise_frame_rate.max(1) as f64 / 10.0;
        } else if self.maximum_speed > 0
            && let Some(put_speed) = self.sdk.put_speed
        {
            let requested_speed = self
                .requested_speed
                .min(self.maximum_speed.min(u16::MAX as u32) as u16);
            // SAFETY: handle is open and the speed is within the model range.
            check(
                unsafe { put_speed(handle_pointer(self.handle), requested_speed) },
                "Toupcam_put_Speed",
            )?;
            if let Some(get_speed) = self.sdk.get_speed {
                let mut applied = requested_speed;
                // SAFETY: Output pointer is valid and the camera is open.
                if unsafe { get_speed(handle_pointer(self.handle), &mut applied) } >= 0 {
                    self.requested_speed = applied;
                }
            }
        }
        if let Some(put_real_time) = self.sdk.put_real_time {
            // Latest-frame mode is best effort across firmware versions.
            let _ = unsafe { put_real_time(handle_pointer(self.handle), 1) };
        }
        self.settings = accepted;
        Ok(self.settings.clone())
    }

    fn start_streaming(&mut self, sink: FrameSink) -> Result<(), CameraDriverError> {
        if self.handle == 0 {
            return Err(CameraDriverError(
                "ToupTek camera is not connected".to_owned(),
            ));
        }
        if self.join.is_some() {
            return Err(CameraDriverError(
                "ToupTek camera is already streaming".to_owned(),
            ));
        }
        self.stop.store(false, Ordering::Release);
        self.callback.pending_images.store(0, Ordering::Relaxed);
        self.callback.overflow_drops.store(0, Ordering::Relaxed);
        if let Some(put_real_time) = self.sdk.put_real_time {
            // SAFETY: handle is open.
            let _ = unsafe { put_real_time(handle_pointer(self.handle), 1) };
        }
        if let Some(flush) = self.sdk.flush {
            // SAFETY: handle is open.
            let _ = unsafe { flush(handle_pointer(self.handle)) };
        }
        let callback_ptr = Arc::as_ptr(&self.callback) as *mut c_void;
        // SAFETY: callback state is retained by the driver and thread.
        check(
            unsafe {
                (self.sdk.start)(handle_pointer(self.handle), toupcam_callback, callback_ptr)
            },
            "Toupcam_StartPullModeWithCallback",
        )?;
        let post_start = (|| -> Result<(), CameraDriverError> {
            if self.manual_exposure_pending {
                if let Some(put_auto_exposure) = self.sdk.put_auto_exposure {
                    // SAFETY: The camera has started streaming.
                    check(
                        unsafe { put_auto_exposure(handle_pointer(self.handle), 0) },
                        "Toupcam_put_AutoExpoEnable(after start)",
                    )?;
                }
                // SAFETY: The camera has started streaming and settings are valid.
                check(
                    unsafe {
                        (self.sdk.put_exposure)(
                            handle_pointer(self.handle),
                            self.settings.exposure_microseconds as u32,
                        )
                    },
                    "Toupcam_put_ExpoTime(after start)",
                )?;
                // SAFETY: The camera has started streaming and settings are valid.
                check(
                    unsafe {
                        (self.sdk.put_gain)(handle_pointer(self.handle), self.settings.gain as u16)
                    },
                    "Toupcam_put_ExpoAGain(after start)",
                )?;
                self.manual_exposure_pending = false;
            }
            if self.precise_frame_rate_supported && self.requested_precise_frame_rate > 0 {
                // SAFETY: Precise frame rate is a documented camera option.
                check(
                    unsafe {
                        (self.sdk.put_option)(
                            handle_pointer(self.handle),
                            OPTION_PRECISE_FRAME_RATE,
                            self.requested_precise_frame_rate,
                        )
                    },
                    "Toupcam_put_Option(PRECISE_FRAMERATE after start)",
                )?;
                let mut applied = self.requested_precise_frame_rate;
                if let Some(get_option) = self.sdk.get_option {
                    // SAFETY: Output pointer is valid and the camera is streaming.
                    let _ = unsafe {
                        get_option(
                            handle_pointer(self.handle),
                            OPTION_PRECISE_FRAME_RATE,
                            &mut applied,
                        )
                    };
                }
                self.requested_precise_frame_rate = applied;
                self.settings.requested_frames_per_second = applied.max(1) as f64 / 10.0;
            }
            Ok(())
        })();
        if let Err(error) = post_start {
            // SAFETY: StartPullModeWithCallback succeeded immediately above.
            unsafe {
                let _ = (self.sdk.stop)(handle_pointer(self.handle));
            }
            return Err(error);
        }
        self.streaming.store(true, Ordering::Release);
        let sdk = Arc::clone(&self.sdk);
        let callback = Arc::clone(&self.callback);
        let stop = Arc::clone(&self.stop);
        let streaming = Arc::clone(&self.streaming);
        let last_error = Arc::clone(&self.last_error);
        let settings = self.settings.clone();
        let bayer = self.bayer;
        let handle = self.handle;
        let join = thread::Builder::new()
            .name("planetcapture-touptek-stream".to_owned())
            .spawn(move || {
                let frame_bytes = settings.roi.width as usize
                    * settings.roi.height as usize
                    * settings.pixel_format.bytes_per_pixel() as usize;
                let mut buffer = vec![0_u8; frame_bytes];
                let mut sequence = 0_u64;
                while !stop.load(Ordering::Acquire) {
                    {
                        let guard = callback
                            .wake_mutex
                            .lock()
                            .expect("ToupTek wake mutex poisoned");
                        let _ = callback.wake.wait_timeout_while(
                            guard,
                            Duration::from_millis(250),
                            |_| {
                                callback.pending_images.load(Ordering::Acquire) == 0
                                    && !stop.load(Ordering::Acquire)
                            },
                        );
                    }
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if callback
                        .pending_images
                        .try_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                            value.checked_sub(1)
                        })
                        .is_err()
                    {
                        continue;
                    }
                    let mut info = FrameInfoV3::default();
                    // SAFETY: buffer is writable and large enough for the configured ROI.
                    let code = unsafe {
                        (sdk.pull)(
                            handle_pointer(handle),
                            buffer.as_mut_ptr() as *mut c_void,
                            0,
                            0,
                            -1,
                            &mut info,
                        )
                    };
                    if code < 0 {
                        continue;
                    }
                    let width = info.width.max(1);
                    let height = info.height.max(1);
                    let required = width as usize
                        * height as usize
                        * settings.pixel_format.bytes_per_pixel() as usize;
                    if required > buffer.len() {
                        if let Ok(mut target) = last_error.lock() {
                            *target = "ToupCam returned a frame larger than expected".to_owned();
                        }
                        break;
                    }
                    sequence = sequence.wrapping_add(1);
                    let descriptor = FrameDescriptor {
                        sequence,
                        width,
                        height,
                        stride_bytes: width * settings.pixel_format.bytes_per_pixel(),
                        pixel_format: settings.pixel_format,
                        bayer_pattern: if matches!(
                            settings.pixel_format,
                            PixelFormat::Rgb24 | PixelFormat::Bgr24
                        ) {
                            BayerPattern::None
                        } else {
                            bayer
                        },
                        received_at: Instant::now(),
                        utc_received_at: SystemTime::now(),
                    };
                    if let Ok(frame) = Frame::new(descriptor, buffer[..required].to_vec()) {
                        let _ = sink.try_send(Arc::new(frame));
                    }
                }
                streaming.store(false, Ordering::Release);
            })
            .map_err(|error| {
                CameraDriverError(format!("failed to start ToupTek stream: {error}"))
            })?;
        self.join = Some(join);
        Ok(())
    }

    fn stop_streaming(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.callback.wake.notify_all();
        if self.handle != 0 {
            // SAFETY: handle is open.
            unsafe {
                let _ = (self.sdk.stop)(handle_pointer(self.handle));
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        if self.handle != 0
            && let Some(flush) = self.sdk.flush
        {
            // SAFETY: handle is open.
            unsafe {
                let _ = flush(handle_pointer(self.handle));
            }
        }
        self.streaming.store(false, Ordering::Release);
    }

    fn is_streaming(&self) -> bool {
        self.streaming.load(Ordering::Acquire)
    }

    fn statistics(&self) -> CameraDriverStatistics {
        CameraDriverStatistics {
            frames_dropped_by_driver: self.callback.overflow_drops.load(Ordering::Relaxed),
            frames_dropped_by_sdk: 0,
            last_error: self
                .last_error
                .lock()
                .map(|error| error.clone())
                .unwrap_or_default(),
        }
    }

    fn camera_controls(&self) -> Vec<CameraControlDescriptor> {
        if self.handle == 0 {
            Vec::new()
        } else {
            self.controls.clone()
        }
    }

    fn camera_control(&self, id: i32) -> Result<CameraControlValue, CameraDriverError> {
        if self.handle == 0 {
            return Err(CameraDriverError(
                "ToupTek camera is not connected".to_owned(),
            ));
        }
        let descriptor = self
            .controls
            .iter()
            .find(|control| control.id == id)
            .ok_or_else(|| CameraDriverError(format!("unknown ToupTek camera control {id}")))?;
        let handle = handle_pointer(self.handle);
        if id == CONTROL_EXPOSURE {
            let mut value = 0_u32;
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { (self.sdk._get_exposure)(handle, &mut value) },
                "Toupcam_get_ExpoTime",
            )?;
            let mut automatic = 0;
            if descriptor.automatic_supported
                && let Some(get_auto_exposure) = self.sdk.get_auto_exposure
            {
                // SAFETY: Output pointer is valid and the camera is open.
                check(
                    unsafe { get_auto_exposure(handle, &mut automatic) },
                    "Toupcam_get_AutoExpoEnable",
                )?;
            }
            return Ok(CameraControlValue {
                id,
                value: value as i64,
                automatic: automatic != 0,
            });
        }
        if id == CONTROL_GAIN {
            let mut value = 0_u16;
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { (self.sdk._get_gain)(handle, &mut value) },
                "Toupcam_get_ExpoAGain",
            )?;
            return Ok(CameraControlValue {
                id,
                value: value as i64,
                automatic: false,
            });
        }
        if id == CONTROL_SPEED {
            let get_speed = self
                .sdk
                .get_speed
                .ok_or_else(|| CameraDriverError("Toupcam_get_Speed is unavailable".to_owned()))?;
            let mut value = 0_u16;
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { get_speed(handle, &mut value) },
                "Toupcam_get_Speed",
            )?;
            return Ok(CameraControlValue {
                id,
                value: value as i64,
                automatic: false,
            });
        }
        if id == CONTROL_AUTO_EXPOSURE_TARGET {
            let getter = self.sdk.get_auto_exposure_target.ok_or_else(|| {
                CameraDriverError("Toupcam_get_AutoExpoTarget is unavailable".to_owned())
            })?;
            let mut value = 0_u16;
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { getter(handle, &mut value) },
                "Toupcam_get_AutoExpoTarget",
            )?;
            return Ok(CameraControlValue {
                id,
                value: value as i64,
                automatic: false,
            });
        }
        if id == CONTROL_SENSOR_TEMPERATURE {
            let getter = self.sdk.get_temperature.ok_or_else(|| {
                CameraDriverError("Toupcam_get_Temperature is unavailable".to_owned())
            })?;
            let mut value = 0_i16;
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { getter(handle, &mut value) },
                "Toupcam_get_Temperature",
            )?;
            return Ok(CameraControlValue {
                id,
                value: value as i64,
                automatic: false,
            });
        }
        if id == CONTROL_TEMPERATURE || id == CONTROL_TINT {
            let getter = self.sdk.get_temperature_tint.ok_or_else(|| {
                CameraDriverError("Toupcam_get_TempTint is unavailable".to_owned())
            })?;
            let mut temperature = 0;
            let mut tint = 0;
            // SAFETY: Output pointers are valid and the camera is open.
            check(
                unsafe { getter(handle, &mut temperature, &mut tint) },
                "Toupcam_get_TempTint",
            )?;
            return Ok(CameraControlValue {
                id,
                value: if id == CONTROL_TEMPERATURE {
                    temperature as i64
                } else {
                    tint as i64
                },
                automatic: false,
            });
        }
        if (CONTROL_WHITE_BALANCE_RED..=CONTROL_WHITE_BALANCE_BLUE).contains(&id) {
            let getter = self.sdk.get_white_balance.ok_or_else(|| {
                CameraDriverError("Toupcam_get_WhiteBalanceGain is unavailable".to_owned())
            })?;
            let mut values = [0_i32; 3];
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { getter(handle, values.as_mut_ptr()) },
                "Toupcam_get_WhiteBalanceGain",
            )?;
            return Ok(CameraControlValue {
                id,
                value: values[(id - CONTROL_WHITE_BALANCE_RED) as usize] as i64,
                automatic: false,
            });
        }
        if (CONTROL_BLACK_BALANCE_RED..=CONTROL_BLACK_BALANCE_BLUE).contains(&id) {
            let getter = self.sdk.get_black_balance.ok_or_else(|| {
                CameraDriverError("Toupcam_get_BlackBalance is unavailable".to_owned())
            })?;
            let mut values = [0_u16; 3];
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { getter(handle, values.as_mut_ptr()) },
                "Toupcam_get_BlackBalance",
            )?;
            return Ok(CameraControlValue {
                id,
                value: values[(id - CONTROL_BLACK_BALANCE_RED) as usize] as i64,
                automatic: false,
            });
        }
        if id == CONTROL_AUTO_WHITE_BALANCE_ONCE || id == CONTROL_AUTO_BLACK_BALANCE_ONCE {
            return Ok(CameraControlValue {
                id,
                value: 0,
                automatic: false,
            });
        }
        if let Some(getter) = int_getter(&self.sdk, id) {
            let mut value = 0;
            // SAFETY: Output pointer is valid and the camera is open.
            check(unsafe { getter(handle, &mut value) }, "Toupcam_get_*")?;
            return Ok(CameraControlValue {
                id,
                value: value as i64,
                automatic: false,
            });
        }
        if let Some(option) = option_for_control(id) {
            let getter = self
                .sdk
                .get_option
                .ok_or_else(|| CameraDriverError("Toupcam_get_Option is unavailable".to_owned()))?;
            let mut value = 0;
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { getter(handle, option, &mut value) },
                "Toupcam_get_Option",
            )?;
            return Ok(CameraControlValue {
                id,
                value: value as i64,
                automatic: false,
            });
        }
        Err(CameraDriverError(format!(
            "ToupTek camera control {id} has no value reader"
        )))
    }

    fn set_camera_control(
        &mut self,
        id: i32,
        value: i64,
        automatic: bool,
    ) -> Result<CameraControlValue, CameraDriverError> {
        if self.handle == 0 {
            return Err(CameraDriverError(
                "ToupTek camera is not connected".to_owned(),
            ));
        }
        let descriptor = self
            .controls
            .iter()
            .find(|control| control.id == id)
            .cloned()
            .ok_or_else(|| CameraDriverError(format!("unknown ToupTek camera control {id}")))?;
        if !descriptor.writable {
            return Err(CameraDriverError(
                "ToupTek camera control is read-only".to_owned(),
            ));
        }
        let accepted = descriptor.range.clamp(value);
        let automatic = automatic && descriptor.automatic_supported;
        let handle = handle_pointer(self.handle);
        if id == CONTROL_EXPOSURE {
            if descriptor.automatic_supported
                && let Some(set_auto) = self.sdk.put_auto_exposure
            {
                // SAFETY: The camera is open and `accepted` was validated.
                check(
                    unsafe { set_auto(handle, i32::from(automatic)) },
                    "Toupcam_put_AutoExpoEnable",
                )?;
            }
            if automatic {
                return self.camera_control(id);
            }
            // SAFETY: The camera is open and `accepted` is in the SDK range.
            check(
                unsafe { (self.sdk.put_exposure)(handle, accepted as u32) },
                "Toupcam_put_ExpoTime",
            )?;
            self.settings.exposure_microseconds = accepted;
            self.manual_exposure_pending = false;
            return Ok(CameraControlValue {
                id,
                value: accepted,
                automatic: false,
            });
        }
        if id == CONTROL_GAIN {
            // SAFETY: The camera is open and `accepted` is in the SDK range.
            check(
                unsafe { (self.sdk.put_gain)(handle, accepted as u16) },
                "Toupcam_put_ExpoAGain",
            )?;
            self.settings.gain = accepted;
            return Ok(CameraControlValue {
                id,
                value: accepted,
                automatic: false,
            });
        }
        if id == CONTROL_SPEED {
            self.requested_speed = accepted as u16;
            if self.is_streaming() {
                return Ok(CameraControlValue {
                    id,
                    value: accepted,
                    automatic: false,
                });
            }
            let setter = self
                .sdk
                .put_speed
                .ok_or_else(|| CameraDriverError("Toupcam_put_Speed is unavailable".to_owned()))?;
            // SAFETY: The camera is open and the value is validated.
            check(
                unsafe { setter(handle, self.requested_speed) },
                "Toupcam_put_Speed",
            )?;
            return self.camera_control(id);
        }
        if id == CONTROL_AUTO_EXPOSURE_TARGET {
            let setter = self.sdk.put_auto_exposure_target.ok_or_else(|| {
                CameraDriverError("Toupcam_put_AutoExpoTarget is unavailable".to_owned())
            })?;
            // SAFETY: The camera is open and the value is validated.
            check(
                unsafe { setter(handle, accepted as u16) },
                "Toupcam_put_AutoExpoTarget",
            )?;
            return Ok(CameraControlValue {
                id,
                value: accepted,
                automatic: false,
            });
        }
        if id == CONTROL_TEMPERATURE || id == CONTROL_TINT {
            let (Some(getter), Some(setter)) =
                (self.sdk.get_temperature_tint, self.sdk.put_temperature_tint)
            else {
                return Err(CameraDriverError(
                    "ToupTek temperature and tint controls are unavailable".to_owned(),
                ));
            };
            let mut temperature = 6503;
            let mut tint = 1000;
            // SAFETY: Output pointers are valid and the camera is open.
            check(
                unsafe { getter(handle, &mut temperature, &mut tint) },
                "Toupcam_get_TempTint",
            )?;
            if id == CONTROL_TEMPERATURE {
                temperature = accepted as i32;
            } else {
                tint = accepted as i32;
            }
            // SAFETY: The camera is open and the paired values are valid.
            check(
                unsafe { setter(handle, temperature, tint) },
                "Toupcam_put_TempTint",
            )?;
            return Ok(CameraControlValue {
                id,
                value: accepted,
                automatic: false,
            });
        }
        if (CONTROL_WHITE_BALANCE_RED..=CONTROL_WHITE_BALANCE_BLUE).contains(&id) {
            let (Some(getter), Some(setter)) =
                (self.sdk.get_white_balance, self.sdk.put_white_balance)
            else {
                return Err(CameraDriverError(
                    "ToupTek white balance controls are unavailable".to_owned(),
                ));
            };
            let mut values = [0_i32; 3];
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { getter(handle, values.as_mut_ptr()) },
                "Toupcam_get_WhiteBalanceGain",
            )?;
            values[(id - CONTROL_WHITE_BALANCE_RED) as usize] = accepted as i32;
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { setter(handle, values.as_mut_ptr()) },
                "Toupcam_put_WhiteBalanceGain",
            )?;
            return Ok(CameraControlValue {
                id,
                value: accepted,
                automatic: false,
            });
        }
        if (CONTROL_BLACK_BALANCE_RED..=CONTROL_BLACK_BALANCE_BLUE).contains(&id) {
            let (Some(getter), Some(setter)) =
                (self.sdk.get_black_balance, self.sdk.put_black_balance)
            else {
                return Err(CameraDriverError(
                    "ToupTek black balance controls are unavailable".to_owned(),
                ));
            };
            let mut values = [0_u16; 3];
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { getter(handle, values.as_mut_ptr()) },
                "Toupcam_get_BlackBalance",
            )?;
            values[(id - CONTROL_BLACK_BALANCE_RED) as usize] = accepted as u16;
            // SAFETY: Output pointer is valid and the camera is open.
            check(
                unsafe { setter(handle, values.as_mut_ptr()) },
                "Toupcam_put_BlackBalance",
            )?;
            return Ok(CameraControlValue {
                id,
                value: accepted,
                automatic: false,
            });
        }
        if id == CONTROL_AUTO_WHITE_BALANCE_ONCE || id == CONTROL_AUTO_BLACK_BALANCE_ONCE {
            if !self.is_streaming() {
                return Err(CameraDriverError(
                    "start preview before running a one-shot balance".to_owned(),
                ));
            }
            if !matches!(
                self.settings.pixel_format,
                PixelFormat::Rgb24 | PixelFormat::Bgr24
            ) {
                return Err(CameraDriverError(
                    "RGB24 one-shot balance requires RGB24 output".to_owned(),
                ));
            }
            if id == CONTROL_AUTO_WHITE_BALANCE_ONCE {
                let operation = self.sdk.white_balance_once.ok_or_else(|| {
                    CameraDriverError("Toupcam_AwbOnce is unavailable".to_owned())
                })?;
                // SAFETY: The camera is streaming and the callback handles a
                // null context without dereferencing it.
                check(
                    unsafe { operation(handle, white_balance_once_callback, std::ptr::null_mut()) },
                    "Toupcam_AwbOnce",
                )?;
            } else {
                let operation = self.sdk.black_balance_once.ok_or_else(|| {
                    CameraDriverError("Toupcam_AbbOnce is unavailable".to_owned())
                })?;
                // SAFETY: The camera is streaming and the callback handles a
                // null context without dereferencing it.
                check(
                    unsafe { operation(handle, black_balance_once_callback, std::ptr::null_mut()) },
                    "Toupcam_AbbOnce",
                )?;
            }
            return Ok(CameraControlValue {
                id,
                value: 0,
                automatic: false,
            });
        }
        if let Some(setter) = int_setter(&self.sdk, id) {
            // SAFETY: The camera is open and the value is validated.
            check(unsafe { setter(handle, accepted as i32) }, "Toupcam_put_*")?;
            return Ok(CameraControlValue {
                id,
                value: accepted,
                automatic: false,
            });
        }
        let option = option_for_control(id).ok_or_else(|| {
            CameraDriverError(format!("ToupTek camera control {id} has no writer"))
        })?;
        if id == CONTROL_PRECISE_FRAME_RATE {
            self.requested_precise_frame_rate = accepted as i32;
            self.settings.requested_frames_per_second = accepted.max(1) as f64 / 10.0;
            return Ok(CameraControlValue {
                id,
                value: accepted,
                automatic: false,
            });
        }
        if id == CONTROL_BANDWIDTH {
            self.requested_bandwidth = accepted.clamp(1, 100) as i32;
            if self.is_streaming() {
                return Ok(CameraControlValue {
                    id,
                    value: self.requested_bandwidth as i64,
                    automatic: false,
                });
            }
        }
        // SAFETY: The camera is open and the option value is validated.
        check(
            unsafe { (self.sdk.put_option)(handle, option, accepted as i32) },
            "Toupcam_put_Option",
        )?;
        let mut read_back = accepted as i32;
        if let Some(get_option) = self.sdk.get_option {
            // SAFETY: Output pointer is valid and the camera is open.
            let _ = unsafe { get_option(handle, option, &mut read_back) };
        }
        if id == CONTROL_BANDWIDTH {
            self.requested_bandwidth = read_back.clamp(1, 100);
        }
        Ok(CameraControlValue {
            id,
            value: read_back as i64,
            automatic: false,
        })
    }
}

impl Drop for ToupTekDriver {
    fn drop(&mut self) {
        self.disconnect();
    }
}

unsafe extern "system" fn toupcam_callback(event: u32, context: *mut c_void) {
    if context.is_null() {
        return;
    }
    // SAFETY: The context points to the Arc<CallbackState> retained by the
    // driver and its capture thread for the complete callback lifetime.
    let state = unsafe { &*(context as *const CallbackState) };
    if event == EVENT_IMAGE {
        state.pending_images.store(1, Ordering::Release);
        state.wake.notify_one();
    } else if event == EVENT_FRONT_OVERFLOW || event == EVENT_BACK_OVERFLOW {
        state.overflow_drops.fetch_add(1, Ordering::Relaxed);
    }
}

fn model_snapshot(device: &DeviceV2) -> Option<ToupTekModel> {
    if device.model.is_null() {
        return None;
    }
    // SAFETY: `Toupcam_EnumV2` returned a model pointer that stays valid for
    // the duration of the enumeration call.
    let model = unsafe { &*device.model };
    let mut maximum_width = 0_u32;
    let mut maximum_height = 0_u32;
    for resolution in model
        .resolutions
        .iter()
        .take(model.preview.min(16) as usize)
    {
        maximum_width = maximum_width.max(resolution.width);
        maximum_height = maximum_height.max(resolution.height);
    }
    Some(ToupTekModel {
        flags: model.flag,
        pixel_size_micrometers: (model.pixel_size_x + model.pixel_size_y) as f64 / 2.0,
        maximum_width,
        maximum_height,
        maximum_speed: model.max_speed,
        maximum_fan_speed: model.max_fan_speed,
    })
}

fn maximum_bit_depth(model: Option<ToupTekModel>, reported: u32) -> u32 {
    let mut result = reported.max(8);
    if let Some(model) = model {
        if model.flags & FLAG_BIT_DEPTH_10 != 0 {
            result = result.max(10);
        }
        if model.flags & FLAG_BIT_DEPTH_12 != 0 {
            result = result.max(12);
        }
        if model.flags & FLAG_BIT_DEPTH_14 != 0 {
            result = result.max(14);
        }
        if model.flags & FLAG_BIT_DEPTH_16 != 0 {
            result = result.max(16);
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn read_control_descriptors(
    sdk: &ToupTekSdk,
    handle: *mut c_void,
    model: Option<ToupTekModel>,
    maximum_bit_depth: u32,
    bayer: BayerPattern,
    exposure_range: IntegerRange,
    gain_range: IntegerRange,
    bandwidth_supported: bool,
    bandwidth: i32,
) -> Vec<CameraControlDescriptor> {
    let auto_exposure_supported = match (sdk.get_auto_exposure, sdk.put_auto_exposure) {
        (Some(get), Some(_)) => {
            let mut value = 0;
            // SAFETY: Output pointer is valid and the camera is open.
            unsafe { get(handle, &mut value) >= 0 }
        }
        _ => false,
    };
    let mut controls = vec![
        control_descriptor(
            CONTROL_EXPOSURE,
            "exposure",
            "曝光",
            "相机曝光时间",
            exposure_range,
            "ms",
            0.001,
            3,
            auto_exposure_supported,
            true,
            true,
            false,
        ),
        control_descriptor(
            CONTROL_GAIN,
            "gain",
            "增益",
            "模拟增益",
            gain_range,
            "",
            1.0,
            0,
            false,
            true,
            true,
            false,
        ),
    ];

    let model_flags = model.map_or(0, |model| model.flags);
    if let Some(model) = model
        && model.maximum_speed > 0
        && model.flags & FLAG_PRECISE_FRAME_RATE == 0
    {
        controls.push(control_descriptor(
            CONTROL_SPEED,
            "readout_speed",
            "读取速度",
            "设备提供的离散读取档位",
            IntegerRange {
                minimum: 0,
                maximum: model.maximum_speed as i64,
                step: 1,
                default_value: 0,
            },
            "",
            1.0,
            0,
            false,
            sdk.put_speed.is_some(),
            true,
            false,
        ));
    }

    if let (Some(get), Some(_)) = (sdk.get_auto_exposure_target, sdk.put_auto_exposure_target) {
        let mut current = 120_u16;
        // SAFETY: Output pointer is valid and the camera is open.
        if unsafe { get(handle, &mut current) } >= 0 {
            controls.push(control_descriptor(
                CONTROL_AUTO_EXPOSURE_TARGET,
                "auto_exposure_target",
                "自动曝光目标",
                "自动曝光的目标亮度",
                IntegerRange {
                    minimum: 16,
                    maximum: 220,
                    step: 1,
                    default_value: current as i64,
                },
                "",
                1.0,
                0,
                false,
                true,
                false,
                false,
            ));
        }
    }

    if model_flags & FLAG_BLACK_LEVEL != 0 {
        let shift = maximum_bit_depth.saturating_sub(8).min(8);
        add_option_control(
            &mut controls,
            sdk,
            handle,
            CONTROL_BLACK_LEVEL,
            OPTION_BLACK_LEVEL,
            "black_level",
            "黑电平",
            "传感器暗场基线偏置",
            0,
            31_i64 << shift,
            0,
            "",
            1.0,
            0,
            true,
            true,
        );
    }

    if model_flags & FLAG_PRECISE_FRAME_RATE != 0 {
        let mut minimum = 1;
        let mut maximum = 1000;
        if let Some(get_option) = sdk.get_option {
            // SAFETY: Output pointers are valid and the camera is open.
            unsafe {
                let _ = get_option(handle, OPTION_MIN_PRECISE_FRAME_RATE, &mut minimum);
                let _ = get_option(handle, OPTION_MAX_PRECISE_FRAME_RATE, &mut maximum);
            }
        }
        add_option_control(
            &mut controls,
            sdk,
            handle,
            CONTROL_PRECISE_FRAME_RATE,
            OPTION_PRECISE_FRAME_RATE,
            "precise_frame_rate",
            "精确帧率",
            "硬件帧率目标的十倍值，应用后自动重启预览",
            minimum.max(1) as i64,
            maximum.max(minimum).max(1) as i64,
            maximum.max(1) as i64,
            "FPS",
            0.1,
            1,
            true,
            true,
        );
    }

    if bandwidth_supported {
        controls.push(control_descriptor(
            CONTROL_BANDWIDTH,
            "usb_bandwidth",
            "USB 带宽",
            "USB 传输带宽占用，降低会按比例限制满分辨率帧率",
            IntegerRange {
                minimum: 1,
                maximum: 100,
                step: 1,
                default_value: bandwidth.clamp(1, 100) as i64,
            },
            "%",
            1.0,
            0,
            false,
            true,
            true,
            false,
        ));
    }

    if model_flags & FLAG_CONVERSION_GAIN != 0 {
        add_option_control(
            &mut controls,
            sdk,
            handle,
            CONTROL_CONVERSION_GAIN,
            OPTION_CONVERSION_GAIN,
            "conversion_gain",
            "转换增益",
            "0=LCG，1=HCG，2=HDR",
            0,
            if model_flags & FLAG_CONVERSION_GAIN_HDR != 0 {
                2
            } else {
                1
            },
            0,
            "",
            1.0,
            0,
            true,
            false,
        );
    }
    if model_flags & FLAG_LOW_NOISE != 0 {
        add_option_control(
            &mut controls,
            sdk,
            handle,
            CONTROL_LOW_NOISE,
            OPTION_LOW_NOISE,
            "low_noise",
            "低噪声模式",
            "降低读出噪声，可能降低帧率",
            0,
            1,
            0,
            "",
            1.0,
            0,
            true,
            false,
        );
    }
    if model_flags & FLAG_TEMPERATURE != 0
        && let Some(get_temperature) = sdk.get_temperature
    {
        let mut current = 0_i16;
        // SAFETY: Output pointer is valid and the camera is open.
        if unsafe { get_temperature(handle, &mut current) } >= 0 {
            controls.push(control_descriptor(
                CONTROL_SENSOR_TEMPERATURE,
                "temperature",
                "传感器温度",
                "相机传感器当前温度",
                IntegerRange {
                    minimum: -2730,
                    maximum: 1000,
                    step: 1,
                    default_value: current as i64,
                },
                "°C",
                0.1,
                1,
                false,
                false,
                true,
                false,
            ));
        }
    }
    if model_flags & FLAG_FAN != 0
        && let Some(model) = model
        && model.maximum_fan_speed > 0
    {
        add_option_control(
            &mut controls,
            sdk,
            handle,
            CONTROL_FAN,
            OPTION_FAN,
            "fan",
            "风扇档位",
            "0=关闭，其他数值为风扇速度档位",
            0,
            model.maximum_fan_speed as i64,
            0,
            "",
            1.0,
            0,
            true,
            false,
        );
    }
    if model_flags & (FLAG_TEC | FLAG_TEC_ON_OFF) != 0 {
        add_option_control(
            &mut controls,
            sdk,
            handle,
            CONTROL_TEC,
            OPTION_TEC,
            "tec",
            "制冷开关",
            "热电制冷器开关",
            0,
            1,
            0,
            "",
            1.0,
            0,
            true,
            false,
        );
        add_option_control(
            &mut controls,
            sdk,
            handle,
            CONTROL_TEC_TARGET,
            OPTION_TEC_TARGET,
            "tec_target",
            "目标温度",
            "热电制冷器目标温度",
            -2730,
            1000,
            0,
            "°C",
            0.1,
            1,
            true,
            false,
        );
    }
    if model_flags & FLAG_HEAT != 0
        && let Some(get_option) = sdk.get_option
    {
        let mut maximum_heat = 0;
        // SAFETY: Output pointer is valid and the camera is open.
        if unsafe { get_option(handle, OPTION_HEAT_MAX, &mut maximum_heat) } >= 0
            && maximum_heat > 0
        {
            add_option_control(
                &mut controls,
                sdk,
                handle,
                CONTROL_HEAT,
                OPTION_HEAT,
                "anti_dew_heat",
                "防露加热",
                "传感器窗口防露加热档位",
                0,
                maximum_heat as i64,
                0,
                "",
                1.0,
                0,
                true,
                false,
            );
        }
    }

    add_option_control(
        &mut controls,
        sdk,
        handle,
        CONTROL_DEFECT_PIXEL,
        OPTION_DEFECT_PIXEL,
        "defect_pixel",
        "坏点校正",
        "相机 SDK 坏点校正开关",
        0,
        1,
        1,
        "",
        1.0,
        0,
        true,
        false,
    );
    add_option_control(
        &mut controls,
        sdk,
        handle,
        CONTROL_DENOISE,
        OPTION_DENOISE,
        "sdk_denoise",
        "SDK 降噪",
        "相机 SDK 降噪强度，RAW 模式可能不应用",
        0,
        100,
        0,
        "%",
        1.0,
        0,
        true,
        false,
    );
    add_option_control(
        &mut controls,
        sdk,
        handle,
        CONTROL_AUTO_EXPOSURE_THRESHOLD,
        OPTION_AUTO_EXPOSURE_THRESHOLD,
        "auto_exposure_threshold",
        "自动曝光阈值",
        "自动曝光调整阈值",
        2,
        15,
        5,
        "",
        1.0,
        0,
        true,
        false,
    );
    add_option_control(
        &mut controls,
        sdk,
        handle,
        CONTROL_POWER,
        OPTION_POWER,
        "power",
        "相机功耗",
        "相机当前功耗",
        0,
        100_000,
        0,
        "mW",
        1.0,
        0,
        false,
        false,
    );

    if model_flags & FLAG_ISP != 0 {
        add_int_control(
            &mut controls,
            handle,
            CONTROL_BRIGHTNESS,
            "brightness",
            "亮度",
            "SDK 图像亮度，RAW 模式不改变原始记录",
            -255,
            255,
            0,
            false,
            sdk.get_brightness,
            sdk.put_brightness,
        );
        add_int_control(
            &mut controls,
            handle,
            CONTROL_CONTRAST,
            "contrast",
            "对比度",
            "SDK 图像对比度，RAW 模式不改变原始记录",
            -255,
            255,
            0,
            false,
            sdk.get_contrast,
            sdk.put_contrast,
        );
        add_int_control(
            &mut controls,
            handle,
            CONTROL_GAMMA,
            "gamma",
            "伽马",
            "SDK 图像伽马，RAW 模式不改变原始记录",
            20,
            180,
            100,
            false,
            sdk.get_gamma,
            sdk.put_gamma,
        );
        add_int_control(
            &mut controls,
            handle,
            CONTROL_HORIZONTAL_FLIP,
            "horizontal_flip",
            "水平翻转",
            "相机输出水平翻转",
            0,
            1,
            0,
            false,
            sdk.get_horizontal_flip,
            sdk.put_horizontal_flip,
        );
        add_int_control(
            &mut controls,
            handle,
            CONTROL_VERTICAL_FLIP,
            "vertical_flip",
            "垂直翻转",
            "相机输出垂直翻转",
            0,
            1,
            0,
            false,
            sdk.get_vertical_flip,
            sdk.put_vertical_flip,
        );
        if bayer != BayerPattern::None {
            add_int_control(
                &mut controls,
                handle,
                CONTROL_HUE,
                "hue",
                "色调",
                "SDK 色调，RAW 模式不改变原始记录",
                -180,
                180,
                0,
                false,
                sdk.get_hue,
                sdk.put_hue,
            );
            add_int_control(
                &mut controls,
                handle,
                CONTROL_SATURATION,
                "saturation",
                "饱和度",
                "SDK 饱和度，RAW 模式不改变原始记录",
                0,
                255,
                128,
                false,
                sdk.get_saturation,
                sdk.put_saturation,
            );
            add_int_control(
                &mut controls,
                handle,
                CONTROL_MONOCHROME,
                "monochrome",
                "彩色转灰度",
                "SDK 单色输出开关，RAW 模式不改变原始记录",
                0,
                1,
                0,
                false,
                sdk.get_monochrome,
                sdk.put_monochrome,
            );
            if let (Some(get), Some(_)) = (sdk.get_temperature_tint, sdk.put_temperature_tint) {
                let mut temperature = 6503;
                let mut tint = 1000;
                // SAFETY: Output pointers are valid and the camera is open.
                if unsafe { get(handle, &mut temperature, &mut tint) } >= 0 {
                    controls.push(control_descriptor(
                        CONTROL_TEMPERATURE,
                        "white_balance_temperature",
                        "白平衡色温",
                        "SDK 白平衡色温，RAW 模式不改变原始记录",
                        IntegerRange {
                            minimum: 2000,
                            maximum: 15_000,
                            step: 1,
                            default_value: temperature as i64,
                        },
                        "K",
                        1.0,
                        0,
                        false,
                        true,
                        false,
                        false,
                    ));
                    controls.push(control_descriptor(
                        CONTROL_TINT,
                        "white_balance_tint",
                        "白平衡色调",
                        "SDK 白平衡色调，RAW 模式不改变原始记录",
                        IntegerRange {
                            minimum: 200,
                            maximum: 2500,
                            step: 1,
                            default_value: tint as i64,
                        },
                        "",
                        1.0,
                        0,
                        false,
                        true,
                        false,
                        false,
                    ));
                }
            }
        }
    }

    if bayer != BayerPattern::None {
        if let (Some(get), Some(put)) = (sdk.get_white_balance, sdk.put_white_balance) {
            let _ = put;
            let mut gains = [0_i32; 3];
            // SAFETY: Output pointer is valid and the camera is open.
            if unsafe { get(handle, gains.as_mut_ptr()) } >= 0 {
                for (offset, (id, key, name)) in [
                    (
                        CONTROL_WHITE_BALANCE_RED,
                        "white_balance_red",
                        "RGB24 白平衡·红",
                    ),
                    (
                        CONTROL_WHITE_BALANCE_GREEN,
                        "white_balance_green",
                        "RGB24 白平衡·绿",
                    ),
                    (
                        CONTROL_WHITE_BALANCE_BLUE,
                        "white_balance_blue",
                        "RGB24 白平衡·蓝",
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    controls.push(control_descriptor(
                        id,
                        key,
                        name,
                        "SDK RGB 白平衡增益，RAW 模式不改变原始记录",
                        IntegerRange {
                            minimum: -127,
                            maximum: 127,
                            step: 1,
                            default_value: gains[offset] as i64,
                        },
                        "",
                        1.0,
                        0,
                        false,
                        true,
                        false,
                        false,
                    ));
                }
            }
        }
        if let (Some(get), Some(put)) = (sdk.get_black_balance, sdk.put_black_balance) {
            let _ = put;
            let mut offsets = [0_u16; 3];
            // SAFETY: Output pointer is valid and the camera is open.
            if unsafe { get(handle, offsets.as_mut_ptr()) } >= 0 {
                for (offset, (id, key, name)) in [
                    (
                        CONTROL_BLACK_BALANCE_RED,
                        "black_balance_red",
                        "RGB24 黑平衡·红",
                    ),
                    (
                        CONTROL_BLACK_BALANCE_GREEN,
                        "black_balance_green",
                        "RGB24 黑平衡·绿",
                    ),
                    (
                        CONTROL_BLACK_BALANCE_BLUE,
                        "black_balance_blue",
                        "RGB24 黑平衡·蓝",
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    controls.push(control_descriptor(
                        id,
                        key,
                        name,
                        "暗场 RGB 通道扣除量，RAW 模式不改变原始记录",
                        IntegerRange {
                            minimum: 0,
                            maximum: 65_535,
                            step: 1,
                            default_value: offsets[offset] as i64,
                        },
                        "",
                        1.0,
                        0,
                        false,
                        true,
                        false,
                        false,
                    ));
                }
            }
        }
        if sdk.white_balance_once.is_some() {
            controls.push(control_descriptor(
                CONTROL_AUTO_WHITE_BALANCE_ONCE,
                "auto_white_balance_once",
                "RGB24 单次白平衡",
                "预览运行时由相机 SDK 对当前画面执行一次白平衡",
                IntegerRange {
                    minimum: 0,
                    maximum: 1,
                    step: 1,
                    default_value: 0,
                },
                "",
                1.0,
                0,
                false,
                true,
                false,
                true,
            ));
        }
        if sdk.black_balance_once.is_some() {
            controls.push(control_descriptor(
                CONTROL_AUTO_BLACK_BALANCE_ONCE,
                "auto_black_balance_once",
                "RGB24 单次黑平衡",
                "遮光并运行预览后，由相机 SDK 对当前暗场执行一次黑平衡",
                IntegerRange {
                    minimum: 0,
                    maximum: 1,
                    step: 1,
                    default_value: 0,
                },
                "",
                1.0,
                0,
                false,
                true,
                false,
                true,
            ));
        }
    }

    controls
}

#[allow(clippy::too_many_arguments)]
fn add_int_control(
    controls: &mut Vec<CameraControlDescriptor>,
    handle: *mut c_void,
    id: i32,
    key: &str,
    name: &str,
    description: &str,
    minimum: i64,
    maximum: i64,
    fallback: i64,
    visible: bool,
    getter: Option<GetInt>,
    setter: Option<PutInt>,
) {
    let Some(getter) = getter else {
        return;
    };
    let mut current = fallback as i32;
    // SAFETY: Output pointer is valid and the camera is open.
    if unsafe { getter(handle, &mut current) } < 0 {
        return;
    }
    controls.push(control_descriptor(
        id,
        key,
        name,
        description,
        IntegerRange {
            minimum,
            maximum,
            step: 1,
            default_value: current as i64,
        },
        "",
        1.0,
        0,
        false,
        setter.is_some(),
        visible,
        false,
    ));
}

#[allow(clippy::too_many_arguments)]
fn add_option_control(
    controls: &mut Vec<CameraControlDescriptor>,
    sdk: &ToupTekSdk,
    handle: *mut c_void,
    id: i32,
    option: u32,
    key: &str,
    name: &str,
    description: &str,
    minimum: i64,
    maximum: i64,
    fallback: i64,
    unit: &str,
    display_scale: f64,
    display_decimals: u32,
    writable: bool,
    visible: bool,
) {
    let Some(get_option) = sdk.get_option else {
        return;
    };
    let mut current = fallback as i32;
    // SAFETY: Output pointer is valid and the camera is open.
    if unsafe { get_option(handle, option, &mut current) } < 0 {
        return;
    }
    controls.push(control_descriptor(
        id,
        key,
        name,
        description,
        IntegerRange {
            minimum,
            maximum,
            step: 1,
            default_value: current as i64,
        },
        unit,
        display_scale,
        display_decimals,
        false,
        writable,
        visible,
        false,
    ));
}

#[allow(clippy::too_many_arguments)]
fn control_descriptor(
    id: i32,
    key: &str,
    name: &str,
    description: &str,
    range: IntegerRange,
    unit: &str,
    display_scale: f64,
    display_decimals: u32,
    automatic_supported: bool,
    writable: bool,
    visible: bool,
    momentary: bool,
) -> CameraControlDescriptor {
    CameraControlDescriptor {
        id,
        key: key.to_owned(),
        display_name: name.to_owned(),
        description: description.to_owned(),
        range,
        unit: unit.to_owned(),
        display_scale,
        display_decimals,
        automatic_supported,
        writable,
        visible_by_default: visible,
        momentary,
    }
}

const fn option_for_control(id: i32) -> Option<u32> {
    match id {
        CONTROL_BLACK_LEVEL => Some(OPTION_BLACK_LEVEL),
        CONTROL_BANDWIDTH => Some(OPTION_BANDWIDTH),
        CONTROL_PRECISE_FRAME_RATE => Some(OPTION_PRECISE_FRAME_RATE),
        CONTROL_FAN => Some(OPTION_FAN),
        CONTROL_TEC => Some(OPTION_TEC),
        CONTROL_TEC_TARGET => Some(OPTION_TEC_TARGET),
        CONTROL_HEAT => Some(OPTION_HEAT),
        CONTROL_LOW_NOISE => Some(OPTION_LOW_NOISE),
        CONTROL_DEFECT_PIXEL => Some(OPTION_DEFECT_PIXEL),
        CONTROL_DENOISE => Some(OPTION_DENOISE),
        CONTROL_CONVERSION_GAIN => Some(OPTION_CONVERSION_GAIN),
        CONTROL_AUTO_EXPOSURE_THRESHOLD => Some(OPTION_AUTO_EXPOSURE_THRESHOLD),
        CONTROL_POWER => Some(OPTION_POWER),
        _ => None,
    }
}

const fn int_getter(sdk: &ToupTekSdk, id: i32) -> Option<GetInt> {
    match id {
        CONTROL_BRIGHTNESS => sdk.get_brightness,
        CONTROL_CONTRAST => sdk.get_contrast,
        CONTROL_GAMMA => sdk.get_gamma,
        CONTROL_HUE => sdk.get_hue,
        CONTROL_SATURATION => sdk.get_saturation,
        CONTROL_HORIZONTAL_FLIP => sdk.get_horizontal_flip,
        CONTROL_VERTICAL_FLIP => sdk.get_vertical_flip,
        CONTROL_MONOCHROME => sdk.get_monochrome,
        _ => None,
    }
}

const fn int_setter(sdk: &ToupTekSdk, id: i32) -> Option<PutInt> {
    match id {
        CONTROL_BRIGHTNESS => sdk.put_brightness,
        CONTROL_CONTRAST => sdk.put_contrast,
        CONTROL_GAMMA => sdk.put_gamma,
        CONTROL_HUE => sdk.put_hue,
        CONTROL_SATURATION => sdk.put_saturation,
        CONTROL_HORIZONTAL_FLIP => sdk.put_horizontal_flip,
        CONTROL_VERTICAL_FLIP => sdk.put_vertical_flip,
        CONTROL_MONOCHROME => sdk.put_monochrome,
        _ => None,
    }
}

unsafe extern "system" fn white_balance_once_callback(
    _temperature: i32,
    _tint: i32,
    _context: *mut c_void,
) {
}

unsafe extern "system" fn black_balance_once_callback(_offsets: *const u16, _context: *mut c_void) {
}

fn handle_pointer(handle: usize) -> *mut c_void {
    handle as *mut c_void
}

fn map_bayer(value: u32) -> BayerPattern {
    match value {
        value if value == fourcc(b'R', b'G', b'G', b'B') => BayerPattern::Rggb,
        value if value == fourcc(b'G', b'R', b'B', b'G') => BayerPattern::Grbg,
        value if value == fourcc(b'G', b'B', b'R', b'G') => BayerPattern::Gbrg,
        value if value == fourcc(b'B', b'G', b'G', b'R') => BayerPattern::Bggr,
        _ => BayerPattern::None,
    }
}

const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    a as u32 | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

fn wide_to_string(value: &[u16]) -> String {
    let length = value
        .iter()
        .position(|item| *item == 0)
        .unwrap_or(value.len());
    std::ffi::OsString::from_wide(&value[..length])
        .to_string_lossy()
        .into_owned()
}

fn wide_c_string(value: &[u16]) -> [u16; 65] {
    let mut result = [0_u16; 65];
    let length = value
        .iter()
        .position(|item| *item == 0)
        .unwrap_or(value.len().min(64));
    result[..length].copy_from_slice(&value[..length]);
    result
}

fn find_runtime() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PLANETCAPTURE_TOUPTEK_RUNTIME") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(executable) = std::env::current_exe()
        && let Some(parent) = executable.parent()
    {
        let candidate = parent.join("toupcam.dll");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    for candidate in [
        Path::new("D:/N.I.N.A. - Nighttime Imaging 'N' Astronomy/External/x64/ToupTek/toupcam.dll"),
        Path::new(
            "C:/Program Files/N.I.N.A. - Nighttime Imaging 'N' Astronomy/External/x64/ToupTek/toupcam.dll",
        ),
        Path::new("C:/Program Files/ToupTek/ToupSky/x64/toupcam.dll"),
    ] {
        if candidate.is_file() {
            return Some(candidate.to_path_buf());
        }
    }
    Some(PathBuf::from("toupcam.dll"))
}

fn check(code: c_long, operation: &str) -> Result<(), CameraDriverError> {
    if code < 0 {
        Err(CameraDriverError(format!(
            "{operation} failed with HRESULT {code}"
        )))
    } else {
        Ok(())
    }
}

unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, CameraDriverError> {
    // SAFETY: The caller guarantees the symbol and type match the vendor ABI,
    // and AsiSdk retains the library for the copied function pointer lifetime.
    unsafe {
        library
            .get::<T>(name)
            .map(|symbol| *symbol)
            .map_err(|error| {
                CameraDriverError(format!(
                    "missing ToupTek symbol {}: {error}",
                    String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
                ))
            })
    }
}

unsafe fn optional_symbol<T: Copy>(library: &Library, name: &[u8]) -> Option<T> {
    // SAFETY: Optional symbols use the same vendor ABI contract as `symbol`.
    unsafe { library.get::<T>(name).ok().map(|symbol| *symbol) }
}
