use crate::camera::{
    CameraCapabilities, CameraControlDescriptor, CameraControlValue, CameraDriverInfo,
    CameraSettings, IntegerRange, Roi,
};
use crate::driver::{CameraDriver, CameraDriverError, CameraDriverStatistics, FrameSink};
use crate::frame::{BayerPattern, Frame, FrameDescriptor, PixelFormat};
use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const QHY_SUCCESS: u32 = 0;
const CONTROL_BRIGHTNESS: i32 = 0;
const CONTROL_CONTRAST: i32 = 1;
const CONTROL_WBR: i32 = 2;
const CONTROL_WBB: i32 = 3;
const CONTROL_WBG: i32 = 4;
const CONTROL_GAMMA: i32 = 5;
const CONTROL_GAIN: i32 = 6;
const CONTROL_OFFSET: i32 = 7;
const CONTROL_EXPOSURE: i32 = 8;
const CONTROL_SPEED: i32 = 9;
const CONTROL_USB_TRAFFIC: i32 = 12;
const CONTROL_ROW_NOISE_RE: i32 = 13;
const CONTROL_CURRENT_TEMPERATURE: i32 = 14;
const CONTROL_CURRENT_PWM: i32 = 15;
const CONTROL_MANUAL_PWM: i32 = 16;
const CONTROL_COOLER: i32 = 18;
const CAM_COLOR: i32 = 20;
const CAM_BIN1X1: i32 = 21;
const CAM_BIN2X2: i32 = 22;
const CAM_BIN3X3: i32 = 23;
const CAM_BIN4X4: i32 = 24;
const CAM_8BITS: i32 = 34;
const CAM_16BITS: i32 = 35;
const CAM_IS_COLOR: i32 = 59;
const CAM_HUMIDITY: i32 = 62;
const CAM_PRESSURE: i32 = 63;
const CAM_SENSOR_STATUS: i32 = 67;
const CAM_BIN6X6: i32 = 75;
const CAM_BIN8X8: i32 = 76;
const CONTROL_REMOVE_RBI: i32 = 79;
const CONTROL_GLOBAL_RESET: i32 = 80;
const QHY_3A_AUTO_EXPOSURE: i32 = 39;
const CONTROL_AUTO_EXPOSURE: i32 = 88;
const CONTROL_AUTO_EXP_TARGET: i32 = 89;
const CONTROL_AUTO_EXP_SAMPLE_AREA: i32 = 90;
const CONTROL_AUTO_EXP_MAX_MS: i32 = 91;
const CONTROL_AUTO_EXP_MAX_GAIN: i32 = 92;
const CONTROL_AUTO_WHITE_BALANCE: i32 = 1024;
const CONTROL_IMAGE_STABILIZATION: i32 = 1030;
const CONTROL_DEFECT_PIXEL: i32 = 1032;
const CONTROL_DEFECT_PIXEL_VALUE: i32 = 1033;
const CONTROL_HDR: i32 = 1034;
const BAYER_GB: u32 = 1;
const BAYER_GR: u32 = 2;
const BAYER_BG: u32 = 3;
const BAYER_RG: u32 = 4;
const PREFIX: &str = "qhy:";
const DEFAULT_BUFFER_BUDGET: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct ControlPresentation {
    id: i32,
    key: &'static str,
    display_name: &'static str,
    unit: &'static str,
    scale: f64,
    raw_scale: f64,
    decimals: u32,
    writable: bool,
    visible: bool,
    fallback: IntegerRange,
}

const CONTROL_PRESENTATIONS: [ControlPresentation; 30] = [
    ControlPresentation {
        id: CONTROL_EXPOSURE,
        key: "exposure",
        display_name: "曝光",
        unit: "ms",
        scale: 0.001,
        raw_scale: 1.0,
        decimals: 3,
        writable: true,
        visible: true,
        fallback: IntegerRange {
            minimum: 1,
            maximum: 3_600_000_000,
            step: 1,
            default_value: 10_000,
        },
    },
    ControlPresentation {
        id: CONTROL_GAIN,
        key: "gain",
        display_name: "增益",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: true,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 1000,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_OFFSET,
        key: "offset",
        display_name: "偏置",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: true,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 255,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_SPEED,
        key: "readout_speed",
        display_name: "读取速度",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: true,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 10,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_USB_TRAFFIC,
        key: "usb_traffic",
        display_name: "USB 带宽",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: true,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 100,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_COOLER,
        key: "cooler_target",
        display_name: "制冷目标",
        unit: "°C",
        scale: 0.01,
        raw_scale: 100.0,
        decimals: 2,
        writable: true,
        visible: true,
        fallback: IntegerRange {
            minimum: -10_000,
            maximum: 5000,
            step: 10,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_CURRENT_TEMPERATURE,
        key: "temperature",
        display_name: "传感器温度",
        unit: "°C",
        scale: 0.01,
        raw_scale: 100.0,
        decimals: 2,
        writable: false,
        visible: true,
        fallback: IntegerRange {
            minimum: -10_000,
            maximum: 10_000,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_CURRENT_PWM,
        key: "cooler_power",
        display_name: "制冷功率",
        unit: "%",
        scale: 100.0 / 255.0,
        raw_scale: 1.0,
        decimals: 1,
        writable: false,
        visible: true,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 255,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_MANUAL_PWM,
        key: "cooler_power_set",
        display_name: "手动制冷功率",
        unit: "%",
        scale: 100.0 / 255.0,
        raw_scale: 1.0,
        decimals: 1,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 255,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_BRIGHTNESS,
        key: "brightness",
        display_name: "亮度",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: -255,
            maximum: 255,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_CONTRAST,
        key: "contrast",
        display_name: "对比度",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: -255,
            maximum: 255,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_GAMMA,
        key: "gamma",
        display_name: "伽马",
        unit: "",
        scale: 0.01,
        raw_scale: 100.0,
        decimals: 2,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 10,
            maximum: 1000,
            step: 1,
            default_value: 100,
        },
    },
    ControlPresentation {
        id: CONTROL_WBR,
        key: "white_balance_red",
        display_name: "白平衡·红",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 255,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_WBG,
        key: "white_balance_green",
        display_name: "白平衡·绿",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 255,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_WBB,
        key: "white_balance_blue",
        display_name: "白平衡·蓝",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 255,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_ROW_NOISE_RE,
        key: "row_noise_reduction",
        display_name: "行噪声抑制",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 1,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CAM_HUMIDITY,
        key: "humidity",
        display_name: "相机腔湿度",
        unit: "%",
        scale: 0.01,
        raw_scale: 100.0,
        decimals: 2,
        writable: false,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 10_000,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CAM_PRESSURE,
        key: "pressure",
        display_name: "相机腔气压",
        unit: "mbar",
        scale: 0.1,
        raw_scale: 10.0,
        decimals: 1,
        writable: false,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 20_000,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CAM_SENSOR_STATUS,
        key: "sensor_status",
        display_name: "传感器状态",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: false,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 9,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_REMOVE_RBI,
        key: "remove_rbi",
        display_name: "RBI 清除",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 1,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_GLOBAL_RESET,
        key: "global_reset",
        display_name: "全局复位模式",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 1,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_AUTO_EXP_TARGET,
        key: "auto_exposure_target",
        display_name: "自动曝光目标",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 255,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_AUTO_EXP_SAMPLE_AREA,
        key: "auto_exposure_area",
        display_name: "自动曝光区域",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 3,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_AUTO_EXP_MAX_MS,
        key: "auto_exposure_max_ms",
        display_name: "自动曝光上限",
        unit: "ms",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 1,
            maximum: 3_600_000,
            step: 1,
            default_value: 1000,
        },
    },
    ControlPresentation {
        id: CONTROL_AUTO_EXP_MAX_GAIN,
        key: "auto_gain_max",
        display_name: "自动增益上限",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 1000,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_AUTO_WHITE_BALANCE,
        key: "auto_white_balance",
        display_name: "自动白平衡",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 1,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_IMAGE_STABILIZATION,
        key: "image_stabilization",
        display_name: "图像稳定",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 1,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_DEFECT_PIXEL,
        key: "defect_pixel",
        display_name: "坏点校正",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 1,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_DEFECT_PIXEL_VALUE,
        key: "defect_pixel_level",
        display_name: "坏点校正强度",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 100,
            step: 1,
            default_value: 0,
        },
    },
    ControlPresentation {
        id: CONTROL_HDR,
        key: "hdr",
        display_name: "HDR 合成",
        unit: "",
        scale: 1.0,
        raw_scale: 1.0,
        decimals: 0,
        writable: true,
        visible: false,
        fallback: IntegerRange {
            minimum: 0,
            maximum: 2,
            step: 1,
            default_value: 0,
        },
    },
];

type InitResource = unsafe extern "system" fn() -> u32;
type ReleaseResource = unsafe extern "system" fn() -> u32;
type Scan = unsafe extern "system" fn() -> u32;
type GetId = unsafe extern "system" fn(u32, *mut c_char) -> u32;
type GetModel = unsafe extern "system" fn(*mut c_char, *mut c_char) -> u32;
type Open = unsafe extern "system" fn(*mut c_char) -> *mut c_void;
type Close = unsafe extern "system" fn(*mut c_void) -> u32;
type SetStreamMode = unsafe extern "system" fn(*mut c_void, u8) -> u32;
type InitCamera = unsafe extern "system" fn(*mut c_void) -> u32;
type IsControlAvailable = unsafe extern "system" fn(*mut c_void, i32) -> u32;
type SetParameter = unsafe extern "system" fn(*mut c_void, i32, f64) -> u32;
type GetParameter = unsafe extern "system" fn(*mut c_void, i32) -> f64;
type GetParameterRange =
    unsafe extern "system" fn(*mut c_void, i32, *mut f64, *mut f64, *mut f64) -> u32;
type SetResolution = unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32) -> u32;
type GetMemoryLength = unsafe extern "system" fn(*mut c_void) -> u32;
type BeginLive = unsafe extern "system" fn(*mut c_void) -> u32;
type GetLiveFrame =
    unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32, *mut u32, *mut u32, *mut u8) -> u32;
type StopLive = unsafe extern "system" fn(*mut c_void) -> u32;
type SetBinMode = unsafe extern "system" fn(*mut c_void, u32, u32) -> u32;
type SetBitsMode = unsafe extern "system" fn(*mut c_void, u32) -> u32;
type GetChipInfo = unsafe extern "system" fn(
    *mut c_void,
    *mut f64,
    *mut f64,
    *mut u32,
    *mut u32,
    *mut f64,
    *mut f64,
    *mut u32,
) -> u32;
type GetEffectiveArea =
    unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32, *mut u32, *mut u32) -> u32;

struct QhySdk {
    _library: Library,
    init_resource: InitResource,
    release_resource: ReleaseResource,
    scan: Scan,
    get_id: GetId,
    get_model: GetModel,
    open: Open,
    close: Close,
    set_stream_mode: SetStreamMode,
    init_camera: InitCamera,
    control_available: IsControlAvailable,
    set_parameter: SetParameter,
    get_parameter: GetParameter,
    get_parameter_range: GetParameterRange,
    set_resolution: SetResolution,
    get_memory_length: GetMemoryLength,
    begin_live: BeginLive,
    get_live_frame: GetLiveFrame,
    stop_live: StopLive,
    set_bin_mode: SetBinMode,
    set_bits_mode: SetBitsMode,
    get_chip_info: GetChipInfo,
    get_effective_area: GetEffectiveArea,
}

impl QhySdk {
    fn load() -> Result<Self, CameraDriverError> {
        let path = find_runtime()?;
        // SAFETY: The library remains loaded for the lifetime of every copied
        // function pointer.
        unsafe {
            let library = Library::new(&path).map_err(|error| {
                CameraDriverError(format!("unable to load {}: {error}", path.display()))
            })?;
            Ok(Self {
                init_resource: symbol(&library, b"InitQHYCCDResource\0")?,
                release_resource: symbol(&library, b"ReleaseQHYCCDResource\0")?,
                scan: symbol(&library, b"ScanQHYCCD\0")?,
                get_id: symbol(&library, b"GetQHYCCDId\0")?,
                get_model: symbol(&library, b"GetQHYCCDModel\0")?,
                open: symbol(&library, b"OpenQHYCCD\0")?,
                close: symbol(&library, b"CloseQHYCCD\0")?,
                set_stream_mode: symbol(&library, b"SetQHYCCDStreamMode\0")?,
                init_camera: symbol(&library, b"InitQHYCCD\0")?,
                control_available: symbol(&library, b"IsQHYCCDControlAvailable\0")?,
                set_parameter: symbol(&library, b"SetQHYCCDParam\0")?,
                get_parameter: symbol(&library, b"GetQHYCCDParam\0")?,
                get_parameter_range: symbol(&library, b"GetQHYCCDParamMinMaxStep\0")?,
                set_resolution: symbol(&library, b"SetQHYCCDResolution\0")?,
                get_memory_length: symbol(&library, b"GetQHYCCDMemLength\0")?,
                begin_live: symbol(&library, b"BeginQHYCCDLive\0")?,
                get_live_frame: symbol(&library, b"GetQHYCCDLiveFrame\0")?,
                stop_live: symbol(&library, b"StopQHYCCDLive\0")?,
                set_bin_mode: symbol(&library, b"SetQHYCCDBinMode\0")?,
                set_bits_mode: symbol(&library, b"SetQHYCCDBitsMode\0")?,
                get_chip_info: symbol(&library, b"GetQHYCCDChipInfo\0")?,
                get_effective_area: symbol(&library, b"GetQHYCCDEffectiveArea\0")?,
                _library: library,
            })
        }
    }
}

unsafe impl Send for QhySdk {}
unsafe impl Sync for QhySdk {}

struct QhyResource {
    sdk: Arc<QhySdk>,
}

impl Drop for QhyResource {
    fn drop(&mut self) {
        let _guard = sdk_lock();
        // SAFETY: The SDK is initialized for this resource and remains loaded
        // through the field drop after this release call.
        unsafe {
            let _ = (self.sdk.release_resource)();
        }
    }
}

static QHY_SDK_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static QHY_RESOURCE: OnceLock<Mutex<Option<Weak<QhyResource>>>> = OnceLock::new();

fn sdk_lock() -> MutexGuard<'static, ()> {
    QHY_SDK_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn acquire_resource() -> Result<Arc<QhyResource>, CameraDriverError> {
    let slot = QHY_RESOURCE.get_or_init(|| Mutex::new(None));
    let mut slot = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(resource) = slot.as_ref().and_then(Weak::upgrade) {
        return Ok(resource);
    }
    let sdk = Arc::new(QhySdk::load()?);
    {
        let _guard = sdk_lock();
        // SAFETY: Initialization is serialized across all QHY driver instances.
        check(unsafe { (sdk.init_resource)() }, "InitQHYCCDResource")?;
    }
    let resource = Arc::new(QhyResource { sdk });
    *slot = Some(Arc::downgrade(&resource));
    Ok(resource)
}

#[derive(Clone, Copy)]
struct QhySensor {
    bayer: BayerPattern,
    color: bool,
}

pub struct QhyDriver {
    resource: Option<Arc<QhyResource>>,
    descriptors: Vec<CameraDriverInfo>,
    selected: Option<usize>,
    handle: usize,
    capabilities: CameraCapabilities,
    settings: CameraSettings,
    sensor: Option<QhySensor>,
    exposure_available: bool,
    gain_available: bool,
    controls: Vec<CameraControlDescriptor>,
    stop: Arc<AtomicBool>,
    streaming: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    dropped: Arc<AtomicU64>,
    last_error: Arc<Mutex<String>>,
    buffer_budget: usize,
}

impl QhyDriver {
    pub fn detect() -> Result<Self, CameraDriverError> {
        let resource = acquire_resource()?;
        let mut driver = Self {
            resource: Some(resource),
            descriptors: Vec::new(),
            selected: None,
            handle: 0,
            capabilities: CameraCapabilities::default(),
            settings: CameraSettings::default(),
            sensor: None,
            exposure_available: false,
            gain_available: false,
            controls: Vec::new(),
            stop: Arc::new(AtomicBool::new(false)),
            streaming: Arc::new(AtomicBool::new(false)),
            join: None,
            dropped: Arc::new(AtomicU64::new(0)),
            last_error: Arc::new(Mutex::new(String::new())),
            buffer_budget: DEFAULT_BUFFER_BUDGET,
        };
        driver.descriptors = driver.scan_cameras()?;
        Ok(driver)
    }

    pub fn available_cameras() -> Result<Vec<CameraDriverInfo>, CameraDriverError> {
        Ok(Self::detect()?.descriptors.clone())
    }

    fn scan_cameras(&self) -> Result<Vec<CameraDriverInfo>, CameraDriverError> {
        let resource = self.resource.as_ref().ok_or_else(|| {
            CameraDriverError("QHY SDK resource has not been initialized".to_owned())
        })?;
        let sdk = &resource.sdk;
        let _guard = sdk_lock();
        // SAFETY: The SDK resource is initialized and scanning is serialized.
        let count = unsafe { (sdk.scan)() };
        if count == u32::MAX {
            return Ok(Vec::new());
        }
        let mut result = Vec::with_capacity(count.min(128) as usize);
        for index in 0..count {
            let mut id_buffer = [0_i8; 128];
            // SAFETY: The output buffer matches the SDK's documented minimum.
            if unsafe { (sdk.get_id)(index, id_buffer.as_mut_ptr()) } != QHY_SUCCESS {
                continue;
            }
            let id = c_buffer_to_string(&id_buffer);
            if id.is_empty() {
                continue;
            }
            let mut model_buffer = [0_i8; 128];
            let model_result = {
                let id_pointer = id_buffer.as_mut_ptr();
                // SAFETY: Both buffers are writable and NUL terminated.
                unsafe { (sdk.get_model)(id_pointer, model_buffer.as_mut_ptr()) }
            };
            let model = if model_result == QHY_SUCCESS {
                c_buffer_to_string(&model_buffer)
            } else {
                String::new()
            };
            result.push(CameraDriverInfo {
                id: format!("{PREFIX}{id}"),
                display_name: if model.is_empty() { id } else { model },
                driver_name: "QHYCCD SDK".to_owned(),
            });
        }
        Ok(result)
    }

    fn sdk(&self) -> Result<&Arc<QhySdk>, CameraDriverError> {
        self.resource
            .as_ref()
            .map(|resource| &resource.sdk)
            .ok_or_else(|| CameraDriverError("QHY SDK is not loaded".to_owned()))
    }

    fn close_handle(&self, handle: usize) {
        if handle == 0 {
            return;
        }
        let Ok(sdk) = self.sdk() else {
            return;
        };
        let _guard = sdk_lock();
        // SAFETY: The handle was returned by OpenQHYCCD and is closed once.
        unsafe {
            let _ = (sdk.close)(handle_pointer(handle));
        }
    }
}

impl CameraDriver for QhyDriver {
    fn info(&self) -> CameraDriverInfo {
        self.selected
            .and_then(|index| self.descriptors.get(index))
            .cloned()
            .unwrap_or(CameraDriverInfo {
                id: "qhy:none".to_owned(),
                display_name: "QHYCCD camera".to_owned(),
                driver_name: "QHYCCD SDK".to_owned(),
            })
    }

    fn enumerate(&self) -> Vec<CameraDriverInfo> {
        self.descriptors.clone()
    }

    fn connect(&mut self, camera_id: &str) -> Result<(), CameraDriverError> {
        let selected = self
            .descriptors
            .iter()
            .position(|camera| camera.id == camera_id)
            .ok_or_else(|| {
                CameraDriverError("selected QHY camera is no longer connected".to_owned())
            })?;
        let native_id = camera_id
            .strip_prefix(PREFIX)
            .ok_or_else(|| CameraDriverError("selected device is not a QHY camera".to_owned()))?;
        if native_id.is_empty() {
            return Err(CameraDriverError(
                "QHY camera identifier is empty".to_owned(),
            ));
        }
        self.disconnect();
        let resource = acquire_resource()?;
        let sdk = Arc::clone(&resource.sdk);
        let id = CString::new(native_id)
            .map_err(|_| CameraDriverError("QHY camera identifier contains NUL".to_owned()))?;
        let sdk_guard = sdk_lock();
        let handle_value = {
            let mut id = id.into_bytes_with_nul();
            // SAFETY: The mutable C string is valid for the duration of Open.
            let pointer = unsafe { (sdk.open)(id.as_mut_ptr().cast()) };
            if pointer.is_null() {
                return Err(CameraDriverError("OpenQHYCCD failed".to_owned()));
            }
            pointer as usize
        };
        let configured = self.configure_connected(&resource, selected, handle_value);
        drop(sdk_guard);
        if let Err(error) = configured {
            let _guard = sdk_lock();
            // SAFETY: The handle was opened above and configuration failed.
            unsafe {
                let _ = (sdk.close)(handle_pointer(handle_value));
            }
            return Err(error);
        }
        Ok(())
    }

    fn disconnect(&mut self) {
        self.stop_streaming();
        if self.handle != 0 {
            self.close_handle(self.handle);
            self.handle = 0;
        }
        self.selected = None;
        self.sensor = None;
        self.controls.clear();
        self.resource = None;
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
            return Err(CameraDriverError("QHY camera is not connected".to_owned()));
        }
        if self.is_streaming() {
            return Err(CameraDriverError(
                "stop preview before changing QHY camera settings".to_owned(),
            ));
        }
        if !self.capabilities.binning_modes.contains(&requested.binning) {
            return Err(CameraDriverError(format!(
                "unsupported QHY binning mode {}",
                requested.binning
            )));
        }
        if !self
            .capabilities
            .pixel_formats
            .contains(&requested.pixel_format)
        {
            return Err(CameraDriverError(format!(
                "unsupported QHY pixel format {:?}",
                requested.pixel_format
            )));
        }
        let mut accepted = requested.clone();
        let maximum_width = self.capabilities.roi.width / accepted.binning;
        let maximum_height = self.capabilities.roi.height / accepted.binning;
        accepted.roi.x = align_down(accepted.roi.x, 2);
        accepted.roi.y = align_down(accepted.roi.y, 2);
        accepted.roi.width = align_down(accepted.roi.width, 2);
        accepted.roi.height = align_down(accepted.roi.height, 2);
        if accepted.roi.width == 0
            || accepted.roi.height == 0
            || accepted.roi.x + accepted.roi.width > maximum_width
            || accepted.roi.y + accepted.roi.height > maximum_height
        {
            return Err(CameraDriverError(
                "QHY ROI is outside the binned sensor".to_owned(),
            ));
        }
        accepted.exposure_microseconds = self
            .capabilities
            .exposure_microseconds
            .clamp(accepted.exposure_microseconds);
        accepted.gain = self.capabilities.gain.clamp(accepted.gain);
        let sdk = Arc::clone(self.sdk()?);
        let _guard = sdk_lock();
        // SAFETY: The camera is connected and values were validated.
        unsafe {
            check(
                (sdk.set_bin_mode)(
                    handle_pointer(self.handle),
                    accepted.binning,
                    accepted.binning,
                ),
                "SetQHYCCDBinMode",
            )?;
            let bits = if matches!(
                accepted.pixel_format,
                PixelFormat::Mono16 | PixelFormat::Raw16
            ) {
                16
            } else {
                8
            };
            check(
                (sdk.set_bits_mode)(handle_pointer(self.handle), bits),
                "SetQHYCCDBitsMode",
            )?;
            check(
                (sdk.set_resolution)(
                    handle_pointer(self.handle),
                    accepted.roi.x,
                    accepted.roi.y,
                    accepted.roi.width,
                    accepted.roi.height,
                ),
                "SetQHYCCDResolution",
            )?;
            if self.exposure_available {
                check(
                    (sdk.set_parameter)(
                        handle_pointer(self.handle),
                        CONTROL_EXPOSURE,
                        accepted.exposure_microseconds as f64,
                    ),
                    "SetQHYCCDParam(exposure)",
                )?;
            }
            if self.gain_available {
                check(
                    (sdk.set_parameter)(
                        handle_pointer(self.handle),
                        CONTROL_GAIN,
                        accepted.gain as f64,
                    ),
                    "SetQHYCCDParam(gain)",
                )?;
            }
        }
        self.settings = accepted.clone();
        Ok(accepted)
    }

    fn start_streaming(&mut self, sink: FrameSink) -> Result<(), CameraDriverError> {
        if self.handle == 0 {
            return Err(CameraDriverError("QHY camera is not connected".to_owned()));
        }
        if self.join.is_some() {
            return Err(CameraDriverError(
                "QHY camera is already streaming".to_owned(),
            ));
        }
        let settings = self.settings.clone();
        let sensor = self
            .sensor
            .ok_or_else(|| CameraDriverError("QHY sensor information is missing".to_owned()))?;
        let sdk = Arc::clone(self.sdk()?);
        let handle = self.handle;
        let buffer_bytes = {
            let _guard = sdk_lock();
            // SAFETY: The camera is open and live mode is being started once.
            check(
                unsafe { (sdk.begin_live)(handle_pointer(handle)) },
                "BeginQHYCCDLive",
            )?;
            let required = settings.roi.width as usize
                * settings.roi.height as usize
                * settings.pixel_format.bytes_per_pixel() as usize;
            // SAFETY: The camera is open.
            let advertised = unsafe { (sdk.get_memory_length)(handle_pointer(handle)) } as usize;
            advertised.max(required)
        };
        self.stop.store(false, Ordering::Release);
        self.streaming.store(true, Ordering::Release);
        let stop = Arc::clone(&self.stop);
        let streaming = Arc::clone(&self.streaming);
        let last_error = Arc::clone(&self.last_error);
        let dropped = Arc::clone(&self.dropped);
        let thread_sdk = Arc::clone(&sdk);
        let join = thread::Builder::new()
            .name("planetcapture-qhy-stream".to_owned())
            .spawn(move || {
                run_stream(
                    thread_sdk,
                    handle,
                    settings,
                    sensor,
                    buffer_bytes,
                    sink,
                    stop,
                    streaming,
                    dropped,
                    last_error,
                );
            })
            .map_err(|error| {
                let _guard = sdk_lock();
                // SAFETY: Live mode was started immediately before this spawn.
                unsafe {
                    let _ = (sdk.stop_live)(handle_pointer(handle));
                }
                CameraDriverError(format!("failed to start QHY stream thread: {error}"))
            })?;
        self.join = Some(join);
        Ok(())
    }

    fn stop_streaming(&mut self) {
        self.stop.store(true, Ordering::Release);
        if self.handle != 0
            && let Ok(sdk) = self.sdk()
        {
            let _guard = sdk_lock();
            // SAFETY: The camera remains open while this driver owns it.
            unsafe {
                let _ = (sdk.stop_live)(handle_pointer(self.handle));
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.streaming.store(false, Ordering::Release);
    }

    fn is_streaming(&self) -> bool {
        self.streaming.load(Ordering::Acquire)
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
        if self.handle == 0 {
            Vec::new()
        } else {
            self.controls.clone()
        }
    }

    fn camera_control(&self, id: i32) -> Result<CameraControlValue, CameraDriverError> {
        if self.handle == 0 {
            return Err(CameraDriverError("QHY camera is not connected".to_owned()));
        }
        let descriptor = self
            .controls
            .iter()
            .find(|control| control.id == id)
            .ok_or_else(|| CameraDriverError(format!("unknown QHY camera control {id}")))?;
        let presentation = presentation_for(id)
            .ok_or_else(|| CameraDriverError(format!("unsupported QHY camera control {id}")))?;
        let sdk = Arc::clone(self.sdk()?);
        let _guard = sdk_lock();
        let automatic = id == CONTROL_EXPOSURE
            && descriptor.automatic_supported
            && auto_exposure_control(&sdk, handle_pointer(self.handle)).is_some_and(|control| {
                // SAFETY: The camera is open and the SDK mutex is held.
                unsafe { (sdk.get_parameter)(handle_pointer(self.handle), control) != 0.0 }
            });
        // SAFETY: The camera is open and the SDK mutex is held.
        let value = unsafe { (sdk.get_parameter)(handle_pointer(self.handle), id) };
        Ok(CameraControlValue {
            id,
            value: scaled_raw_value(value, presentation.raw_scale),
            automatic,
        })
    }

    fn set_camera_control(
        &mut self,
        id: i32,
        value: i64,
        automatic: bool,
    ) -> Result<CameraControlValue, CameraDriverError> {
        if self.handle == 0 {
            return Err(CameraDriverError("QHY camera is not connected".to_owned()));
        }
        let descriptor = self
            .controls
            .iter()
            .find(|control| control.id == id)
            .cloned()
            .ok_or_else(|| CameraDriverError(format!("unknown QHY camera control {id}")))?;
        if !descriptor.writable {
            return Err(CameraDriverError(
                "QHY camera control is read-only".to_owned(),
            ));
        }
        let presentation = presentation_for(id)
            .ok_or_else(|| CameraDriverError(format!("unsupported QHY camera control {id}")))?;
        let accepted = descriptor.range.clamp(value);
        let sdk = Arc::clone(self.sdk()?);
        let pointer = handle_pointer(self.handle);
        let _guard = sdk_lock();
        let automatic = automatic && descriptor.automatic_supported;
        if id == CONTROL_EXPOSURE
            && descriptor.automatic_supported
            && let Some(auto_control) = auto_exposure_control(&sdk, pointer)
        {
            // SAFETY: The camera is open and the SDK mutex is held.
            check(
                unsafe {
                    (sdk.set_parameter)(pointer, auto_control, if automatic { 1.0 } else { 0.0 })
                },
                "SetQHYCCDParam(auto exposure)",
            )?;
        }
        if !(id == CONTROL_EXPOSURE && automatic) {
            let sdk_value = accepted as f64 / presentation.raw_scale;
            // SAFETY: The camera is open, the control is writable, and the
            // SDK mutex is held.
            check(
                unsafe { (sdk.set_parameter)(pointer, id, sdk_value) },
                "SetQHYCCDParam",
            )?;
        }
        // SAFETY: The camera is open and the SDK mutex is held.
        let read_back = unsafe { (sdk.get_parameter)(pointer, id) };
        let read_back = scaled_raw_value(read_back, presentation.raw_scale);
        if id == CONTROL_EXPOSURE {
            self.settings.exposure_microseconds = read_back;
        } else if id == CONTROL_GAIN {
            self.settings.gain = read_back;
        }
        Ok(CameraControlValue {
            id,
            value: read_back,
            automatic,
        })
    }

    fn set_frame_buffer_budget_bytes(&mut self, bytes: usize) {
        self.buffer_budget = bytes.max(4 * 1024 * 1024);
    }

    fn frame_buffer_budget_bytes(&self) -> usize {
        self.buffer_budget
    }
}

impl QhyDriver {
    fn configure_connected(
        &mut self,
        resource: &Arc<QhyResource>,
        selected: usize,
        handle: usize,
    ) -> Result<(), CameraDriverError> {
        let sdk = &resource.sdk;
        let pointer = handle_pointer(handle);
        // SAFETY: The SDK is initialized and the handle is open. All output
        // pointers below refer to initialized local variables.
        unsafe {
            check((sdk.set_stream_mode)(pointer, 1), "SetQHYCCDStreamMode")?;
            check((sdk.init_camera)(pointer), "InitQHYCCD")?;

            let mut chip_width = 0.0;
            let mut chip_height = 0.0;
            let mut width = 0_u32;
            let mut height = 0_u32;
            let mut pixel_width = 0.0;
            let mut pixel_height = 0.0;
            let mut bits = 0_u32;
            check(
                (sdk.get_chip_info)(
                    pointer,
                    &mut chip_width,
                    &mut chip_height,
                    &mut width,
                    &mut height,
                    &mut pixel_width,
                    &mut pixel_height,
                    &mut bits,
                ),
                "GetQHYCCDChipInfo",
            )?;
            let _ = chip_width;
            let _ = chip_height;

            let mut effective_x = 0_u32;
            let mut effective_y = 0_u32;
            let mut effective_width = width;
            let mut effective_height = height;
            if (sdk.get_effective_area)(
                pointer,
                &mut effective_x,
                &mut effective_y,
                &mut effective_width,
                &mut effective_height,
            ) == QHY_SUCCESS
                && effective_width > 0
                && effective_height > 0
            {
                effective_x = 0;
                effective_y = 0;
            } else {
                effective_x = 0;
                effective_y = 0;
                effective_width = width;
                effective_height = height;
            }
            let bayer = bayer_pattern(sdk, pointer);
            let color = bayer != BayerPattern::None
                || (sdk.control_available)(pointer, CAM_IS_COLOR) == QHY_SUCCESS;
            let mut pixel_formats = Vec::new();
            if (sdk.control_available)(pointer, CAM_8BITS) == QHY_SUCCESS || bits <= 8 {
                pixel_formats.push(if color {
                    PixelFormat::Raw8
                } else {
                    PixelFormat::Mono8
                });
            }
            if (sdk.control_available)(pointer, CAM_16BITS) == QHY_SUCCESS || bits > 8 {
                pixel_formats.push(if color {
                    PixelFormat::Raw16
                } else {
                    PixelFormat::Mono16
                });
            }
            if pixel_formats.is_empty() {
                pixel_formats.push(if color {
                    PixelFormat::Raw16
                } else {
                    PixelFormat::Mono16
                });
            }

            let mut binning_modes = Vec::new();
            for (control, binning) in [
                (CAM_BIN1X1, 1),
                (CAM_BIN2X2, 2),
                (CAM_BIN3X3, 3),
                (CAM_BIN4X4, 4),
                (CAM_BIN6X6, 6),
                (CAM_BIN8X8, 8),
            ] {
                if (sdk.control_available)(pointer, control) == QHY_SUCCESS {
                    binning_modes.push(binning);
                }
            }
            if binning_modes.is_empty() {
                binning_modes.push(1);
            }

            let exposure_available =
                (sdk.control_available)(pointer, CONTROL_EXPOSURE) == QHY_SUCCESS;
            let gain_available = (sdk.control_available)(pointer, CONTROL_GAIN) == QHY_SUCCESS;
            let controls = read_control_descriptors(sdk, pointer);
            let exposure_range = controls
                .iter()
                .find(|control| control.id == CONTROL_EXPOSURE)
                .map_or_else(
                    || {
                        presentation_for(CONTROL_EXPOSURE)
                            .expect("QHY exposure presentation exists")
                            .fallback
                    },
                    |control| control.range,
                );
            let gain_range = controls
                .iter()
                .find(|control| control.id == CONTROL_GAIN)
                .map_or_else(
                    || {
                        presentation_for(CONTROL_GAIN)
                            .expect("QHY gain presentation exists")
                            .fallback
                    },
                    |control| control.range,
                );
            let initial_exposure = if exposure_available {
                (sdk.get_parameter)(pointer, CONTROL_EXPOSURE).round() as i64
            } else {
                exposure_range.default_value
            };
            let initial_gain = if gain_available {
                (sdk.get_parameter)(pointer, CONTROL_GAIN).round() as i64
            } else {
                gain_range.default_value
            };

            self.resource = Some(Arc::clone(resource));
            self.selected = Some(selected);
            self.handle = handle;
            self.exposure_available = exposure_available;
            self.gain_available = gain_available;
            self.sensor = Some(QhySensor { bayer, color });
            self.controls = controls;
            self.capabilities = CameraCapabilities {
                exposure_microseconds: exposure_range,
                gain: gain_range,
                roi: Roi {
                    x: 0,
                    y: 0,
                    width: effective_width.max(1),
                    height: effective_height.max(1),
                },
                pixel_formats: pixel_formats.clone(),
                binning_modes,
                pixel_size_micrometers: (pixel_width + pixel_height) / 2.0,
                supports_cooling: (sdk.control_available)(pointer, 18) == QHY_SUCCESS,
                supports_usb_bandwidth: (sdk.control_available)(pointer, 12) == QHY_SUCCESS,
                bayer_pattern: bayer,
                roi_x_alignment: 1,
                roi_y_alignment: 1,
                roi_width_alignment: 1,
                roi_height_alignment: 1,
            };
            self.settings = CameraSettings {
                exposure_microseconds: exposure_range.clamp(initial_exposure),
                gain: gain_range.clamp(initial_gain),
                roi: Roi {
                    x: effective_x,
                    y: effective_y,
                    width: effective_width.max(1),
                    height: effective_height.max(1),
                },
                binning: 1,
                pixel_format: pixel_formats[0],
                requested_frames_per_second: 30.0,
            };
            self.dropped.store(0, Ordering::Relaxed);
            if let Ok(mut target) = self.last_error.lock() {
                target.clear();
            }
        }
        Ok(())
    }
}

impl Drop for QhyDriver {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_stream(
    sdk: Arc<QhySdk>,
    handle: usize,
    settings: CameraSettings,
    sensor: QhySensor,
    buffer_bytes: usize,
    sink: FrameSink,
    stop: Arc<AtomicBool>,
    streaming: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    last_error: Arc<Mutex<String>>,
) {
    let mut buffer = vec![0_u8; buffer_bytes];
    let mut sequence = 0_u64;
    let requested_fps = settings.requested_frames_per_second.clamp(0.1, 1000.0);
    let frame_period = Duration::from_secs_f64(1.0 / requested_fps);
    let mut next_frame = Instant::now();
    while !stop.load(Ordering::Acquire) {
        let mut width = 0_u32;
        let mut height = 0_u32;
        let mut bits = 0_u32;
        let mut channels = 0_u32;
        let result = {
            let _guard = sdk_lock();
            // SAFETY: The buffer is writable for the advertised SDK memory
            // length retained by the driver when streaming started.
            unsafe {
                (sdk.get_live_frame)(
                    handle_pointer(handle),
                    &mut width,
                    &mut height,
                    &mut bits,
                    &mut channels,
                    buffer.as_mut_ptr(),
                )
            }
        };
        if result != QHY_SUCCESS {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        let pixel_format = match (sensor.color, bits > 8) {
            (true, true) => PixelFormat::Raw16,
            (true, false) => PixelFormat::Raw8,
            (false, true) => PixelFormat::Mono16,
            (false, false) => PixelFormat::Mono8,
        };
        let channel_count = channels.max(1) as usize;
        let actual_bytes = width as usize
            * height as usize
            * channel_count
            * pixel_format.bytes_per_pixel() as usize;
        if actual_bytes > buffer.len() {
            if let Ok(mut target) = last_error.lock() {
                *target = "QHY SDK returned a frame larger than its advertised buffer".to_owned();
            }
            break;
        }
        sequence = sequence.wrapping_add(1);
        let descriptor = FrameDescriptor {
            sequence,
            width: width.max(1),
            height: height.max(1),
            stride_bytes: width.max(1) * channel_count as u32 * pixel_format.bytes_per_pixel(),
            pixel_format,
            bayer_pattern: sensor.bayer,
            received_at: Instant::now(),
            utc_received_at: SystemTime::now(),
        };
        match Frame::new(descriptor, buffer[..actual_bytes].to_vec()) {
            Ok(frame) => {
                if sink.try_send(Arc::new(frame)).is_err() {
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
        next_frame += frame_period;
        let now = Instant::now();
        if next_frame > now {
            thread::sleep(next_frame - now);
        } else {
            next_frame = now;
        }
    }
    streaming.store(false, Ordering::Release);
}

fn presentation_for(id: i32) -> Option<&'static ControlPresentation> {
    CONTROL_PRESENTATIONS
        .iter()
        .find(|presentation| presentation.id == id)
}

fn auto_exposure_control(sdk: &QhySdk, handle: *mut c_void) -> Option<i32> {
    [CONTROL_AUTO_EXPOSURE, QHY_3A_AUTO_EXPOSURE]
        .into_iter()
        .find(|control| {
            // SAFETY: The caller holds the SDK mutex and the camera is open.
            (unsafe { (sdk.control_available)(handle, *control) }) == QHY_SUCCESS
        })
}

fn read_control_descriptors(sdk: &QhySdk, handle: *mut c_void) -> Vec<CameraControlDescriptor> {
    let auto_exposure = auto_exposure_control(sdk, handle);
    let mut controls = Vec::with_capacity(CONTROL_PRESENTATIONS.len());
    for presentation in CONTROL_PRESENTATIONS {
        // SAFETY: The caller holds the SDK mutex and the camera is open.
        if unsafe { (sdk.control_available)(handle, presentation.id) } != QHY_SUCCESS {
            continue;
        }
        let mut sdk_minimum = presentation.fallback.minimum as f64 / presentation.raw_scale;
        let mut sdk_maximum = presentation.fallback.maximum as f64 / presentation.raw_scale;
        let mut sdk_step = presentation.fallback.step as f64 / presentation.raw_scale;
        // SAFETY: Output pointers are valid and the camera is open.
        let range_result = unsafe {
            (sdk.get_parameter_range)(
                handle,
                presentation.id,
                &mut sdk_minimum,
                &mut sdk_maximum,
                &mut sdk_step,
            )
        };
        if range_result != QHY_SUCCESS {
            sdk_minimum = presentation.fallback.minimum as f64 / presentation.raw_scale;
            sdk_maximum = presentation.fallback.maximum as f64 / presentation.raw_scale;
            sdk_step = presentation.fallback.step as f64 / presentation.raw_scale;
        }
        // SAFETY: The camera is open and this control was reported available.
        let sdk_current = unsafe { (sdk.get_parameter)(handle, presentation.id) };
        let range = build_control_range(
            presentation.fallback,
            presentation.raw_scale,
            sdk_minimum,
            sdk_maximum,
            sdk_step,
            sdk_current,
            presentation.writable,
        );
        controls.push(CameraControlDescriptor {
            id: presentation.id,
            key: presentation.key.to_owned(),
            display_name: presentation.display_name.to_owned(),
            description: format!("QHYCCD SDK 动态提供：{}", presentation.display_name),
            range,
            unit: presentation.unit.to_owned(),
            display_scale: presentation.scale,
            display_decimals: presentation.decimals,
            automatic_supported: presentation.id == CONTROL_EXPOSURE && auto_exposure.is_some(),
            writable: presentation.writable,
            visible_by_default: presentation.visible,
            momentary: false,
        });
    }
    controls
}

fn build_control_range(
    fallback: IntegerRange,
    raw_scale: f64,
    sdk_minimum: f64,
    sdk_maximum: f64,
    sdk_step: f64,
    sdk_current: f64,
    writable: bool,
) -> IntegerRange {
    let scale = raw_scale.max(f64::EPSILON);
    let range_is_valid = sdk_minimum.is_finite()
        && sdk_maximum.is_finite()
        && sdk_step.is_finite()
        && sdk_maximum >= sdk_minimum;
    let minimum = if range_is_valid {
        (sdk_minimum * scale).round() as i64
    } else {
        fallback.minimum
    };
    let mut maximum = if range_is_valid {
        (sdk_maximum * scale).round() as i64
    } else {
        fallback.maximum
    };
    let step = if range_is_valid {
        (sdk_step * scale).round().max(1.0) as i64
    } else {
        fallback.step.max(1)
    };
    let mut current = if sdk_current.is_finite() {
        (sdk_current * scale).round() as i64
    } else {
        fallback.default_value
    };
    if writable {
        current = current.clamp(minimum, maximum);
    } else {
        maximum = maximum.max(current);
    }
    IntegerRange {
        minimum: minimum.min(current),
        maximum,
        step,
        default_value: current,
    }
}

fn scaled_raw_value(value: f64, raw_scale: f64) -> i64 {
    if value.is_finite() {
        (value * raw_scale).round() as i64
    } else {
        0
    }
}

fn bayer_pattern(sdk: &QhySdk, handle: *mut c_void) -> BayerPattern {
    // SAFETY: The camera is open.
    match unsafe { (sdk.control_available)(handle, CAM_COLOR) } {
        BAYER_RG => BayerPattern::Rggb,
        BAYER_GR => BayerPattern::Grbg,
        BAYER_GB => BayerPattern::Gbrg,
        BAYER_BG => BayerPattern::Bggr,
        _ => BayerPattern::None,
    }
}

fn align_down(value: u32, alignment: u32) -> u32 {
    if alignment > 1 {
        value - value % alignment
    } else {
        value
    }
}

fn handle_pointer(handle: usize) -> *mut c_void {
    handle as *mut c_void
}

fn c_buffer_to_string(value: &[c_char]) -> String {
    // SAFETY: QHY SDK buffers are NUL terminated at or before their fixed
    // capacity. `CStr` stops at the first NUL.
    unsafe { CStr::from_ptr(value.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

fn find_runtime() -> Result<PathBuf, CameraDriverError> {
    if let Some(path) = std::env::var_os("PLANETCAPTURE_QHY_RUNTIME") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
    }
    if let Ok(executable) = std::env::current_exe()
        && let Some(parent) = executable.parent()
    {
        let candidate = parent.join("qhyccd.dll");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    for candidate in [
        Path::new(
            "C:/Program Files/N.I.N.A. - Nighttime Imaging 'N' Astronomy/External/x64/QHYCCD/qhyccd.dll",
        ),
        Path::new("C:/Program Files/SharpCap 4.2 (64 bit) Beta/qhyccd.dll"),
        Path::new("C:/Program Files/SharpCap 4.1 (64 bit)/qhyccd.dll"),
    ] {
        if candidate.is_file() {
            return Ok(candidate.to_path_buf());
        }
    }
    Err(CameraDriverError(
        "qhyccd.dll was not found in PLANETCAPTURE_QHY_RUNTIME, the executable directory, N.I.N.A., SharpCap, or PATH"
            .to_owned(),
    ))
}

fn check(result: u32, operation: &str) -> Result<(), CameraDriverError> {
    if result == QHY_SUCCESS {
        Ok(())
    } else {
        Err(CameraDriverError(format!(
            "{operation} failed with QHY error {result}"
        )))
    }
}

unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, CameraDriverError> {
    // SAFETY: Callers declare function types that match the vendor ABI, and
    // the SDK library remains loaded while copied pointers are used.
    unsafe {
        library
            .get::<T>(name)
            .map(|symbol| *symbol)
            .map_err(|error| {
                CameraDriverError(format!(
                    "missing QHY symbol {}: {error}",
                    String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
                ))
            })
    }
}
