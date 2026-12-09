use planetcapture_quickstart::{
    ObjectKind, ProcessingInput, ProcessingJob, ProcessingRunner, ProcessingStage,
    QuickStartConfig, RunSettings, record_processing_profile, scan_capture_root, verify_profile,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, atomic::AtomicBool};
use tempfile::tempdir;

#[test]
fn record_profile_failure_is_json_for_gui_clients() {
    let temporary = tempdir().unwrap();
    let output = temporary.path().join("profile-result.json");
    let source = temporary.path().to_string_lossy().into_owned();
    let output_arg = output.to_string_lossy().into_owned();
    let result = Command::new(env!("CARGO_BIN_EXE_planetcapture_quickstart"))
        .args([
            "--record-profile",
            "invalid-stage",
            "test",
            &source,
            &source,
            "--output",
            &output_arg,
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let value: serde_json::Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
    assert_eq!(
        value.get("ok").and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert!(
        value
            .get("error")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|error| error.contains("unknown processing stage"))
    );
}

#[test]
fn scan_groups_date_target_and_stage() {
    let temporary = tempdir().unwrap();
    let root = temporary.path();
    let date = root.join("2026-10-16");
    let solar = date.join("太阳");
    fs::create_dir_all(&solar).unwrap();
    fs::write(solar.join("ha.ser"), b"ser").unwrap();
    fs::write(solar.join("quick.avi"), b"avi").unwrap();
    fs::write(
        append_suffix(solar.join("ha.ser"), ".json"),
        r#"{"target":"太阳"}"#,
    )
    .unwrap();
    fs::create_dir_all(root.join(".hidden")).unwrap();
    fs::write(root.join(".hidden").join("ignored.ser"), b"ignored").unwrap();

    let result = scan_capture_root(root, "SE", &["太阳".to_owned()]);
    assert!(result.error.is_empty(), "{}", result.error);
    assert_eq!(result.sources, 2);
    assert_eq!(result.jobs.len(), 2);
    let stack = result
        .jobs
        .iter()
        .find(|job| job.stage == ProcessingStage::Stack)
        .unwrap();
    let transit = result
        .jobs
        .iter()
        .find(|job| job.stage == ProcessingStage::Transit)
        .unwrap();
    assert_eq!(stack.inputs.len(), 2);
    assert_eq!(transit.inputs.len(), 1);
    assert_eq!(stack.source, fs::canonicalize(date).unwrap());
    assert_eq!(stack.target, "太阳");
}

#[test]
fn registry_and_legacy_stack_suppress_completed_jobs() {
    let temporary = tempdir().unwrap();
    let root = temporary.path();
    let date = root.join("20261016");
    fs::create_dir_all(date.join("木星")).unwrap();
    let source = date.join("木星").join("capture.ser");
    fs::write(&source, b"capture").unwrap();
    let metadata = fs::metadata(&source).unwrap();
    let modified = metadata
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let relative = source
        .strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .to_lowercase();
    let id = sha256_hex(format!("{relative}|stack").as_bytes());
    let output = root.join("QuickStart_Results").join("stack.tif");
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    fs::write(&output, b"tiff").unwrap();
    fs::create_dir_all(root.join(".quickstart")).unwrap();
    fs::write(
        root.join(".quickstart").join("state.json"),
        serde_json::to_vec(&serde_json::json!({
            id: {
                "size": metadata.len(),
                "modified": modified,
                "stage": "stack",
                "source": source,
                "outputs": [output]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let result = scan_capture_root(root, "SE", &["太阳".to_owned()]);
    assert!(result.error.is_empty(), "{}", result.error);
    assert_eq!(result.stacked, 1);
    assert!(
        result
            .jobs
            .iter()
            .all(|job| job.stage != ProcessingStage::Stack)
    );
}

#[test]
fn records_and_verifies_processing_profiles() {
    let temporary = tempdir().unwrap();
    let library = temporary.path().join("profiles");
    let session = temporary.path().join("session.as3");
    fs::write(
        &session,
        "<AutoStakkert>\n_files\n  _as_version 4.0.13\n  _working_directory  \nFiles\nSettings\nFooter\n</AutoStakkert>",
    )
    .unwrap();
    let profile =
        record_processing_profile(ProcessingStage::Stack, "Solar 25%", &session, &library).unwrap();
    verify_profile(&profile, ProcessingStage::Stack).unwrap();
    fs::write(
        temporary.path().join("settings.json"),
        b"{\"threshold\": 4}",
    )
    .unwrap();
    let transit = record_processing_profile(
        ProcessingStage::Transit,
        "Transit low",
        &temporary.path().join("settings.json"),
        &library,
    )
    .unwrap();
    verify_profile(&transit, ProcessingStage::Transit).unwrap();
}

#[test]
fn rejects_an_as4_file_without_files_section() {
    let temporary = tempdir().unwrap();
    let source = temporary.path().join("bad.as3");
    fs::write(
        &source,
        "<AutoStakkert>_as_version _working_directory Footer</AutoStakkert>",
    )
    .unwrap();
    let error = record_processing_profile(
        ProcessingStage::Stack,
        "bad",
        &source,
        &temporary.path().join("profiles"),
    )
    .unwrap_err();
    assert!(error.contains("Save Session"));
}

#[test]
fn queue_and_config_use_reference_json_keys() {
    let config = QuickStartConfig::default();
    let config_value = serde_json::to_value(config).unwrap();
    for key in [
        "autoConnect",
        "captureRoot",
        "solarNames",
        "transitSubfolder",
        "targetFilter",
        "processingProfiles",
        "solarPreset",
        "moonPreset",
        "planetPreset",
        "transitConfig",
        "timeoutMinutes",
    ] {
        assert!(config_value.get(key).is_some(), "missing config key {key}");
    }

    let temporary = tempdir().unwrap();
    fs::create_dir_all(temporary.path().join("2026-10-16").join("太阳")).unwrap();
    fs::write(
        temporary
            .path()
            .join("2026-10-16")
            .join("太阳")
            .join("capture.ser"),
        b"capture",
    )
    .unwrap();
    let scan = scan_capture_root(temporary.path(), "SE", &["太阳".to_owned()]);
    let scan_value = serde_json::to_value(scan).unwrap();
    assert!(scan_value.get("transitDone").is_some());
    let job = &scan_value["jobs"][0];
    assert!(job.get("objectKind").is_some());
    assert!(job.get("profileId").is_some());
}

#[cfg(windows)]
#[test]
fn runs_stack_and_transit_through_the_evidence_pipeline() {
    let temporary = tempdir().unwrap();
    let executable = compile_mock_processor(temporary.path());
    let root = temporary.path().join("captures");
    let date = root.join("2026-10-16");
    let solar = date.join("太阳");
    fs::create_dir_all(&solar).unwrap();
    let source = solar.join("capture.ser");
    fs::write(&source, b"capture").unwrap();
    let metadata = fs::metadata(&source).unwrap();
    let input = ProcessingInput {
        id: "input-id".to_owned(),
        source: fs::canonicalize(&source).unwrap(),
        size: metadata.len(),
        modified: metadata
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
        alias: None,
        staged: None,
    };
    let defaults =
        fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/as4_defaults.as3"))
            .unwrap();
    let stack_settings = RunSettings {
        as4: executable.clone(),
        solar_preset: defaults,
        timeout_minutes: 1,
        ..RunSettings::default()
    };
    let stack_job = ProcessingJob {
        id: "stack-job".to_owned(),
        source: fs::canonicalize(&date).unwrap(),
        stage: ProcessingStage::Stack,
        target: "太阳".to_owned(),
        object_kind: ObjectKind::Solar,
        state: "pending".to_owned(),
        message: String::new(),
        result: String::new(),
        profile_id: String::new(),
        size: 0,
        modified: 0,
        inputs: vec![input.clone()],
        enabled: true,
    };
    let stack = ProcessingRunner::run(
        &fs::canonicalize(&root).unwrap(),
        &stack_job,
        &stack_settings,
        Arc::new(AtomicBool::new(false)),
        &mut |_| {},
    );
    assert!(stack.ok, "{}", stack.message);
    assert!(
        fs::read_dir(&stack.result)
            .unwrap()
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|value| value == "tif"))
    );

    let transit_settings = RunSettings {
        transit: executable,
        timeout_minutes: 1,
        ..RunSettings::default()
    };
    let transit_input = ProcessingInput {
        id: "transit-input-id".to_owned(),
        ..input
    };
    let transit_job = ProcessingJob {
        id: "transit-job".to_owned(),
        source: fs::canonicalize(&date).unwrap(),
        stage: ProcessingStage::Transit,
        target: "太阳".to_owned(),
        object_kind: ObjectKind::Solar,
        state: "pending".to_owned(),
        message: String::new(),
        result: String::new(),
        profile_id: String::new(),
        size: 0,
        modified: 0,
        inputs: vec![transit_input],
        enabled: true,
    };
    let transit = ProcessingRunner::run(
        &fs::canonicalize(&root).unwrap(),
        &transit_job,
        &transit_settings,
        Arc::new(AtomicBool::new(false)),
        &mut |_| {},
    );
    assert!(transit.ok, "{}", transit.message);
    assert!(transit.result.join("batch_summary.csv").is_file());
    let state = fs::read(root.join(".quickstart").join("state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_slice(&state).unwrap();
    assert!(state.get("input-id").is_some());
    assert!(state.get("transit-input-id").is_some());
}

#[cfg(windows)]
fn compile_mock_processor(directory: &Path) -> std::path::PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mock_processor.rs");
    let executable = directory.join("mock_processor.exe");
    let output = std::process::Command::new("rustc")
        .arg("--edition=2024")
        .arg("-O")
        .arg(source)
        .arg("-o")
        .arg(&executable)
        .output()
        .expect("run rustc");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    executable
}

fn append_suffix(path: impl AsRef<Path>, suffix: &str) -> std::path::PathBuf {
    let mut value = path.as_ref().as_os_str().to_os_string();
    value.push(suffix);
    std::path::PathBuf::from(value)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
