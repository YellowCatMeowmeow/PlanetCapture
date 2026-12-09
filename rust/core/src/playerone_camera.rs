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

const POA_OK: c_int = 0;
const POA_ERROR_INVALID_INDEX: c_int = 1;
const POA_ERROR_DEVICE_NOT_FOUND: c_int = 5;
const POA_ERROR_TIMEOUT: c_int = 9;
const POA_TRUE: c_int = 1;
const POA_FALSE: c_int = 0;

const POA_RAW8: c_int = 0;
const POA_RAW16: c_int = 1;
const POA_RGB24: c_int = 2;
const POA_MONO8: c_int = 3;

const VAL_FLOAT: c_int = 1;
const VAL_BOOL: c_int = 2;

const CONFIG_EXPOSURE: c_int = 0;
const CONFIG_GAIN: c_int = 1;
const CONFIG_HARDWARE_BIN: c_int = 2;
const CONFIG_TEMPERATURE: c_int = 3;
const CONFIG_OFFSET: c_int = 7;
const CONFIG_TARGET_TEMP: c_int = 17;
const CONFIG_COOLER: c_int = 18;
const CONFIG_FRAME_LIMIT: c_int = 26;
const CONFIG_USB_BANDWIDTH: c_int = 28;
const CONFIG_EXP_SECONDS: c_int = 31;
const SENSOR_MODE_CONTROL_ID: i32 = 10_000;

const FLOAT_SCALE: f64 = 1_000.0;
const PREFIX: &str = "playerone:";

#[repr(C)]
#[derive(Clone, Copy)]
union PoaConfigValue {
    int_value: c_long,
    float_value: f64,
    bool_value: c_int,
}

impl Default for PoaConfigValue {
    fn default() -> Self {
        // SAFETY: The SDK union contains a long, a double and a 32-bit enum.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PoaCameraProperties {
    camera_model_name: [c_char; 256],
    user_custom_id: [c_char; 16],
    camera_id: c_int,
    max_width: c_int,
    max_height: c_int,
    bit_depth: c_int,
    is_color_camera: c_int,
    is_has_st4_port: c_int,
    is_has_cooler: c_int,
    is_usb3_speed: c_int,
    bayer_pattern: c_int,
    pixel_size: f64,
    serial_number: [c_char; 64],
    sensor_model_name: [c_char; 32],
    local_path: [c_char; 256],
    bins: [c_int; 8],
    image_formats: [c_int; 8],
    is_support_hard_bin: c_int,
    product_id: c_int,
    reserved: [c_char; 248],
}

impl Default for PoaCameraProperties {
    fn default() -> Self {
        // SAFETY: This is a POD structure of fixed arrays and scalar values.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PoaConfigAttributes {
    is_support_auto: c_int,
    is_writable: c_int,
    is_readable: c_int,
    config_id: c_int,
    value_type: c_int,
    max_value: PoaConfigValue,
    min_value: PoaConfigValue,
    default_value: PoaConfigValue,
    name: [c_char; 64],
    description: [c_char; 128],
    reserved: [c_char; 64],
}

impl Default for PoaConfigAttributes {
    fn default() -> Self {
        // SAFETY: This is a POD structure returned by POAGetConfigAttributes.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PoaSensorModeInfo {
    name: [c_char; 64],
    description: [c_char; 128],
}

impl Default for PoaSensorModeInfo {
    fn default() -> Self {
        // SAFETY: This is a POD structure returned by POAGetSensorModeInfo.
        unsafe { std::mem::zeroed() }
    }
}

type GetCameraCount = unsafe extern "system" fn() -> c_int;
type GetCameraProperties = unsafe extern "system" fn(c_int, *mut PoaCameraProperties) -> c_int;
type OpenCamera = unsafe extern "system" fn(c_int) -> c_int;
type InitCamera = unsafe extern "system" fn(c_int) -> c_int;
type CloseCamera = unsafe extern "system" fn(c_int) -> c_int;
type GetConfigCount = unsafe extern "system" fn(c_int, *mut c_int) -> c_int;
type GetConfigAttributes =
    unsafe extern "system" fn(c_int, c_int, *mut PoaConfigAttributes) -> c_int;
type SetConfig = unsafe extern "system" fn(c_int, c_int, PoaConfigValue, c_int) -> c_int;
type GetConfig = unsafe extern "system" fn(c_int, c_int, *mut PoaConfigValue, *mut c_int) -> c_int;
type SetImageStart = unsafe extern "system" fn(c_int, c_int, c_int) -> c_int;
type SetImageSize = unsafe extern "system" fn(c_int, c_int, c_int) -> c_int;
type SetImageBin = unsafe extern "system" fn(c_int, c_int) -> c_int;
type SetImageFormat = unsafe extern "system" fn(c_int, c_int) -> c_int;
type StartExposure = unsafe extern "system" fn(c_int, c_int) -> c_int;
type StopExposure = unsafe extern "system" fn(c_int) -> c_int;
type ImageReady = unsafe extern "system" fn(c_int, *mut c_int) -> c_int;
type GetImageData = unsafe extern "system" fn(c_int, *mut c_uchar, c_long, c_int) -> c_int;
type GetDroppedImages = unsafe extern "system" fn(c_int, *mut c_int) -> c_int;
type GetSensorModeCount = unsafe extern "system" fn(c_int, *mut c_int) -> c_int;
type GetSensorModeInfo = unsafe extern "system" fn(c_int, c_int, *mut PoaSensorModeInfo) -> c_int;
type GetSensorMode = unsafe extern "system" fn(c_int, *mut c_int) -> c_int;
type SetSensorMode = unsafe extern "system" fn(c_int, c_int) -> c_int;
type ErrorString = unsafe extern "system" fn(c_int) -> *const c_char;

struct PlayerOneSdk {
    _library: Library,
    get_camera_count: GetCameraCount,
    get_camera_properties: GetCameraProperties,
    open_camera: OpenCamera,
    init_camera: InitCamera,
    close_camera: CloseCamera,
    get_config_count: GetConfigCount,
    get_config_attributes: GetConfigAttributes,
    set_config: SetConfig,
    get_config: GetConfig,
    set_image_start: SetImageStart,
    set_image_size: SetImageSize,
    set_image_bin: SetImageBin,
    set_image_format: SetImageFormat,
    start_exposure: StartExposure,
    stop_exposure: StopExposure,
    image_ready: ImageReady,
    get_image_data: GetImageData,
    get_dropped_images: GetDroppedImages,
    get_sensor_mode_count: Option<GetSensorModeCount>,
    get_sensor_mode_info: Option<GetSensorModeInfo>,
    get_sensor_mode: Option<GetSensorMode>,
    set_sensor_mode: Option<SetSensorMode>,
    error_string: Option<ErrorString>,
}

impl PlayerOneSdk {
    fn load() -> Result<Self, CameraDriverError> {
        let path = find_sdk_path().ok_or_else(|| {
            CameraDriverError(
                "PlayerOneCamera.dll was not found in PLANETCAPTURE_PLAYERONE_CAMERA_DLL, PLANETCAPTURE_PLAYERONE_CAMERA_ROOT, .tools, the executable directory, known astronomy application directories, or PATH"
                    .to_owned(),
            )
        })?;
        // SAFETY: The signatures below match PlayerOneCamera SDK V3.11.0.
        unsafe {
            let library = Library::new(&path).map_err(|error| {
                CameraDriverError(format!("unable to load {}: {error}", path.display()))
            })?;
            let get_camera_count = symbol(&library, b"POAGetCameraCount\0")?;
            let get_camera_properties = symbol(&library, b"POAGetCameraProperties\0")?;
            let open_camera = symbol(&library, b"POAOpenCamera\0")?;
            let init_camera = symbol(&library, b"POAInitCamera\0")?;
            let close_camera = symbol(&library, b"POACloseCamera\0")?;
            let get_config_count = symbol(&library, b"POAGetConfigsCount\0")?;
            let get_config_attributes = symbol(&library, b"POAGetConfigAttributes\0")?;
            let set_config = symbol(&library, b"POASetConfig\0")?;
            let get_config = symbol(&library, b"POAGetConfig\0")?;
            let set_image_start = symbol(&library, b"POASetImageStartPos\0")?;
            let set_image_size = symbol(&library, b"POASetImageSize\0")?;
            let set_image_bin = symbol(&library, b"POASetImageBin\0")?;
            let set_image_format = symbol(&library, b"POASetImageFormat\0")?;
            let start_exposure = symbol(&library, b"POAStartExposure\0")?;
            let stop_exposure = symbol(&library, b"POAStopExposure\0")?;
            let image_ready = symbol(&library, b"POAImageReady\0")?;
            let get_image_data = symbol(&library, b"POAGetImageData\0")?;
            let get_dropped_images = symbol(&library, b"POAGetDroppedImagesCount\0")?;
            Ok(Self {
                get_sensor_mode_count: optional_symbol(&library, b"POAGetSensorModeCount\0"),
                get_sensor_mode_info: optional_symbol(&library, b"POAGetSensorModeInfo\0"),
                get_sensor_mode: optional_symbol(&library, b"POAGetSensorMode\0"),
                set_sensor_mode: optional_symbol(&library, b"POASetSensorMode\0"),
                error_string: optional_symbol(&library, b"POAGetErrorString\0"),
                _library: library,
                get_camera_count,
                get_camera_properties,
                open_camera,
                init_camera,
                close_camera,
                get_config_count,
                get_config_attributes,
                set_config,
                get_config,
                set_image_start,
                set_image_size,
                set_image_bin,
                set_image_format,
                start_exposure,
                stop_exposure,
                image_ready,
                get_image_data,
                get_dropped_images,
            })
        }
    }

    fn error_message(&self, code: c_int) -> String {
        let Some(error_string) = self.error_string else {
            return format!("Player One SDK error {code}");
        };
        // SAFETY: POAGetErrorString returns a process-lifetime string for an
        // SDK error code.
        let pointer = unsafe { error_string(code) };
        if pointer.is_null() {
            format!("Player One SDK error {code}")
        } else {
            // SAFETY: The SDK contract returns a NUL-terminated string.
            unsafe { std::ffi::CStr::from_ptr(pointer) }
                .to_string_lossy()
                .into_owned()
        }
    }
}

// SAFETY: Function pointers are immutable and the loaded DLL remains owned by
// PlayerOneSdk for the complete lifetime of every copied function pointer.
unsafe impl Send for PlayerOneSdk {}
unsafe impl Sync for PlayerOneSdk {}

#[derive(Clone)]
struct PlayerOneDevice {
    info: CameraDriverInfo,
    properties: PoaCameraProperties,
}

pub struct PlayerOneDriver {
    sdk: Arc<PlayerOneSdk>,
    devices: Vec<PlayerOneDevice>,
    selected: Option<usize>,
    properties: PoaCameraProperties,
    capabilities: CameraCapabilities,
    controls: Vec<CameraControlDescriptor>,
    config_attributes: Vec<PoaConfigAttributes>,
    sensor_modes: Vec<PoaSensorModeInfo>,
    sensor_mode: i32,
    settings: CameraSettings,
    connected: bool,
    streaming: Arc<AtomicBool>,
    sdk_dropped: Arc<AtomicU64>,
    join: Option<JoinHandle<()>>,
    last_error: Arc<Mutex<String>>,
}

impl PlayerOneDriver {
    pub fn detect() -> Result<Self, CameraDriverError> {
        let sdk = Arc::new(PlayerOneSdk::load()?);
        let count = check_count(
            // SAFETY: POAGetCameraCount has no arguments.
            unsafe { (sdk.get_camera_count)() },
            &sdk,
            "POAGetCameraCount",
        )?;
        let mut devices = Vec::with_capacity(count.min(64));
        for index in 0..count {
            let mut properties = PoaCameraProperties::default();
            // SAFETY: The output pointer is valid and index comes from the
            // camera count returned by the same SDK.
            let code = unsafe { (sdk.get_camera_properties)(index as c_int, &mut properties) };
            if code == POA_ERROR_INVALID_INDEX {
                continue;
            }
            check(code, &sdk, "POAGetCameraProperties")?;
            let model = fixed_string(&properties.camera_model_name);
            let custom = fixed_string(&properties.user_custom_id);
            let serial = fixed_string(&properties.serial_number);
            let display_name = if custom.is_empty() {
                model
            } else {
                format!("{model} [{custom}]")
            };
            let id = if serial.is_empty() {
                format!("{PREFIX}id-{}", properties.camera_id)
            } else {
                format!("{PREFIX}{serial}")
            };
            devices.push(PlayerOneDevice {
                info: CameraDriverInfo {
                    id,
                    display_name,
                    driver_name: "Player One Camera SDK".to_owned(),
                },
                properties,
            });
        }
        Ok(Self {
            sdk,
            devices,
            selected: None,
            properties: PoaCameraProperties::default(),
            capabilities: CameraCapabilities::default(),
            controls: Vec::new(),
            config_attributes: Vec::new(),
            sensor_modes: Vec::new(),
            sensor_mode: 0,
            settings: CameraSettings::default(),
            connected: false,
            streaming: Arc::new(AtomicBool::new(false)),
            sdk_dropped: Arc::new(AtomicU64::new(0)),
            join: None,
            last_error: Arc::new(Mutex::new(String::new())),
        })
    }

    pub fn available_cameras() -> Result<Vec<CameraDriverInfo>, CameraDriverError> {
        Ok(Self::detect()?.enumerate())
    }

    fn selected_index(&self) -> Result<usize, CameraDriverError> {
        self.selected
            .ok_or_else(|| CameraDriverError("Player One camera is not connected".to_owned()))
    }

    fn camera_id(&self) -> Result<c_int, CameraDriverError> {
        self.selected_index()?;
        Ok(self.properties.camera_id)
    }

    fn attribute(&self, config_id: c_int) -> Option<&PoaConfigAttributes> {
        self.config_attributes
            .iter()
            .find(|attribute| attribute.config_id == config_id)
    }

    fn read_config(&self, config_id: c_int) -> Result<(PoaConfigValue, bool), CameraDriverError> {
        let camera_id = self.camera_id()?;
        let mut value = PoaConfigValue::default();
        let mut automatic = POA_FALSE;
        // SAFETY: The camera is open and both output pointers are valid.
        let code =
            unsafe { (self.sdk.get_config)(camera_id, config_id, &mut value, &mut automatic) };
        check(code, &self.sdk, "POAGetConfig")?;
        Ok((value, automatic != POA_FALSE))
    }

    fn write_config(
        &self,
        config_id: c_int,
        value: PoaConfigValue,
        automatic: bool,
    ) -> Result<(), CameraDriverError> {
        let camera_id = self.camera_id()?;
        // SAFETY: The camera is open and the union uses the SDK-defined layout.
        let code = unsafe {
            (self.sdk.set_config)(
                camera_id,
                config_id,
                value,
                if automatic { POA_TRUE } else { POA_FALSE },
            )
        };
        check(code, &self.sdk, "POASetConfig")
    }

    fn load_config_state(&mut self) -> Result<(), CameraDriverError> {
        let camera_id = self.properties.camera_id;
        let mut count = 0;
        // SAFETY: The camera is open and the output pointer is valid.
        check(
            unsafe { (self.sdk.get_config_count)(camera_id, &mut count) },
            &self.sdk,
            "POAGetConfigsCount",
        )?;
        self.config_attributes.clear();
        for index in 0..count.max(0) {
            let mut attribute = PoaConfigAttributes::default();
            // SAFETY: index is bounded by the count returned by the SDK.
            let code =
                unsafe { (self.sdk.get_config_attributes)(camera_id, index, &mut attribute) };
            if code == POA_ERROR_INVALID_INDEX {
                continue;
            }
            check(code, &self.sdk, "POAGetConfigAttributes")?;
            self.config_attributes.push(attribute);
        }

        self.sensor_modes.clear();
        if let (Some(get_count), Some(get_info)) = (
            self.sdk.get_sensor_mode_count,
            self.sdk.get_sensor_mode_info,
        ) {
            let mut mode_count = 0;
            // SAFETY: The output pointer is valid and the camera is open.
            if unsafe { get_count(camera_id, &mut mode_count) } == POA_OK {
                for index in 0..mode_count.max(0) {
                    let mut info = PoaSensorModeInfo::default();
                    // SAFETY: index is bounded by the count returned by the SDK.
                    if unsafe { get_info(camera_id, index, &mut info) } == POA_OK {
                        self.sensor_modes.push(info);
                    }
                }
            }
        }
        self.sensor_mode = self
            .sdk
            .get_sensor_mode
            .and_then(|get_mode| {
                let mut mode = 0;
                // SAFETY: The output pointer is valid and the camera is open.
                (unsafe { get_mode(camera_id, &mut mode) } == POA_OK).then_some(mode)
            })
            .unwrap_or(0);
        Ok(())
    }

    fn read_integer_config(&self, config_id: c_int, fallback: c_long) -> c_long {
        self.read_config(config_id)
            .ok()
            .map(|(value, _)| {
                // SAFETY: The attribute type determines the active union member.
                match self
                    .attribute(config_id)
                    .map(|attribute| attribute.value_type)
                {
                    Some(VAL_FLOAT) => unsafe { value.float_value }.round() as c_long,
                    Some(VAL_BOOL) => (unsafe { value.bool_value }) as c_long,
                    _ => unsafe { value.int_value },
                }
            })
            .unwrap_or(fallback)
    }

    fn read_exposure_microseconds(&self) -> i64 {
        if let Some(attribute) = self.attribute(CONFIG_EXP_SECONDS)
            && attribute.is_readable != POA_FALSE
            && let Ok((value, _)) = self.read_config(CONFIG_EXP_SECONDS)
        {
            // SAFETY: POA_EXP has value type VAL_FLOAT.
            return (unsafe { value.float_value } * 1_000_000.0).round() as i64;
        }
        i64::from(self.read_integer_config(CONFIG_EXPOSURE, 10_000).max(10))
    }

    fn current_sensor_mode(&self) -> i32 {
        self.sdk
            .get_sensor_mode
            .and_then(|get_mode| {
                let mut mode = self.sensor_mode;
                // SAFETY: The output pointer is valid and the camera is open.
                (unsafe { get_mode(self.properties.camera_id, &mut mode) } == POA_OK)
                    .then_some(mode)
            })
            .unwrap_or(self.sensor_mode)
    }

    fn set_sensor_mode(&mut self, mode: i32) -> Result<(), CameraDriverError> {
        if self.is_streaming() {
            return Err(CameraDriverError(
                "stop preview before changing Player One sensor mode".to_owned(),
            ));
        }
        let Some(set_mode) = self.sdk.set_sensor_mode else {
            return Err(CameraDriverError(
                "Player One SDK does not expose POASetSensorMode".to_owned(),
            ));
        };
        if mode < 0 || mode as usize >= self.sensor_modes.len() {
            return Err(CameraDriverError(format!(
                "Player One sensor mode {mode} is outside 0..{}",
                self.sensor_modes.len()
            )));
        }
        // SAFETY: The camera is open and mode was validated against the SDK
        // mode count.
        check(
            unsafe { set_mode(self.properties.camera_id, mode) },
            &self.sdk,
            "POASetSensorMode",
        )?;
        self.sensor_mode = mode;
        Ok(())
    }

    fn control_value(&self, control_id: i32) -> Result<CameraControlValue, CameraDriverError> {
        if control_id == SENSOR_MODE_CONTROL_ID {
            return Ok(CameraControlValue {
                id: control_id,
                value: i64::from(self.current_sensor_mode()),
                automatic: false,
            });
        }
        let attribute = self.attribute(control_id).ok_or_else(|| {
            CameraDriverError(format!("Player One config {control_id} is unavailable"))
        })?;
        let (value, automatic) = self.read_config(control_id)?;
        let value = config_value_to_display(attribute.value_type, value);
        Ok(CameraControlValue {
            id: control_id,
            value,
            automatic,
        })
    }

    fn apply_config_capability_ranges(&mut self) {
        if let Some(attribute) = self.attribute(CONFIG_EXP_SECONDS) {
            // SAFETY: POA_EXP has value type VAL_FLOAT.
            let minimum = unsafe { attribute.min_value.float_value };
            // SAFETY: POA_EXP has value type VAL_FLOAT.
            let maximum = unsafe { attribute.max_value.float_value };
            // SAFETY: POA_EXP has value type VAL_FLOAT.
            let default_value = unsafe { attribute.default_value.float_value };
            self.capabilities.exposure_microseconds = IntegerRange {
                minimum: (minimum * 1_000_000.0).round() as i64,
                maximum: (maximum * 1_000_000.0).round() as i64,
                step: 1,
                default_value: (default_value * 1_000_000.0).round() as i64,
            };
        } else if let Some(attribute) = self.attribute(CONFIG_EXPOSURE) {
            let (minimum, maximum, default_value, _, _) = config_range(attribute);
            self.capabilities.exposure_microseconds = IntegerRange {
                minimum,
                maximum,
                step: 1,
                default_value,
            };
        }
        if let Some(attribute) = self.attribute(CONFIG_GAIN) {
            let (minimum, maximum, default_value, _, _) = config_range(attribute);
            self.capabilities.gain = IntegerRange {
                minimum,
                maximum,
                step: 1,
                default_value,
            };
        }
        self.capabilities.supports_usb_bandwidth = self
            .attribute(CONFIG_USB_BANDWIDTH)
            .is_some_and(|attribute| attribute.is_writable != POA_FALSE);
    }

    fn update_control(
        &mut self,
        control_id: i32,
        value: i64,
        automatic: bool,
    ) -> Result<CameraControlValue, CameraDriverError> {
        if control_id == SENSOR_MODE_CONTROL_ID {
            let mode = i32::try_from(value).map_err(|_| {
                CameraDriverError("Player One sensor mode value is invalid".to_owned())
            })?;
            self.set_sensor_mode(mode)?;
            return self.control_value(control_id);
        }
        let attribute = self.attribute(control_id).copied().ok_or_else(|| {
            CameraDriverError(format!("Player One config {control_id} is unavailable"))
        })?;
        if attribute.is_writable == POA_FALSE {
            return Err(CameraDriverError(
                "Player One config is read-only".to_owned(),
            ));
        }
        if automatic && attribute.is_support_auto == POA_FALSE {
            return Err(CameraDriverError(
                "Player One config does not support automatic mode".to_owned(),
            ));
        }
        let requested = display_to_config_value(attribute, value);
        self.write_config(control_id, requested, automatic)?;
        self.control_value(control_id)
    }

    fn read_controls(&self) -> Vec<CameraControlDescriptor> {
        let mut controls = Vec::new();
        for attribute in &self.config_attributes {
            if should_hide_config(attribute.config_id) {
                continue;
            }
            let (minimum, maximum, default_value, display_scale, decimals) =
                config_range(attribute);
            let name = fixed_string(&attribute.name);
            let description = fixed_string(&attribute.description);
            controls.push(CameraControlDescriptor {
                id: attribute.config_id,
                key: config_key(attribute.config_id, &name),
                display_name: if name.is_empty() {
                    config_display_name(attribute.config_id)
                } else {
                    name
                },
                description,
                range: IntegerRange {
                    minimum,
                    maximum,
                    step: 1,
                    default_value,
                },
                unit: config_unit(attribute.config_id).to_owned(),
                display_scale,
                display_decimals: decimals,
                automatic_supported: attribute.is_support_auto != POA_FALSE
                    && attribute.is_writable != POA_FALSE,
                writable: attribute.is_writable != POA_FALSE,
                visible_by_default: config_visible_by_default(attribute.config_id),
                momentary: matches!(attribute.config_id, 22..=25),
            });
        }
        if self.sensor_modes.len() > 1 {
            let mode_names = self
                .sensor_modes
                .iter()
                .enumerate()
                .map(|(index, mode)| format!("{index}: {}", fixed_string(&mode.name)))
                .collect::<Vec<_>>()
                .join(" / ");
            controls.push(CameraControlDescriptor {
                id: SENSOR_MODE_CONTROL_ID,
                key: "playerone.sensor_mode".to_owned(),
                display_name: "传感器模式".to_owned(),
                description: format!("Player One 传感器读出模式：{mode_names}"),
                range: IntegerRange {
                    minimum: 0,
                    maximum: self.sensor_modes.len().saturating_sub(1) as i64,
                    step: 1,
                    default_value: 0,
                },
                unit: String::new(),
                display_scale: 1.0,
                display_decimals: 0,
                automatic_supported: false,
                writable: self.sdk.set_sensor_mode.is_some() && !self.is_streaming(),
                visible_by_default: true,
                momentary: false,
            });
        }
        controls
    }
}

impl CameraDriver for PlayerOneDriver {
    fn info(&self) -> CameraDriverInfo {
        self.selected
            .and_then(|index| self.devices.get(index))
            .map(|device| device.info.clone())
            .unwrap_or(CameraDriverInfo {
                id: "playerone:none".to_owned(),
                display_name: "Player One camera".to_owned(),
                driver_name: "Player One Camera SDK".to_owned(),
            })
    }

    fn enumerate(&self) -> Vec<CameraDriverInfo> {
        self.devices
            .iter()
            .map(|device| device.info.clone())
            .collect()
    }

    fn connect(&mut self, camera_id: &str) -> Result<(), CameraDriverError> {
        let selected = self
            .devices
            .iter()
            .position(|device| device.info.id == camera_id)
            .ok_or_else(|| {
                CameraDriverError("selected Player One camera is no longer connected".to_owned())
            })?;
        self.disconnect();
        let device = self.devices[selected].clone();
        let native_id = device.properties.camera_id;
        // SAFETY: The native ID came from POAGetCameraProperties.
        check(
            unsafe { (self.sdk.open_camera)(native_id) },
            &self.sdk,
            "POAOpenCamera",
        )?;
        // SAFETY: The camera was opened immediately above.
        if let Err(error) = check(
            unsafe { (self.sdk.init_camera)(native_id) },
            &self.sdk,
            "POAInitCamera",
        ) {
            // SAFETY: The camera was opened immediately above.
            unsafe {
                let _ = (self.sdk.close_camera)(native_id);
            }
            return Err(error);
        }

        self.selected = Some(selected);
        self.properties = device.properties;
        self.capabilities = capabilities_from_properties(&self.properties);
        self.connected = true;
        if let Err(error) = self.load_config_state() {
            self.disconnect();
            return Err(error);
        }
        self.apply_config_capability_ranges();
        let exposure = self.read_exposure_microseconds();
        let gain = self.read_integer_config(CONFIG_GAIN, 0);
        self.settings = CameraSettings {
            exposure_microseconds: exposure.max(10),
            gain: i64::from(gain.max(0)),
            roi: self.capabilities.roi,
            binning: 1,
            pixel_format: preferred_format(&self.properties),
            requested_frames_per_second: 30.0,
        };
        self.controls = self.read_controls();
        Ok(())
    }

    fn disconnect(&mut self) {
        self.stop_streaming();
        if self.connected {
            // SAFETY: The handle is open and owned by this driver.
            unsafe {
                let _ = (self.sdk.close_camera)(self.properties.camera_id);
            }
        }
        self.connected = false;
        self.selected = None;
        self.controls.clear();
        self.config_attributes.clear();
        self.sensor_modes.clear();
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
        let camera_id = self.camera_id()?;
        let layout_changed = requested.roi != self.settings.roi
            || requested.binning != self.settings.binning
            || requested.pixel_format != self.settings.pixel_format;
        if layout_changed && self.is_streaming() {
            return Err(CameraDriverError(
                "stop preview before changing Player One ROI, binning or pixel format".to_owned(),
            ));
        }
        if !self.capabilities.binning_modes.contains(&requested.binning) {
            return Err(CameraDriverError(format!(
                "Player One binning {} is unsupported",
                requested.binning
            )));
        }
        if !self
            .capabilities
            .pixel_formats
            .contains(&requested.pixel_format)
        {
            return Err(CameraDriverError(
                "Player One pixel format is unsupported".to_owned(),
            ));
        }
        let bin = requested.binning.max(1);
        let maximum_width = (self.properties.max_width.max(1) as u32) / bin;
        let maximum_height = (self.properties.max_height.max(1) as u32) / bin;
        let roi = requested.roi;
        if roi.width == 0
            || roi.height == 0
            || roi.x.saturating_add(roi.width) > maximum_width
            || roi.y.saturating_add(roi.height) > maximum_height
        {
            return Err(CameraDriverError(format!(
                "Player One ROI is outside the {maximum_width}x{maximum_height} binned sensor"
            )));
        }
        if !roi
            .width
            .is_multiple_of(self.capabilities.roi_width_alignment)
            || !roi
                .height
                .is_multiple_of(self.capabilities.roi_height_alignment)
        {
            return Err(CameraDriverError(format!(
                "Player One ROI width/height must be multiples of {}/{}",
                self.capabilities.roi_width_alignment, self.capabilities.roi_height_alignment
            )));
        }
        let format = image_format_code(requested.pixel_format)?;
        // SAFETY: The camera is open and all values were validated above.
        check(
            unsafe { (self.sdk.set_image_bin)(camera_id, bin as c_int) },
            &self.sdk,
            "POASetImageBin",
        )?;
        // SAFETY: The camera is open and the ROI was validated for this bin.
        check(
            unsafe {
                (self.sdk.set_image_size)(camera_id, roi.width as c_int, roi.height as c_int)
            },
            &self.sdk,
            "POASetImageSize",
        )?;
        // SAFETY: The camera is open and the ROI start was validated.
        check(
            unsafe { (self.sdk.set_image_start)(camera_id, roi.x as c_int, roi.y as c_int) },
            &self.sdk,
            "POASetImageStartPos",
        )?;
        // SAFETY: The format comes from the SDK-supported format list.
        check(
            unsafe { (self.sdk.set_image_format)(camera_id, format) },
            &self.sdk,
            "POASetImageFormat",
        )?;
        if let Some(attribute) = self.attribute(CONFIG_EXP_SECONDS)
            && attribute.is_writable != POA_FALSE
        {
            let exposure = PoaConfigValue {
                float_value: requested.exposure_microseconds as f64 / 1_000_000.0,
            };
            self.write_config(CONFIG_EXP_SECONDS, exposure, false)?;
        } else {
            let exposure = PoaConfigValue {
                int_value: requested
                    .exposure_microseconds
                    .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                    as c_long,
            };
            self.write_config(CONFIG_EXPOSURE, exposure, false)?;
        }
        let gain = PoaConfigValue {
            int_value: requested
                .gain
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as c_long,
        };
        self.write_config(CONFIG_GAIN, gain, false)?;
        if requested.requested_frames_per_second > 0.0
            && let Some(attribute) = self.attribute(CONFIG_FRAME_LIMIT)
            && attribute.is_writable != POA_FALSE
        {
            let (minimum, maximum, _, _, _) = config_range(attribute);
            let requested_limit = requested.requested_frames_per_second.round() as i64;
            let frame_limit = PoaConfigValue {
                int_value: requested_limit.clamp(minimum, maximum) as c_long,
            };
            self.write_config(CONFIG_FRAME_LIMIT, frame_limit, false)?;
        }
        self.settings = requested.clone();
        Ok(self.settings.clone())
    }

    fn start_streaming(&mut self, sink: FrameSink) -> Result<(), CameraDriverError> {
        if self.join.is_some() {
            return Err(CameraDriverError(
                "Player One camera is already streaming".to_owned(),
            ));
        }
        let camera_id = self.camera_id()?;
        self.sdk_dropped.store(0, Ordering::Relaxed);
        // SAFETY: The camera is open and POA_FALSE selects continuous exposure.
        check(
            unsafe { (self.sdk.start_exposure)(camera_id, POA_FALSE) },
            &self.sdk,
            "POAStartExposure",
        )?;
        self.streaming.store(true, Ordering::Release);
        let sdk = Arc::clone(&self.sdk);
        let streaming = Arc::clone(&self.streaming);
        let dropped = Arc::clone(&self.sdk_dropped);
        let last_error = Arc::clone(&self.last_error);
        let settings = self.settings.clone();
        let bayer = self.capabilities.bayer_pattern;
        let frame_bytes = settings.roi.width as usize
            * settings.roi.height as usize
            * settings.pixel_format.bytes_per_pixel() as usize;
        let join_result = thread::Builder::new()
            .name("planetcapture-playerone-stream".to_owned())
            .spawn(move || {
                let mut buffer = vec![0_u8; frame_bytes];
                let mut sequence = 0_u64;
                let mut frame_counter = 0_u64;
                while streaming.load(Ordering::Acquire) {
                    let mut ready = POA_FALSE;
                    // SAFETY: The output pointer is valid and the camera remains open.
                    let ready_code = unsafe { (sdk.image_ready)(camera_id, &mut ready) };
                    if ready_code != POA_OK {
                        if let Ok(mut target) = last_error.lock() {
                            *target = sdk.error_message(ready_code);
                        }
                        if ready_code == POA_ERROR_DEVICE_NOT_FOUND {
                            streaming.store(false, Ordering::Release);
                            break;
                        }
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    if ready == POA_FALSE {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    // SAFETY: buffer remains writable and is sized for the
                    // current ROI and pixel format.
                    let code = unsafe {
                        (sdk.get_image_data)(
                            camera_id,
                            buffer.as_mut_ptr(),
                            buffer.len() as c_long,
                            2_000,
                        )
                    };
                    if code == POA_ERROR_TIMEOUT {
                        continue;
                    }
                    if let Err(error) = check(code, &sdk, "POAGetImageData") {
                        if let Ok(mut target) = last_error.lock() {
                            *target = error.to_string();
                        }
                        if code == POA_ERROR_DEVICE_NOT_FOUND {
                            streaming.store(false, Ordering::Release);
                            break;
                        }
                        continue;
                    }
                    sequence = sequence.wrapping_add(1);
                    frame_counter = frame_counter.wrapping_add(1);
                    if frame_counter.is_multiple_of(30) {
                        let mut count = 0;
                        // SAFETY: The output pointer is valid.
                        if unsafe { (sdk.get_dropped_images)(camera_id, &mut count) } == POA_OK {
                            dropped.store(count.max(0) as u64, Ordering::Relaxed);
                        }
                    }
                    let descriptor = FrameDescriptor {
                        sequence,
                        width: settings.roi.width,
                        height: settings.roi.height,
                        stride_bytes: settings.roi.width * settings.pixel_format.bytes_per_pixel(),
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
                    if let Ok(frame) = Frame::new(descriptor, buffer.clone()) {
                        let _ = sink.try_send(Arc::new(frame));
                    }
                }
            });
        let join = match join_result {
            Ok(join) => join,
            Err(error) => {
                self.streaming.store(false, Ordering::Release);
                // SAFETY: Continuous exposure was started above.
                unsafe {
                    let _ = (self.sdk.stop_exposure)(camera_id);
                }
                return Err(CameraDriverError(format!(
                    "failed to start Player One capture thread: {error}"
                )));
            }
        };
        self.join = Some(join);
        Ok(())
    }

    fn stop_streaming(&mut self) {
        self.streaming.store(false, Ordering::Release);
        if self.connected {
            // SAFETY: The camera is open and owned by this driver.
            unsafe {
                let _ = (self.sdk.stop_exposure)(self.properties.camera_id);
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    fn is_streaming(&self) -> bool {
        self.join.is_some() && self.streaming.load(Ordering::Acquire)
    }

    fn statistics(&self) -> CameraDriverStatistics {
        CameraDriverStatistics {
            frames_dropped_by_driver: 0,
            frames_dropped_by_sdk: self.sdk_dropped.load(Ordering::Relaxed),
            last_error: self
                .last_error
                .lock()
                .map(|value| value.clone())
                .unwrap_or_default(),
        }
    }

    fn camera_controls(&self) -> Vec<CameraControlDescriptor> {
        self.controls.clone()
    }

    fn camera_control(&self, id: i32) -> Result<CameraControlValue, CameraDriverError> {
        self.control_value(id)
    }

    fn set_camera_control(
        &mut self,
        id: i32,
        value: i64,
        automatic: bool,
    ) -> Result<CameraControlValue, CameraDriverError> {
        self.update_control(id, value, automatic)
    }
}

impl Drop for PlayerOneDriver {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn check(code: c_int, sdk: &PlayerOneSdk, operation: &str) -> Result<(), CameraDriverError> {
    if code == POA_OK {
        Ok(())
    } else {
        Err(CameraDriverError(format!(
            "{operation} failed: {}",
            sdk.error_message(code)
        )))
    }
}

fn check_count(
    count: c_int,
    sdk: &PlayerOneSdk,
    operation: &str,
) -> Result<usize, CameraDriverError> {
    if count == POA_ERROR_INVALID_INDEX {
        Ok(0)
    } else if count < 0 {
        Err(CameraDriverError(format!(
            "{operation} failed: {}",
            sdk.error_message(count)
        )))
    } else {
        Ok(count as usize)
    }
}

fn capabilities_from_properties(properties: &PoaCameraProperties) -> CameraCapabilities {
    let mut pixel_formats = Vec::new();
    for code in properties.image_formats {
        if code == -1 {
            break;
        }
        if let Some(format) = pixel_format_from_code(code)
            && !pixel_formats.contains(&format)
        {
            pixel_formats.push(format);
        }
    }
    if pixel_formats.is_empty() {
        pixel_formats.push(PixelFormat::Mono8);
    }
    let mut binning_modes = Vec::new();
    for bin in properties.bins {
        if bin <= 0 {
            break;
        }
        let bin = bin as u32;
        if !binning_modes.contains(&bin) {
            binning_modes.push(bin);
        }
    }
    if binning_modes.is_empty() {
        binning_modes.push(1);
    }
    CameraCapabilities {
        exposure_microseconds: IntegerRange {
            minimum: 10,
            maximum: 2_000_000_000,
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
            width: properties.max_width.max(1) as u32,
            height: properties.max_height.max(1) as u32,
        },
        pixel_formats,
        binning_modes,
        pixel_size_micrometers: properties.pixel_size,
        supports_cooling: properties.is_has_cooler != POA_FALSE,
        supports_usb_bandwidth: false,
        bayer_pattern: if properties.is_color_camera == POA_FALSE {
            BayerPattern::None
        } else {
            bayer_pattern(properties.bayer_pattern)
        },
        roi_x_alignment: 1,
        roi_y_alignment: 1,
        roi_width_alignment: 4,
        roi_height_alignment: 2,
    }
}

fn preferred_format(properties: &PoaCameraProperties) -> PixelFormat {
    let formats = &properties.image_formats;
    if properties.bit_depth > 8 && formats.contains(&POA_RAW16) {
        PixelFormat::Raw16
    } else if properties.is_color_camera != POA_FALSE && formats.contains(&POA_RAW8) {
        PixelFormat::Raw8
    } else if formats.contains(&POA_MONO8) {
        PixelFormat::Mono8
    } else if formats.contains(&POA_RAW8) {
        PixelFormat::Raw8
    } else {
        PixelFormat::Mono8
    }
}

fn pixel_format_from_code(code: c_int) -> Option<PixelFormat> {
    match code {
        POA_RAW8 => Some(PixelFormat::Raw8),
        POA_RAW16 => Some(PixelFormat::Raw16),
        POA_RGB24 => Some(PixelFormat::Rgb24),
        POA_MONO8 => Some(PixelFormat::Mono8),
        _ => None,
    }
}

fn image_format_code(format: PixelFormat) -> Result<c_int, CameraDriverError> {
    match format {
        PixelFormat::Raw8 => Ok(POA_RAW8),
        PixelFormat::Raw16 => Ok(POA_RAW16),
        PixelFormat::Rgb24 => Ok(POA_RGB24),
        PixelFormat::Mono8 => Ok(POA_MONO8),
        PixelFormat::Mono16 => Err(CameraDriverError(
            "Player One SDK exposes MONO16 through the RAW16 pipeline".to_owned(),
        )),
        PixelFormat::Bgr24 => Err(CameraDriverError(
            "Player One SDK does not expose BGR24".to_owned(),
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

fn fixed_string<const N: usize>(value: &[c_char; N]) -> String {
    let bytes: Vec<u8> = value
        .iter()
        .take_while(|character| **character != 0)
        .map(|character| *character as u8)
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

fn config_value_to_display(value_type: c_int, value: PoaConfigValue) -> i64 {
    // SAFETY: value_type is returned by POAGetConfigAttributes and determines
    // which union member the SDK populated.
    match value_type {
        VAL_FLOAT => (unsafe { value.float_value } * FLOAT_SCALE).round() as i64,
        VAL_BOOL => i64::from(unsafe { value.bool_value }),
        _ => i64::from(unsafe { value.int_value }),
    }
}

fn display_to_config_value(attribute: PoaConfigAttributes, value: i64) -> PoaConfigValue {
    match attribute.value_type {
        VAL_FLOAT => PoaConfigValue {
            float_value: value as f64 / FLOAT_SCALE,
        },
        VAL_BOOL => PoaConfigValue {
            bool_value: if value != 0 { 1 } else { 0 },
        },
        _ => PoaConfigValue {
            int_value: value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as c_long,
        },
    }
}

fn config_range(attribute: &PoaConfigAttributes) -> (i64, i64, i64, f64, u32) {
    match attribute.value_type {
        VAL_FLOAT => {
            // SAFETY: value_type selects the float union member.
            let minimum = unsafe { attribute.min_value.float_value };
            // SAFETY: value_type selects the float union member.
            let maximum = unsafe { attribute.max_value.float_value };
            // SAFETY: value_type selects the float union member.
            let default_value = unsafe { attribute.default_value.float_value };
            (
                (minimum * FLOAT_SCALE).round() as i64,
                (maximum * FLOAT_SCALE).round() as i64,
                (default_value * FLOAT_SCALE).round() as i64,
                1.0 / FLOAT_SCALE,
                3,
            )
        }
        VAL_BOOL => (0, 1, 0, 1.0, 0),
        _ => (
            // SAFETY: value_type selects the integer union member.
            i64::from(unsafe { attribute.min_value.int_value }),
            // SAFETY: value_type selects the integer union member.
            i64::from(unsafe { attribute.max_value.int_value }),
            // SAFETY: value_type selects the integer union member.
            i64::from(unsafe { attribute.default_value.int_value }),
            1.0,
            0,
        ),
    }
}

fn should_hide_config(config_id: c_int) -> bool {
    matches!(
        config_id,
        CONFIG_EXPOSURE | CONFIG_GAIN | CONFIG_HARDWARE_BIN | CONFIG_EXP_SECONDS
    )
}

fn config_key(config_id: c_int, name: &str) -> String {
    if let Some(key) = match config_id {
        CONFIG_TEMPERATURE => Some("temperature"),
        CONFIG_OFFSET => Some("offset"),
        CONFIG_TARGET_TEMP => Some("target_temperature"),
        CONFIG_COOLER => Some("cooler"),
        CONFIG_FRAME_LIMIT => Some("frame_limit"),
        CONFIG_USB_BANDWIDTH => Some("usb_bandwidth"),
        _ => None,
    } {
        return format!("playerone.{key}");
    }
    let normalized: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("playerone.{normalized}")
}

fn config_display_name(config_id: c_int) -> String {
    match config_id {
        CONFIG_TEMPERATURE => "温度",
        CONFIG_OFFSET => "Offset",
        CONFIG_TARGET_TEMP => "目标温度",
        CONFIG_COOLER => "制冷器",
        CONFIG_FRAME_LIMIT => "帧率限制",
        CONFIG_USB_BANDWIDTH => "USB 带宽",
        _ => "Player One 参数",
    }
    .to_owned()
}

fn config_unit(config_id: c_int) -> &'static str {
    match config_id {
        CONFIG_TEMPERATURE | CONFIG_TARGET_TEMP => "°C",
        CONFIG_FRAME_LIMIT => "FPS",
        CONFIG_USB_BANDWIDTH => "%",
        8..=10 | 16 | 20 | 21 => "%",
        _ => "",
    }
}

fn config_visible_by_default(config_id: c_int) -> bool {
    !matches!(config_id, 11..=15 | 22..=25)
}

fn find_sdk_path() -> Option<PathBuf> {
    for variable in ["PLANETCAPTURE_PLAYERONE_CAMERA_DLL", "PLAYERONE_CAMERA_DLL"] {
        if let Some(path) = std::env::var_os(variable) {
            return Some(PathBuf::from(path));
        }
    }
    if let Some(root) = std::env::var_os("PLANETCAPTURE_PLAYERONE_CAMERA_ROOT") {
        return Some(PathBuf::from(root).join("lib/x64/PlayerOneCamera.dll"));
    }
    if let Some(path) = std::env::var_os("PLANETCAPTURE_PLAYERONE_RUNTIME") {
        let path = PathBuf::from(path);
        return Some(if path.is_dir() {
            path.join("PlayerOneCamera.dll")
        } else {
            path
        });
    }
    if let Ok(executable) = std::env::current_exe()
        && let Some(parent) = executable.parent()
    {
        let candidate = parent.join("PlayerOneCamera.dll");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Ok(current) = std::env::current_dir() {
        for candidate in [
            current.join(".tools/PlayerOne/PlayerOneCamera.dll"),
            current.join(".tools/PlayerOneCamera.dll"),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for candidate in [
        r"C:\Program Files\N.I.N.A. - Nighttime Imaging 'N' Astronomy\External\x64\PlayerOne\PlayerOneCamera.dll",
        r"C:\Program Files\PlayerOne Astronomy\PlayerOneCamera\PlayerOneCamera.dll",
        r"C:\Program Files (x86)\PlayerOne Astronomy\PlayerOneCamera\PlayerOneCamera.dll",
    ] {
        let path = Path::new(candidate);
        if path.is_file() {
            return Some(path.to_owned());
        }
    }
    Some(PathBuf::from("PlayerOneCamera.dll"))
}

unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, CameraDriverError> {
    // SAFETY: The caller guarantees that the symbol type matches the SDK ABI,
    // and PlayerOneSdk retains the library for all copied function pointers.
    unsafe {
        library
            .get::<T>(name)
            .map(|symbol| *symbol)
            .map_err(|error| {
                CameraDriverError(format!(
                    "missing Player One camera symbol {}: {error}",
                    String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
                ))
            })
    }
}

unsafe fn optional_symbol<T: Copy>(library: &Library, name: &[u8]) -> Option<T> {
    // SAFETY: Optional symbols use the same SDK ABI contract as `symbol`.
    unsafe { library.get::<T>(name).ok().map(|symbol| *symbol) }
}

#[cfg(test)]
mod tests {
    use super::{
        PoaCameraProperties, PoaConfigAttributes, PoaConfigValue, PoaSensorModeInfo, bayer_pattern,
        config_range, fixed_string, image_format_code, pixel_format_from_code,
    };
    use crate::frame::{BayerPattern, PixelFormat};
    use std::ffi::c_char;

    #[test]
    fn c_abi_structures_match_the_player_one_header() {
        assert_eq!(std::mem::size_of::<PoaConfigValue>(), 8);
        assert_eq!(std::mem::size_of::<PoaCameraProperties>(), 992);
        assert_eq!(std::mem::size_of::<PoaConfigAttributes>(), 304);
        assert_eq!(std::mem::size_of::<PoaSensorModeInfo>(), 192);
    }

    #[test]
    fn maps_player_one_pixel_and_bayer_codes() {
        assert_eq!(pixel_format_from_code(0), Some(PixelFormat::Raw8));
        assert_eq!(pixel_format_from_code(1), Some(PixelFormat::Raw16));
        assert_eq!(pixel_format_from_code(2), Some(PixelFormat::Rgb24));
        assert_eq!(pixel_format_from_code(3), Some(PixelFormat::Mono8));
        assert_eq!(image_format_code(PixelFormat::Raw16), Ok(1));
        assert_eq!(bayer_pattern(0), BayerPattern::Rggb);
        assert_eq!(bayer_pattern(1), BayerPattern::Bggr);
        assert_eq!(bayer_pattern(2), BayerPattern::Grbg);
        assert_eq!(bayer_pattern(3), BayerPattern::Gbrg);
    }

    #[test]
    fn fixed_string_ignores_padding_after_nul() {
        let value: [c_char; 8] = [65, 66, 0, 67, 0, 0, 0, 0];
        assert_eq!(fixed_string(&value), "AB");
    }

    #[test]
    fn float_config_ranges_use_sdk_units() {
        let attribute = PoaConfigAttributes {
            value_type: 1,
            min_value: PoaConfigValue { float_value: -12.5 },
            max_value: PoaConfigValue { float_value: 40.25 },
            ..PoaConfigAttributes::default()
        };
        assert_eq!(config_range(&attribute), (-12_500, 40_250, 0, 0.001, 3));
    }
}
