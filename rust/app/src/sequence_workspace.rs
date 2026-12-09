use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use eframe::egui;
use egui::Color32;
use planetcapture_core::{
    SequenceCheckpoint, SequenceEngine, SequenceExecutor, SequencePlan, SequenceResult,
    SequenceResumePoint, SequenceRunManifest, SequenceStep, parse_sequence_script,
};

#[derive(Debug, Clone)]
pub struct SequenceActionRequest {
    pub step: SequenceStep,
    pub capture_suffix: String,
    pub reply: SyncSender<Result<(), String>>,
}

#[derive(Debug, Clone)]
enum SequenceEvent {
    Progress {
        label: String,
        cycle: u32,
        cycles: u32,
    },
    Checkpoint {
        completed_steps: u64,
        cycle: u32,
        step: usize,
    },
    JournalError(String),
    Finished {
        result: SequenceResult,
        manifest_path: PathBuf,
    },
}

#[derive(Debug, Clone)]
struct ResumeRequest {
    source_path: PathBuf,
    point: SequenceResumePoint,
    trigger_counts: BTreeMap<i64, i64>,
    output_directory: PathBuf,
}

pub struct SequenceRunner {
    cancel: Arc<AtomicBool>,
    actions: Receiver<SequenceActionRequest>,
    events: Receiver<SequenceEvent>,
    join: Option<JoinHandle<()>>,
}

impl SequenceRunner {
    fn spawn(
        script: String,
        output_directory: PathBuf,
        estimated_capture_bytes: u64,
        resume: Option<ResumeRequest>,
    ) -> Result<Self, String> {
        let plan = parse_sequence_script(&script)?;
        let point = resume.as_ref().map_or(
            SequenceResumePoint {
                cycle: 0,
                step: 0,
                completed_steps: 0,
                capture_part: 1,
            },
            |resume| resume.point,
        );
        let trigger_counts = resume
            .as_ref()
            .map(|resume| resume.trigger_counts.clone())
            .unwrap_or_default();
        let resumed_from = resume.as_ref().map(|resume| resume.source_path.as_path());
        let manifest = SequenceRunManifest::new(
            &script,
            &plan,
            &output_directory,
            estimated_capture_bytes,
            resumed_from,
            point.capture_part,
            trigger_counts.clone(),
        )
        .map_err(|error| error.to_string())?;
        let manifest_path =
            SequenceRunManifest::create_manifest_path(&output_directory, resume.is_some())
                .map_err(|error| error.to_string())?;
        manifest
            .write(&manifest_path)
            .map_err(|error| error.to_string())?;
        let worker_manifest_path = manifest_path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (action_tx, action_rx) = channel();
        let (event_tx, event_rx) = channel();
        let join = thread::Builder::new()
            .name("planetcapture-sequence".to_owned())
            .spawn(move || {
                sequence_thread(
                    plan,
                    point,
                    trigger_counts.into_iter().collect(),
                    manifest,
                    worker_manifest_path,
                    action_tx,
                    event_tx,
                    worker_cancel,
                );
            })
            .map_err(|error| format!("无法启动序列线程：{error}"))?;
        Ok(Self {
            cancel,
            actions: action_rx,
            events: event_rx,
            join: Some(join),
        })
    }

    fn try_recv_action(&self) -> Option<SequenceActionRequest> {
        self.actions.try_recv().ok()
    }

    fn try_recv_event(&self) -> Option<SequenceEvent> {
        self.events.try_recv().ok()
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

impl Drop for SequenceRunner {
    fn drop(&mut self) {
        self.cancel();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sequence_thread(
    plan: SequencePlan,
    resume: SequenceResumePoint,
    trigger_counts: std::collections::HashMap<i64, i64>,
    manifest: SequenceRunManifest,
    manifest_path: PathBuf,
    actions: Sender<SequenceActionRequest>,
    events: Sender<SequenceEvent>,
    cancel: Arc<AtomicBool>,
) {
    let mut executor = ChannelSequenceExecutor {
        actions,
        events: events.clone(),
        cancel: Arc::clone(&cancel),
        checkpoint: None,
        capture_part: resume.capture_part,
        manifest: Some(manifest),
        manifest_path: manifest_path.clone(),
    };
    let result = SequenceEngine.run_from(&plan, resume, trigger_counts, &mut executor, &cancel);
    executor.finish(&result);
    let _ = events.send(SequenceEvent::Finished {
        result,
        manifest_path,
    });
}

struct ChannelSequenceExecutor {
    actions: Sender<SequenceActionRequest>,
    events: Sender<SequenceEvent>,
    cancel: Arc<AtomicBool>,
    checkpoint: Option<SequenceCheckpoint>,
    capture_part: u32,
    manifest: Option<SequenceRunManifest>,
    manifest_path: PathBuf,
}

impl ChannelSequenceExecutor {
    fn capture_suffix(&self) -> String {
        let (cycle, step) = self
            .checkpoint
            .as_ref()
            .map_or((0, 0), |checkpoint| (checkpoint.cycle, checkpoint.step));
        let resume_suffix = if self.capture_part > 1 {
            format!("_恢复{}", self.capture_part)
        } else {
            String::new()
        };
        format!(
            "_循环{}_步骤{step_number}{resume_suffix}",
            cycle + 1,
            step_number = step + 1
        )
    }

    fn write_manifest(&mut self) -> Result<(), String> {
        let Some(manifest) = &self.manifest else {
            return Err("sequence run manifest is unavailable".to_owned());
        };
        manifest
            .write(&self.manifest_path)
            .map_err(|error| error.to_string())
    }

    fn finish(&mut self, result: &SequenceResult) {
        if let Some(manifest) = &mut self.manifest {
            manifest.finish(result);
        }
        if let Err(error) = self.write_manifest() {
            let _ = self.events.send(SequenceEvent::JournalError(error));
        }
    }
}

impl SequenceExecutor for ChannelSequenceExecutor {
    fn execute(&mut self, step: &SequenceStep) -> Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("Sequence cancelled".to_owned());
        }
        let (reply, response) = sync_channel(1);
        self.actions
            .send(SequenceActionRequest {
                step: step.clone(),
                capture_suffix: self.capture_suffix(),
                reply,
            })
            .map_err(|_| "Sequence action receiver is unavailable".to_owned())?;
        loop {
            match response.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    if self.cancel.load(Ordering::Acquire) =>
                {
                    return Err("Sequence cancelled".to_owned());
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("Sequence action response channel closed".to_owned());
                }
            }
        }
    }

    fn checkpoint(&mut self, checkpoint: &SequenceCheckpoint) {
        self.checkpoint = Some(checkpoint.clone());
        if let Some(manifest) = &mut self.manifest {
            manifest.update_checkpoint(checkpoint);
        }
        if let Err(error) = self.write_manifest() {
            let _ = self.events.send(SequenceEvent::JournalError(error));
        }
        let _ = self.events.send(SequenceEvent::Checkpoint {
            completed_steps: checkpoint.completed_steps,
            cycle: checkpoint.cycle,
            step: checkpoint.step,
        });
    }

    fn progress(&mut self, label: &str, cycle: u32, cycles: u32) {
        let _ = self.events.send(SequenceEvent::Progress {
            label: label.to_owned(),
            cycle,
            cycles,
        });
    }
}

pub struct SequenceWorkspace {
    script: String,
    output_directory: PathBuf,
    runner: Option<SequenceRunner>,
    active: bool,
    status: String,
    running_step: String,
    last_result: Option<SequenceResult>,
    manifest_path: Option<PathBuf>,
}

impl SequenceWorkspace {
    pub fn new(output_directory: PathBuf) -> Self {
        Self {
            script: "# PlanetCapture sequence\nCYCLES 1\nFILTER 0\nEXPOSURE_US 10000\nGAIN 0\nCAPTURE_FRAMES 10\n"
                .to_owned(),
            output_directory,
            runner: None,
            active: false,
            status: "未运行".to_owned(),
            running_step: String::new(),
            last_result: None,
            manifest_path: None,
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll_background();
        ui.heading("自动拍摄序列");
        ui.horizontal(|ui| {
            if self.active {
                if ui.button("取消序列").clicked() {
                    if let Some(runner) = &self.runner {
                        runner.cancel();
                    }
                    self.status = "正在取消序列".to_owned();
                }
            } else {
                if ui.button("运行序列").clicked() {
                    self.start();
                }
                if ui.button("从清单恢复").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("PlanetCapture 运行清单", &["json"])
                        .pick_file()
                    && let Err(error) = self.resume_from_manifest(path)
                {
                    self.status = format!("无法恢复：{error}");
                }
            }
            if ui.button("载入示例").clicked() {
                self.script = Self::example_script().to_owned();
                self.status = "已载入示例".to_owned();
            }
            if ui.button("清空").clicked() && !self.active {
                self.script.clear();
            }
        });
        let color = if self.status.contains("失败") || self.status.contains("错误") {
            Color32::LIGHT_RED
        } else {
            Color32::LIGHT_GREEN
        };
        ui.colored_label(color, &self.status);
        if !self.running_step.is_empty() {
            ui.small(&self.running_step);
        }
        if let Some(manifest) = &self.manifest_path {
            ui.horizontal(|ui| {
                ui.small(format!("运行清单：{}", manifest.display()));
                if ui.small_button("打开所在目录").clicked()
                    && let Some(parent) = manifest.parent()
                {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg(parent)
                        .spawn();
                }
            });
        }
        if let Some(result) = &self.last_result {
            ui.small(format!(
                "已完成步骤 {} · {}",
                result.completed_steps, result.message
            ));
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("sequence-editor-scroll")
            .max_height(360.0)
            .show(ui, |ui| {
                ui.add_enabled(
                    !self.active,
                    egui::TextEdit::multiline(&mut self.script)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .desired_rows(22),
                );
            });
        ui.separator();
        egui::CollapsingHeader::new("语法")
            .default_open(false)
            .show(ui, |ui| {
                ui.monospace(
                    "CYCLES RETRIES FILTER CAPTURE CAPTURE_SECONDS CAPTURE_FRAMES CAPTURE_MB\n\
                     WAIT WAIT_SECONDS FOCUS EXPOSURE_US GAIN FPS BINNING ROI MAX_ROI\n\
                     SLEW TARGET TRACKING TRACK_RATE DITHER WAIT_GUIDING IF_SAFE\n\
                     WAIT_ALTITUDE WAIT_TIME WAIT_DEVICE CENTER PARK UNPARK ABORT_SLEW\n\
                     ROTATE DOME_OPEN DOME_CLOSE DOME_PARK DOME_HOME DOME_AZ\n\
                     COVER_OPEN COVER_CLOSE FLAT_ON FLAT_OFF SWITCH_VALUE\n\
                     GROUP REPEAT PARALLEL ON_CAPTURE ON_FILTER UNTIL_UTC END",
                );
            });
    }

    pub fn try_recv_action(&self) -> Option<SequenceActionRequest> {
        self.runner.as_ref()?.try_recv_action()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn cancel(&self) {
        if let Some(runner) = &self.runner {
            runner.cancel();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.runner
            .as_ref()
            .is_some_and(SequenceRunner::is_cancelled)
    }

    pub fn set_output_directory(&mut self, path: PathBuf) {
        if !self.active {
            self.output_directory = path;
        }
    }

    pub fn start_script(&mut self, script: String) -> Result<(), String> {
        if self.active {
            return Err("A sequence is already running".to_owned());
        }
        self.script = script;
        self.start_with_resume(None)
    }

    pub fn resume_from_manifest(&mut self, path: impl AsRef<Path>) -> Result<(), String> {
        if self.active {
            return Err("A sequence is already running".to_owned());
        }
        let source_path = path.as_ref().to_path_buf();
        let manifest =
            SequenceRunManifest::load(&source_path).map_err(|error| error.to_string())?;
        let (_, point, trigger_counts) =
            manifest.resume_spec().map_err(|error| error.to_string())?;
        let output_directory = PathBuf::from(&manifest.output_directory);
        self.script = manifest.script_text;
        self.start_with_resume(Some(ResumeRequest {
            source_path,
            point,
            trigger_counts,
            output_directory,
        }))
    }

    pub fn script(&self) -> &str {
        &self.script
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn poll_background(&mut self) {
        self.poll_events();
    }

    fn start(&mut self) {
        if let Err(error) = self.start_with_resume(None) {
            self.status = error;
        }
    }

    fn start_with_resume(&mut self, resume: Option<ResumeRequest>) -> Result<(), String> {
        let output_directory = resume.as_ref().map_or_else(
            || self.output_directory.clone(),
            |resume| resume.output_directory.clone(),
        );
        let runner = SequenceRunner::spawn(self.script.clone(), output_directory, 0, resume)?;
        self.runner = Some(runner);
        self.active = true;
        self.status = "序列已启动".to_owned();
        self.running_step.clear();
        self.last_result = None;
        self.manifest_path = None;
        Ok(())
    }

    fn poll_events(&mut self) {
        let mut finished = false;
        while let Some(event) = self
            .runner
            .as_ref()
            .and_then(SequenceRunner::try_recv_event)
        {
            match event {
                SequenceEvent::Progress {
                    label,
                    cycle,
                    cycles,
                } => {
                    self.running_step = format!("{label} · 周期 {cycle}/{cycles}");
                }
                SequenceEvent::Checkpoint {
                    completed_steps,
                    cycle,
                    step,
                } => {
                    self.status = format!(
                        "运行中 · 安全点 {completed_steps} · 循环 {} · 步骤 {}",
                        cycle + 1,
                        step + 1
                    );
                }
                SequenceEvent::JournalError(error) => {
                    self.status = format!("运行清单写入失败：{error}");
                }
                SequenceEvent::Finished {
                    result,
                    manifest_path,
                } => {
                    self.active = false;
                    self.status = if result.completed {
                        "序列完成".to_owned()
                    } else if result.cancelled {
                        "序列已取消".to_owned()
                    } else {
                        format!("序列失败：{}", result.message)
                    };
                    self.running_step.clear();
                    self.last_result = Some(result);
                    self.manifest_path = Some(manifest_path);
                    finished = true;
                }
            }
        }
        if finished {
            self.runner = None;
        }
    }

    fn example_script() -> &'static str {
        "# 10-frame capture after camera configuration\nCYCLES 1\nRETRIES 2\nFILTER 0\nEXPOSURE_US 10000\nGAIN 0\nFPS 30\nBINNING 1\nMAX_ROI\nCAPTURE_FRAMES 10\n"
    }
}
