use crate::model::{
    ObjectKind, ProcessingInput, ProcessingJob, ProcessingStage, RunOutcome, RunSettings,
};
use crate::profile::{decode_ansi, encode_ansi, find_section, validate_as4_session};
use crate::scanner::{
    StateEntry, is_processing_job_complete, legacy_transit_summaries, output_images,
    processing_inputs_valid, read_json, save_json_atomic, state_entry_done_for_stage,
    transit_summary_success,
};
use chrono::Utc;
use fs2::FileExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

const DEFAULT_AS4_SESSION: &str = include_str!("../assets/as4_defaults.as3");

pub struct ProcessingLock {
    file: Option<File>,
    path: PathBuf,
}

impl ProcessingLock {
    pub fn acquire(root: &Path) -> Result<Self, String> {
        let directory = root.join(".quickstart");
        fs::create_dir_all(&directory).map_err(|error| format!("无法建立处理状态目录：{error}"))?;
        let path = directory.join("processing.lock");
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| format!("无法打开处理锁：{error}"))?;
        file.try_lock_exclusive()
            .map_err(|_| "此主文件夹已有启动器在处理，请等待它完成".to_owned())?;
        file.set_len(0)
            .and_then(|_| file.seek(SeekFrom::Start(0)).map(|_| ()))
            .and_then(|_| {
                writeln!(
                    file,
                    "{{\"pid\":{},\"startedUtc\":\"{}\"}}",
                    std::process::id(),
                    Utc::now().to_rfc3339()
                )
            })
            .and_then(|_| file.flush())
            .map_err(|error| format!("无法写入处理锁：{error}"))?;
        Ok(Self {
            file: Some(file),
            path,
        })
    }
}

impl Drop for ProcessingLock {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
        let _ = fs::remove_file(&self.path);
    }
}

pub struct ProcessingRunner;

impl ProcessingRunner {
    pub fn run(
        root: &Path,
        job: &ProcessingJob,
        settings: &RunSettings,
        cancel: Arc<AtomicBool>,
        log: &mut dyn FnMut(String),
    ) -> RunOutcome {
        let mut staged_links = Vec::new();
        let mut work = PathBuf::new();
        let mut outcome = Self::run_inner(
            root,
            job,
            settings,
            &cancel,
            &mut work,
            &mut staged_links,
            log,
        );
        for path in staged_links {
            let _ = fs::remove_file(path);
        }
        if !work.as_os_str().is_empty() {
            let result = json!({
                "ok": outcome.ok,
                "message": outcome.message,
                "result": outcome.result,
                "job": job,
                "logs": outcome.logs,
                "completedUtc": outcome.completed_utc,
            });
            if let Err(error) = save_json_atomic(&work.join("job-result.json"), &result) {
                log(error);
            }
        }
        outcome.completed_utc = Some(Utc::now());
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    fn run_inner(
        root: &Path,
        job: &ProcessingJob,
        settings: &RunSettings,
        cancel: &AtomicBool,
        work: &mut PathBuf,
        staged_links: &mut Vec<PathBuf>,
        log: &mut dyn FnMut(String),
    ) -> RunOutcome {
        if !processing_inputs_valid(root, job) {
            return failed("日期内源文件已改变、丢失或超出主文件夹，请重新扫描");
        }
        if is_processing_job_complete(root, job) {
            let registry: HashMap<String, StateEntry> =
                serde_json::from_value(read_json(&root.join(".quickstart").join("state.json")))
                    .unwrap_or_default();
            let result = job
                .inputs_or_self()
                .first()
                .and_then(|input| registry.get(&input.id))
                .and_then(|entry| entry.outputs.first())
                .and_then(|path| path.parent())
                .map_or_else(PathBuf::new, Path::to_path_buf);
            return success("已有完整结果，已跳过", result);
        }
        let executable = match job.stage {
            ProcessingStage::Stack => &settings.as4,
            ProcessingStage::Transit => &settings.transit,
        };
        if !executable.is_file() {
            return failed("请先填写处理软件 exe 路径");
        }
        *work = root
            .join(".quickstart")
            .join("work")
            .join(Uuid::new_v4().simple().to_string());
        if let Err(error) = fs::create_dir_all(work.join("input")) {
            return failed(format!("无法创建任务目录：{error}"));
        }
        let result_directory = root
            .join("QuickStart_Results")
            .join(job.id.chars().take(12).collect::<String>())
            .join(format!(
                "{}_{}",
                stage_slug(job.stage),
                Utc::now().format("%Y%m%d_%H%M%S_%3f")
            ));
        let registry: HashMap<String, StateEntry> =
            serde_json::from_value(read_json(&root.join(".quickstart").join("state.json")))
                .unwrap_or_default();
        let mut active_inputs = Vec::new();
        for input in job.inputs_or_self() {
            if registry.get(&input.id).is_some_and(|entry| {
                state_entry_done_for_stage(Some(entry), &input.source, stage_slug(job.stage))
            }) {
                continue;
            }
            let Some(file_name) = input.source.file_name() else {
                return failed("源文件名无效，请重新扫描");
            };
            let alias = format!(
                "{}_{}",
                input.id.chars().take(16).collect::<String>(),
                file_name.to_string_lossy()
            );
            let staged = work.join("input").join(&alias);
            if let Err(error) = fs::hard_link(&input.source, &staged) {
                return failed(format!(
                    "无法建立批处理同盘硬链接（需 NTFS）：{}（{error}）",
                    input.source.display()
                ));
            }
            staged_links.push(staged.clone());
            active_inputs.push(ProcessingInput {
                alias: Some(alias),
                staged: Some(staged),
                ..input
            });
        }
        if active_inputs.is_empty() {
            return success("全部输入已有完成记录，已跳过", result_directory);
        }

        let prepared =
            match prepare_process(root, job, settings, work, &result_directory, &active_inputs) {
                Ok(prepared) => prepared,
                Err(error) => return failed(error),
            };
        let batch_record = json!({
            "job": job,
            "inputs": active_inputs,
            "program": prepared.program,
            "arguments": prepared.arguments,
            "parameterSha256": prepared.parameter_hash,
        });
        if let Err(error) = save_json_atomic(&work.join("batch.json"), &batch_record) {
            return failed(error);
        }
        log(format!(
            "运行 {} 日期批处理：{}（{} 份）",
            job.stage.label(),
            job.source.display(),
            active_inputs.len()
        ));
        let (status, mut process_logs) = match run_process(&prepared, settings, cancel, work) {
            Ok(result) => result,
            Err(error) => return failed(error),
        };
        let outcome_logs = std::mem::take(&mut process_logs);
        if !status.success() {
            return RunOutcome {
                ok: false,
                message: if cancel.load(Ordering::Acquire) {
                    "已取消，未记录完成".to_owned()
                } else {
                    format!("处理未完成（退出码 {}）", status.code().unwrap_or(-1))
                },
                result: result_directory,
                logs: outcome_logs,
                completed_utc: None,
            };
        }
        if !processing_inputs_valid(
            root,
            &ProcessingJob {
                inputs: active_inputs.clone(),
                ..job.clone()
            },
        ) {
            return RunOutcome {
                ok: false,
                message: "处理期间源文件发生变化，未记为完成".to_owned(),
                result: result_directory,
                logs: outcome_logs,
                completed_utc: None,
            };
        }

        let summaries = match finalize_outputs(root, job, work, &result_directory, &active_inputs) {
            Ok(summaries) => summaries,
            Err(error) => {
                return RunOutcome {
                    ok: false,
                    message: error,
                    result: result_directory,
                    logs: outcome_logs,
                    completed_utc: None,
                };
            }
        };
        let mut registry: HashMap<String, StateEntry> =
            serde_json::from_value(read_json(&root.join(".quickstart").join("state.json")))
                .unwrap_or_default();
        let images = if job.stage == ProcessingStage::Stack {
            output_images(&result_directory)
        } else {
            Vec::new()
        };
        let mut verified = 0;
        for input in &active_inputs {
            let alias = input.alias.as_deref().unwrap_or_default();
            let outputs = if job.stage == ProcessingStage::Stack {
                let stem = Path::new(alias)
                    .file_stem()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                images
                    .iter()
                    .filter(|path| {
                        let name = path
                            .file_stem()
                            .map_or_else(String::new, |value| value.to_string_lossy().into_owned());
                        name.eq_ignore_ascii_case(&stem)
                            || starts_with_case_insensitive(&name, &format!("{stem}_"))
                            || starts_with_case_insensitive(&name, &format!("{stem}."))
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            } else {
                summaries
                    .iter()
                    .filter(|summary| transit_summary_success(summary, alias))
                    .cloned()
                    .collect()
            };
            if outputs.is_empty() {
                continue;
            }
            verified += 1;
            registry.insert(
                input.id.clone(),
                StateEntry {
                    size: input.size,
                    modified: input.modified,
                    stage: stage_slug(job.stage).to_owned(),
                    source: input.source.clone(),
                    outputs,
                    batch_id: job.id.clone(),
                    profile_id: job.profile_id.clone(),
                    parameter_sha256: prepared.parameter_hash.clone(),
                    alias: alias.to_owned(),
                    completed_utc: Utc::now().to_rfc3339(),
                    extra: HashMap::new(),
                },
            );
        }
        let registry_value =
            serde_json::to_value(&registry).unwrap_or_else(|_| Value::Object(Default::default()));
        if let Err(error) = save_json_atomic(
            &root.join(".quickstart").join("state.json"),
            &registry_value,
        ) {
            return RunOutcome {
                ok: false,
                message: format!("结果已产生，但完成记录保存失败：{error}"),
                result: result_directory,
                logs: outcome_logs,
                completed_utc: None,
            };
        }
        let message = if verified == active_inputs.len() {
            format!("本日期批处理完成（{verified} 份）")
        } else {
            format!(
                "本日期批处理仅完成 {verified} / {} 份，队列应暂停；继续时仅提交缺失部分",
                active_inputs.len()
            )
        };
        RunOutcome {
            ok: verified == active_inputs.len(),
            message,
            result: result_directory,
            logs: outcome_logs,
            completed_utc: None,
        }
    }
}

struct PreparedProcess {
    program: PathBuf,
    arguments: Vec<String>,
    working_directory: PathBuf,
    parameter_hash: String,
}

fn prepare_process(
    root: &Path,
    job: &ProcessingJob,
    settings: &RunSettings,
    work: &Path,
    result_directory: &Path,
    active_inputs: &[ProcessingInput],
) -> Result<PreparedProcess, String> {
    let executable = match job.stage {
        ProcessingStage::Stack => &settings.as4,
        ProcessingStage::Transit => &settings.transit,
    };
    if job.stage == ProcessingStage::Transit {
        let mut arguments = vec![
            "--batch".to_owned(),
            work.join("input").to_string_lossy().into_owned(),
            "--output-subfolder".to_owned(),
            "result".to_owned(),
        ];
        let mut parameter_hash = String::new();
        if !settings.transit_config.as_os_str().is_empty() {
            let data = fs::read(&settings.transit_config)
                .map_err(|error| format!("凌日参数文件不存在或无法读取：{error}"))?;
            let value: Value = serde_json::from_slice(&data)
                .map_err(|_| "凌日参数文件不是有效 JSON 对象".to_owned())?;
            if !value.is_object() {
                return Err("凌日参数文件不是有效 JSON 对象".to_owned());
            }
            let snapshot = work.join("parameters.json");
            fs::write(&snapshot, &data).map_err(|error| format!("无法冻结凌日参数：{error}"))?;
            parameter_hash = hex(&Sha256::digest(&data));
            arguments.push("--config".to_owned());
            arguments.push(snapshot.to_string_lossy().into_owned());
        }
        return Ok(PreparedProcess {
            program: executable.clone(),
            arguments,
            working_directory: work.to_path_buf(),
            parameter_hash,
        });
    }

    let tool =
        fs::metadata(executable).map_err(|error| format!("无法读取 AS4 程序信息：{error}"))?;
    let identity = format!(
        "{}{}{}",
        executable.display(),
        tool.len(),
        crate::scanner::modified_ms(executable)
    );
    let tool_identity = hex(&Sha256::digest(identity.as_bytes()));
    let tool_directory = root
        .join(".quickstart")
        .join("tools")
        .join(format!("as4-{}", &tool_identity[..12]));
    fs::create_dir_all(&tool_directory)
        .map_err(|error| format!("无法准备 AS4 独立运行目录：{error}"))?;
    let installed = executable.parent().unwrap_or_else(|| Path::new("."));
    for name in [
        executable
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
        "FreeImage.dll".to_owned(),
        "sharpened_filter.acf".to_owned(),
        "AutoStakkert.ini".to_owned(),
    ] {
        let source = installed.join(&name);
        let target = tool_directory.join(&name);
        if source.is_file() && !target.exists() {
            fs::copy(&source, &target)
                .map_err(|error| format!("无法准备 AS4 独立运行目录：{error}"))?;
        }
    }
    let program = tool_directory.join(
        executable
            .file_name()
            .ok_or_else(|| "AS4 executable name is invalid".to_owned())?,
    );
    let preset = match job.object_kind {
        ObjectKind::Solar => &settings.solar_preset,
        ObjectKind::Lunar => &settings.moon_preset,
        ObjectKind::Planet => &settings.planet_preset,
    };
    let explicit_preset = settings.as4_explicit_preset && !preset.as_os_str().is_empty();
    let preset_path = if !preset.as_os_str().is_empty() {
        preset.clone()
    } else {
        let candidate = installed.join("LastSession.as3");
        if candidate.is_file() {
            candidate
        } else {
            PathBuf::new()
        }
    };
    let session_bytes = if preset_path.as_os_str().is_empty() {
        DEFAULT_AS4_SESSION.as_bytes().to_vec()
    } else {
        fs::read(&preset_path).map_err(|error| format!("AS4 预设无法读取：{error}"))?
    };
    validate_as4_session(&session_bytes, &preset_path)?;
    let session_text = decode_ansi(&session_bytes).replace("\r\n", "\n");
    let parameter_hash = hex(&Sha256::digest(session_text.as_bytes()));
    fs::write(work.join("parameters.as3"), &session_bytes)
        .map_err(|error| format!("无法冻结 AS4 参数：{error}"))?;
    let mut text = replace_files_section(&session_text, active_inputs)?;
    override_setting(
        &mut text,
        "_working_directory",
        &format!("{}\\", work.join("input").display()),
    );
    if !explicit_preset {
        let surface = matches!(job.object_kind, ObjectKind::Solar | ObjectKind::Lunar);
        override_setting(
            &mut text,
            "_stabilization_type",
            if surface { "Surface" } else { "Planet" },
        );
        override_setting(&mut text, "_stabilization_surface_find_anchor", "True");
        override_setting(&mut text, "_limit_active", "False");
        override_setting(&mut text, "_expand_active", "0");
    }
    override_setting(&mut text, "_menu_advanced_store_settings", "True");
    for name in ["photoviewer", "photoshop", "registax", "detect"] {
        override_setting(&mut text, &format!("_stack_send_to_{name}"), "False");
    }
    if !explicit_preset {
        for name in ["master_dark", "master_flat", "dead_pixel_map"] {
            override_setting(&mut text, &format!("_menu_image_calibration_{name}"), "");
        }
    }
    fs::create_dir_all(result_directory).map_err(|error| format!("无法建立结果目录：{error}"))?;
    let session_path = work.join("session.as3");
    let ansi = encode_ansi(&text.replace('\n', "\r\n")).ok_or_else(|| {
        "AS4 会话文件无法表示当前路径字符，请使用系统代码页可表示的路径".to_owned()
    })?;
    fs::write(&session_path, ansi).map_err(|error| format!("无法写入 AS4 会话：{error}"))?;
    let mut arguments = vec![
        session_path.to_string_lossy().into_owned(),
        "/outputdirectory".to_owned(),
        result_directory.to_string_lossy().into_owned(),
        "/apgrid".to_owned(),
        "/process".to_owned(),
        "/exit".to_owned(),
    ];
    if matches!(job.object_kind, ObjectKind::Solar | ObjectKind::Lunar) && !explicit_preset {
        arguments.push("/surfaceanchor".to_owned());
    }
    Ok(PreparedProcess {
        program: program.clone(),
        arguments,
        working_directory: program
            .parent()
            .unwrap_or(tool_directory.as_path())
            .to_path_buf(),
        parameter_hash,
    })
}

fn replace_files_section(text: &str, active_inputs: &[ProcessingInput]) -> Result<String, String> {
    let (content_start, settings_start) = find_section(text, "Files", "Settings")
        .ok_or_else(|| "AS4 会话输入区格式无效".to_owned())?;
    let before = &text[..content_start];
    let after = &text[settings_start + "\nSettings".len()..];
    let mut input_lines = String::new();
    for input in active_inputs {
        let Some(staged) = &input.staged else {
            return Err("AS4 active input is missing a staged path".to_owned());
        };
        input_lines.push_str("  file         ");
        input_lines.push_str(&staged.to_string_lossy());
        input_lines.push('\n');
    }
    Ok(format!("{before}\n{input_lines}Settings{after}"))
}

fn override_setting(text: &mut String, name: &str, value: &str) {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let replacement = format!("  {name:<65}{value}");
    let mut replaced = false;
    for line in &mut lines {
        if line.trim_start().starts_with(name)
            && line
                .trim_start()
                .get(name.len()..)
                .is_some_and(|suffix| suffix.starts_with(char::is_whitespace) || suffix.is_empty())
        {
            *line = replacement.clone();
            replaced = true;
            break;
        }
    }
    if !replaced {
        let footer = lines
            .iter()
            .position(|line| line.starts_with("Footer"))
            .unwrap_or(lines.len());
        lines.insert(footer, replacement);
    }
    let had_trailing_newline = text.ends_with('\n');
    *text = lines.join("\n");
    if had_trailing_newline {
        text.push('\n');
    }
}

fn run_process(
    prepared: &PreparedProcess,
    settings: &RunSettings,
    cancel: &AtomicBool,
    work: &Path,
) -> Result<(ExitStatus, Vec<String>), String> {
    let mut child = Command::new(&prepared.program)
        .args(&prepared.arguments)
        .current_dir(&prepared.working_directory)
        .env("PYTHONUTF8", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("处理软件启动失败：{error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法读取处理软件标准输出".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "无法读取处理软件标准错误".to_owned())?;
    let stdout_thread = thread::spawn(move || read_stream(stdout));
    let stderr_thread = thread::spawn(move || read_stream(stderr));
    let timeout = Duration::from_secs(settings.timeout_minutes.clamp(1, 10_080).saturating_mul(60));
    let started = Instant::now();
    let mut forced_error = None;
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            forced_error = Some("已取消，未记录完成".to_owned());
            break child
                .wait()
                .map_err(|error| format!("无法等待已取消的处理软件：{error}"))?;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            forced_error = Some("处理超时，队列已暂停".to_owned());
            break child
                .wait()
                .map_err(|error| format!("无法等待已超时的处理软件：{error}"))?;
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(error) => return Err(format!("无法等待处理软件：{error}")),
        }
    };
    let output = stdout_thread.join().unwrap_or_default();
    let errors = stderr_thread.join().unwrap_or_default();
    fs::write(work.join("stdout.log"), output.as_bytes())
        .map_err(|error| format!("无法保存处理软件标准输出：{error}"))?;
    fs::write(work.join("stderr.log"), errors.as_bytes())
        .map_err(|error| format!("无法保存处理软件标准错误：{error}"))?;
    if let Some(error) = forced_error {
        return Err(error);
    }
    let logs = output
        .lines()
        .chain(errors.lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    Ok((status, logs))
}

fn read_stream(mut stream: impl Read) -> String {
    let mut bytes = Vec::new();
    let _ = stream.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

fn finalize_outputs(
    _root: &Path,
    job: &ProcessingJob,
    work: &Path,
    result_directory: &Path,
    active_inputs: &[ProcessingInput],
) -> Result<Vec<PathBuf>, String> {
    if job.stage == ProcessingStage::Stack {
        let images = output_images(result_directory);
        if images.is_empty() {
            return Err("AS4 未生成本轮有效图像结果".to_owned());
        }
        return Ok(Vec::new());
    }
    let staged_result = work.join("input").join("result");
    let summaries = legacy_transit_summaries(&staged_result);
    if summaries.is_empty() {
        return Err("凌日批处理汇总表缺失".to_owned());
    }
    if let Some(parent) = result_directory.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        return Err(format!("无法建立凌日结果父目录：{error}"));
    }
    fs::rename(&staged_result, result_directory).map_err(|error| {
        format!(
            "无法保存凌日结果，暂存结果保留在 {}：{error}",
            work.display()
        )
    })?;
    let renamed_summaries = legacy_transit_summaries(result_directory);
    if renamed_summaries.is_empty() {
        return Err("凌日结果目录中没有汇总表".to_owned());
    }
    if active_inputs.is_empty() {
        return Err("凌日任务没有有效输入".to_owned());
    }
    Ok(renamed_summaries)
}

fn failed(message: impl Into<String>) -> RunOutcome {
    RunOutcome {
        ok: false,
        message: message.into(),
        result: PathBuf::new(),
        logs: Vec::new(),
        completed_utc: None,
    }
}

fn success(message: impl Into<String>, result: PathBuf) -> RunOutcome {
    RunOutcome {
        ok: true,
        message: message.into(),
        result,
        logs: Vec::new(),
        completed_utc: None,
    }
}

const fn stage_slug(stage: ProcessingStage) -> &'static str {
    match stage {
        ProcessingStage::Stack => "stack",
        ProcessingStage::Transit => "transit",
    }
}

fn starts_with_case_insensitive(value: &str, prefix: &str) -> bool {
    value.to_lowercase().starts_with(&prefix.to_lowercase())
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_as4_files_section_without_touching_settings() {
        let text = "<AutoStakkert>\nFiles\n  file old.ser\n\nSettings\n  _working_directory old\nFooter\n</AutoStakkert>\n";
        let inputs = vec![ProcessingInput {
            id: "id".to_owned(),
            source: PathBuf::from("source.ser"),
            size: 1,
            modified: 1,
            alias: Some("alias.ser".to_owned()),
            staged: Some(PathBuf::from(r"D:\work\alias.ser")),
        }];
        let replaced = replace_files_section(text, &inputs).unwrap();
        assert!(replaced.contains("Files\n  file"));
        assert!(replaced.contains("  file         D:\\work\\alias.ser"));
        assert!(!replaced.contains("old.ser"));
        assert!(replaced.contains("Settings\n  _working_directory old"));
    }

    #[test]
    fn overrides_existing_settings_and_inserts_before_footer() {
        let mut text = "Settings\n  _limit_active                True\nFooter\n".to_owned();
        override_setting(&mut text, "_limit_active", "False");
        override_setting(&mut text, "_expand_active", "0");
        assert!(text.contains("_limit_active"));
        assert!(text.contains("False"));
        assert!(text.find("_expand_active").unwrap() < text.find("Footer").unwrap());
        assert!(!text.contains("True"));
    }

    #[test]
    fn default_as4_session_is_valid() {
        validate_as4_session(DEFAULT_AS4_SESSION.as_bytes(), Path::new("defaults.as3")).unwrap();
    }
}
