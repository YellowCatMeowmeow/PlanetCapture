use planetcapture_quickstart::{
    ObjectKind, ProcessingJob, ProcessingRunner, ProcessingStage, RunSettings, default_config_path,
    record_processing_profile, scan_capture_root,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = run(&arguments) {
        if argument_index(&arguments, "--record-profile").is_some() {
            let value = json!({ "ok": false, "error": error });
            if let Some(output) = option(&arguments, "--output") {
                if let Err(write_error) = fs::write(
                    &output,
                    serde_json::to_vec_pretty(&value).unwrap_or_else(|_| b"{}".to_vec()),
                ) {
                    eprintln!("{error}");
                    eprintln!("无法写入 {output}：{write_error}");
                }
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value)
                        .unwrap_or_else(|_| "{\"ok\":false}".to_owned())
                );
            }
        } else {
            eprintln!("{error}");
        }
        std::process::exit(2);
    }
}

fn run(arguments: &[String]) -> Result<(), String> {
    if let Some(index) = argument_index(arguments, "--scan") {
        return run_scan(arguments, index);
    }
    if let Some(index) = argument_index(arguments, "--record-profile") {
        return run_record_profile(arguments, index);
    }
    if let Some(index) = argument_index(arguments, "--process-one") {
        return run_process_one(arguments, index);
    }
    launch_gui(arguments)
}

fn run_scan(arguments: &[String], index: usize) -> Result<(), String> {
    let root = arguments
        .get(index + 1)
        .map(PathBuf::from)
        .ok_or_else(|| "--scan requires a capture root".to_owned())?;
    let subfolder = option(arguments, "--transit-subfolder").unwrap_or_else(|| "SE".to_owned());
    let solar_names = option(arguments, "--solar-names")
        .unwrap_or_else(|| "太阳,Sun,Solar".to_owned())
        .split([',', '，'])
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let result = scan_capture_root(&root, &subfolder, &solar_names);
    let value = serde_json::to_value(&result).map_err(|error| error.to_string())?;
    if let Some(output) = option(arguments, "--output") {
        fs::write(
            output,
            serde_json::to_vec_pretty(&value).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        );
    }
    if result.error.is_empty() {
        Ok(())
    } else {
        Err(result.error)
    }
}

fn run_record_profile(arguments: &[String], index: usize) -> Result<(), String> {
    if arguments.len() <= index + 4 {
        return Err("--record-profile requires <stage> <name> <source> <library>".to_owned());
    }
    let stage = parse_stage(&arguments[index + 1])?;
    let profile = record_processing_profile(
        stage,
        &arguments[index + 2],
        Path::new(&arguments[index + 3]),
        Path::new(&arguments[index + 4]),
    )?;
    let value = json!({ "ok": true, "profile": profile });
    if let Some(output) = option(arguments, "--output") {
        fs::write(
            output,
            serde_json::to_vec_pretty(&value).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        );
    }
    Ok(())
}

fn run_process_one(arguments: &[String], index: usize) -> Result<(), String> {
    if arguments.len() <= index + 4 {
        return Err("--process-one requires <source> <stage> <root> <settings-json>".to_owned());
    }
    let source = fs::canonicalize(&arguments[index + 1])
        .map_err(|error| format!("invalid source: {error}"))?;
    let stage = parse_stage(&arguments[index + 2])?;
    let root = fs::canonicalize(&arguments[index + 3])
        .map_err(|error| format!("invalid root: {error}"))?;
    let settings_value: serde_json::Value = serde_json::from_slice(
        &fs::read(&arguments[index + 4]).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let settings: RunSettings =
        serde_json::from_value(settings_value).map_err(|error| error.to_string())?;
    let relative = source
        .strip_prefix(&root)
        .map_err(|_| "source is outside the capture root".to_owned())?;
    let mut hasher = Sha256::new();
    Digest::update(
        &mut hasher,
        format!(
            "{}|{}",
            relative.to_string_lossy().to_lowercase(),
            stage_slug(stage)
        )
        .as_bytes(),
    );
    let metadata = fs::metadata(&source).map_err(|error| error.to_string())?;
    let job = ProcessingJob {
        id: format!("{:x}", hasher.finalize()),
        source: source.parent().unwrap_or(&root).to_path_buf(),
        stage,
        target: root
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
        object_kind: ObjectKind::Planet,
        state: "pending".to_owned(),
        message: String::new(),
        result: String::new(),
        profile_id: String::new(),
        size: metadata.len(),
        modified: metadata
            .modified()
            .ok()
            .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_millis() as i64),
        inputs: Vec::new(),
        enabled: true,
    };
    let outcome = ProcessingRunner::run(
        &root,
        &job,
        &settings,
        Arc::new(AtomicBool::new(false)),
        &mut |line| eprintln!("{line}"),
    );
    println!(
        "{}",
        serde_json::to_string_pretty(&outcome).map_err(|error| error.to_string())?
    );
    if outcome.ok {
        Ok(())
    } else {
        Err(outcome.message)
    }
}

fn launch_gui(_arguments: &[String]) -> Result<(), String> {
    let config_path = option(_arguments, "--config")
        .map(PathBuf::from)
        .unwrap_or_else(default_config_path);
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1180.0, 840.0])
        .with_min_inner_size([850.0, 650.0]);
    eframe::run_native(
        "PlanetCapture 快速启动与处理中心",
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        },
        Box::new(move |creation_context| {
            planetcapture_quickstart::ui::configure_fonts(&creation_context.egui_ctx);
            Ok(Box::new(planetcapture_quickstart::ui::QuickStartApp::new(
                config_path,
            )))
        }),
    )
    .map_err(|error| error.to_string())
}

fn option(arguments: &[String], name: &str) -> Option<String> {
    argument_index(arguments, name).and_then(|index| arguments.get(index + 1).cloned())
}

fn argument_index(arguments: &[String], name: &str) -> Option<usize> {
    arguments.iter().position(|argument| argument == name)
}

fn parse_stage(value: &str) -> Result<ProcessingStage, String> {
    match value.to_ascii_lowercase().as_str() {
        "stack" => Ok(ProcessingStage::Stack),
        "transit" => Ok(ProcessingStage::Transit),
        _ => Err(format!("unknown processing stage: {value}")),
    }
}

const fn stage_slug(stage: ProcessingStage) -> &'static str {
    match stage {
        ProcessingStage::Stack => "stack",
        ProcessingStage::Transit => "transit",
    }
}
