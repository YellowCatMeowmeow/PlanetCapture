use std::collections::HashSet;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, SysAllocStringLen, SysFreeString, SysStringLen,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance, CoInitializeEx, CoUninitialize,
    DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS, EXCEPINFO, SAFEARRAY,
};
use windows_sys::Win32::System::Ole::{
    DISPID_PROPERTYPUT, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound,
    SafeArrayGetUBound,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows_sys::Win32::System::Variant::{
    VARENUM, VARIANT, VARIANT_0_0_0, VT_ARRAY, VT_BOOL, VT_BSTR, VT_DISPATCH, VT_EMPTY, VT_I1,
    VT_I2, VT_I4, VT_I8, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_VARIANT,
    VariantClear,
};
use windows_sys::core::{BSTR, GUID, HRESULT};

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as i32;
const LOCALE_USER_DEFAULT: u32 = 0x0400;
const VT_TYPEMASK: u16 = 0x0fff;
const IID_IDISPATCH: GUID = GUID {
    data1: 0x0002_0400,
    data2: 0,
    data3: 0,
    data4: [0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_NULL: GUID = GUID {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0; 8],
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AscomDeviceType {
    FilterWheel,
    Focuser,
    Rotator,
    Telescope,
    Guider,
    Switch,
    CoverCalibrator,
    ObservingConditions,
    Dome,
    SafetyMonitor,
}

impl AscomDeviceType {
    pub const ALL: [Self; 10] = [
        Self::FilterWheel,
        Self::Focuser,
        Self::Rotator,
        Self::Telescope,
        Self::Guider,
        Self::Switch,
        Self::CoverCalibrator,
        Self::ObservingConditions,
        Self::Dome,
        Self::SafetyMonitor,
    ];

    pub const fn registry_name(self) -> &'static str {
        match self {
            Self::FilterWheel => "FilterWheel",
            Self::Focuser => "Focuser",
            Self::Rotator => "Rotator",
            Self::Telescope => "Telescope",
            Self::Guider => "Guider",
            Self::Switch => "Switch",
            Self::CoverCalibrator => "CoverCalibrator",
            Self::ObservingConditions => "ObservingConditions",
            Self::Dome => "Dome",
            Self::SafetyMonitor => "SafetyMonitor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AscomDriverInfo {
    pub prog_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AscomAxisRate {
    pub minimum: f64,
    pub maximum: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AscomAxisRateSnapshot {
    pub primary: Vec<AscomAxisRate>,
    pub secondary: Vec<AscomAxisRate>,
    pub can_move_primary: bool,
    pub can_move_secondary: bool,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ComValue {
    Empty,
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    String(String),
    StringArray(Vec<String>),
    Values(Vec<ComValue>),
    Unsupported(u16),
}

impl ComValue {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::I16(value) => Some(*value != 0),
            Self::U16(value) => Some(*value != 0),
            Self::I32(value) => Some(*value != 0),
            Self::U32(value) => Some(*value != 0),
            Self::I64(value) => Some(*value != 0),
            Self::U64(value) => Some(*value != 0),
            Self::F32(value) => Some(*value != 0.0),
            Self::F64(value) => Some(*value != 0.0),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Bool(value) => Some(i64::from(*value)),
            Self::I16(value) => Some(i64::from(*value)),
            Self::U16(value) => Some(i64::from(*value)),
            Self::I32(value) => Some(i64::from(*value)),
            Self::U32(value) => Some(i64::from(*value)),
            Self::I64(value) => Some(*value),
            Self::U64(value) => i64::try_from(*value).ok(),
            Self::F32(value) => Some(*value as i64),
            Self::F64(value) => Some(*value as i64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Bool(value) => Some(if *value { -1.0 } else { 0.0 }),
            Self::I16(value) => Some(f64::from(*value)),
            Self::U16(value) => Some(f64::from(*value)),
            Self::I32(value) => Some(f64::from(*value)),
            Self::U32(value) => Some(f64::from(*value)),
            Self::I64(value) => Some(*value as f64),
            Self::U64(value) => Some(*value as f64),
            Self::F32(value) => Some(f64::from(*value)),
            Self::F64(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }
}

impl std::fmt::Display for ComValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => formatter.write_str("空"),
            Self::Bool(value) => write!(formatter, "{value}"),
            Self::I16(value) => write!(formatter, "{value}"),
            Self::U16(value) => write!(formatter, "{value}"),
            Self::I32(value) => write!(formatter, "{value}"),
            Self::U32(value) => write!(formatter, "{value}"),
            Self::I64(value) => write!(formatter, "{value}"),
            Self::U64(value) => write!(formatter, "{value}"),
            Self::F32(value) => write!(formatter, "{value:.6}"),
            Self::F64(value) => write!(formatter, "{value:.6}"),
            Self::String(value) => formatter.write_str(value),
            Self::StringArray(values) => formatter.write_str(&values.join(" / ")),
            Self::Values(values) => formatter.write_str(
                &values
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" / "),
            ),
            Self::Unsupported(tag) => write!(formatter, "不支持的 VARIANT 0x{tag:04X}"),
        }
    }
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("{0}")]
pub struct AscomError(pub String);

type QueryInterfaceFn = unsafe extern "system" fn(
    this: *mut IDispatch,
    interface_id: *const GUID,
    value: *mut *mut core::ffi::c_void,
) -> HRESULT;
type AddRefFn = unsafe extern "system" fn(this: *mut IDispatch) -> u32;
type ReleaseFn = unsafe extern "system" fn(this: *mut IDispatch) -> u32;
type GetTypeInfoCountFn =
    unsafe extern "system" fn(this: *mut IDispatch, count: *mut u32) -> HRESULT;
type GetTypeInfoFn = unsafe extern "system" fn(
    this: *mut IDispatch,
    type_info_index: u32,
    locale: u32,
    type_info: *mut *mut core::ffi::c_void,
) -> HRESULT;
type GetIdsOfNamesFn = unsafe extern "system" fn(
    this: *mut IDispatch,
    interface_id: *const GUID,
    names: *const *const u16,
    name_count: u32,
    locale: u32,
    member_ids: *mut i32,
) -> HRESULT;
type InvokeFn = unsafe extern "system" fn(
    this: *mut IDispatch,
    member_id: i32,
    interface_id: *const GUID,
    locale: u32,
    flags: u16,
    parameters: *mut DISPPARAMS,
    result: *mut VARIANT,
    exception: *mut EXCEPINFO,
    argument_error: *mut u32,
) -> HRESULT;

#[repr(C)]
struct IDispatchVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    get_type_info_count: GetTypeInfoCountFn,
    get_type_info: GetTypeInfoFn,
    get_ids_of_names: GetIdsOfNamesFn,
    invoke: InvokeFn,
}

#[repr(C)]
struct IDispatch {
    vtable: *const IDispatchVtbl,
}

struct Dispatch {
    pointer: *mut IDispatch,
}

impl Dispatch {
    fn from_raw(pointer: *mut IDispatch) -> Self {
        Self { pointer }
    }

    fn member_id(&self, name: &str) -> Result<i32, AscomError> {
        let wide = wide_c_string(name);
        let names = [wide.as_ptr()];
        let mut member_id = 0;
        // SAFETY: `pointer` is a live IDispatch and all arguments remain valid
        // for the duration of the call.
        let result = unsafe {
            let vtable = &*(*self.pointer).vtable;
            (vtable.get_ids_of_names)(
                self.pointer,
                &IID_NULL,
                names.as_ptr(),
                1,
                LOCALE_USER_DEFAULT,
                &mut member_id,
            )
        };
        if failed(result) {
            Err(AscomError(format!(
                "ASCOM 驱动不支持成员 {name}：{}",
                windows_error(result)
            )))
        } else {
            Ok(member_id)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke(
        &self,
        name: &str,
        flags: u16,
        parameters: &mut DISPPARAMS,
        return_result: bool,
    ) -> Result<Option<ComValue>, AscomError> {
        let result = self.invoke_raw(name, flags, parameters, return_result)?;
        Ok(result.map(|variant| com_value_from_variant(&variant.value)))
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke_raw(
        &self,
        name: &str,
        flags: u16,
        parameters: &mut DISPPARAMS,
        return_result: bool,
    ) -> Result<Option<OwnedVariant>, AscomError> {
        let member_id = self.member_id(name)?;
        let mut result = VARIANT::default();
        let mut exception = EXCEPINFO::default();
        let mut argument_error = 0_u32;
        // SAFETY: `self.pointer` is a live IDispatch. Parameter storage and all
        // output pointers remain valid through Invoke.
        let call_result = unsafe {
            let vtable = &*(*self.pointer).vtable;
            (vtable.invoke)(
                self.pointer,
                member_id,
                &IID_NULL,
                LOCALE_USER_DEFAULT,
                flags,
                parameters,
                if return_result {
                    &mut result
                } else {
                    ptr::null_mut()
                },
                &mut exception,
                &mut argument_error,
            )
        };
        let error_description = exception_description(&exception);
        clear_exception(&mut exception);
        if failed(call_result) {
            clear_variant(&mut result);
            let detail = if error_description.is_empty() {
                windows_error(call_result)
            } else {
                error_description
            };
            return Err(AscomError(format!("调用 ASCOM {name} 失败：{detail}")));
        }
        if !return_result {
            clear_variant(&mut result);
            return Ok(None);
        }
        Ok(Some(OwnedVariant { value: result }))
    }

    fn retain_dispatch(&self, variant: &OwnedVariant) -> Result<Self, AscomError> {
        // SAFETY: The active tag is checked before reading the dispatch union.
        unsafe {
            if variant.value.Anonymous.Anonymous.vt == VT_DISPATCH
                && !variant
                    .value
                    .Anonymous
                    .Anonymous
                    .Anonymous
                    .pdispVal
                    .is_null()
            {
                let pointer = variant
                    .value
                    .Anonymous
                    .Anonymous
                    .Anonymous
                    .pdispVal
                    .cast::<IDispatch>();
                let vtable = &*(*pointer).vtable;
                (vtable.add_ref)(pointer);
                return Ok(Self::from_raw(pointer));
            }
        }
        Err(AscomError(
            "ASCOM AxisRates 未返回可访问的速率集合".to_owned(),
        ))
    }

    fn invoke_single_argument_dispatch(
        &self,
        name: &str,
        argument: i32,
    ) -> Result<Self, AscomError> {
        let mut value = OwnedVariant::from_value(&ComValue::I32(argument))?;
        let mut parameters = DISPPARAMS {
            rgvarg: &mut value.value,
            cArgs: 1,
            rgdispidNamedArgs: ptr::null_mut(),
            cNamedArgs: 0,
        };
        let property = self.invoke_raw(name, DISPATCH_PROPERTYGET, &mut parameters, true);
        let result = match property {
            Ok(Some(value)) => value,
            property => {
                let property_error = property.err();
                let mut value = OwnedVariant::from_value(&ComValue::I32(argument))?;
                let mut parameters = DISPPARAMS {
                    rgvarg: &mut value.value,
                    cArgs: 1,
                    rgdispidNamedArgs: ptr::null_mut(),
                    cNamedArgs: 0,
                };
                self.invoke_raw(name, DISPATCH_METHOD, &mut parameters, true)?
                    .ok_or_else(|| {
                        if let Some(error) = property_error {
                            AscomError(format!("{error}；ASCOM {name} 未返回结果"))
                        } else {
                            AscomError(format!("ASCOM {name} 未返回结果"))
                        }
                    })?
            }
        };
        self.retain_dispatch(&result)
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        // SAFETY: Dispatch owns one COM reference from CoCreateInstance.
        unsafe {
            let vtable = &*(*self.pointer).vtable;
            (vtable.release)(self.pointer);
        }
    }
}

pub struct AscomClient {
    prog_id: String,
    _com_apartment: Option<ComApartment>,
    dispatch: Dispatch,
    connected: bool,
}

struct ComApartment {
    owned: bool,
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: This balances a successful CoInitializeEx.
            unsafe { CoUninitialize() };
        }
    }
}

impl AscomClient {
    pub fn new(prog_id: impl Into<String>) -> Result<Self, AscomError> {
        let prog_id = prog_id.into();
        if prog_id.trim().is_empty() {
            return Err(AscomError("ASCOM ProgID 为空".to_owned()));
        }
        // SAFETY: COM is initialized for the current UI/worker thread.
        let com_result = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED) };
        let owns_com = succeeded(com_result);
        if !owns_com && com_result != RPC_E_CHANGED_MODE {
            return Err(AscomError(format!(
                "无法初始化 Windows COM：{}",
                windows_error(com_result)
            )));
        }
        let class_id = match class_id_from_prog_id(&prog_id) {
            Ok(class_id) => class_id,
            Err(error) => {
                if owns_com {
                    // SAFETY: This balances a successful CoInitializeEx.
                    unsafe { CoUninitialize() };
                }
                return Err(error);
            }
        };
        let mut pointer = ptr::null_mut();
        // SAFETY: The CLSID is valid and the output pointer is writable.
        let create_result = unsafe {
            CoCreateInstance(
                &class_id,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER,
                &IID_IDISPATCH,
                &mut pointer,
            )
        };
        if failed(create_result) {
            if owns_com {
                // SAFETY: This balances a successful CoInitializeEx.
                unsafe { CoUninitialize() };
            }
            return Err(AscomError(format!(
                "无法创建 ASCOM 驱动 {prog_id}：{}。若驱动仅支持 32 位，请使用 ASCOM Platform 7 的 JustAHub/Remote。",
                windows_error(create_result)
            )));
        }
        Ok(Self {
            prog_id,
            _com_apartment: owns_com.then_some(ComApartment { owned: true }),
            dispatch: Dispatch::from_raw(pointer.cast()),
            connected: false,
        })
    }

    pub fn prog_id(&self) -> &str {
        &self.prog_id
    }

    pub fn show_setup_dialog(&self) -> Result<(), AscomError> {
        let mut parameters = empty_parameters();
        self.dispatch
            .invoke("SetupDialog", DISPATCH_METHOD, &mut parameters, false)
            .map(|_| ())
    }

    pub fn set_connected(&mut self, connected: bool) -> Result<(), AscomError> {
        let parameter = ComValue::Bool(connected);
        let connected_result = self.put_property("Connected", &parameter);
        let result = connected_result.or_else(|connected_error| {
            self.put_property("Link", &parameter)
                .map_err(|link_error| AscomError(format!("{connected_error}；{link_error}")))
        });
        result?;
        let actual = self.is_connected()?;
        if actual != connected {
            return Err(AscomError("ASCOM 驱动没有进入请求的连接状态".to_owned()));
        }
        self.connected = connected;
        Ok(())
    }

    pub fn is_connected(&self) -> Result<bool, AscomError> {
        let value = self.read_property("Connected").or_else(|connected_error| {
            self.read_property("Link")
                .map_err(|link_error| AscomError(format!("{connected_error}；{link_error}")))
        })?;
        value
            .as_bool()
            .ok_or_else(|| AscomError(format!("ASCOM 驱动返回了无效的连接状态：{value:?}")))
    }

    pub fn read_property(&self, name: &str) -> Result<ComValue, AscomError> {
        let mut parameters = empty_parameters();
        self.dispatch
            .invoke(name, DISPATCH_PROPERTYGET, &mut parameters, true)?
            .ok_or_else(|| AscomError(format!("ASCOM 属性 {name} 未返回结果")))
    }

    pub fn write_property(&self, name: &str, value: &ComValue) -> Result<(), AscomError> {
        self.put_property(name, value)
    }

    fn put_property(&self, name: &str, value: &ComValue) -> Result<(), AscomError> {
        let mut argument = OwnedVariant::from_value(value)?;
        let mut named_argument = DISPID_PROPERTYPUT;
        let mut parameters = DISPPARAMS {
            rgvarg: &mut argument.value,
            cArgs: 1,
            rgdispidNamedArgs: &mut named_argument,
            cNamedArgs: 1,
        };
        self.dispatch
            .invoke(name, DISPATCH_PROPERTYPUT, &mut parameters, false)
            .map(|_| ())
    }

    pub fn invoke_method(
        &self,
        name: &str,
        arguments: &[ComValue],
    ) -> Result<Option<ComValue>, AscomError> {
        let mut com_arguments: Vec<_> = arguments
            .iter()
            .rev()
            .map(OwnedVariant::from_value)
            .collect::<Result<_, _>>()?;
        let mut parameters = DISPPARAMS {
            rgvarg: if com_arguments.is_empty() {
                ptr::null_mut()
            } else {
                com_arguments.as_mut_ptr().cast()
            },
            cArgs: com_arguments.len() as u32,
            rgdispidNamedArgs: ptr::null_mut(),
            cNamedArgs: 0,
        };
        self.dispatch
            .invoke(name, DISPATCH_METHOD, &mut parameters, true)
    }

    pub fn query_axis_rates(&self) -> AscomAxisRateSnapshot {
        let mut snapshot = AscomAxisRateSnapshot::default();
        for (axis, can_move, rates) in [
            (0_i32, &mut snapshot.can_move_primary, &mut snapshot.primary),
            (
                1_i32,
                &mut snapshot.can_move_secondary,
                &mut snapshot.secondary,
            ),
        ] {
            match self.invoke_method("CanMoveAxis", &[ComValue::I32(axis)]) {
                Ok(Some(value)) => {
                    *can_move = value.as_bool().unwrap_or(false);
                }
                Ok(None) => {}
                Err(error) => append_axis_error(&mut snapshot.error, error.to_string()),
            }
            if !*can_move {
                continue;
            }
            match self.read_axis_rates(axis) {
                Ok(discovered) if !discovered.is_empty() => *rates = discovered,
                Ok(_) => append_axis_error(
                    &mut snapshot.error,
                    format!("赤道仪轴 {axis} 没有公布可用的移动速率"),
                ),
                Err(error) => append_axis_error(&mut snapshot.error, error.to_string()),
            }
        }
        snapshot
    }

    pub fn bounded_move_axis(
        &self,
        axis: i32,
        rate: f64,
        milliseconds: u32,
        cancelled: &AtomicBool,
    ) -> Result<(), AscomError> {
        if !matches!(axis, 0 | 1)
            || !rate.is_finite()
            || rate.abs() < 1e-10
            || rate.abs() > 0.04
            || !(50..=1000).contains(&milliseconds)
        {
            return Err(AscomError("有界轴移动参数无效".to_owned()));
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(AscomError("轴移动已停止".to_owned()));
        }
        if let Err(error) = self.move_axis(axis, rate) {
            let _ = self.move_axis(axis, 0.0);
            let _ = self.invoke_method("AbortSlew", &[]);
            return Err(error);
        }
        let deadline = Instant::now() + Duration::from_millis(u64::from(milliseconds));
        while Instant::now() < deadline && !cancelled.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(10));
        }
        let stop_result = self.move_axis(axis, 0.0);
        if let Err(error) = stop_result {
            let _ = self.invoke_method("AbortSlew", &[]);
            return Err(AscomError(format!(
                "轴停止命令失败，已发送 AbortSlew：{error}"
            )));
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(AscomError("轴移动已停止".to_owned()));
        }
        let settle_deadline = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < settle_deadline {
            if cancelled.load(Ordering::Acquire) {
                let _ = self.invoke_method("AbortSlew", &[]);
                return Err(AscomError("轴移动已停止".to_owned()));
            }
            match self.read_property("Slewing") {
                Ok(value) if value.as_bool() == Some(false) => return Ok(()),
                Ok(_) => thread::sleep(Duration::from_millis(30)),
                Err(error) => {
                    let _ = self.invoke_method("AbortSlew", &[]);
                    return Err(AscomError(format!(
                        "无法确认轴停止状态，已发送 AbortSlew：{error}"
                    )));
                }
            }
        }
        let _ = self.invoke_method("AbortSlew", &[]);
        Err(AscomError(
            "轴停止状态未在 2.5 秒内确认，已发送 AbortSlew".to_owned(),
        ))
    }

    fn move_axis(&self, axis: i32, rate: f64) -> Result<(), AscomError> {
        self.invoke_method("MoveAxis", &[ComValue::I32(axis), ComValue::F64(rate)])
            .map(|_| ())
    }

    fn read_axis_rates(&self, axis: i32) -> Result<Vec<AscomAxisRate>, AscomError> {
        let collection = self
            .dispatch
            .invoke_single_argument_dispatch("AxisRates", axis)?;
        let count = collection
            .invoke("Count", DISPATCH_PROPERTYGET, &mut empty_parameters(), true)?
            .and_then(|value| value.as_i64())
            .unwrap_or(0)
            .clamp(0, 128);
        let mut rates = Vec::new();
        for index in 1..=count {
            let Ok(item) = collection.invoke_single_argument_dispatch("Item", index as i32) else {
                continue;
            };
            let minimum = item
                .invoke(
                    "Minimum",
                    DISPATCH_PROPERTYGET,
                    &mut empty_parameters(),
                    true,
                )
                .ok()
                .flatten()
                .and_then(|value| value.as_f64());
            let maximum = item
                .invoke(
                    "Maximum",
                    DISPATCH_PROPERTYGET,
                    &mut empty_parameters(),
                    true,
                )
                .ok()
                .flatten()
                .and_then(|value| value.as_f64());
            if let (Some(minimum), Some(maximum)) = (minimum, maximum)
                && minimum.is_finite()
                && maximum.is_finite()
                && maximum >= minimum
                && maximum > 0.0
            {
                rates.push(AscomAxisRate {
                    minimum: minimum.max(0.0),
                    maximum,
                });
            }
        }
        Ok(rates)
    }
}

impl Drop for AscomClient {
    fn drop(&mut self) {
        if self.connected {
            let value = ComValue::Bool(false);
            let _ = self.put_property("Connected", &value);
            let _ = self.put_property("Link", &value);
            self.connected = false;
        }
    }
}

pub type AscomResult<T = Option<ComValue>> = Result<T, AscomError>;

enum AscomWorkerCommand {
    SetConnected {
        request_id: u64,
        connected: bool,
    },
    ShowSetup {
        request_id: u64,
    },
    Read {
        request_id: u64,
        member: String,
    },
    Write {
        request_id: u64,
        member: String,
        value: ComValue,
    },
    Invoke {
        request_id: u64,
        member: String,
        arguments: Vec<ComValue>,
    },
    QueryAxisRates {
        request_id: u64,
    },
    BoundedMoveAxis {
        request_id: u64,
        axis: i32,
        rate: f64,
        milliseconds: u32,
        cancelled: Arc<AtomicBool>,
    },
    Shutdown,
}

#[derive(Debug)]
pub enum AscomWorkerEvent {
    Opened(AscomResult<()>),
    Response {
        request_id: u64,
        result: AscomResult,
    },
    AxisRates {
        request_id: u64,
        result: AscomResult<AscomAxisRateSnapshot>,
    },
    BoundedMoveAxis {
        request_id: u64,
        result: AscomResult<()>,
    },
}

pub struct AscomWorker {
    prog_id: String,
    commands: Sender<AscomWorkerCommand>,
    events: Receiver<AscomWorkerEvent>,
    join: Option<JoinHandle<()>>,
}

impl AscomWorker {
    pub fn spawn(prog_id: impl Into<String>) -> AscomResult<Self> {
        let prog_id = prog_id.into();
        let selected_prog_id = prog_id.clone();
        let (command_tx, command_rx) = channel();
        let (event_tx, event_rx) = channel();
        let join = thread::Builder::new()
            .name(format!("planetcapture-ascom-{selected_prog_id}"))
            .spawn(move || ascom_worker_loop(selected_prog_id, command_rx, event_tx))
            .map_err(|error| AscomError(format!("无法启动 ASCOM 工作线程：{error}")))?;
        Ok(Self {
            prog_id,
            commands: command_tx,
            events: event_rx,
            join: Some(join),
        })
    }

    pub fn prog_id(&self) -> &str {
        &self.prog_id
    }

    pub fn set_connected(&self, request_id: u64, connected: bool) -> AscomResult<()> {
        self.send(AscomWorkerCommand::SetConnected {
            request_id,
            connected,
        })
    }

    pub fn show_setup(&self, request_id: u64) -> AscomResult<()> {
        self.send(AscomWorkerCommand::ShowSetup { request_id })
    }

    pub fn read(&self, request_id: u64, member: impl Into<String>) -> AscomResult<()> {
        self.send(AscomWorkerCommand::Read {
            request_id,
            member: member.into(),
        })
    }

    pub fn write(
        &self,
        request_id: u64,
        member: impl Into<String>,
        value: ComValue,
    ) -> AscomResult<()> {
        self.send(AscomWorkerCommand::Write {
            request_id,
            member: member.into(),
            value,
        })
    }

    pub fn invoke(
        &self,
        request_id: u64,
        member: impl Into<String>,
        arguments: Vec<ComValue>,
    ) -> AscomResult<()> {
        self.send(AscomWorkerCommand::Invoke {
            request_id,
            member: member.into(),
            arguments,
        })
    }

    pub fn query_axis_rates(&self, request_id: u64) -> AscomResult<()> {
        self.send(AscomWorkerCommand::QueryAxisRates { request_id })
    }

    pub fn bounded_move_axis(
        &self,
        request_id: u64,
        axis: i32,
        rate: f64,
        milliseconds: u32,
        cancelled: Arc<AtomicBool>,
    ) -> AscomResult<()> {
        self.send(AscomWorkerCommand::BoundedMoveAxis {
            request_id,
            axis,
            rate,
            milliseconds,
            cancelled,
        })
    }

    pub fn try_recv(&self) -> Option<AscomWorkerEvent> {
        self.events.try_recv().ok()
    }

    fn send(&self, command: AscomWorkerCommand) -> AscomResult<()> {
        self.commands
            .send(command)
            .map_err(|_| AscomError("ASCOM 工作线程已经停止".to_owned()))
    }
}

impl Drop for AscomWorker {
    fn drop(&mut self) {
        let _ = self.commands.send(AscomWorkerCommand::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn ascom_worker_loop(
    prog_id: String,
    commands: Receiver<AscomWorkerCommand>,
    events: Sender<AscomWorkerEvent>,
) {
    let mut client = match AscomClient::new(prog_id) {
        Ok(client) => {
            let _ = events.send(AscomWorkerEvent::Opened(Ok(())));
            client
        }
        Err(error) => {
            let _ = events.send(AscomWorkerEvent::Opened(Err(error)));
            return;
        }
    };
    while let Ok(command) = commands.recv() {
        let (request_id, result) = match command {
            AscomWorkerCommand::SetConnected {
                request_id,
                connected,
            } => (request_id, client.set_connected(connected).map(|()| None)),
            AscomWorkerCommand::ShowSetup { request_id } => {
                (request_id, client.show_setup_dialog().map(|()| None))
            }
            AscomWorkerCommand::Read { request_id, member } => {
                (request_id, client.read_property(&member).map(Some))
            }
            AscomWorkerCommand::Write {
                request_id,
                member,
                value,
            } => (
                request_id,
                client.write_property(&member, &value).map(|()| None),
            ),
            AscomWorkerCommand::Invoke {
                request_id,
                member,
                arguments,
            } => (request_id, client.invoke_method(&member, &arguments)),
            AscomWorkerCommand::QueryAxisRates { request_id } => {
                let result = client.query_axis_rates();
                if events
                    .send(AscomWorkerEvent::AxisRates {
                        request_id,
                        result: Ok(result),
                    })
                    .is_err()
                {
                    break;
                }
                continue;
            }
            AscomWorkerCommand::BoundedMoveAxis {
                request_id,
                axis,
                rate,
                milliseconds,
                cancelled,
            } => {
                let result = client.bounded_move_axis(axis, rate, milliseconds, &cancelled);
                if events
                    .send(AscomWorkerEvent::BoundedMoveAxis { request_id, result })
                    .is_err()
                {
                    break;
                }
                continue;
            }
            AscomWorkerCommand::Shutdown => break,
        };
        if events
            .send(AscomWorkerEvent::Response { request_id, result })
            .is_err()
        {
            break;
        }
    }
}

pub fn registered_drivers(device_type: AscomDeviceType) -> Vec<AscomDriverInfo> {
    let mut drivers = Vec::new();
    for (hive, view) in [
        (HKEY_CURRENT_USER, KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        (HKEY_CURRENT_USER, KEY_WOW64_32KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
    ] {
        append_registry_drivers(&mut drivers, hive, view, device_type.registry_name());
    }
    let mut seen = HashSet::new();
    let mut unique: Vec<AscomDriverInfo> = Vec::new();
    for driver in drivers {
        let key = driver.prog_id.to_ascii_lowercase();
        if seen.insert(key) {
            unique.push(driver);
            continue;
        }
        if let Some(existing) = unique
            .iter_mut()
            .find(|existing| existing.prog_id.eq_ignore_ascii_case(&driver.prog_id))
            && existing
                .display_name
                .eq_ignore_ascii_case(&existing.prog_id)
            && !driver.display_name.eq_ignore_ascii_case(&driver.prog_id)
        {
            existing.display_name = driver.display_name;
        }
    }
    unique.sort_by(|left, right| {
        left.display_name
            .to_ascii_lowercase()
            .cmp(&right.display_name.to_ascii_lowercase())
            .then_with(|| {
                left.prog_id
                    .to_ascii_lowercase()
                    .cmp(&right.prog_id.to_ascii_lowercase())
            })
    });
    unique
}

struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        // SAFETY: This wrapper owns the opened registry key.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn append_registry_drivers(
    drivers: &mut Vec<AscomDriverInfo>,
    hive: HKEY,
    view: u32,
    device_type: &str,
) {
    let path = wide_c_string(&format!("SOFTWARE\\ASCOM\\{device_type} Drivers"));
    let mut root = ptr::null_mut();
    // SAFETY: The registry path and output pointer are valid.
    let open_result = unsafe { RegOpenKeyExW(hive, path.as_ptr(), 0, KEY_READ | view, &mut root) };
    if open_result != ERROR_SUCCESS {
        return;
    }
    let root = RegistryKey(root);
    let mut index = 0_u32;
    loop {
        let mut name = [0_u16; 512];
        let mut name_length = name.len() as u32;
        // SAFETY: Output buffers are writable and `root` is open for reading.
        let result = unsafe {
            RegEnumKeyExW(
                root.0,
                index,
                name.as_mut_ptr(),
                &mut name_length,
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        index += 1;
        if result == ERROR_NO_MORE_ITEMS {
            break;
        }
        if result != ERROR_SUCCESS || name_length == 0 {
            continue;
        }
        let prog_id = utf16_to_string(&name[..name_length as usize]);
        let mut display_name = String::new();
        let mut driver_key = ptr::null_mut();
        // SAFETY: The enumerated subkey remains under the open root key.
        if unsafe { RegOpenKeyExW(root.0, name.as_ptr(), 0, KEY_READ | view, &mut driver_key) }
            == ERROR_SUCCESS
        {
            let driver_key = RegistryKey(driver_key);
            display_name = query_registry_string(driver_key.0, ptr::null());
            if display_name.is_empty() {
                let description = wide_c_string("Description");
                display_name = query_registry_string(driver_key.0, description.as_ptr());
            }
        }
        drivers.push(AscomDriverInfo {
            display_name: if display_name.is_empty() {
                prog_id.clone()
            } else {
                display_name
            },
            prog_id,
        });
    }
}

fn query_registry_string(key: HKEY, value_name: *const u16) -> String {
    let mut value_type: REG_VALUE_TYPE = 0;
    let mut bytes = 0_u32;
    // SAFETY: The key is open and the size query uses valid pointers.
    let query = unsafe {
        RegQueryValueExW(
            key,
            value_name,
            ptr::null(),
            &mut value_type,
            ptr::null_mut(),
            &mut bytes,
        )
    };
    if query != ERROR_SUCCESS || (value_type != REG_SZ && value_type != REG_EXPAND_SZ) || bytes == 0
    {
        return String::new();
    }
    let mut data = vec![0_u16; (bytes as usize).div_ceil(2) + 1];
    let mut actual_bytes = (data.len() * 2) as u32;
    // SAFETY: The allocated UTF-16 buffer is writable for `actual_bytes`.
    let query = unsafe {
        RegQueryValueExW(
            key,
            value_name,
            ptr::null(),
            &mut value_type,
            data.as_mut_ptr().cast(),
            &mut actual_bytes,
        )
    };
    if query != ERROR_SUCCESS {
        return String::new();
    }
    let length = (actual_bytes as usize / 2).min(data.len());
    let length = data[..length]
        .iter()
        .position(|item| *item == 0)
        .unwrap_or(length);
    utf16_to_string(&data[..length]).trim().to_owned()
}

struct OwnedVariant {
    value: VARIANT,
}

impl OwnedVariant {
    fn from_value(value: &ComValue) -> Result<Self, AscomError> {
        let mut result = VARIANT::default();
        match value {
            ComValue::Empty => {}
            ComValue::Bool(value) => unsafe {
                set_variant_type(&mut result, VT_BOOL);
                variant_value(&mut result).boolVal = if *value { -1_i16 } else { 0_i16 };
            },
            ComValue::I16(value) => unsafe {
                set_variant_type(&mut result, VT_I2);
                variant_value(&mut result).iVal = *value;
            },
            ComValue::U16(value) => unsafe {
                set_variant_type(&mut result, VT_UI2);
                variant_value(&mut result).uiVal = *value;
            },
            ComValue::I32(value) => unsafe {
                set_variant_type(&mut result, VT_I4);
                variant_value(&mut result).lVal = *value;
            },
            ComValue::U32(value) => unsafe {
                set_variant_type(&mut result, VT_UI4);
                variant_value(&mut result).ulVal = *value;
            },
            ComValue::I64(value) => unsafe {
                set_variant_type(&mut result, VT_I8);
                variant_value(&mut result).llVal = *value;
            },
            ComValue::U64(value) => unsafe {
                set_variant_type(&mut result, VT_UI8);
                variant_value(&mut result).ullVal = *value;
            },
            ComValue::F32(value) => unsafe {
                set_variant_type(&mut result, VT_R4);
                variant_value(&mut result).fltVal = *value;
            },
            ComValue::F64(value) => unsafe {
                set_variant_type(&mut result, VT_R8);
                variant_value(&mut result).dblVal = *value;
            },
            ComValue::String(value) => {
                let wide: Vec<u16> = value.encode_utf16().collect();
                // SAFETY: The UTF-16 buffer remains valid during allocation.
                let string = unsafe {
                    SysAllocStringLen(
                        wide.as_ptr(),
                        wide.len()
                            .try_into()
                            .map_err(|_| AscomError("ASCOM 字符串参数过长".to_owned()))?,
                    )
                };
                if string.is_null() && !wide.is_empty() {
                    return Err(AscomError("无法分配 ASCOM 字符串参数".to_owned()));
                }
                unsafe {
                    set_variant_type(&mut result, VT_BSTR);
                    variant_value(&mut result).bstrVal = string;
                }
            }
            ComValue::StringArray(_) | ComValue::Values(_) | ComValue::Unsupported(_) => {
                return Err(AscomError(format!("不支持的 ASCOM 参数类型：{value:?}")));
            }
        }
        Ok(Self { value: result })
    }
}

impl Drop for OwnedVariant {
    fn drop(&mut self) {
        clear_variant(&mut self.value);
    }
}

fn empty_parameters() -> DISPPARAMS {
    DISPPARAMS {
        rgvarg: ptr::null_mut(),
        cArgs: 0,
        rgdispidNamedArgs: ptr::null_mut(),
        cNamedArgs: 0,
    }
}

fn class_id_from_prog_id(prog_id: &str) -> Result<GUID, AscomError> {
    let wide = wide_c_string(prog_id);
    let mut class_id = GUID::default();
    // SAFETY: The ProgID is NUL terminated and the output pointer is valid.
    let result =
        unsafe { windows_sys::Win32::System::Com::CLSIDFromProgID(wide.as_ptr(), &mut class_id) };
    if failed(result) {
        Err(AscomError(format!(
            "ASCOM ProgID 未注册：{prog_id}（{}）",
            windows_error(result)
        )))
    } else {
        Ok(class_id)
    }
}

fn com_value_from_variant(value: &VARIANT) -> ComValue {
    // SAFETY: Reading the active tag and matching union field is the COM
    // VARIANT contract.
    unsafe {
        let tag = value.Anonymous.Anonymous.vt;
        if tag & VT_ARRAY != 0 {
            return string_or_variant_array(
                value.Anonymous.Anonymous.Anonymous.parray,
                tag & VT_TYPEMASK,
            );
        }
        match tag {
            VT_EMPTY | VT_NULL => ComValue::Empty,
            VT_BOOL => ComValue::Bool(value.Anonymous.Anonymous.Anonymous.boolVal != 0),
            VT_I1 => ComValue::I16(i16::from(value.Anonymous.Anonymous.Anonymous.cVal)),
            VT_UI1 => ComValue::U16(u16::from(value.Anonymous.Anonymous.Anonymous.bVal)),
            VT_I2 => ComValue::I16(value.Anonymous.Anonymous.Anonymous.iVal),
            VT_UI2 => ComValue::U16(value.Anonymous.Anonymous.Anonymous.uiVal),
            VT_I4 => ComValue::I32(value.Anonymous.Anonymous.Anonymous.lVal),
            VT_UI4 => ComValue::U32(value.Anonymous.Anonymous.Anonymous.ulVal),
            VT_I8 => ComValue::I64(value.Anonymous.Anonymous.Anonymous.llVal),
            VT_UI8 => ComValue::U64(value.Anonymous.Anonymous.Anonymous.ullVal),
            VT_R4 => ComValue::F32(value.Anonymous.Anonymous.Anonymous.fltVal),
            VT_R8 => ComValue::F64(value.Anonymous.Anonymous.Anonymous.dblVal),
            VT_BSTR => {
                ComValue::String(bstr_to_string(value.Anonymous.Anonymous.Anonymous.bstrVal))
            }
            _ => ComValue::Unsupported(tag),
        }
    }
}

fn string_or_variant_array(array: *const SAFEARRAY, element_type: u16) -> ComValue {
    if array.is_null() {
        return ComValue::Empty;
    }
    // SAFETY: The array pointer belongs to the source VARIANT and remains live
    // for this conversion.
    let dimension = unsafe { SafeArrayGetDim(array) };
    if dimension != 1 {
        return ComValue::Unsupported(VT_ARRAY);
    }
    let mut lower = 0_i32;
    let mut upper = -1_i32;
    // SAFETY: `array` is a live one-dimensional SAFEARRAY.
    let bounds_ok = unsafe {
        SafeArrayGetLBound(array, 1, &mut lower) >= 0
            && SafeArrayGetUBound(array, 1, &mut upper) >= 0
    };
    if !bounds_ok || upper < lower {
        return ComValue::Values(Vec::new());
    }
    if element_type == VT_BSTR {
        let mut strings = Vec::new();
        for index in lower..=upper {
            let mut string: BSTR = ptr::null_mut();
            // SAFETY: The element output buffer matches the array type.
            if unsafe { SafeArrayGetElement(array, &index, (&mut string as *mut BSTR).cast()) } >= 0
            {
                strings.push(bstr_to_string(string));
                // SAFETY: SafeArrayGetElement returns an owned BSTR copy.
                unsafe { SysFreeString(string) };
            }
        }
        return ComValue::StringArray(strings);
    }
    if element_type == VT_VARIANT {
        let mut variants = Vec::new();
        for index in lower..=upper {
            let mut variant = VARIANT::default();
            // SAFETY: The element output buffer matches the array type.
            if unsafe { SafeArrayGetElement(array, &index, (&mut variant as *mut VARIANT).cast()) }
                >= 0
            {
                variants.push(com_value_from_variant(&variant));
                clear_variant(&mut variant);
            }
        }
        return ComValue::Values(variants);
    }
    ComValue::Unsupported(VT_ARRAY | element_type)
}

fn bstr_to_string(value: BSTR) -> String {
    if value.is_null() {
        return String::new();
    }
    // SAFETY: BSTR is a valid UTF-16 buffer returned by COM.
    let length = unsafe { SysStringLen(value) } as usize;
    // SAFETY: SysStringLen reported the number of UTF-16 code units.
    let slice = unsafe { std::slice::from_raw_parts(value, length) };
    String::from_utf16_lossy(slice)
}

fn clear_variant(value: &mut VARIANT) {
    // SAFETY: VariantClear accepts any valid initialized VARIANT.
    unsafe {
        VariantClear(value);
    }
}

fn exception_description(exception: &EXCEPINFO) -> String {
    if !exception.bstrDescription.is_null() {
        bstr_to_string(exception.bstrDescription)
    } else if !exception.bstrSource.is_null() {
        bstr_to_string(exception.bstrSource)
    } else {
        String::new()
    }
}

fn clear_exception(exception: &mut EXCEPINFO) {
    // SAFETY: These strings are owned by the EXCEPINFO returned by Invoke.
    unsafe {
        SysFreeString(exception.bstrSource);
        SysFreeString(exception.bstrDescription);
        SysFreeString(exception.bstrHelpFile);
    }
    exception.bstrSource = ptr::null_mut();
    exception.bstrDescription = ptr::null_mut();
    exception.bstrHelpFile = ptr::null_mut();
}

unsafe fn set_variant_type(value: &mut VARIANT, tag: VARENUM) {
    value.Anonymous.Anonymous.vt = tag;
}

unsafe fn variant_value(value: &mut VARIANT) -> &mut VARIANT_0_0_0 {
    // SAFETY: The caller selected a scalar union member.
    unsafe { &mut value.Anonymous.Anonymous.Anonymous }
}

fn succeeded(result: HRESULT) -> bool {
    result >= 0
}

fn failed(result: HRESULT) -> bool {
    result < 0
}

fn windows_error(result: HRESULT) -> String {
    let code = result as u32;
    let io_error = std::io::Error::from_raw_os_error(code as i32);
    let message = io_error.to_string();
    if message.starts_with("Unknown error") || message.contains(&code.to_string()) {
        format!("HRESULT 0x{code:08X}")
    } else {
        format!("HRESULT 0x{code:08X}：{message}")
    }
}

fn append_axis_error(target: &mut String, error: impl Into<String>) {
    if !target.is_empty() {
        target.push('；');
    }
    target.push_str(&error.into());
}

fn wide_c_string(value: &str) -> Vec<u16> {
    OsString::from(value).encode_wide().chain(Some(0)).collect()
}

fn utf16_to_string(value: &[u16]) -> String {
    OsString::from_wide(value).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::{AscomDeviceType, ComValue};

    #[test]
    fn exposes_all_ascom_device_types() {
        assert_eq!(AscomDeviceType::ALL.len(), 10);
        assert_eq!(
            AscomDeviceType::SafetyMonitor.registry_name(),
            "SafetyMonitor"
        );
    }

    #[test]
    fn converts_common_com_values() {
        assert_eq!(ComValue::Bool(true).as_i64(), Some(1));
        assert_eq!(ComValue::F64(12.5).as_f64(), Some(12.5));
        assert_eq!(ComValue::String("ok".to_owned()).as_str(), Some("ok"));
    }
}
