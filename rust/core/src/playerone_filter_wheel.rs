use libloading::Library;
use std::ffi::{CString, c_char, c_int};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const PW_OK: c_int = 0;
const PW_ERROR_INVALID_INDEX: c_int = 1;
const PW_ERROR_IS_MOVING: c_int = 6;

const PW_STATE_CLOSED: c_int = 0;
const PW_STATE_OPENED: c_int = 1;
const PW_STATE_MOVING: c_int = 2;

const MAX_NAME_LEN: usize = 24;
const PREFIX: &str = "playerone-wheel:";

#[repr(C)]
#[derive(Clone, Copy)]
struct PwProperties {
    name: [c_char; 64],
    handle: c_int,
    position_count: c_int,
    serial_number: [c_char; 32],
    reserved: [c_char; 32],
}

impl Default for PwProperties {
    fn default() -> Self {
        // SAFETY: This is a POD structure returned by POAGetPWProperties.
        unsafe { std::mem::zeroed() }
    }
}

type GetCount = unsafe extern "system" fn() -> c_int;
type GetProperties = unsafe extern "system" fn(c_int, *mut PwProperties) -> c_int;
type Open = unsafe extern "system" fn(c_int) -> c_int;
type Close = unsafe extern "system" fn(c_int) -> c_int;
type GetPosition = unsafe extern "system" fn(c_int, *mut c_int) -> c_int;
type GotoPosition = unsafe extern "system" fn(c_int, c_int) -> c_int;
type GetOneWay = unsafe extern "system" fn(c_int, *mut c_int) -> c_int;
type SetOneWay = unsafe extern "system" fn(c_int, c_int) -> c_int;
type GetState = unsafe extern "system" fn(c_int, *mut c_int) -> c_int;
type GetAlias = unsafe extern "system" fn(c_int, c_int, *mut c_char, c_int) -> c_int;
type SetAlias = unsafe extern "system" fn(c_int, c_int, *const c_char, c_int) -> c_int;
type GetFocusOffset = unsafe extern "system" fn(c_int, c_int, *mut c_int) -> c_int;
type SetFocusOffset = unsafe extern "system" fn(c_int, c_int, c_int) -> c_int;
type GetCustomName = unsafe extern "system" fn(c_int, *mut c_char, c_int) -> c_int;
type SetCustomName = unsafe extern "system" fn(c_int, *const c_char, c_int) -> c_int;
type Reset = unsafe extern "system" fn(c_int) -> c_int;
type ErrorString = unsafe extern "system" fn(c_int) -> *const c_char;

struct PlayerOneWheelSdk {
    _library: Library,
    get_count: GetCount,
    get_properties: GetProperties,
    open: Open,
    close: Close,
    get_position: GetPosition,
    goto_position: GotoPosition,
    get_one_way: GetOneWay,
    set_one_way: SetOneWay,
    get_state: GetState,
    get_alias: GetAlias,
    set_alias: SetAlias,
    get_focus_offset: GetFocusOffset,
    set_focus_offset: SetFocusOffset,
    get_custom_name: GetCustomName,
    set_custom_name: SetCustomName,
    reset: Reset,
    error_string: Option<ErrorString>,
}

impl PlayerOneWheelSdk {
    fn load() -> Result<Self, PlayerOneWheelError> {
        let path = find_sdk_path().ok_or_else(|| {
            PlayerOneWheelError(
                "PlayerOnePW.dll was not found in PLANETCAPTURE_PLAYERONE_WHEEL_DLL, PLANETCAPTURE_PLAYERONE_WHEEL_ROOT, .tools, the executable directory, known astronomy application directories, or PATH"
                    .to_owned(),
            )
        })?;
        // SAFETY: The signatures below match PlayerOnePW SDK V1.2.3.
        unsafe {
            let library = Library::new(&path).map_err(|error| {
                PlayerOneWheelError(format!("unable to load {}: {error}", path.display()))
            })?;
            let get_count = symbol(&library, b"POAGetPWCount\0")?;
            let get_properties = symbol(&library, b"POAGetPWProperties\0")?;
            let open = symbol(&library, b"POAOpenPW\0")?;
            let close = symbol(&library, b"POAClosePW\0")?;
            let get_position = symbol(&library, b"POAGetCurrentPosition\0")?;
            let goto_position = symbol(&library, b"POAGotoPosition\0")?;
            let get_one_way = symbol(&library, b"POAGetOneWay\0")?;
            let set_one_way = symbol(&library, b"POASetOneWay\0")?;
            let get_state = symbol(&library, b"POAGetPWState\0")?;
            let get_alias = symbol(&library, b"POAGetPWFilterAlias\0")?;
            let set_alias = symbol(&library, b"POASetPWFilterAlias\0")?;
            let get_focus_offset = symbol(&library, b"POAGetPWFocusOffset\0")?;
            let set_focus_offset = symbol(&library, b"POASetPWFocusOffset\0")?;
            let get_custom_name = symbol(&library, b"POAGetPWCustomName\0")?;
            let set_custom_name = symbol(&library, b"POASetPWCustomName\0")?;
            let reset = symbol(&library, b"POAResetPW\0")?;
            Ok(Self {
                error_string: optional_symbol(&library, b"POAGetPWErrorString\0"),
                _library: library,
                get_count,
                get_properties,
                open,
                close,
                get_position,
                goto_position,
                get_one_way,
                set_one_way,
                get_state,
                get_alias,
                set_alias,
                get_focus_offset,
                set_focus_offset,
                get_custom_name,
                set_custom_name,
                reset,
            })
        }
    }

    fn error_message(&self, code: c_int) -> String {
        let Some(error_string) = self.error_string else {
            return format!("Player One filter wheel SDK error {code}");
        };
        // SAFETY: POAGetPWErrorString returns a process-lifetime string for an
        // SDK error code.
        let pointer = unsafe { error_string(code) };
        if pointer.is_null() {
            format!("Player One filter wheel SDK error {code}")
        } else {
            // SAFETY: The SDK contract returns a NUL-terminated string.
            unsafe { std::ffi::CStr::from_ptr(pointer) }
                .to_string_lossy()
                .into_owned()
        }
    }
}

// SAFETY: Function pointers are immutable and the loaded DLL remains owned by
// PlayerOneWheelSdk for the complete lifetime of every copied function pointer.
unsafe impl Send for PlayerOneWheelSdk {}
unsafe impl Sync for PlayerOneWheelSdk {}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("{0}")]
pub struct PlayerOneWheelError(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerOneFilterWheelInfo {
    pub id: String,
    pub name: String,
    pub serial_number: String,
    pub position_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerOneFilterSlot {
    pub position: usize,
    pub alias: String,
    pub focus_offset: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerOneWheelState {
    Closed,
    Idle,
    Moving,
    Unknown,
}

#[derive(Clone)]
struct WheelDevice {
    info: PlayerOneFilterWheelInfo,
    properties: PwProperties,
}

pub struct PlayerOneFilterWheel {
    sdk: Arc<PlayerOneWheelSdk>,
    devices: Vec<WheelDevice>,
    selected: Option<usize>,
    properties: PwProperties,
    connected: bool,
    state: PlayerOneWheelState,
    position: i32,
    one_way: bool,
    custom_name: String,
}

impl PlayerOneFilterWheel {
    pub fn detect() -> Result<Self, PlayerOneWheelError> {
        let sdk = Arc::new(PlayerOneWheelSdk::load()?);
        let count = {
            let _guard = sdk_lock();
            // SAFETY: POAGetPWCount has no arguments.
            unsafe { (sdk.get_count)() }
        };
        if count < 0 {
            return Err(PlayerOneWheelError(format!(
                "POAGetPWCount failed: {}",
                sdk.error_message(count)
            )));
        }
        let mut devices = Vec::new();
        for index in 0..count {
            let mut properties = PwProperties::default();
            let code = {
                let _guard = sdk_lock();
                // SAFETY: The output pointer is valid and index is bounded by
                // the count returned by the same SDK.
                unsafe { (sdk.get_properties)(index, &mut properties) }
            };
            if code == PW_ERROR_INVALID_INDEX {
                continue;
            }
            check(&sdk, code, "POAGetPWProperties")?;
            let name = fixed_string(&properties.name);
            let serial_number = fixed_string(&properties.serial_number);
            let id = if serial_number.is_empty() {
                format!("{PREFIX}handle-{}", properties.handle)
            } else {
                format!("{PREFIX}{serial_number}")
            };
            devices.push(WheelDevice {
                info: PlayerOneFilterWheelInfo {
                    id,
                    name,
                    serial_number,
                    position_count: properties.position_count.max(0) as usize,
                },
                properties,
            });
        }
        Ok(Self {
            sdk,
            devices,
            selected: None,
            properties: PwProperties::default(),
            connected: false,
            state: PlayerOneWheelState::Closed,
            position: 0,
            one_way: false,
            custom_name: String::new(),
        })
    }

    pub fn available_wheels() -> Result<Vec<PlayerOneFilterWheelInfo>, PlayerOneWheelError> {
        Ok(Self::detect()?
            .devices
            .iter()
            .map(|device| device.info.clone())
            .collect())
    }

    pub fn connect(&mut self, wheel_id: &str) -> Result<(), PlayerOneWheelError> {
        let selected = self
            .devices
            .iter()
            .position(|device| device.info.id == wheel_id)
            .ok_or_else(|| {
                PlayerOneWheelError(
                    "selected Player One filter wheel is no longer connected".to_owned(),
                )
            })?;
        self.disconnect();
        let device = self.devices[selected].clone();
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The handle came from POAGetPWProperties.
            unsafe { (self.sdk.open)(device.properties.handle) }
        };
        check(&self.sdk, code, "POAOpenPW")?;
        self.selected = Some(selected);
        self.properties = device.properties;
        self.connected = true;
        self.state = PlayerOneWheelState::Idle;
        if let Err(error) = self.wait_until_idle(Duration::from_secs(15)) {
            self.disconnect();
            return Err(error);
        }
        self.refresh()?;
        self.one_way = self.get_one_way()?;
        self.custom_name = self.get_custom_name()?;
        Ok(())
    }

    pub fn disconnect(&mut self) {
        if self.connected {
            let _guard = sdk_lock();
            // SAFETY: The handle is open and owned by this instance.
            unsafe {
                let _ = (self.sdk.close)(self.properties.handle);
            }
        }
        self.connected = false;
        self.selected = None;
        self.state = PlayerOneWheelState::Closed;
    }

    pub fn info(&self) -> Option<PlayerOneFilterWheelInfo> {
        self.selected
            .and_then(|index| self.devices.get(index))
            .map(|device| device.info.clone())
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn state(&self) -> PlayerOneWheelState {
        self.state
    }

    pub fn current_position(&self) -> i32 {
        self.position
    }

    pub fn one_way(&self) -> bool {
        self.one_way
    }

    pub fn custom_name(&self) -> &str {
        &self.custom_name
    }

    pub fn refresh(&mut self) -> Result<(), PlayerOneWheelError> {
        self.ensure_connected()?;
        let mut state = PW_STATE_CLOSED;
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The output pointer is valid and the wheel is open.
            unsafe { (self.sdk.get_state)(self.properties.handle, &mut state) }
        };
        check(&self.sdk, code, "POAGetPWState")?;
        self.state = state_from_code(state);
        if self.state == PlayerOneWheelState::Idle {
            let mut position = self.position;
            let code = {
                let _guard = sdk_lock();
                // SAFETY: The output pointer is valid and the wheel is idle.
                unsafe { (self.sdk.get_position)(self.properties.handle, &mut position) }
            };
            check(&self.sdk, code, "POAGetCurrentPosition")?;
            self.position = position;
        }
        Ok(())
    }

    pub fn move_to(&mut self, position: i32) -> Result<(), PlayerOneWheelError> {
        self.ensure_connected()?;
        let count = self.properties.position_count.max(0);
        if position < 0 || position >= count {
            return Err(PlayerOneWheelError(format!(
                "filter position {position} is outside 0..{count}"
            )));
        }
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The wheel is open and position was validated.
            unsafe { (self.sdk.goto_position)(self.properties.handle, position) }
        };
        if code == PW_ERROR_IS_MOVING {
            return Err(PlayerOneWheelError(
                "Player One filter wheel is already moving".to_owned(),
            ));
        }
        check(&self.sdk, code, "POAGotoPosition")?;
        self.state = PlayerOneWheelState::Moving;
        Ok(())
    }

    pub fn wait_until_idle(&mut self, timeout: Duration) -> Result<(), PlayerOneWheelError> {
        self.ensure_connected()?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let mut state = PW_STATE_CLOSED;
            let code = {
                let _guard = sdk_lock();
                // SAFETY: The output pointer is valid and the wheel is open.
                unsafe { (self.sdk.get_state)(self.properties.handle, &mut state) }
            };
            check(&self.sdk, code, "POAGetPWState")?;
            if state != PW_STATE_MOVING {
                self.state = state_from_code(state);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(PlayerOneWheelError(
            "timed out waiting for Player One filter wheel".to_owned(),
        ))
    }

    pub fn filter_slots(&self) -> Result<Vec<PlayerOneFilterSlot>, PlayerOneWheelError> {
        self.ensure_connected()?;
        let count = self.properties.position_count.max(0) as usize;
        let mut slots = Vec::with_capacity(count);
        for position in 0..count {
            slots.push(PlayerOneFilterSlot {
                position,
                alias: self.get_alias(position)?,
                focus_offset: self.get_focus_offset(position)?,
            });
        }
        Ok(slots)
    }

    pub fn set_alias(&self, position: usize, alias: &str) -> Result<(), PlayerOneWheelError> {
        self.ensure_connected()?;
        self.ensure_position(position)?;
        let value = if alias.is_empty() {
            None
        } else {
            Some(checked_name(alias, "filter alias")?)
        };
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The pointer is either a NUL-terminated C string or null,
            // which the SDK defines as clearing the alias.
            unsafe {
                (self.sdk.set_alias)(
                    self.properties.handle,
                    position as c_int,
                    value
                        .as_ref()
                        .map_or(std::ptr::null(), |value| value.as_ptr()),
                    if value.is_some() {
                        MAX_NAME_LEN as c_int
                    } else {
                        0
                    },
                )
            }
        };
        check(&self.sdk, code, "POASetPWFilterAlias")
    }

    pub fn set_focus_offset(
        &self,
        position: usize,
        offset: i32,
    ) -> Result<(), PlayerOneWheelError> {
        self.ensure_connected()?;
        self.ensure_position(position)?;
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The wheel is open and position was validated.
            unsafe {
                (self.sdk.set_focus_offset)(self.properties.handle, position as c_int, offset)
            }
        };
        check(&self.sdk, code, "POASetPWFocusOffset")
    }

    pub fn set_one_way(&mut self, one_way: bool) -> Result<(), PlayerOneWheelError> {
        self.ensure_connected()?;
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The wheel is open.
            unsafe { (self.sdk.set_one_way)(self.properties.handle, if one_way { 1 } else { 0 }) }
        };
        check(&self.sdk, code, "POASetOneWay")?;
        self.one_way = one_way;
        Ok(())
    }

    pub fn set_custom_name(&mut self, name: &str) -> Result<(), PlayerOneWheelError> {
        self.ensure_connected()?;
        let value = if name.is_empty() {
            None
        } else {
            Some(checked_name(name, "wheel custom name")?)
        };
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The pointer is either a NUL-terminated C string or null,
            // which the SDK defines as clearing the custom name.
            unsafe {
                (self.sdk.set_custom_name)(
                    self.properties.handle,
                    value
                        .as_ref()
                        .map_or(std::ptr::null(), |value| value.as_ptr()),
                    if value.is_some() {
                        MAX_NAME_LEN as c_int
                    } else {
                        0
                    },
                )
            }
        };
        check(&self.sdk, code, "POASetPWCustomName")?;
        self.custom_name = name.to_owned();
        Ok(())
    }

    pub fn reset(&mut self) -> Result<(), PlayerOneWheelError> {
        self.ensure_connected()?;
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The wheel is open.
            unsafe { (self.sdk.reset)(self.properties.handle) }
        };
        check(&self.sdk, code, "POAResetPW")?;
        self.state = PlayerOneWheelState::Moving;
        std::thread::sleep(Duration::from_millis(50));
        self.wait_until_idle(Duration::from_secs(20))
    }

    fn get_alias(&self, position: usize) -> Result<String, PlayerOneWheelError> {
        self.ensure_position(position)?;
        let mut value = [0_i8; MAX_NAME_LEN];
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The output buffer is writable and the wheel is open.
            unsafe {
                (self.sdk.get_alias)(
                    self.properties.handle,
                    position as c_int,
                    value.as_mut_ptr(),
                    MAX_NAME_LEN as c_int,
                )
            }
        };
        check(&self.sdk, code, "POAGetPWFilterAlias")?;
        Ok(fixed_string(&value))
    }

    fn get_focus_offset(&self, position: usize) -> Result<i32, PlayerOneWheelError> {
        self.ensure_position(position)?;
        let mut value = 0;
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The output pointer is valid and the wheel is open.
            unsafe {
                (self.sdk.get_focus_offset)(self.properties.handle, position as c_int, &mut value)
            }
        };
        check(&self.sdk, code, "POAGetPWFocusOffset")?;
        Ok(value)
    }

    fn get_one_way(&self) -> Result<bool, PlayerOneWheelError> {
        let mut value = 0;
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The output pointer is valid and the wheel is open.
            unsafe { (self.sdk.get_one_way)(self.properties.handle, &mut value) }
        };
        check(&self.sdk, code, "POAGetOneWay")?;
        Ok(value != 0)
    }

    fn get_custom_name(&self) -> Result<String, PlayerOneWheelError> {
        let mut value = [0_i8; MAX_NAME_LEN];
        let code = {
            let _guard = sdk_lock();
            // SAFETY: The output buffer is writable and the wheel is open.
            unsafe {
                (self.sdk.get_custom_name)(
                    self.properties.handle,
                    value.as_mut_ptr(),
                    MAX_NAME_LEN as c_int,
                )
            }
        };
        check(&self.sdk, code, "POAGetPWCustomName")?;
        Ok(fixed_string(&value))
    }

    fn ensure_connected(&self) -> Result<(), PlayerOneWheelError> {
        if self.connected {
            Ok(())
        } else {
            Err(PlayerOneWheelError(
                "Player One filter wheel is not connected".to_owned(),
            ))
        }
    }

    fn ensure_position(&self, position: usize) -> Result<(), PlayerOneWheelError> {
        self.ensure_connected()?;
        if position >= self.properties.position_count.max(0) as usize {
            Err(PlayerOneWheelError(format!(
                "filter position {position} is outside the wheel capacity"
            )))
        } else {
            Ok(())
        }
    }
}

impl Drop for PlayerOneFilterWheel {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn check(sdk: &PlayerOneWheelSdk, code: c_int, operation: &str) -> Result<(), PlayerOneWheelError> {
    if code == PW_OK {
        Ok(())
    } else {
        Err(PlayerOneWheelError(format!(
            "{operation} failed: {}",
            sdk.error_message(code)
        )))
    }
}

fn state_from_code(state: c_int) -> PlayerOneWheelState {
    match state {
        PW_STATE_CLOSED => PlayerOneWheelState::Closed,
        PW_STATE_OPENED => PlayerOneWheelState::Idle,
        PW_STATE_MOVING => PlayerOneWheelState::Moving,
        _ => PlayerOneWheelState::Unknown,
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

fn checked_name(value: &str, label: &str) -> Result<CString, PlayerOneWheelError> {
    if value.len() >= MAX_NAME_LEN {
        return Err(PlayerOneWheelError(format!(
            "{label} exceeds the {}-byte SDK limit",
            MAX_NAME_LEN - 1
        )));
    }
    CString::new(value).map_err(|_| PlayerOneWheelError(format!("{label} contains a NUL byte")))
}

fn sdk_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn find_sdk_path() -> Option<PathBuf> {
    for variable in ["PLANETCAPTURE_PLAYERONE_WHEEL_DLL", "PLAYERONE_WHEEL_DLL"] {
        if let Some(path) = std::env::var_os(variable) {
            return Some(PathBuf::from(path));
        }
    }
    if let Some(root) = std::env::var_os("PLANETCAPTURE_PLAYERONE_WHEEL_ROOT") {
        return Some(PathBuf::from(root).join("lib/x64/PlayerOnePW.dll"));
    }
    if let Some(path) = std::env::var_os("PLANETCAPTURE_PLAYERONE_RUNTIME") {
        let path = PathBuf::from(path);
        return Some(if path.is_dir() {
            path.join("PlayerOnePW.dll")
        } else {
            path
        });
    }
    if let Ok(executable) = std::env::current_exe()
        && let Some(parent) = executable.parent()
    {
        let candidate = parent.join("PlayerOnePW.dll");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Ok(current) = std::env::current_dir() {
        for candidate in [
            current.join(".tools/PlayerOne/PlayerOnePW.dll"),
            current.join(".tools/PlayerOnePW.dll"),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for candidate in [
        r"C:\Program Files\N.I.N.A. - Nighttime Imaging 'N' Astronomy\External\x64\PlayerOne\PlayerOnePW.dll",
        r"C:\Program Files\PlayerOne Astronomy\PhoenixFilterWheel\PlayerOnePW.dll",
        r"C:\Program Files (x86)\PlayerOne Astronomy\PhoenixFilterWheel\PlayerOnePW.dll",
    ] {
        let path = Path::new(candidate);
        if path.is_file() {
            return Some(path.to_owned());
        }
    }
    Some(PathBuf::from("PlayerOnePW.dll"))
}

unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, PlayerOneWheelError> {
    // SAFETY: The caller guarantees that the symbol type matches the SDK ABI,
    // and PlayerOneWheelSdk retains the library for copied function pointers.
    unsafe {
        library
            .get::<T>(name)
            .map(|symbol| *symbol)
            .map_err(|error| {
                PlayerOneWheelError(format!(
                    "missing Player One filter wheel symbol {}: {error}",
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
        PW_STATE_CLOSED, PW_STATE_MOVING, PW_STATE_OPENED, PlayerOneWheelState, PwProperties,
        checked_name, fixed_string, state_from_code,
    };
    use std::ffi::c_char;

    #[test]
    fn c_abi_properties_match_the_player_one_header() {
        assert_eq!(std::mem::size_of::<PwProperties>(), 136);
    }

    #[test]
    fn maps_wheel_state_codes() {
        assert_eq!(
            state_from_code(PW_STATE_CLOSED),
            PlayerOneWheelState::Closed
        );
        assert_eq!(state_from_code(PW_STATE_OPENED), PlayerOneWheelState::Idle);
        assert_eq!(
            state_from_code(PW_STATE_MOVING),
            PlayerOneWheelState::Moving
        );
    }

    #[test]
    fn fixed_string_ignores_trailing_padding() {
        let value: [c_char; 8] = [80, 87, 0, 65, 0, 0, 0, 0];
        assert_eq!(fixed_string(&value), "PW");
    }

    #[test]
    fn enforces_sdk_name_byte_limit() {
        assert!(checked_name("Lum", "alias").is_ok());
        assert!(checked_name(&"a".repeat(24), "alias").is_err());
    }
}
