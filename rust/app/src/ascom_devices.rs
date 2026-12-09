use std::collections::{BTreeMap, HashMap};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::Color32;
use planetcapture_core::{
    AscomAxisRate, AscomAxisRateSnapshot, AscomDeviceType, AscomDriverInfo, AscomInstanceSelection,
    AscomResult, AscomWorker, AscomWorkerEvent, ComValue, registered_drivers,
};
use serde_json::json;

const VALUE_REFRESH_INTERVAL: Duration = Duration::from_millis(750);

pub struct AscomDeviceWorkspace {
    devices: Vec<AscomDeviceSlot>,
    pending_automation: Option<PendingAutomation>,
}

struct PendingAutomation {
    device_type: AscomDeviceType,
    completion: AutomationCompletion,
    deadline: Instant,
    message: String,
}

enum AutomationCompletion {
    Connection(bool),
    Members(CompletionMembers),
}

struct CompletionMembers {
    device_type: AscomDeviceType,
    conditions: Vec<MemberCondition>,
}

struct MemberCondition {
    member: String,
    expected: ExpectedValue,
}

enum ExpectedValue {
    Boolean(bool),
    Integer(i64),
    Number { value: f64, tolerance: f64 },
}

impl CompletionMembers {
    fn new(device_type: AscomDeviceType) -> Self {
        Self {
            device_type,
            conditions: Vec::new(),
        }
    }

    fn boolean(mut self, member: &str, expected: bool) -> Self {
        self.conditions.push(MemberCondition {
            member: member.to_owned(),
            expected: ExpectedValue::Boolean(expected),
        });
        self
    }

    fn integer(mut self, member: &str, expected: i64) -> Self {
        self.conditions.push(MemberCondition {
            member: member.to_owned(),
            expected: ExpectedValue::Integer(expected),
        });
        self
    }

    fn number(mut self, member: &str, value: f64, tolerance: f64) -> Self {
        self.conditions.push(MemberCondition {
            member: member.to_owned(),
            expected: ExpectedValue::Number { value, tolerance },
        });
        self
    }

    fn matches(&self, workspace: &AscomDeviceWorkspace) -> bool {
        let Some(device) = workspace
            .devices
            .iter()
            .find(|device| device.device_type == self.device_type && device.connected)
        else {
            return false;
        };
        self.conditions.iter().all(|condition| {
            let Some(actual) = device.values.get(&condition.member) else {
                return false;
            };
            match condition.expected {
                ExpectedValue::Boolean(expected) => actual.as_bool() == Some(expected),
                ExpectedValue::Integer(expected) => actual.as_i64() == Some(expected),
                ExpectedValue::Number { value, tolerance } => actual
                    .as_f64()
                    .is_some_and(|actual| (actual - value).abs() <= tolerance),
            }
        })
    }
}

impl AscomDeviceWorkspace {
    pub fn new() -> Self {
        Self {
            devices: AscomDeviceType::ALL
                .into_iter()
                .map(|device_type| AscomDeviceSlot::new(device_type, 1))
                .collect(),
            pending_automation: None,
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll_background();
        ui.heading("ASCOM 外设");
        ui.label("10 类设备通过本机 COM 驱动访问。命令在独立 STA 线程执行。");
        ui.horizontal_wrapped(|ui| {
            ui.label("添加实例");
            for device_type in AscomDeviceType::ALL {
                if ui.small_button(device_label(device_type)).clicked() {
                    self.add_instance(device_type);
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for device in &mut self.devices {
                device.ui(ui);
            }
        });
        self.devices.retain_mut(|device| {
            if device.remove_requested {
                device.close_worker();
                false
            } else {
                true
            }
        });
    }

    pub fn poll_background(&mut self) {
        for device in &mut self.devices {
            device.poll_worker();
            device.poll_values_if_due();
        }
    }

    pub fn automation_actions(&self) -> Vec<serde_json::Value> {
        let mut actions = Vec::new();
        for device in &self.devices {
            if device.selected_prog_id.is_empty() {
                continue;
            }
            let prefix = format!(
                "device/{}/{}/",
                device.device_type.registry_name(),
                device.instance_index
            );
            actions.push(json!({
                "id": format!("{prefix}connect"),
                "label": format!("{} · 连接", device_label(device.device_type)),
                "fields": [],
                "available": !device.connected
            }));
            actions.push(json!({
                "id": format!("{prefix}disconnect"),
                "label": format!("{} · 断开", device_label(device.device_type)),
                "fields": [],
                "available": device.connected
            }));
            if !device.connected {
                continue;
            }
            match device.device_type {
                AscomDeviceType::FilterWheel => actions.push(json!({
                    "id": format!("{prefix}filterMoveButton"),
                    "label": format!("{} · 移动滤镜轮", device_label(device.device_type)),
                    "fields": [number_field("target", "目标滤镜", 0.0, 0.0, 65_535.0, 0)],
                    "available": true
                })),
                AscomDeviceType::Focuser => {
                    actions.push(json!({
                        "id": format!("{prefix}focuserMoveButton"),
                        "label": format!("{} · 移动到位置", device_label(device.device_type)),
                        "fields": [number_field("target", "目标位置", 0.0, -1_000_000.0, 1_000_000.0, 0)],
                        "available": true
                    }));
                    actions.push(invoke_action(
                        &prefix,
                        "focuserStopButton",
                        "停止调焦器",
                        "Halt",
                    ));
                }
                AscomDeviceType::Rotator => {
                    actions.push(json!({
                        "id": format!("{prefix}rotatorMoveButton"),
                        "label": format!("{} · 移动到角度", device_label(device.device_type)),
                        "fields": [number_field("target", "目标角度 °", 0.0, -360.0, 360.0, 3)],
                        "available": true
                    }));
                    actions.push(invoke_action(
                        &prefix,
                        "rotatorStopButton",
                        "停止旋转器",
                        "Halt",
                    ));
                }
                AscomDeviceType::Telescope => {
                    actions.push(json!({
                        "id": format!("{prefix}mountSlewButton"),
                        "label": "赤道仪 · 异步指向",
                        "fields": [
                            number_field("ra", "赤经 (小时)", 0.0, 0.0, 24.0, 6),
                            number_field("dec", "赤纬 (°)", 0.0, -90.0, 90.0, 6)
                        ],
                        "available": true
                    }));
                    actions.push(invoke_action(
                        &prefix,
                        "mountAbortButton",
                        "中止指向",
                        "AbortSlew",
                    ));
                    actions.push(invoke_action(&prefix, "mountParkButton", "驻停", "Park"));
                    actions.push(invoke_action(
                        &prefix,
                        "mountUnparkButton",
                        "解除驻停",
                        "Unpark",
                    ));
                    actions.push(json!({
                        "id": format!("{prefix}mountTracking"),
                        "label": "赤道仪 · 跟踪开关",
                        "fields": [bool_field("value", "跟踪", true)],
                        "available": true
                    }));
                    actions.push(json!({
                        "id": format!("{prefix}mountTrackingRate"),
                        "label": "赤道仪 · 跟踪速率",
                        "fields": [number_field("value", "速率枚举", 0.0, 0.0, 3.0, 0)],
                        "available": true
                    }));
                    actions.push(json!({
                        "id": format!("{prefix}mountGuideButton"),
                        "label": "赤道仪 · PulseGuide",
                        "fields": [
                            number_field("direction", "方向 0–3", 0.0, 0.0, 3.0, 0),
                            number_field("duration", "时长 ms", 100.0, 1.0, 60_000.0, 0)
                        ],
                        "available": true
                    }));
                }
                AscomDeviceType::Guider => actions.push(json!({
                    "id": format!("{prefix}guidePulseButton"),
                    "label": "导星器 · PulseGuide",
                    "fields": [
                        number_field("direction", "方向 0–3", 0.0, 0.0, 3.0, 0),
                        number_field("duration", "时长 ms", 100.0, 1.0, 60_000.0, 0)
                    ],
                    "available": true
                })),
                AscomDeviceType::CoverCalibrator => {
                    for (id, label, method) in [
                        ("coverOpenButton", "打开盖", "OpenCover"),
                        ("coverCloseButton", "关闭盖", "CloseCover"),
                        ("coverStopButton", "停止盖", "HaltCover"),
                        ("calibratorOffButton", "关闭平场灯", "CalibratorOff"),
                    ] {
                        actions.push(invoke_action(&prefix, id, label, method));
                    }
                    actions.push(json!({
                        "id": format!("{prefix}calibratorOnButton"),
                        "label": "打开平场灯",
                        "fields": [number_field("brightness", "亮度", 255.0, 0.0, 65_535.0, 0)],
                        "available": true
                    }));
                }
                AscomDeviceType::Dome => {
                    actions.push(json!({
                        "id": format!("{prefix}domeSlewButton"),
                        "label": "圆顶 · 移动到方位",
                        "fields": [number_field("azimuth", "方位角 °", 0.0, 0.0, 360.0, 3)],
                        "available": true
                    }));
                    for (id, label, method) in [
                        ("domeOpenButton", "打开圆顶", "OpenShutter"),
                        ("domeCloseButton", "关闭圆顶", "CloseShutter"),
                        ("domeParkButton", "圆顶驻停", "Park"),
                        ("domeHomeButton", "圆顶归位", "FindHome"),
                        ("domeAbortButton", "中止圆顶动作", "AbortSlew"),
                    ] {
                        actions.push(invoke_action(&prefix, id, label, method));
                    }
                }
                AscomDeviceType::Switch => {
                    actions.push(json!({
                        "id": format!("{prefix}switchValue"),
                        "label": "电源开关 · 设置通道",
                        "fields": [
                            number_field("channel", "通道", 0.0, 0.0, 1_024.0, 0),
                            bool_field("value", "打开", false)
                        ],
                        "available": true
                    }));
                }
                AscomDeviceType::ObservingConditions => {
                    actions.push(json!({
                        "id": format!("{prefix}refreshSensors"),
                        "label": "气象站 · 刷新传感器",
                        "fields": [],
                        "available": true
                    }));
                }
                AscomDeviceType::SafetyMonitor => {
                    actions.push(json!({
                        "id": format!("{prefix}refreshSafety"),
                        "label": "安全监视器 · 读取状态",
                        "fields": [],
                        "available": true
                    }));
                }
            }
        }
        actions
    }

    pub fn is_connected(&self, device_type: AscomDeviceType) -> bool {
        self.devices
            .iter()
            .any(|device| device.device_type == device_type && device.connected)
    }

    pub fn is_instance_connected(&self, device_type: AscomDeviceType, instance_index: u32) -> bool {
        self.devices.iter().any(|device| {
            device.device_type == device_type
                && device.instance_index == instance_index
                && device.connected
        })
    }

    pub fn telescope_position(&self) -> Option<(f64, f64)> {
        let device = self
            .devices
            .iter()
            .find(|device| device.device_type == AscomDeviceType::Telescope && device.connected)?;
        Some((
            device.values.get("RightAscension")?.as_f64()?,
            device.values.get("Declination")?.as_f64()?,
        ))
    }

    pub fn telescope_tracking(&self) -> Option<bool> {
        self.devices
            .iter()
            .find(|device| device.device_type == AscomDeviceType::Telescope && device.connected)
            .and_then(|device| device.values.get("Tracking"))
            .and_then(ComValue::as_bool)
    }

    pub fn telescope_slewing(&self) -> Option<bool> {
        self.devices
            .iter()
            .find(|device| device.device_type == AscomDeviceType::Telescope && device.connected)
            .and_then(|device| device.values.get("Slewing"))
            .and_then(ComValue::as_bool)
    }

    pub fn telescope_can_pulse_guide(&self) -> Option<bool> {
        self.devices
            .iter()
            .find(|device| device.device_type == AscomDeviceType::Telescope && device.connected)
            .and_then(|device| device.values.get("CanPulseGuide"))
            .and_then(ComValue::as_bool)
    }

    pub fn telescope_guide_rate(&self, primary: bool) -> Option<f64> {
        self.devices
            .iter()
            .find(|device| device.device_type == AscomDeviceType::Telescope && device.connected)
            .and_then(|device| {
                device.values.get(if primary {
                    "GuideRateRightAscension"
                } else {
                    "GuideRateDeclination"
                })
            })
            .and_then(ComValue::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0 && *value <= 0.05)
    }

    pub fn telescope_axis_rates(&self) -> Option<AscomAxisRateSnapshot> {
        self.devices
            .iter()
            .find(|device| device.device_type == AscomDeviceType::Telescope && device.connected)
            .map(|device| device.axis_rates.clone())
    }

    pub fn request_telescope_state(&mut self) -> Result<(), String> {
        let device = self
            .devices
            .iter_mut()
            .find(|device| device.device_type == AscomDeviceType::Telescope && device.connected)
            .ok_or_else(|| "没有已连接的 ASCOM 赤道仪".to_owned())?;
        for member in [
            "RightAscension",
            "Declination",
            "Tracking",
            "Slewing",
            "AlignmentMode",
            "GuideRateRightAscension",
            "GuideRateDeclination",
            "CanPulseGuide",
        ] {
            device.request_read(member);
        }
        Ok(())
    }

    pub fn telescope_idle(&self) -> bool {
        self.devices
            .iter()
            .find(|device| device.device_type == AscomDeviceType::Telescope)
            .is_some_and(|device| {
                device.bounded_axis_cancel.is_none()
                    && !device
                        .pending
                        .values()
                        .any(|action| matches!(action, PendingAction::Read { .. }))
            })
    }

    pub fn telescope_alignment(&self) -> Option<i64> {
        self.devices
            .iter()
            .find(|device| device.device_type == AscomDeviceType::Telescope && device.connected)
            .and_then(|device| device.values.get("AlignmentMode"))
            .and_then(ComValue::as_i64)
    }

    pub fn telescope_slew_to(&mut self, ra_hours: f64, dec_degrees: f64) -> Result<(), String> {
        self.run_automation_action(
            "device/Telescope/1/mountSlewButton",
            &json!({"ra": ra_hours, "dec": dec_degrees}),
        )
    }

    pub fn telescope_abort(&mut self) -> Result<(), String> {
        self.run_automation_action(
            "device/Telescope/1/mountAbortButton",
            &serde_json::Value::Null,
        )
    }

    pub fn request_bounded_axis_move(
        &mut self,
        axis: i32,
        rate: f64,
        milliseconds: u32,
    ) -> Result<(), String> {
        if !matches!(axis, 0 | 1)
            || !rate.is_finite()
            || rate.abs() < 1e-10
            || rate.abs() > 0.04
            || !(50..=1000).contains(&milliseconds)
        {
            return Err("有界轴移动参数无效".to_owned());
        }
        let device = self
            .devices
            .iter_mut()
            .find(|device| device.device_type == AscomDeviceType::Telescope && device.connected)
            .ok_or_else(|| "没有已连接的 ASCOM 赤道仪".to_owned())?;
        if device.bounded_axis_cancel.is_some()
            || device
                .pending
                .values()
                .any(|action| matches!(action, PendingAction::BoundedMoveAxis))
        {
            return Err("赤道仪已有轴移动正在执行".to_owned());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let request_id = device.next_request_id();
        device
            .worker
            .as_ref()
            .ok_or_else(|| "ASCOM 工作线程未启动".to_owned())?
            .bounded_move_axis(request_id, axis, rate, milliseconds, Arc::clone(&cancel))
            .map_err(|error| error.to_string())?;
        device
            .pending
            .insert(request_id, PendingAction::BoundedMoveAxis);
        device.bounded_axis_cancel = Some(cancel);
        device.bounded_axis_result = None;
        device.status = format!("轴 {axis} 有界移动中");
        Ok(())
    }

    pub fn cancel_bounded_axis_move(&mut self) {
        if let Some(device) = self
            .devices
            .iter()
            .find(|device| device.device_type == AscomDeviceType::Telescope)
            && let Some(cancel) = &device.bounded_axis_cancel
        {
            cancel.store(true, Ordering::Release);
        }
    }

    pub fn poll_bounded_axis_motion(&mut self) -> Option<Result<(), String>> {
        self.devices
            .iter_mut()
            .find(|device| device.device_type == AscomDeviceType::Telescope)
            .and_then(|device| device.bounded_axis_result.take())
    }

    pub fn instance_prog_id(
        &self,
        device_type: AscomDeviceType,
        instance_index: u32,
    ) -> Option<&str> {
        self.devices
            .iter()
            .find(|device| {
                device.device_type == device_type && device.instance_index == instance_index
            })
            .map(|device| device.selected_prog_id.as_str())
    }

    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.devices
                .iter()
                .map(|device| {
                    json!({
                        "deviceType": device.device_type.registry_name(),
                        "instance": device.instance_index,
                        "progId": device.selected_prog_id,
                        "connected": device.connected,
                        "opened": device.opened,
                        "pendingActions": device.pending.len(),
                        "status": device.status
                    })
                })
                .collect(),
        )
    }

    pub fn profile_instances(&self) -> Vec<AscomInstanceSelection> {
        self.devices
            .iter()
            .filter(|device| device.profile_enabled && !device.selected_prog_id.is_empty())
            .map(|device| AscomInstanceSelection {
                device_type: device.device_type.registry_name().to_owned(),
                instance_index: device.instance_index,
                prog_id: device.selected_prog_id.clone(),
            })
            .collect()
    }

    pub fn configure_instance(
        &mut self,
        device_type: AscomDeviceType,
        instance_index: u32,
        prog_id: &str,
    ) -> Result<(), String> {
        if !self.devices.iter().any(|device| {
            device.device_type == device_type && device.instance_index == instance_index
        }) {
            self.devices
                .push(AscomDeviceSlot::new(device_type, instance_index));
        }
        let device = self
            .devices
            .iter_mut()
            .find(|device| {
                device.device_type == device_type && device.instance_index == instance_index
            })
            .expect("instance inserted");
        if device.connected {
            return Err(format!(
                "{} #{} is connected",
                device_label(device_type),
                instance_index
            ));
        }
        device.drivers = registered_drivers(device_type);
        if !device
            .drivers
            .iter()
            .any(|driver| driver.prog_id == prog_id)
        {
            return Err(format!(
                "ASCOM {} driver {} is not registered",
                device_type.registry_name(),
                prog_id
            ));
        }
        device.close_worker();
        device.selected_prog_id = prog_id.to_owned();
        device.profile_enabled = true;
        Ok(())
    }

    pub fn connect_instance(
        &mut self,
        device_type: AscomDeviceType,
        instance_index: u32,
    ) -> Result<(), String> {
        let device = self
            .devices
            .iter_mut()
            .find(|device| {
                device.device_type == device_type && device.instance_index == instance_index
            })
            .ok_or_else(|| {
                format!(
                    "ASCOM {} instance {} is unavailable",
                    device_type.registry_name(),
                    instance_index
                )
            })?;
        if device.connected {
            return Ok(());
        }
        if device.selected_prog_id.is_empty() {
            return Err("ASCOM driver is not selected".to_owned());
        }
        device.profile_enabled = true;
        if device.worker.is_none() || !device.opened {
            device.start_worker_and_connect();
        } else {
            device.request_connection(true);
        }
        Ok(())
    }

    fn add_instance(&mut self, device_type: AscomDeviceType) {
        let next_index = self
            .devices
            .iter()
            .filter(|device| device.device_type == device_type)
            .map(|device| device.instance_index)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        self.devices
            .push(AscomDeviceSlot::new(device_type, next_index));
    }

    pub fn run_automation_action(
        &mut self,
        action: &str,
        parameters: &serde_json::Value,
    ) -> Result<(), String> {
        let parts = action.split('/').collect::<Vec<_>>();
        if parts.len() != 4 || parts[0] != "device" {
            return Err("invalid ASCOM automation action id".to_owned());
        }
        let device_type = AscomDeviceType::ALL
            .into_iter()
            .find(|device_type| device_type.registry_name() == parts[1])
            .ok_or_else(|| format!("unknown ASCOM device type {}", parts[1]))?;
        let control = parts[3];
        let instance_index = parts[2]
            .parse::<u32>()
            .map_err(|_| "invalid ASCOM instance index".to_owned())?;
        let index = self
            .devices
            .iter()
            .position(|device| {
                device.device_type == device_type && device.instance_index == instance_index
            })
            .ok_or_else(|| {
                format!(
                    "ASCOM {} instance {} is unavailable",
                    parts[1], instance_index
                )
            })?;
        let device = &mut self.devices[index];
        if control == "connect" {
            if !device.connected {
                device.start_worker_and_connect();
            }
            self.pending_automation = Some(PendingAutomation {
                device_type,
                deadline: Instant::now() + Duration::from_secs(30),
                completion: AutomationCompletion::Connection(true),
                message: format!("{} 正在连接", device_label(device_type)),
            });
            return Ok(());
        }
        if control == "disconnect" {
            if device.connected {
                device.request_connection(false);
            }
            self.pending_automation = Some(PendingAutomation {
                device_type,
                deadline: Instant::now() + Duration::from_secs(30),
                completion: AutomationCompletion::Connection(false),
                message: format!("{} 正在断开", device_label(device_type)),
            });
            return Ok(());
        }
        if !device.connected {
            return Err(format!("{} is not connected", parts[1]));
        }
        let completion = match (device_type, control) {
            (AscomDeviceType::FilterWheel, "filterMoveButton") => {
                let target = parameter_i64(parameters, "target")?;
                device.request_write("Position", ComValue::I64(target));
                CompletionMembers::new(device_type).integer("Position", target)
            }
            (AscomDeviceType::Focuser, "focuserMoveButton") => {
                let target = parameter_i64(parameters, "target")?;
                device.request_invoke("Move", vec![ComValue::I32(target as i32)]);
                CompletionMembers::new(device_type)
                    .number("Position", target as f64, 1.0)
                    .boolean("IsMoving", false)
            }
            (AscomDeviceType::Focuser, "focuserStopButton") => {
                device.request_invoke("Halt", Vec::new());
                CompletionMembers::new(device_type).boolean("IsMoving", false)
            }
            (AscomDeviceType::Rotator, "rotatorMoveButton") => {
                let target = parameter_f64(parameters, "target")?;
                device.request_invoke("Move", vec![ComValue::F64(target)]);
                CompletionMembers::new(device_type)
                    .number("Position", target, 0.2)
                    .boolean("IsMoving", false)
            }
            (AscomDeviceType::Rotator, "rotatorStopButton") => {
                device.request_invoke("Halt", Vec::new());
                CompletionMembers::new(device_type).boolean("IsMoving", false)
            }
            (AscomDeviceType::Telescope, "mountSlewButton") => {
                let ra = parameter_f64(parameters, "ra")?;
                let dec = parameter_f64(parameters, "dec")?;
                device.request_invoke(
                    "SlewToCoordinatesAsync",
                    vec![ComValue::F64(ra), ComValue::F64(dec)],
                );
                CompletionMembers::new(device_type)
                    .number("RightAscension", ra, 0.01)
                    .number("Declination", dec, 0.02)
                    .boolean("Slewing", false)
            }
            (AscomDeviceType::Telescope, "mountAbortButton") => {
                device.request_invoke("AbortSlew", Vec::new());
                CompletionMembers::new(device_type).boolean("Slewing", false)
            }
            (AscomDeviceType::Telescope, "mountParkButton") => {
                device.request_invoke("Park", Vec::new());
                CompletionMembers::new(device_type).boolean("AtPark", true)
            }
            (AscomDeviceType::Telescope, "mountUnparkButton") => {
                device.request_invoke("Unpark", Vec::new());
                CompletionMembers::new(device_type).boolean("AtPark", false)
            }
            (AscomDeviceType::Telescope, "mountTracking") => {
                let value = parameter_bool(parameters, "value")?;
                device.request_write("Tracking", ComValue::Bool(value));
                CompletionMembers::new(device_type).boolean("Tracking", value)
            }
            (AscomDeviceType::Telescope, "mountTrackingRate") => {
                let value = parameter_i64(parameters, "value")?;
                device.request_write("TrackingRate", ComValue::I32(value as i32));
                CompletionMembers::new(device_type).integer("TrackingRate", value)
            }
            (AscomDeviceType::Telescope, "mountGuideButton")
            | (AscomDeviceType::Guider, "guidePulseButton") => {
                let direction = parameter_i64(parameters, "direction")? as i32;
                let duration = parameter_i64(parameters, "duration")? as i32;
                device.request_invoke(
                    "PulseGuide",
                    vec![ComValue::I32(direction), ComValue::I32(duration)],
                );
                CompletionMembers::new(device_type).boolean("IsPulseGuiding", false)
            }
            (AscomDeviceType::CoverCalibrator, "coverOpenButton") => {
                device.request_invoke("OpenCover", Vec::new());
                CompletionMembers::new(device_type).integer("CoverState", 3)
            }
            (AscomDeviceType::CoverCalibrator, "coverCloseButton") => {
                device.request_invoke("CloseCover", Vec::new());
                CompletionMembers::new(device_type).integer("CoverState", 1)
            }
            (AscomDeviceType::CoverCalibrator, "coverStopButton") => {
                device.request_invoke("HaltCover", Vec::new());
                CompletionMembers::new(device_type)
            }
            (AscomDeviceType::CoverCalibrator, "calibratorOnButton") => {
                let brightness = parameter_i64(parameters, "brightness")? as i32;
                device.request_invoke("CalibratorOn", vec![ComValue::I32(brightness)]);
                CompletionMembers::new(device_type).integer("CalibratorState", 1)
            }
            (AscomDeviceType::CoverCalibrator, "calibratorOffButton") => {
                device.request_invoke("CalibratorOff", Vec::new());
                CompletionMembers::new(device_type).integer("CalibratorState", 0)
            }
            (AscomDeviceType::Dome, "domeSlewButton") => {
                let azimuth = parameter_f64(parameters, "azimuth")?;
                device.request_invoke("SlewToAzimuth", vec![ComValue::F64(azimuth)]);
                CompletionMembers::new(device_type)
                    .number("Azimuth", azimuth, 0.5)
                    .boolean("Slewing", false)
            }
            (AscomDeviceType::Dome, "domeOpenButton") => {
                device.request_invoke("OpenShutter", Vec::new());
                CompletionMembers::new(device_type).integer("ShutterStatus", 0)
            }
            (AscomDeviceType::Dome, "domeCloseButton") => {
                device.request_invoke("CloseShutter", Vec::new());
                CompletionMembers::new(device_type).integer("ShutterStatus", 1)
            }
            (AscomDeviceType::Dome, "domeParkButton") => {
                device.request_invoke("Park", Vec::new());
                CompletionMembers::new(device_type).boolean("AtPark", true)
            }
            (AscomDeviceType::Dome, "domeHomeButton") => {
                device.request_invoke("FindHome", Vec::new());
                CompletionMembers::new(device_type).boolean("AtHome", true)
            }
            (AscomDeviceType::Dome, "domeAbortButton") => {
                device.request_invoke("AbortSlew", Vec::new());
                CompletionMembers::new(device_type).boolean("Slewing", false)
            }
            (AscomDeviceType::Switch, "switchValue") => {
                let channel = parameter_i64(parameters, "channel")? as i32;
                let value = parameter_bool(parameters, "value")?;
                device.request_invoke(
                    "SetSwitch",
                    vec![ComValue::I32(channel), ComValue::Bool(value)],
                );
                CompletionMembers::new(device_type)
            }
            (AscomDeviceType::ObservingConditions, "refreshSensors") => {
                for member in members_for(device_type) {
                    device.request_read(member);
                }
                CompletionMembers::new(device_type)
            }
            (AscomDeviceType::SafetyMonitor, "refreshSafety") => {
                device.request_read("IsSafe");
                CompletionMembers::new(device_type)
            }
            _ => return Err(format!("unknown ASCOM automation control {control}")),
        };
        self.pending_automation = Some(PendingAutomation {
            device_type,
            completion: AutomationCompletion::Members(completion),
            deadline: Instant::now() + Duration::from_secs(60),
            message: format!("{} 动作执行中", device_label(device_type)),
        });
        Ok(())
    }

    pub fn poll_automation_completion(&mut self) -> Option<Result<String, String>> {
        let pending = self.pending_automation.as_ref()?;
        if Instant::now() >= pending.deadline {
            let message = format!("{} 超时", pending.message);
            self.pending_automation = None;
            return Some(Err(message));
        }
        let completed = match &pending.completion {
            AutomationCompletion::Connection(expected) => self
                .devices
                .iter()
                .find(|device| device.device_type == pending.device_type)
                .is_some_and(|device| device.connected == *expected),
            AutomationCompletion::Members(completion) => completion.matches(self),
        };
        if completed {
            let message = self
                .pending_automation
                .take()
                .map_or_else(String::new, |pending| pending.message);
            Some(Ok(format!("{message}：完成")))
        } else {
            None
        }
    }

    pub fn request_pulse_guide(&mut self, direction: i32, milliseconds: u32) -> Result<(), String> {
        let index = self
            .devices
            .iter()
            .position(|device| device.device_type == AscomDeviceType::Guider && device.connected)
            .or_else(|| {
                self.devices.iter().position(|device| {
                    device.device_type == AscomDeviceType::Telescope && device.connected
                })
            })
            .ok_or_else(|| "没有已连接的 ASCOM 导星器或赤道仪".to_owned())?;
        let device = &mut self.devices[index];
        device.request_invoke(
            "PulseGuide",
            vec![
                ComValue::I32(direction),
                ComValue::I32(milliseconds.min(i32::MAX as u32) as i32),
            ],
        );
        Ok(())
    }

    pub fn invoke_on_device(
        &mut self,
        device_type: AscomDeviceType,
        method: &str,
        arguments: Vec<ComValue>,
    ) -> Result<(), String> {
        let device = self
            .devices
            .iter_mut()
            .find(|device| device.device_type == device_type && device.connected)
            .ok_or_else(|| format!("{} is not connected", device_type.registry_name()))?;
        device.request_invoke(method, arguments);
        Ok(())
    }

    pub fn write_on_device(
        &mut self,
        device_type: AscomDeviceType,
        member: &str,
        value: ComValue,
    ) -> Result<(), String> {
        let device = self
            .devices
            .iter_mut()
            .find(|device| device.device_type == device_type && device.connected)
            .ok_or_else(|| format!("{} is not connected", device_type.registry_name()))?;
        device.request_write(member, value);
        Ok(())
    }

    pub fn read_on_device(
        &mut self,
        device_type: AscomDeviceType,
        member: &str,
    ) -> Result<(), String> {
        let device = self
            .devices
            .iter_mut()
            .find(|device| device.device_type == device_type && device.connected)
            .ok_or_else(|| format!("{} is not connected", device_type.registry_name()))?;
        device.request_read(member);
        Ok(())
    }

    pub fn device_value(&self, device_type: AscomDeviceType, member: &str) -> Option<&ComValue> {
        self.devices
            .iter()
            .find(|device| device.device_type == device_type)
            .and_then(|device| device.values.get(member))
    }
}

struct AscomDeviceSlot {
    device_type: AscomDeviceType,
    instance_index: u32,
    drivers: Vec<AscomDriverInfo>,
    selected_prog_id: String,
    worker: Option<AscomWorker>,
    opened: bool,
    connected: bool,
    status: String,
    values: BTreeMap<String, ComValue>,
    request_id: u64,
    pending: HashMap<u64, PendingAction>,
    next_refresh_at: Instant,
    target_integer: i64,
    target_float: f64,
    target_secondary_float: f64,
    target_bool: bool,
    switch_channel: i32,
    generic_member: String,
    generic_value: String,
    generic_method: String,
    generic_arguments: String,
    profile_enabled: bool,
    remove_requested: bool,
    axis_rates: AscomAxisRateSnapshot,
    next_axis_rates_at: Instant,
    bounded_axis_cancel: Option<Arc<AtomicBool>>,
    bounded_axis_result: Option<Result<(), String>>,
    values_version: u64,
}

#[derive(Debug)]
enum PendingAction {
    Connection { connected: bool },
    ShowSetup,
    Read { member: String },
    Write { member: String },
    Invoke { member: String },
    AxisRates,
    BoundedMoveAxis,
}

impl AscomDeviceSlot {
    fn new(device_type: AscomDeviceType, instance_index: u32) -> Self {
        let drivers = registered_drivers(device_type);
        let selected_prog_id = drivers
            .first()
            .map_or_else(String::new, |driver| driver.prog_id.clone());
        Self {
            device_type,
            instance_index,
            drivers,
            selected_prog_id,
            worker: None,
            opened: false,
            connected: false,
            status: String::new(),
            values: BTreeMap::new(),
            request_id: 0,
            pending: HashMap::new(),
            next_refresh_at: Instant::now(),
            target_integer: 0,
            target_float: 0.0,
            target_secondary_float: 0.0,
            target_bool: false,
            switch_channel: 0,
            generic_member: "Connected".to_owned(),
            generic_value: String::new(),
            generic_method: String::new(),
            generic_arguments: String::new(),
            profile_enabled: false,
            remove_requested: false,
            axis_rates: AscomAxisRateSnapshot::default(),
            next_axis_rates_at: Instant::now(),
            bounded_axis_cancel: None,
            bounded_axis_result: None,
            values_version: 0,
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        let heading = if self.connected {
            format!(
                "{} #{} · 已连接",
                device_label(self.device_type),
                self.instance_index
            )
        } else {
            format!(
                "{} #{}",
                device_label(self.device_type),
                self.instance_index
            )
        };
        egui::CollapsingHeader::new(heading)
            .id_salt((self.device_type.registry_name(), self.instance_index))
            .default_open(self.device_type == AscomDeviceType::Focuser && self.instance_index == 1)
            .show(ui, |ui| self.device_ui(ui));
    }

    fn device_ui(&mut self, ui: &mut egui::Ui) {
        if ui.small_button("移除此设备实例").clicked() {
            self.remove_requested = true;
        }
        ui.horizontal(|ui| {
            ui.label("驱动");
            let previous = self.selected_prog_id.clone();
            let enabled = !self.connected;
            ui.add_enabled_ui(enabled, |ui| {
                egui::ComboBox::from_id_salt(("ascom-driver", self.device_type.registry_name()))
                    .selected_text(self.selected_driver_name())
                    .show_ui(ui, |ui| {
                        for driver in &self.drivers {
                            ui.selectable_value(
                                &mut self.selected_prog_id,
                                driver.prog_id.clone(),
                                format!("{} · {}", driver.display_name, driver.prog_id),
                            );
                        }
                    });
            });
            if previous != self.selected_prog_id {
                self.close_worker();
                self.profile_enabled = true;
                self.status = "驱动选择已更改".to_owned();
            }
            if ui
                .add_enabled(enabled, egui::Button::new("重新发现"))
                .clicked()
            {
                self.drivers = registered_drivers(self.device_type);
                if !self
                    .drivers
                    .iter()
                    .any(|driver| driver.prog_id == self.selected_prog_id)
                {
                    self.selected_prog_id = self
                        .drivers
                        .first()
                        .map_or_else(String::new, |driver| driver.prog_id.clone());
                }
                self.status = format!("发现 {} 个驱动", self.drivers.len());
            }
        });

        ui.horizontal(|ui| {
            if self.connected {
                if ui.button("断开").clicked() {
                    self.request_connection(false);
                }
            } else if ui
                .add_enabled(!self.selected_prog_id.is_empty(), egui::Button::new("连接"))
                .clicked()
            {
                self.start_worker_and_connect();
            }
            if ui
                .add_enabled(self.opened, egui::Button::new("驱动设置"))
                .clicked()
            {
                self.request_show_setup();
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("刷新当前值"))
                .clicked()
            {
                self.request_refresh_values();
            }
            if ui.button("关闭会话").clicked() {
                self.close_worker();
                self.status = "会话已关闭".to_owned();
            }
        });

        if !self.status.is_empty() {
            let color = if self.status.contains("失败") {
                Color32::LIGHT_RED
            } else {
                Color32::LIGHT_GREEN
            };
            ui.colored_label(color, &self.status);
        }
        ui.separator();
        self.value_table(ui);
        ui.separator();
        self.device_operations(ui);
        ui.separator();
        self.generic_operations(ui);
    }

    fn value_table(&self, ui: &mut egui::Ui) {
        if self.values.is_empty() {
            ui.small("尚未读取设备属性。");
            return;
        }
        egui::Grid::new(("ascom-values", self.device_type.registry_name()))
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for (member, value) in &self.values {
                    ui.monospace(member);
                    ui.monospace(value.to_string());
                    ui.end_row();
                }
            });
    }

    fn device_operations(&mut self, ui: &mut egui::Ui) {
        match self.device_type {
            AscomDeviceType::FilterWheel => self.filter_wheel_ui(ui),
            AscomDeviceType::Focuser => self.focuser_ui(ui),
            AscomDeviceType::Rotator => self.rotator_ui(ui),
            AscomDeviceType::Telescope => self.telescope_ui(ui),
            AscomDeviceType::Guider => self.guider_ui(ui),
            AscomDeviceType::Switch => self.switch_ui(ui),
            AscomDeviceType::CoverCalibrator => self.cover_calibrator_ui(ui),
            AscomDeviceType::ObservingConditions => self.observing_conditions_ui(ui),
            AscomDeviceType::Dome => self.dome_ui(ui),
            AscomDeviceType::SafetyMonitor => self.safety_monitor_ui(ui),
        }
    }

    fn filter_wheel_ui(&mut self, ui: &mut egui::Ui) {
        self.connected_action_row(ui, "滤轮位置", |ui, slot| {
            ui.add(egui::DragValue::new(&mut slot.target_integer).range(0..=255));
            if ui.button("切换").clicked() {
                slot.request_write(
                    "Position",
                    ComValue::I32(
                        slot.target_integer
                            .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                            as i32,
                    ),
                );
            }
        });
    }

    fn focuser_ui(&mut self, ui: &mut egui::Ui) {
        self.connected_action_row(ui, "调焦位置", |ui, slot| {
            ui.add(egui::DragValue::new(&mut slot.target_integer).range(-10_000_000..=10_000_000));
            if ui.button("移动").clicked() {
                let position =
                    slot.target_integer
                        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
                slot.request_invoke("Move", vec![ComValue::I32(position)]);
            }
            if ui.button("停止").clicked() {
                slot.request_invoke("Halt", Vec::new());
            }
            if ui.button("-100").clicked() {
                let current = slot.value_i64("Position").unwrap_or(slot.target_integer);
                slot.request_invoke("Move", vec![ComValue::I32((current - 100).max(0) as i32)]);
            }
            if ui.button("+100").clicked() {
                let current = slot.value_i64("Position").unwrap_or(slot.target_integer);
                slot.request_invoke("Move", vec![ComValue::I32((current + 100) as i32)]);
            }
        });
    }

    fn rotator_ui(&mut self, ui: &mut egui::Ui) {
        self.connected_action_row(ui, "绝对角度 °", |ui, slot| {
            ui.add(egui::DragValue::new(&mut slot.target_float).range(-360.0..=360.0));
            if ui.button("转到").clicked() {
                slot.request_invoke("MoveAbsolute", vec![ComValue::F64(slot.target_float)]);
            }
            if ui.button("相对移动").clicked() {
                slot.request_invoke("Move", vec![ComValue::F64(slot.target_float)]);
            }
            if ui.button("停止").clicked() {
                slot.request_invoke("Halt", Vec::new());
            }
        });
    }

    fn telescope_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("目标赤经 h");
            ui.add(egui::DragValue::new(&mut self.target_float).speed(0.001));
            ui.label("目标赤纬 °");
            ui.add(egui::DragValue::new(&mut self.target_secondary_float).range(-90.0..=90.0));
            if ui
                .add_enabled(self.connected, egui::Button::new("异步转动"))
                .clicked()
            {
                self.request_invoke(
                    "SlewToCoordinatesAsync",
                    vec![
                        ComValue::F64(self.target_float),
                        ComValue::F64(self.target_secondary_float),
                    ],
                );
            }
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.connected, egui::Button::new("停止转动"))
                .clicked()
            {
                self.request_invoke("AbortSlew", Vec::new());
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("驻停"))
                .clicked()
            {
                self.request_invoke("Park", Vec::new());
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("解除驻停"))
                .clicked()
            {
                self.request_invoke("Unpark", Vec::new());
            }
            let tracking = self.value_bool("Tracking").unwrap_or(false);
            if ui
                .add_enabled(self.connected, egui::Button::new("切换跟踪"))
                .clicked()
            {
                self.request_write("Tracking", ComValue::Bool(!tracking));
            }
        });
        ui.small(format!(
            "轴速率：RA {}；Dec {}。{}",
            axis_rate_text(&self.axis_rates.primary),
            axis_rate_text(&self.axis_rates.secondary),
            if self.axis_rates.error.is_empty() {
                "MoveAxis 能力已读取。"
            } else {
                self.axis_rates.error.as_str()
            }
        ));
        if ui
            .add_enabled(self.connected, egui::Button::new("立即刷新轴速率"))
            .clicked()
        {
            self.request_axis_rates();
        }
        ui.small("赤经/赤纬指向与 MoveAxis 可通过下方通用方法调用。");
    }

    fn guider_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.connected, egui::Button::new("开始导星"))
                .clicked()
            {
                self.request_invoke("StartGuiding", Vec::new());
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("停止导星"))
                .clicked()
            {
                self.request_invoke("StopGuiding", Vec::new());
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("取消曝光"))
                .clicked()
            {
                self.request_invoke("CancelExposure", Vec::new());
            }
        });
    }

    fn switch_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("通道");
            ui.add(egui::DragValue::new(&mut self.switch_channel).range(0..=255));
            if ui
                .add_enabled(self.connected, egui::Button::new("读取名称"))
                .clicked()
            {
                self.request_invoke("GetSwitchName", vec![ComValue::I32(self.switch_channel)]);
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("读取状态"))
                .clicked()
            {
                self.request_invoke("GetSwitch", vec![ComValue::I32(self.switch_channel)]);
            }
            ui.checkbox(&mut self.target_bool, "开启");
            if ui
                .add_enabled(self.connected, egui::Button::new("设置"))
                .clicked()
            {
                self.request_invoke(
                    "SetSwitch",
                    vec![
                        ComValue::I32(self.switch_channel),
                        ComValue::Bool(self.target_bool),
                    ],
                );
            }
        });
    }

    fn cover_calibrator_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.connected, egui::Button::new("打开盖"))
                .clicked()
            {
                self.request_invoke("OpenCover", Vec::new());
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("关闭盖"))
                .clicked()
            {
                self.request_invoke("CloseCover", Vec::new());
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("停止盖"))
                .clicked()
            {
                self.request_invoke("HaltCover", Vec::new());
            }
        });
        ui.horizontal(|ui| {
            ui.label("亮度");
            ui.add(egui::DragValue::new(&mut self.target_integer).range(0..=65_535));
            if ui
                .add_enabled(self.connected, egui::Button::new("开灯"))
                .clicked()
            {
                self.request_invoke(
                    "CalibratorOn",
                    vec![ComValue::I32(self.target_integer as i32)],
                );
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("关灯"))
                .clicked()
            {
                self.request_invoke("CalibratorOff", Vec::new());
            }
        });
    }

    fn observing_conditions_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.connected, egui::Button::new("刷新气象数据"))
                .clicked()
            {
                self.request_refresh_values();
            }
            if ui
                .add_enabled(self.connected, egui::Button::new("刷新传感器"))
                .clicked()
            {
                self.request_invoke("Refresh", Vec::new());
            }
        });
    }

    fn dome_ui(&mut self, ui: &mut egui::Ui) {
        self.connected_action_row(ui, "方位角 °", |ui, slot| {
            ui.add(egui::DragValue::new(&mut slot.target_float).range(0.0..=360.0));
            if ui.button("转动").clicked() {
                slot.request_invoke("SlewToAzimuth", vec![ComValue::F64(slot.target_float)]);
            }
            if ui.button("同步").clicked() {
                slot.request_invoke("SyncToAzimuth", vec![ComValue::F64(slot.target_float)]);
            }
            if ui.button("停止").clicked() {
                slot.request_invoke("AbortSlew", Vec::new());
            }
        });
        ui.horizontal(|ui| {
            for (label, method) in [
                ("打开天窗", "OpenShutter"),
                ("关闭天窗", "CloseShutter"),
                ("驻停", "Park"),
                ("解除驻停", "Unpark"),
                ("归零", "FindHome"),
            ] {
                if ui
                    .add_enabled(self.connected, egui::Button::new(label))
                    .clicked()
                {
                    self.request_invoke(method, Vec::new());
                }
            }
        });
    }

    fn safety_monitor_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(safe) = self.value_bool("IsSafe") {
            ui.colored_label(
                if safe {
                    Color32::LIGHT_GREEN
                } else {
                    Color32::LIGHT_RED
                },
                if safe {
                    "环境安全"
                } else {
                    "环境不安全"
                },
            );
        }
    }

    fn connected_action_row(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        content: impl FnOnce(&mut egui::Ui, &mut Self),
    ) {
        ui.add_enabled_ui(self.connected, |ui| {
            ui.horizontal(|ui| {
                ui.label(label);
                content(ui, self);
            });
        });
    }

    fn generic_operations(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("通用 ASCOM 成员")
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("属性");
                    ui.text_edit_singleline(&mut self.generic_member);
                    if ui
                        .add_enabled(self.connected, egui::Button::new("读取"))
                        .clicked()
                    {
                        self.request_read(&self.generic_member.clone());
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("值");
                    ui.text_edit_singleline(&mut self.generic_value);
                    if ui
                        .add_enabled(self.connected, egui::Button::new("写入"))
                        .clicked()
                    {
                        match parse_com_value(&self.generic_value) {
                            Ok(value) => {
                                self.request_write(&self.generic_member.clone(), value);
                            }
                            Err(error) => self.status = error,
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("方法");
                    ui.text_edit_singleline(&mut self.generic_method);
                    ui.label("参数");
                    ui.text_edit_singleline(&mut self.generic_arguments);
                    if ui
                        .add_enabled(self.connected, egui::Button::new("调用"))
                        .clicked()
                    {
                        match parse_com_arguments(&self.generic_arguments) {
                            Ok(arguments) => {
                                self.request_invoke(&self.generic_method.clone(), arguments);
                            }
                            Err(error) => self.status = error,
                        }
                    }
                });
            });
    }

    fn selected_driver_name(&self) -> String {
        self.drivers
            .iter()
            .find(|driver| driver.prog_id == self.selected_prog_id)
            .map_or_else(
                || {
                    if self.selected_prog_id.is_empty() {
                        "未发现驱动".to_owned()
                    } else {
                        self.selected_prog_id.clone()
                    }
                },
                |driver| driver.display_name.clone(),
            )
    }

    fn start_worker_and_connect(&mut self) {
        self.profile_enabled = true;
        if self.worker.is_none() {
            match AscomWorker::spawn(self.selected_prog_id.clone()) {
                Ok(worker) => {
                    self.worker = Some(worker);
                    self.opened = false;
                    self.status = "正在创建 ASCOM 驱动".to_owned();
                }
                Err(error) => {
                    self.status = error.to_string();
                    return;
                }
            }
        }
        self.request_connection(true);
    }

    fn request_connection(&mut self, connected: bool) {
        let request_id = self.next_request_id();
        let Some(worker) = &self.worker else {
            self.status = "ASCOM 工作线程尚未启动".to_owned();
            return;
        };
        match worker.set_connected(request_id, connected) {
            Ok(()) => {
                self.pending
                    .insert(request_id, PendingAction::Connection { connected });
                self.status = if connected {
                    "正在连接设备".to_owned()
                } else {
                    "正在断开设备".to_owned()
                };
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn request_show_setup(&mut self) {
        let request_id = self.next_request_id();
        let Some(worker) = &self.worker else {
            return;
        };
        match worker.show_setup(request_id) {
            Ok(()) => {
                self.pending.insert(request_id, PendingAction::ShowSetup);
                self.status = "等待驱动设置窗口".to_owned();
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn request_refresh_values(&mut self) {
        for member in members_for(self.device_type) {
            self.request_read(member);
        }
        self.next_refresh_at = Instant::now() + VALUE_REFRESH_INTERVAL;
    }

    fn request_axis_rates(&mut self) {
        if self.device_type != AscomDeviceType::Telescope
            || !self.connected
            || self.worker.is_none()
            || self.bounded_axis_cancel.is_some()
            || self
                .pending
                .values()
                .any(|action| matches!(action, PendingAction::AxisRates))
        {
            return;
        }
        let request_id = self.next_request_id();
        let Some(worker) = &self.worker else {
            return;
        };
        match worker.query_axis_rates(request_id) {
            Ok(()) => {
                self.pending.insert(request_id, PendingAction::AxisRates);
                self.next_axis_rates_at = Instant::now() + Duration::from_secs(30);
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn request_read(&mut self, member: &str) {
        let request_id = self.next_request_id();
        let Some(worker) = &self.worker else {
            return;
        };
        let member = member.to_owned();
        match worker.read(request_id, member.clone()) {
            Ok(()) => {
                self.pending
                    .insert(request_id, PendingAction::Read { member });
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn request_write(&mut self, member: &str, value: ComValue) {
        let request_id = self.next_request_id();
        let Some(worker) = &self.worker else {
            return;
        };
        let member = member.to_owned();
        match worker.write(request_id, member.clone(), value) {
            Ok(()) => {
                self.pending
                    .insert(request_id, PendingAction::Write { member });
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn request_invoke(&mut self, member: &str, arguments: Vec<ComValue>) {
        let request_id = self.next_request_id();
        let Some(worker) = &self.worker else {
            return;
        };
        let member = member.to_owned();
        match worker.invoke(request_id, member.clone(), arguments) {
            Ok(()) => {
                self.pending
                    .insert(request_id, PendingAction::Invoke { member });
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn next_request_id(&mut self) -> u64 {
        self.request_id = self.request_id.wrapping_add(1);
        self.request_id
    }

    fn poll_worker(&mut self) {
        while let Some(event) = self.worker.as_ref().and_then(AscomWorker::try_recv) {
            match event {
                AscomWorkerEvent::Opened(result) => match result {
                    Ok(()) => {
                        self.opened = true;
                        self.status = "ASCOM 驱动已创建".to_owned();
                    }
                    Err(error) => {
                        self.status = error.to_string();
                        self.close_worker_without_status();
                    }
                },
                AscomWorkerEvent::Response { request_id, result } => {
                    let action = self.pending.remove(&request_id);
                    self.apply_response(action, result);
                }
                AscomWorkerEvent::AxisRates { request_id, result } => {
                    self.pending.remove(&request_id);
                    match result {
                        Ok(snapshot) => {
                            self.status = if snapshot.error.is_empty() {
                                "赤道仪轴速率读取完成".to_owned()
                            } else {
                                format!("轴速率部分不可用：{}", snapshot.error)
                            };
                            self.axis_rates = snapshot;
                        }
                        Err(error) => {
                            self.status = error.to_string();
                            self.axis_rates = AscomAxisRateSnapshot::default();
                        }
                    }
                }
                AscomWorkerEvent::BoundedMoveAxis { request_id, result } => {
                    self.pending.remove(&request_id);
                    self.bounded_axis_cancel = None;
                    let result = result.map_err(|error| error.to_string());
                    self.status = match &result {
                        Ok(()) => "有界轴移动完成，停止状态已确认".to_owned(),
                        Err(error) => format!("有界轴移动失败：{error}"),
                    };
                    self.bounded_axis_result = Some(result);
                    self.request_refresh_values();
                }
            }
        }
    }

    fn apply_response(&mut self, action: Option<PendingAction>, result: AscomResult) {
        match result {
            Ok(value) => match action {
                Some(PendingAction::Connection { connected }) => {
                    self.connected = connected;
                    self.status = if connected {
                        "设备已连接".to_owned()
                    } else {
                        "设备已断开".to_owned()
                    };
                    if !connected {
                        self.values.clear();
                        self.values_version = self.values_version.wrapping_add(1);
                        self.axis_rates = AscomAxisRateSnapshot::default();
                        self.bounded_axis_cancel = None;
                    } else {
                        self.request_refresh_values();
                        self.request_axis_rates();
                    }
                }
                Some(PendingAction::ShowSetup) => {
                    self.status = "驱动设置窗口已关闭".to_owned();
                }
                Some(PendingAction::Read { member }) => {
                    if let Some(value) = value {
                        self.values.insert(member, value);
                        self.values_version = self.values_version.wrapping_add(1);
                    }
                    self.status = "属性读取完成".to_owned();
                }
                Some(PendingAction::Write { member }) => {
                    self.status = format!("属性 {member} 已写入");
                    self.request_read(&member);
                }
                Some(PendingAction::Invoke { member }) => {
                    self.status = format!("方法 {member} 调用完成");
                    if let Some(value) = value {
                        let key = match member.as_str() {
                            "GetSwitchName" => Some("SwitchName"),
                            "GetSwitch" | "GetSwitchValue" => Some("SwitchValue"),
                            _ => None,
                        };
                        if let Some(key) = key {
                            self.values.insert(key.to_owned(), value);
                        }
                    }
                }
                Some(PendingAction::AxisRates | PendingAction::BoundedMoveAxis) => {}
                None => {}
            },
            Err(error) => {
                self.status = error.to_string();
            }
        }
    }

    fn poll_values_if_due(&mut self) {
        if self.connected
            && self.worker.is_some()
            && self.pending.is_empty()
            && Instant::now() >= self.next_refresh_at
        {
            self.request_refresh_values();
        }
        if self.connected
            && self.worker.is_some()
            && self.pending.is_empty()
            && Instant::now() >= self.next_axis_rates_at
        {
            self.request_axis_rates();
        }
    }

    fn value_i64(&self, member: &str) -> Option<i64> {
        self.values.get(member).and_then(ComValue::as_i64)
    }

    fn value_bool(&self, member: &str) -> Option<bool> {
        self.values.get(member).and_then(ComValue::as_bool)
    }

    fn close_worker(&mut self) {
        if let Some(cancel) = &self.bounded_axis_cancel {
            cancel.store(true, Ordering::Release);
        }
        self.worker = None;
        self.opened = false;
        self.connected = false;
        self.pending.clear();
        self.values.clear();
        self.values_version = self.values_version.wrapping_add(1);
        self.axis_rates = AscomAxisRateSnapshot::default();
        self.bounded_axis_cancel = None;
    }

    fn close_worker_without_status(&mut self) {
        self.close_worker();
    }
}

fn number_field(
    name: &str,
    label: &str,
    value: f64,
    minimum: f64,
    maximum: f64,
    decimals: u32,
) -> serde_json::Value {
    json!({
        "name": name,
        "label": label,
        "type": "number",
        "value": value,
        "minimum": minimum,
        "maximum": maximum,
        "decimals": decimals
    })
}

fn bool_field(name: &str, label: &str, value: bool) -> serde_json::Value {
    json!({
        "name": name,
        "label": label,
        "type": "bool",
        "value": value
    })
}

fn invoke_action(prefix: &str, id: &str, label: &str, _method: &str) -> serde_json::Value {
    json!({
        "id": format!("{prefix}{id}"),
        "label": label,
        "fields": [],
        "available": true
    })
}

fn parameter_i64(parameters: &serde_json::Value, name: &str) -> Result<i64, String> {
    parameters
        .get(name)
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| format!("missing integer parameter {name}"))
}

fn parameter_f64(parameters: &serde_json::Value, name: &str) -> Result<f64, String> {
    parameters
        .get(name)
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("missing numeric parameter {name}"))
}

fn parameter_bool(parameters: &serde_json::Value, name: &str) -> Result<bool, String> {
    parameters
        .get(name)
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| format!("missing boolean parameter {name}"))
}

fn device_label(device_type: AscomDeviceType) -> &'static str {
    match device_type {
        AscomDeviceType::FilterWheel => "滤镜轮",
        AscomDeviceType::Focuser => "电动调焦",
        AscomDeviceType::Rotator => "旋转器",
        AscomDeviceType::Telescope => "赤道仪",
        AscomDeviceType::Guider => "导星",
        AscomDeviceType::Switch => "开关",
        AscomDeviceType::CoverCalibrator => "镜头盖 / 平场板",
        AscomDeviceType::ObservingConditions => "气象传感器",
        AscomDeviceType::Dome => "圆顶",
        AscomDeviceType::SafetyMonitor => "安全监控",
    }
}

fn axis_rate_text(rates: &[AscomAxisRate]) -> String {
    if rates.is_empty() {
        return "不可用".to_owned();
    }
    rates
        .iter()
        .map(|rate| format!("{:.6}–{:.6} °/s", rate.minimum, rate.maximum))
        .collect::<Vec<_>>()
        .join(", ")
}

fn members_for(device_type: AscomDeviceType) -> &'static [&'static str] {
    match device_type {
        AscomDeviceType::FilterWheel => &["Connected", "Position", "Names"],
        AscomDeviceType::Focuser => &[
            "Connected",
            "Position",
            "MaxStep",
            "IsMoving",
            "TempComp",
            "Temperature",
        ],
        AscomDeviceType::Rotator => &[
            "Connected",
            "Position",
            "MechanicalPosition",
            "TargetPosition",
            "IsMoving",
            "Reverse",
        ],
        AscomDeviceType::Telescope => &[
            "Connected",
            "Tracking",
            "Slewing",
            "AtPark",
            "RightAscension",
            "Declination",
            "Altitude",
            "Azimuth",
            "CanMoveAxis",
            "AlignmentMode",
            "SideOfPier",
            "GuideRateRightAscension",
            "GuideRateDeclination",
            "CanPulseGuide",
        ],
        AscomDeviceType::Guider => &["Connected", "IsGuiding"],
        AscomDeviceType::Switch => &["Connected", "MaxSwitch"],
        AscomDeviceType::CoverCalibrator => &[
            "Connected",
            "CoverState",
            "CalibratorState",
            "Brightness",
            "MaxBrightness",
        ],
        AscomDeviceType::ObservingConditions => &[
            "Connected",
            "Temperature",
            "Humidity",
            "Pressure",
            "DewPoint",
            "WindSpeed",
            "CloudCover",
            "SkyQuality",
        ],
        AscomDeviceType::Dome => &[
            "Connected",
            "Azimuth",
            "ShutterStatus",
            "Slewing",
            "AtHome",
            "AtPark",
        ],
        AscomDeviceType::SafetyMonitor => &["Connected", "IsSafe"],
    }
}

fn parse_com_value(value: &str) -> Result<ComValue, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(ComValue::Empty);
    }
    if value.eq_ignore_ascii_case("true") {
        return Ok(ComValue::Bool(true));
    }
    if value.eq_ignore_ascii_case("false") {
        return Ok(ComValue::Bool(false));
    }
    if let Ok(number) = value.parse::<i32>() {
        return Ok(ComValue::I32(number));
    }
    if let Ok(number) = value.parse::<f64>() {
        return Ok(ComValue::F64(number));
    }
    Ok(ComValue::String(value.trim_matches('"').to_owned()))
}

fn parse_com_arguments(arguments: &str) -> Result<Vec<ComValue>, String> {
    if arguments.trim().is_empty() {
        return Ok(Vec::new());
    }
    arguments.split(',').map(parse_com_value).collect()
}

#[cfg(test)]
mod tests {
    use super::{parse_com_arguments, parse_com_value};
    use planetcapture_core::ComValue;

    #[test]
    fn parses_generic_com_arguments() {
        assert_eq!(parse_com_value("true"), Ok(ComValue::Bool(true)));
        assert_eq!(parse_com_value("42"), Ok(ComValue::I32(42)));
        assert_eq!(
            parse_com_arguments("1, 2.5, name"),
            Ok(vec![
                ComValue::I32(1),
                ComValue::F64(2.5),
                ComValue::String("name".to_owned()),
            ])
        );
    }
}
