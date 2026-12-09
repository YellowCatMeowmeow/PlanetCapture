use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::NaiveDateTime;

pub const MAXIMUM_SCRIPT_BYTES: usize = 1024 * 1024;
pub const MAXIMUM_SEQUENCE_STEPS: usize = 10_000;
pub const MAXIMUM_DURATION_MILLISECONDS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceAction {
    SelectFilter,
    Capture,
    CaptureFrames,
    CaptureMegabytes,
    Wait,
    MoveFocuser,
    CenterTarget,
    SlewCoordinates,
    SlewTarget,
    SetTracking,
    SetTrackingRate,
    ParkMount,
    UnparkMount,
    AbortMountSlew,
    SetExposure,
    SetGain,
    SetFrameRate,
    SetBinning,
    SetRoi,
    SetMaximumRoi,
    Dither,
    WaitDevice,
    WaitGuiding,
    WaitUntilTime,
    WaitAltitude,
    RequireSafe,
    Accessory,
    Parallel,
    UntilUtc,
    JumpBack,
    TriggerGate,
    BlockMarker,
}

#[derive(Debug, Clone)]
pub struct SequenceStep {
    pub action: SequenceAction,
    pub label: String,
    pub value: i64,
    pub duration: Duration,
    pub maximum_attempts: u32,
    pub arguments: [i64; 4],
    pub text_arguments: [String; 4],
    pub children: Vec<SequenceStep>,
    pub destination: usize,
}

impl SequenceStep {
    fn new(action: SequenceAction, label: impl Into<String>) -> Self {
        Self {
            action,
            label: label.into(),
            value: 0,
            duration: Duration::ZERO,
            maximum_attempts: 1,
            arguments: [0; 4],
            text_arguments: std::array::from_fn(|_| String::new()),
            children: Vec::new(),
            destination: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SequencePlan {
    pub steps: Vec<SequenceStep>,
    pub cycles: u32,
}

impl Default for SequencePlan {
    fn default() -> Self {
        Self::new()
    }
}

impl SequencePlan {
    pub fn new() -> Self {
        Self {
            steps: Vec::new(),
            cycles: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceResumePoint {
    pub cycle: u32,
    pub step: usize,
    pub completed_steps: u64,
    pub capture_part: u32,
}

#[derive(Debug, Clone)]
pub struct SequenceCheckpoint {
    pub cycle: u32,
    pub step: usize,
    pub completed_steps: u64,
    pub trigger_counts: HashMap<i64, i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SequenceResult {
    pub completed: bool,
    pub cancelled: bool,
    pub completed_steps: u64,
    pub failed_step: String,
    pub message: String,
}

pub trait SequenceExecutor {
    fn execute(&mut self, step: &SequenceStep) -> Result<(), String>;

    fn checkpoint(&mut self, _checkpoint: &SequenceCheckpoint) {}

    fn wait(&mut self, duration: Duration, cancel: &AtomicBool) -> Result<(), String> {
        cancellable_wait(duration, cancel);
        Ok(())
    }

    fn progress(&mut self, _label: &str, _cycle: u32, _cycles: u32) {}
}

pub struct SequenceEngine;

impl SequenceEngine {
    pub fn run(
        &self,
        plan: &SequencePlan,
        executor: &mut dyn SequenceExecutor,
        cancel: &AtomicBool,
    ) -> SequenceResult {
        self.run_from(
            plan,
            SequenceResumePoint {
                cycle: 0,
                step: 0,
                completed_steps: 0,
                capture_part: 1,
            },
            HashMap::new(),
            executor,
            cancel,
        )
    }

    pub fn run_from(
        &self,
        plan: &SequencePlan,
        resume: SequenceResumePoint,
        trigger_counts: HashMap<i64, i64>,
        executor: &mut dyn SequenceExecutor,
        cancel: &AtomicBool,
    ) -> SequenceResult {
        let mut result = SequenceResult::default();
        if plan.cycles == 0 || plan.steps.is_empty() {
            result.message = "Sequence plan is empty".to_owned();
            return result;
        }
        let resume = match normalize_sequence_resume_point(
            plan,
            resume.completed_steps,
            resume.capture_part,
        ) {
            Ok(value) => value,
            Err(message) => {
                result.message = message;
                return result;
            }
        };
        let mut triggers = trigger_counts;
        result.completed_steps = resume.completed_steps;
        for cycle in resume.cycle..plan.cycles {
            let mut index = if cycle == resume.cycle {
                resume.step
            } else {
                0
            };
            while index < plan.steps.len() {
                if cancel.load(Ordering::Acquire) {
                    result.cancelled = true;
                    result.message = "Sequence cancelled".to_owned();
                    return result;
                }
                let step = &plan.steps[index];
                executor.checkpoint(&SequenceCheckpoint {
                    cycle,
                    step: index,
                    completed_steps: u64::from(cycle) * plan.steps.len() as u64 + index as u64,
                    trigger_counts: triggers.clone(),
                });
                if let Some(next) =
                    sequence_flow_destination(step, index, &mut triggers, unix_seconds())
                {
                    index = next;
                    continue;
                }
                let mut last_error = String::new();
                let mut succeeded = false;
                for _ in 0..step.maximum_attempts.max(1) {
                    executor.progress(&step.label, cycle + 1, plan.cycles);
                    let attempt = if step.action == SequenceAction::Parallel {
                        execute_parallel(step, executor, cancel)
                    } else if step.action == SequenceAction::Wait {
                        executor.wait(step.duration, cancel)
                    } else {
                        executor.execute(step)
                    };
                    match attempt {
                        Ok(()) => {
                            succeeded = true;
                            break;
                        }
                        Err(error) => last_error = error,
                    }
                }
                if !succeeded {
                    result.failed_step = step.label.clone();
                    result.message = if last_error.is_empty() {
                        "Sequence step failed".to_owned()
                    } else {
                        last_error
                    };
                    return result;
                }
                if cancel.load(Ordering::Acquire) {
                    result.cancelled = true;
                    result.message = "Sequence cancelled".to_owned();
                    return result;
                }
                index += 1;
                result.completed_steps = result.completed_steps.saturating_add(1);
            }
        }
        result.completed = true;
        result.message = "Sequence completed".to_owned();
        result
    }
}

pub fn sequence_flow_destination(
    step: &SequenceStep,
    index: usize,
    counts: &mut HashMap<i64, i64>,
    now_unix_seconds: i64,
) -> Option<usize> {
    match step.action {
        SequenceAction::UntilUtc => Some(if now_unix_seconds >= step.value {
            step.destination
        } else {
            index + 1
        }),
        SequenceAction::JumpBack => Some(step.destination),
        SequenceAction::TriggerGate => {
            let count = counts.entry(step.arguments[0]).or_default();
            *count = (*count + 1).rem_euclid(step.value.max(1));
            Some(if *count == 0 {
                index + 1
            } else {
                step.destination
            })
        }
        _ => None,
    }
}

pub fn normalize_sequence_resume_point(
    plan: &SequencePlan,
    completed_steps: u64,
    capture_part: u32,
) -> Result<SequenceResumePoint, String> {
    if plan.cycles == 0 || plan.steps.is_empty() {
        return Err("Cannot resume an empty sequence plan".to_owned());
    }
    let total = u64::from(plan.cycles).saturating_mul(plan.steps.len() as u64);
    if completed_steps > total {
        return Err("Sequence resume point exceeds the plan".to_owned());
    }
    Ok(SequenceResumePoint {
        cycle: (completed_steps / plan.steps.len() as u64) as u32,
        step: (completed_steps % plan.steps.len() as u64) as usize,
        completed_steps,
        capture_part: capture_part.max(1),
    })
}

pub fn parse_sequence_script(script: &str) -> Result<SequencePlan, String> {
    if script.len() > MAXIMUM_SCRIPT_BYTES {
        return Err("Sequence script exceeds the 1 MiB limit".to_owned());
    }
    let mut plan = SequencePlan::new();
    let mut maximum_attempts = 1;
    for (line_index, original) in script.lines().enumerate() {
        let line_number = line_index + 1;
        let line = original.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let mut words = line.split_whitespace();
        let command = words.next().unwrap_or_default().to_ascii_uppercase();
        let rest: Vec<String> = words.map(ToOwned::to_owned).collect();
        if let Some(marker) = parse_block_marker(&command, line, &rest, line_number)? {
            push_step(&mut plan.steps, marker, maximum_attempts)?;
            continue;
        }

        if matches!(
            command.as_str(),
            "CENTER" | "MAX_ROI" | "PARK" | "UNPARK" | "ABORT_SLEW"
        ) {
            ensure_argument_count(&command, &rest, 0, line_number)?;
            let (action, label) = match command.as_str() {
                "CENTER" => (SequenceAction::CenterTarget, "center target"),
                "MAX_ROI" => (SequenceAction::SetMaximumRoi, "maximum ROI"),
                "PARK" => (SequenceAction::ParkMount, "park mount"),
                "UNPARK" => (SequenceAction::UnparkMount, "unpark mount"),
                _ => (SequenceAction::AbortMountSlew, "abort mount slew"),
            };
            push_step(
                &mut plan.steps,
                SequenceStep::new(action, label),
                maximum_attempts,
            )?;
            continue;
        }
        if command == "GROUP" {
            unreachable!("GROUP is handled as a block marker");
        }
        if let Some(step) = parse_accessory(&command, &rest, line_number)? {
            push_step(&mut plan.steps, step, maximum_attempts)?;
            continue;
        }
        let argument = rest
            .first()
            .ok_or_else(|| format!("Missing argument on sequence script line {line_number}"))?;

        match command.as_str() {
            "CYCLES" => {
                ensure_argument_count("CYCLES", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(1..=10_000).contains(&value) {
                    return Err("Sequence cycle count is outside [1, 10000]".to_owned());
                }
                plan.cycles = value as u32;
            }
            "RETRIES" => {
                ensure_argument_count("RETRIES", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(1..=10).contains(&value) {
                    return Err("Sequence retry count is outside [1, 10]".to_owned());
                }
                maximum_attempts = value as u32;
            }
            "FILTER" => {
                ensure_argument_count("FILTER", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(0..=i64::from(u32::MAX)).contains(&value) {
                    return Err("Filter slot is outside the supported range".to_owned());
                }
                let mut step = SequenceStep::new(SequenceAction::SelectFilter, "select filter");
                step.value = value;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "CAPTURE" => {
                ensure_argument_count("CAPTURE", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                validate_duration(value, false, "Capture duration")?;
                let mut step = SequenceStep::new(SequenceAction::Capture, "timed capture");
                step.duration = Duration::from_millis(value as u64);
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "CAPTURE_SECONDS" => {
                ensure_argument_count("CAPTURE_SECONDS", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(1..=86_400).contains(&value) {
                    return Err("Capture seconds are outside (0, 86400]".to_owned());
                }
                let mut step = SequenceStep::new(SequenceAction::Capture, "timed capture");
                step.duration = Duration::from_secs(value as u64);
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "CAPTURE_FRAMES" => {
                ensure_argument_count("CAPTURE_FRAMES", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(1..=1_000_000).contains(&value) {
                    return Err("Capture frame count is outside [1, 1000000]".to_owned());
                }
                let mut step =
                    SequenceStep::new(SequenceAction::CaptureFrames, "frame-limited capture");
                step.value = value;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "CAPTURE_MB" => {
                ensure_argument_count("CAPTURE_MB", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(1..=1_000_000).contains(&value) {
                    return Err("Capture size is outside [1, 1000000] MiB".to_owned());
                }
                let mut step =
                    SequenceStep::new(SequenceAction::CaptureMegabytes, "size-limited capture");
                step.value = value;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "WAIT" => {
                ensure_argument_count("WAIT", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                validate_duration(value, true, "Wait duration")?;
                let mut step = SequenceStep::new(SequenceAction::Wait, "wait");
                step.duration = Duration::from_millis(value as u64);
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "WAIT_SECONDS" => {
                ensure_argument_count("WAIT_SECONDS", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(0..=86_400).contains(&value) {
                    return Err("Wait seconds are outside [0, 86400]".to_owned());
                }
                let mut step = SequenceStep::new(SequenceAction::Wait, "wait");
                step.duration = Duration::from_secs(value as u64);
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "FOCUS" => {
                ensure_argument_count("FOCUS", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(0..=i64::from(i32::MAX)).contains(&value) {
                    return Err("Focus position is outside the supported range".to_owned());
                }
                let mut step = SequenceStep::new(SequenceAction::MoveFocuser, "move focuser");
                step.value = value;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "EXPOSURE_US" => {
                ensure_argument_count("EXPOSURE_US", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(1..=86_400_000_000).contains(&value) {
                    return Err("Exposure is outside (0, 24 hours]".to_owned());
                }
                let mut step = SequenceStep::new(SequenceAction::SetExposure, "set exposure");
                step.value = value;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "GAIN" => {
                ensure_argument_count("GAIN", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(0..=i64::from(i32::MAX)).contains(&value) {
                    return Err("Gain is outside the supported range".to_owned());
                }
                let mut step = SequenceStep::new(SequenceAction::SetGain, "set gain");
                step.value = value;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "FPS" => {
                ensure_argument_count("FPS", &rest, 1, line_number)?;
                let value = parse_number(argument, line_number)?;
                if !(0.1..=10_000.0).contains(&value) {
                    return Err("Frame rate is outside [0.1, 10000]".to_owned());
                }
                let mut step = SequenceStep::new(SequenceAction::SetFrameRate, "set frame rate");
                step.value = (value * 1000.0).round() as i64;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "BINNING" => {
                ensure_argument_count("BINNING", &rest, 1, line_number)?;
                let value = parse_integer(argument, line_number)?;
                if !(1..=16).contains(&value) {
                    return Err("Binning is outside [1, 16]".to_owned());
                }
                let mut step = SequenceStep::new(SequenceAction::SetBinning, "set binning");
                step.value = value;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "SLEW" => {
                ensure_argument_count("SLEW", &rest, 2, line_number)?;
                let ra = parse_number(&rest[0], line_number)?;
                let dec = parse_number(&rest[1], line_number)?;
                if !(0.0..24.0).contains(&ra) || !(-90.0..=90.0).contains(&dec) {
                    return Err("Slew coordinates are outside RA [0,24) / Dec [-90,90]".to_owned());
                }
                let mut step =
                    SequenceStep::new(SequenceAction::SlewCoordinates, "slew coordinates");
                step.arguments[0] = (ra * 1_000_000.0).round() as i64;
                step.arguments[1] = (dec * 1_000_000.0).round() as i64;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "TARGET" => {
                ensure_argument_count("TARGET", &rest, 1, line_number)?;
                let mut step = SequenceStep::new(SequenceAction::SlewTarget, "slew catalog target");
                step.text_arguments[0] = argument.to_ascii_uppercase();
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "TRACKING" => {
                ensure_argument_count("TRACKING", &rest, 1, line_number)?;
                let value = argument.to_ascii_uppercase();
                let enabled = match value.as_str() {
                    "ON" | "TRUE" | "1" => true,
                    "OFF" | "FALSE" | "0" => false,
                    _ => return Err("TRACKING requires ON or OFF".to_owned()),
                };
                let mut step = SequenceStep::new(SequenceAction::SetTracking, "set mount tracking");
                step.value = i64::from(enabled);
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "TRACK_RATE" => {
                ensure_argument_count("TRACK_RATE", &rest, 1, line_number)?;
                let names = ["SIDEREAL", "LUNAR", "SOLAR", "KING"];
                let index = names
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(argument))
                    .ok_or_else(|| {
                        "TRACK_RATE requires SIDEREAL, LUNAR, SOLAR, or KING".to_owned()
                    })?;
                let mut step =
                    SequenceStep::new(SequenceAction::SetTrackingRate, "set mount tracking rate");
                step.value = index as i64;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "ROI" => {
                ensure_argument_count("ROI", &rest, 4, line_number)?;
                let mut step = SequenceStep::new(SequenceAction::SetRoi, "set ROI");
                for (index, text) in rest.iter().enumerate() {
                    step.arguments[index] = parse_integer(text, line_number)?;
                }
                if step.arguments[0] < 0
                    || step.arguments[1] < 0
                    || step.arguments[2] <= 0
                    || step.arguments[3] <= 0
                    || step
                        .arguments
                        .iter()
                        .any(|value| *value > i64::from(i32::MAX))
                {
                    return Err("ROI values are outside the supported range".to_owned());
                }
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "DITHER" => {
                ensure_argument_count("DITHER", &rest, 1, line_number)?;
                let value = parse_number(argument, line_number)?;
                if !(0.1..=100.0).contains(&value) {
                    return Err("Dither amount is outside [0.1, 100] pixels".to_owned());
                }
                let mut step = SequenceStep::new(SequenceAction::Dither, "dither");
                step.value = (value * 1000.0).round() as i64;
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "WAIT_GUIDING" | "IF_SAFE" => {
                ensure_argument_count(&command, &rest, 1, line_number)?;
                let timeout = parse_integer(argument, line_number)?;
                validate_duration(timeout, false, "Condition timeout")?;
                let mut step = if command == "WAIT_GUIDING" {
                    SequenceStep::new(SequenceAction::WaitGuiding, "wait for guiding")
                } else {
                    SequenceStep::new(SequenceAction::RequireSafe, "require safe")
                };
                step.duration = Duration::from_millis(timeout as u64);
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "WAIT_ALTITUDE" => {
                ensure_argument_count("WAIT_ALTITUDE", &rest, 2, line_number)?;
                let altitude = parse_number(&rest[0], line_number)?;
                if !(-90.0..=90.0).contains(&altitude) {
                    return Err("Altitude is outside [-90, 90]".to_owned());
                }
                let timeout = parse_integer(&rest[1], line_number)?;
                validate_duration(timeout, false, "Altitude timeout")?;
                let mut step = SequenceStep::new(SequenceAction::WaitAltitude, "wait for altitude");
                step.value = (altitude * 1000.0).round() as i64;
                step.duration = Duration::from_millis(timeout as u64);
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "WAIT_TIME" => {
                ensure_argument_count("WAIT_TIME", &rest, 1, line_number)?;
                let mut step = SequenceStep::new(SequenceAction::WaitUntilTime, "wait until time");
                step.text_arguments[0] = argument.clone();
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            "WAIT_DEVICE" => {
                ensure_argument_count("WAIT_DEVICE", &rest, 4, line_number)?;
                let timeout = parse_integer(&rest[3], line_number)?;
                validate_duration(timeout, false, "Device wait timeout")?;
                let mut step = SequenceStep::new(SequenceAction::WaitDevice, "wait for device");
                for (index, value) in rest.iter().enumerate() {
                    step.text_arguments[index] = value.clone();
                }
                step.duration = Duration::from_millis(timeout as u64);
                push_step(&mut plan.steps, step, maximum_attempts)?;
            }
            _ => {
                return Err(format!(
                    "Unknown command on sequence script line {line_number}"
                ));
            }
        }
    }
    if plan.steps.is_empty() {
        return Err("Sequence script contains no executable steps".to_owned());
    }
    compile_sequence_blocks(plan)
}

fn parse_block_marker(
    command: &str,
    line: &str,
    arguments: &[String],
    line_number: usize,
) -> Result<Option<SequenceStep>, String> {
    if !matches!(
        command,
        "GROUP" | "PARALLEL" | "END" | "REPEAT" | "ON_CAPTURE" | "ON_FILTER" | "UNTIL_UTC"
    ) {
        return Ok(None);
    }
    let mut step = SequenceStep::new(SequenceAction::BlockMarker, command);
    step.arguments[0] = line_number as i64;
    match command {
        "GROUP" | "PARALLEL" => {
            step.text_arguments[0] = line
                .split_once(command)
                .map_or("", |(_, rest)| rest)
                .trim()
                .to_owned();
        }
        "END" => ensure_argument_count(command, arguments, 0, line_number)?,
        "UNTIL_UTC" => {
            ensure_argument_count(command, arguments, 1, line_number)?;
            step.value = parse_utc_seconds(&arguments[0])?;
        }
        _ => {
            ensure_argument_count(command, arguments, 1, line_number)?;
            let value = parse_integer(&arguments[0], line_number)?;
            if !(1..=10_000).contains(&value) {
                return Err(format!(
                    "Line {line_number} ({command}): count outside [1,10000]"
                ));
            }
            step.value = value;
        }
    }
    Ok(Some(step))
}

fn parse_accessory(
    command: &str,
    arguments: &[String],
    line_number: usize,
) -> Result<Option<SequenceStep>, String> {
    let definition = match command {
        "ROTATE" => Some(("Rotator", "MoveAbsolute", 1)),
        "DOME_OPEN" => Some(("Dome", "OpenShutter", 0)),
        "DOME_CLOSE" => Some(("Dome", "CloseShutter", 0)),
        "DOME_PARK" => Some(("Dome", "Park", 0)),
        "DOME_HOME" => Some(("Dome", "FindHome", 0)),
        "DOME_AZ" => Some(("Dome", "SlewToAzimuth", 1)),
        "COVER_OPEN" => Some(("CoverCalibrator", "OpenCover", 0)),
        "COVER_CLOSE" => Some(("CoverCalibrator", "CloseCover", 0)),
        "FLAT_ON" => Some(("CoverCalibrator", "CalibratorOn", 1)),
        "FLAT_OFF" => Some(("CoverCalibrator", "CalibratorOff", 0)),
        "SWITCH_VALUE" => Some(("Switch", "SetSwitchValue", 2)),
        _ => None,
    };
    let Some((device_type, method, argument_count)) = definition else {
        return Ok(None);
    };
    ensure_argument_count(command, arguments, argument_count, line_number)?;
    let mut step = SequenceStep::new(SequenceAction::Accessory, command);
    step.text_arguments[0] = device_type.to_owned();
    step.text_arguments[1] = method.to_owned();
    for (index, word) in arguments.iter().enumerate() {
        let value = parse_number(word, line_number)?;
        if matches!(command, "ROTATE" | "DOME_AZ") && !(0.0..360.0).contains(&value) {
            return Err(format!(
                "Line {line_number} ({command}): angle outside [0,360)"
            ));
        }
        if (command == "FLAT_ON" || (command == "SWITCH_VALUE" && index == 0))
            && (!(0.0..=2_147_483_647.0).contains(&value) || value.fract() != 0.0)
        {
            return Err(format!(
                "Line {line_number} ({command}): expected nonnegative integer"
            ));
        }
        step.text_arguments[2 + index] = word.clone();
    }
    Ok(Some(step))
}

fn push_step(
    steps: &mut Vec<SequenceStep>,
    mut step: SequenceStep,
    maximum_attempts: u32,
) -> Result<(), String> {
    step.maximum_attempts = maximum_attempts;
    steps.push(step);
    if steps.len() > MAXIMUM_SEQUENCE_STEPS {
        Err("Sequence script has too many steps".to_owned())
    } else {
        Ok(())
    }
}

fn compile_sequence_blocks(mut plan: SequencePlan) -> Result<SequencePlan, String> {
    let mut index = 0;
    let tree = build_sequence_tree(&plan.steps, &mut index, 0)?;
    if index != plan.steps.len() {
        return Err("Instruction set is missing END".to_owned());
    }
    plan.steps.clear();
    emit_steps(&tree, &mut plan.steps, &[])?;
    if plan.steps.is_empty() {
        return Err("Sequence has no executable steps".to_owned());
    }
    Ok(plan)
}

fn build_sequence_tree(
    source: &[SequenceStep],
    index: &mut usize,
    depth: usize,
) -> Result<Vec<SequenceStep>, String> {
    if depth > 32 {
        return Err("Sequence nesting exceeds 32 levels".to_owned());
    }
    let mut result = Vec::new();
    while *index < source.len() {
        let step = source[*index].clone();
        if step.action == SequenceAction::BlockMarker && step.label == "END" {
            if depth == 0 {
                return Err("Unmatched END".to_owned());
            }
            if result.is_empty() {
                return Err("Empty block before END".to_owned());
            }
            *index += 1;
            return Ok(result);
        }
        *index += 1;
        let mut node = step;
        if node.action == SequenceAction::BlockMarker {
            node.children = build_sequence_tree(source, index, depth + 1)?;
            if node.children.is_empty() {
                return Err("Empty instruction block".to_owned());
            }
        }
        result.push(node);
    }
    if depth != 0 {
        Err("Instruction set is missing END".to_owned())
    } else {
        Ok(result)
    }
}

fn emit_steps(
    nodes: &[SequenceStep],
    destination: &mut Vec<SequenceStep>,
    inherited_triggers: &[SequenceStep],
) -> Result<(), String> {
    let mut triggers = inherited_triggers.to_vec();
    for node in nodes {
        if is_trigger(node) {
            if !inherited_triggers.is_empty() {
                return Err("A trigger cannot register another trigger".to_owned());
            }
            triggers.push(node.clone());
        }
    }
    for node in nodes {
        if is_trigger(node) {
            continue;
        }
        if node.action == SequenceAction::BlockMarker {
            match node.label.as_str() {
                "PARALLEL" => {
                    let mut batch = SequenceStep::new(SequenceAction::Parallel, "parallel");
                    let mut devices = HashSet::new();
                    let mut longest_wait: Option<SequenceStep> = None;
                    for child in &node.children {
                        match child.action {
                            SequenceAction::Wait => {
                                if longest_wait
                                    .as_ref()
                                    .is_none_or(|wait| child.duration > wait.duration)
                                {
                                    longest_wait = Some(child.clone());
                                }
                            }
                            SequenceAction::Accessory => {
                                if !devices.insert(child.text_arguments[0].clone()) {
                                    return Err(format!(
                                        "PARALLEL uses the same device twice: {}",
                                        child.text_arguments[0]
                                    ));
                                }
                                batch.children.push(child.clone());
                            }
                            _ => {
                                return Err(
                                    "PARALLEL accepts waits and independent accessory actions"
                                        .to_owned(),
                                );
                            }
                        }
                    }
                    if let Some(wait) = longest_wait {
                        batch.children.push(wait);
                    }
                    append_expanded(destination, batch)?;
                }
                "UNTIL_UTC" => {
                    let start = destination.len();
                    let mut until = node.clone();
                    until.children.clear();
                    until.action = SequenceAction::UntilUtc;
                    until.label = "until UTC".to_owned();
                    append_expanded(destination, until)?;
                    emit_steps(&node.children, destination, &triggers)?;
                    if destination.len() == start + 1 {
                        return Err("UNTIL_UTC requires executable steps".to_owned());
                    }
                    let mut back = SequenceStep::new(SequenceAction::JumpBack, "next iteration");
                    back.destination = start;
                    append_expanded(destination, back)?;
                    destination[start].destination = destination.len();
                }
                "REPEAT" => {
                    for _ in 0..node.value {
                        let start = destination.len();
                        emit_steps(&node.children, destination, &triggers)?;
                        if destination.len() == start {
                            return Err("Instruction set requires executable steps".to_owned());
                        }
                    }
                }
                "GROUP" => emit_steps(&node.children, destination, &triggers)?,
                other => {
                    return Err(format!("Unexpected sequence block {other}"));
                }
            }
            continue;
        }
        append_expanded(destination, node.clone())?;
        for trigger in &triggers {
            let matches = if trigger.label == "ON_CAPTURE" {
                is_capture_action(node.action)
            } else {
                node.action == SequenceAction::SelectFilter
            };
            if !matches {
                continue;
            }
            let mut gate = SequenceStep::new(SequenceAction::TriggerGate, &trigger.label);
            gate.value = trigger.value;
            gate.arguments[0] = trigger.arguments[0];
            let gate_index = destination.len();
            append_expanded(destination, gate)?;
            emit_steps(&trigger.children, destination, &[])?;
            destination[gate_index].destination = destination.len();
        }
    }
    Ok(())
}

fn append_expanded(destination: &mut Vec<SequenceStep>, step: SequenceStep) -> Result<(), String> {
    if destination.len() >= MAXIMUM_SEQUENCE_STEPS {
        return Err("Expanded sequence exceeds 10000 steps".to_owned());
    }
    destination.push(step);
    Ok(())
}

fn is_trigger(step: &SequenceStep) -> bool {
    matches!(step.label.as_str(), "ON_CAPTURE" | "ON_FILTER")
}

fn is_capture_action(action: SequenceAction) -> bool {
    matches!(
        action,
        SequenceAction::Capture | SequenceAction::CaptureFrames | SequenceAction::CaptureMegabytes
    )
}

fn execute_parallel(
    step: &SequenceStep,
    executor: &mut dyn SequenceExecutor,
    cancel: &AtomicBool,
) -> Result<(), String> {
    for child in &step.children {
        if child.action == SequenceAction::Accessory {
            executor.execute(child)?;
        }
    }
    if let Some(wait) = step
        .children
        .iter()
        .find(|child| child.action == SequenceAction::Wait)
    {
        executor.wait(wait.duration, cancel)?;
    }
    Ok(())
}

fn cancellable_wait(duration: Duration, cancel: &AtomicBool) {
    let deadline = std::time::Instant::now() + duration;
    while !cancel.load(Ordering::Acquire) {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(25)));
    }
}

fn ensure_argument_count(
    command: &str,
    arguments: &[String],
    expected: usize,
    line_number: usize,
) -> Result<(), String> {
    if arguments.len() == expected {
        Ok(())
    } else {
        Err(format!(
            "Line {line_number} ({command}): expects {expected} arguments, found {}",
            arguments.len()
        ))
    }
}

fn validate_duration(value: i64, allow_zero: bool, label: &str) -> Result<(), String> {
    let valid = if allow_zero {
        (0..=MAXIMUM_DURATION_MILLISECONDS).contains(&value)
    } else {
        (1..=MAXIMUM_DURATION_MILLISECONDS).contains(&value)
    };
    if valid {
        Ok(())
    } else {
        Err(format!("{label} is outside the supported range"))
    }
}

fn parse_integer(value: &str, line_number: usize) -> Result<i64, String> {
    value
        .parse::<i64>()
        .map_err(|_| format!("Invalid integer on sequence script line {line_number}"))
}

fn parse_number(value: &str, line_number: usize) -> Result<f64, String> {
    let parsed = value
        .parse::<f64>()
        .map_err(|_| format!("Invalid number on sequence script line {line_number}"))?;
    if parsed.is_finite() {
        Ok(parsed)
    } else {
        Err(format!(
            "Invalid number on sequence script line {line_number}"
        ))
    }
}

fn parse_utc_seconds(value: &str) -> Result<i64, String> {
    NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%SZ")
        .map(|date| date.and_utc().timestamp())
        .map_err(|_| "expected UTC as YYYY-MM-DDTHH:MM:SSZ".to_owned())
}

fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{
        SequenceAction, SequenceEngine, SequenceExecutor, SequenceStep,
        normalize_sequence_resume_point, parse_sequence_script,
    };

    #[test]
    fn parses_basic_and_advanced_sequence_scripts() {
        let plan = parse_sequence_script(
            "# RGB example\nCYCLES 2\nFILTER 1\nCAPTURE 5000\nCENTER\nWAIT 250\nFOCUS 12000",
        )
        .unwrap();
        assert_eq!(plan.cycles, 2);
        assert_eq!(plan.steps.len(), 5);
        assert_eq!(plan.steps[0].action, SequenceAction::SelectFilter);
        assert_eq!(plan.steps[0].value, 1);
        assert_eq!(plan.steps[1].duration.as_millis(), 5000);

        let advanced = parse_sequence_script(
            "CYCLES 3\nRETRIES 3\nEXPOSURE_US 7500\nGAIN 220\nFPS 123.5\nBINNING 2\nROI 16 24 640 480\nCAPTURE_FRAMES 2500\nMAX_ROI\nCAPTURE_MB 512\nDITHER 1.5\nWAIT_GUIDING 45000\nWAIT_ALTITUDE 30.5 60000\nWAIT_TIME 2026-09-05T21:30:00Z\nWAIT_DEVICE Focuser IsMoving false 30000\nIF_SAFE 10000\nCAPTURE_SECONDS 8",
        )
        .unwrap();
        assert_eq!(advanced.cycles, 3);
        assert_eq!(advanced.steps.len(), 15);
        assert_eq!(advanced.steps[0].maximum_attempts, 3);
        assert_eq!(advanced.steps[2].value, 123_500);
        assert_eq!(advanced.steps[4].arguments, [16, 24, 640, 480]);
        assert_eq!(advanced.steps[8].value, 1500);
        assert_eq!(advanced.steps[9].duration.as_secs(), 45);
        assert_eq!(advanced.steps[10].value, 30_500);
        assert_eq!(advanced.steps[12].text_arguments[0], "Focuser");
        assert_eq!(advanced.steps[12].text_arguments[2], "false");
        assert_eq!(
            normalize_sequence_resume_point(&advanced, 17, 2)
                .unwrap()
                .step,
            2
        );
    }

    #[test]
    fn parses_blocks_triggers_and_parallel_actions() {
        let plan = parse_sequence_script(
            "CYCLES 2\nGROUP LRGB\nON_CAPTURE 2\nGAIN 99\nEND\nON_FILTER 1\nFOCUS 77\nEND\nREPEAT 2\nFILTER 1\nCAPTURE_FRAMES 3\nEND\nEND\nUNTIL_UTC 2000-01-01T00:00:00Z\nGAIN 0\nEND\nPARALLEL Startup\nROTATE 10\nDOME_OPEN\nWAIT 10\nEND",
        )
        .unwrap();
        let mut executor = RecordingExecutor::default();
        let result = SequenceEngine.run(&plan, &mut executor, &AtomicBool::new(false));
        assert!(result.completed, "{result:?}");
        let expected = [
            "filter", "focus", "capture", "filter", "focus", "capture", "99",
        ];
        let mut both = expected.to_vec();
        both.extend_from_slice(&expected);
        assert_eq!(executor.actions, both);
        assert_eq!(executor.accessories, 4);
    }

    #[test]
    fn cancellation_interrupts_until_utc_wait_loop() {
        struct CancelExecutor<'a> {
            cancel: &'a AtomicBool,
            count: u32,
        }
        impl SequenceExecutor for CancelExecutor<'_> {
            fn execute(&mut self, _step: &SequenceStep) -> Result<(), String> {
                Ok(())
            }
            fn wait(
                &mut self,
                _duration: std::time::Duration,
                _cancel: &AtomicBool,
            ) -> Result<(), String> {
                self.count += 1;
                if self.count == 3 {
                    self.cancel.store(true, Ordering::Release);
                }
                Ok(())
            }
        }
        let cancel = AtomicBool::new(false);
        let plan = parse_sequence_script("UNTIL_UTC 2099-01-01T00:00:00Z\nWAIT 1\nEND").unwrap();
        let mut executor = CancelExecutor {
            cancel: &cancel,
            count: 0,
        };
        let result = SequenceEngine.run(&plan, &mut executor, &cancel);
        assert!(result.cancelled);
        assert_eq!(executor.count, 3);
    }

    #[test]
    fn rejects_invalid_scripts() {
        for script in [
            "REPEAT 0\nWAIT 1\nEND",
            "GROUP A\nWAIT 1",
            "END",
            "ROTATE 360",
            "UNTIL_UTC 2025-02-31T00:00:00Z\nWAIT 1\nEND",
            "PARALLEL\nCOVER_OPEN\nFLAT_ON 1\nEND",
            "PARALLEL\nCAPTURE_FRAMES 10\nEND",
            "GROUP A\nEND",
            "SLEW 24 0",
            "TRACK_RATE FAST",
            "ROI 0 0 640",
        ] {
            assert!(parse_sequence_script(script).is_err(), "{script}");
        }
    }

    #[test]
    fn resumes_from_the_last_complete_step_without_replaying_it() {
        let plan = parse_sequence_script("WAIT 1\nWAIT 2\nWAIT 3").unwrap();
        let mut executor = RecordingExecutor::default();
        let result = SequenceEngine.run_from(
            &plan,
            super::SequenceResumePoint {
                cycle: 0,
                step: 1,
                completed_steps: 1,
                capture_part: 2,
            },
            std::collections::HashMap::new(),
            &mut executor,
            &AtomicBool::new(false),
        );
        assert!(result.completed, "{result:?}");
        assert_eq!(result.completed_steps, 3);
        assert_eq!(executor.checkpoints.first(), Some(&(0, 1)));
        assert_eq!(executor.checkpoints.last(), Some(&(0, 2)));
    }

    #[derive(Default)]
    struct RecordingExecutor {
        actions: Vec<String>,
        accessories: usize,
        checkpoints: Vec<(u32, usize)>,
    }

    impl SequenceExecutor for RecordingExecutor {
        fn execute(&mut self, step: &SequenceStep) -> Result<(), String> {
            match step.action {
                SequenceAction::SelectFilter => self.actions.push("filter".to_owned()),
                SequenceAction::MoveFocuser => self.actions.push("focus".to_owned()),
                SequenceAction::CaptureFrames => self.actions.push("capture".to_owned()),
                SequenceAction::SetGain => self.actions.push(step.value.to_string()),
                SequenceAction::Accessory => self.accessories += 1,
                _ => {}
            }
            Ok(())
        }

        fn checkpoint(&mut self, checkpoint: &super::SequenceCheckpoint) {
            self.checkpoints.push((checkpoint.cycle, checkpoint.step));
        }
    }
}
