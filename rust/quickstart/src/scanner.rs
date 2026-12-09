use crate::model::{ObjectKind, ProcessingInput, ProcessingJob, ProcessingStage, ScanResult};
use atomicwrites::{AllowOverwrite, AtomicFile};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StateEntry {
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub modified: i64,
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub source: PathBuf,
    #[serde(default)]
    pub outputs: Vec<PathBuf>,
    #[serde(default, rename = "batchId")]
    pub batch_id: String,
    #[serde(default, rename = "profileId")]
    pub profile_id: String,
    #[serde(default, rename = "parameterSha256")]
    pub parameter_sha256: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default, rename = "completedUtc")]
    pub completed_utc: String,
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

pub fn read_json(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| Value::Object(Default::default()))
}

pub fn save_json_atomic(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法建立状态目录 {}：{error}", parent.display()))?;
    }
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    AtomicFile::new(path, AllowOverwrite)
        .write(|file| file.write_all(&bytes))
        .map_err(|error| format!("无法原子写入 {}：{error}", path.display()))
}

pub fn scan_capture_root(
    root: &Path,
    transit_subfolder: &str,
    solar_names: &[String],
) -> ScanResult {
    let mut result = ScanResult::default();
    if !root.is_dir() {
        result.error = "拍摄主文件夹不存在".to_owned();
        return result;
    }
    if !valid_subfolder(transit_subfolder) {
        result.error = "凌日结果子目录应为单个文件夹名，例如 SE".to_owned();
        return result;
    }
    let registry: HashMap<String, StateEntry> =
        serde_json::from_value(read_json(&root.join(".quickstart").join("state.json")))
            .unwrap_or_default();
    let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut jobs_by_id: HashMap<String, usize> = HashMap::new();
    let mut summary_cache: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    let mut visited = HashSet::new();
    visit_capture_directory(
        &canonical_root,
        &canonical_root,
        transit_subfolder,
        solar_names,
        &registry,
        &mut summary_cache,
        &mut jobs_by_id,
        &mut result,
        &mut visited,
    );
    result.jobs.sort_by(|left, right| {
        left.source
            .to_string_lossy()
            .to_lowercase()
            .cmp(&right.source.to_string_lossy().to_lowercase())
            .then_with(|| stage_rank(left.stage).cmp(&stage_rank(right.stage)))
    });
    result
}

const fn stage_rank(stage: ProcessingStage) -> u8 {
    match stage {
        ProcessingStage::Stack => 0,
        ProcessingStage::Transit => 1,
    }
}

#[allow(clippy::too_many_arguments)]
fn visit_capture_directory(
    root: &Path,
    directory: &Path,
    transit_subfolder: &str,
    solar_names: &[String],
    registry: &HashMap<String, StateEntry>,
    summary_cache: &mut HashMap<PathBuf, Vec<PathBuf>>,
    jobs_by_id: &mut HashMap<String, usize>,
    result: &mut ScanResult,
    visited: &mut HashSet<PathBuf>,
) {
    if !result.error.is_empty() || !visited.insert(directory.to_path_buf()) {
        return;
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            result.error = format!("目录不可读：{}（{error}）", directory.display());
            return;
        }
    };
    let mut files = Vec::new();
    let mut directories = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_file() {
            files.push(entry.path());
        } else if file_type.is_dir() {
            directories.push(entry.path());
        }
    }
    files.sort_by_key(|path| path.to_string_lossy().to_lowercase());
    for source in files {
        if !is_raw_capture(&source) {
            continue;
        }
        result.sources += 1;
        let metadata_value = read_json(&append_suffix(&source, ".json"));
        let metadata_target = metadata_value
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let classification = format!("{} {metadata_target}", source.display());
        let solar = solar_names.iter().any(|name| {
            let name = name.trim();
            !name.is_empty() && contains_case_insensitive(&classification, name)
        });
        let lunar = is_lunar_name(&classification);
        let target = capture_target(root, &source, &classification, solar_names);
        for stage in [ProcessingStage::Stack, ProcessingStage::Transit] {
            if stage == ProcessingStage::Transit
                && (!solar
                    || !source
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("ser")))
            {
                continue;
            }
            let input_id = processing_key(root, &source, stage_slug(stage));
            let mut done = state_entry_done(registry.get(&input_id), &source);
            if !done && stage == ProcessingStage::Stack {
                done = legacy_stack_exists(&source);
            }
            if !done && stage == ProcessingStage::Transit {
                let legacy_folder = directory.join(transit_subfolder);
                let summaries = summary_cache
                    .entry(legacy_folder.clone())
                    .or_insert_with(|| legacy_transit_summaries(&legacy_folder));
                done = summaries.iter().any(|summary| {
                    modified_ms(summary) >= modified_ms(&source)
                        && transit_summary_success(
                            summary,
                            source
                                .file_name()
                                .map_or_else(String::new, |name| {
                                    name.to_string_lossy().into_owned()
                                })
                                .as_str(),
                        )
                });
            }
            if done {
                if stage == ProcessingStage::Stack {
                    result.stacked += 1;
                } else {
                    result.transit_done += 1;
                }
                continue;
            }
            let folder = date_folder(root, &source);
            let object_kind = if solar {
                ObjectKind::Solar
            } else if lunar {
                ObjectKind::Lunar
            } else {
                ObjectKind::Planet
            };
            let batch_id = processing_key(
                root,
                &folder,
                &format!("date|{}|{}", target, stage_slug(stage)),
            );
            let batch_index = *jobs_by_id.entry(batch_id.clone()).or_insert_with(|| {
                let index = result.jobs.len();
                result.jobs.push(ProcessingJob {
                    id: batch_id,
                    source: folder,
                    stage,
                    target: target.clone(),
                    object_kind,
                    state: "pending".to_owned(),
                    message: String::new(),
                    result: String::new(),
                    profile_id: String::new(),
                    size: 0,
                    modified: 0,
                    inputs: Vec::new(),
                    enabled: true,
                });
                index
            });
            result.jobs[batch_index].inputs.push(ProcessingInput {
                id: input_id,
                source: source.clone(),
                size: source.metadata().map_or(0, |metadata| metadata.len()),
                modified: modified_ms(&source),
                alias: None,
                staged: None,
            });
        }
    }
    directories.sort_by_key(|path| path.to_string_lossy().to_lowercase());
    for child in directories {
        let Some(name) = child.file_name().map(|name| name.to_string_lossy()) else {
            continue;
        };
        if name.starts_with('.')
            || name.eq_ignore_ascii_case(transit_subfolder)
            || name.eq_ignore_ascii_case("QuickStart_Results")
            || name.to_lowercase().starts_with("as_")
        {
            continue;
        }
        visit_capture_directory(
            root,
            &child,
            transit_subfolder,
            solar_names,
            registry,
            summary_cache,
            jobs_by_id,
            result,
            visited,
        );
        if !result.error.is_empty() {
            return;
        }
    }
}

pub fn is_processing_job_complete(root: &Path, job: &ProcessingJob) -> bool {
    let registry: HashMap<String, StateEntry> =
        serde_json::from_value(read_json(&root.join(".quickstart").join("state.json")))
            .unwrap_or_default();
    job.inputs_or_self().iter().all(|input| {
        same_input(input)
            && registry.get(&input.id).is_some_and(|entry| {
                state_entry_done_for_stage(Some(entry), &input.source, stage_slug(job.stage))
            })
    })
}

pub fn processing_inputs_valid(root: &Path, job: &ProcessingJob) -> bool {
    let Ok(root) = fs::canonicalize(root) else {
        return false;
    };
    job.inputs_or_self().iter().all(|input| {
        if !same_input(input) {
            return false;
        }
        let Ok(source) = fs::canonicalize(&input.source) else {
            return false;
        };
        let Ok(relative) = source.strip_prefix(&root) else {
            return false;
        };
        !relative
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    })
}

pub(crate) fn same_input(input: &ProcessingInput) -> bool {
    fs::metadata(&input.source).is_ok_and(|metadata| {
        metadata.is_file()
            && metadata.len() == input.size
            && modified_ms(&input.source) == input.modified
    })
}

pub(crate) fn modified_ms(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| {
            duration.as_millis().min(i64::MAX as u128) as i64
        })
}

pub(crate) fn processing_key(root: &Path, path: &Path, stage: &str) -> String {
    let relative = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .to_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(relative.as_bytes());
    hasher.update(b"|");
    hasher.update(stage.as_bytes());
    hex(&hasher.finalize())
}

pub(crate) fn state_entry_done(entry: Option<&StateEntry>, source: &Path) -> bool {
    let Some(entry) = entry else {
        return false;
    };
    let Ok(metadata) = fs::metadata(source) else {
        return false;
    };
    entry.size == metadata.len()
        && entry.modified == modified_ms(source)
        && !entry.outputs.is_empty()
        && entry
            .outputs
            .iter()
            .all(|path| fs::metadata(path).is_ok_and(|metadata| metadata.len() > 0))
}

pub(crate) fn state_entry_done_for_stage(
    entry: Option<&StateEntry>,
    source: &Path,
    stage: &str,
) -> bool {
    state_entry_done(entry, source)
        && entry.is_some_and(|entry| entry.stage.eq_ignore_ascii_case(stage))
}

pub(crate) fn output_images(folder: &Path) -> Vec<PathBuf> {
    collect_files(folder, is_image)
}

pub(crate) fn legacy_transit_summaries(folder: &Path) -> Vec<PathBuf> {
    collect_files(folder, |path| {
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("batch_summary.csv"))
    })
}

pub(crate) fn transit_summary_success(path: &Path, source_name: &str) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return false;
    }
    let payload = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let text = String::from_utf8_lossy(payload);
    let mut lines = text.lines();
    let Some(header) = lines.next() else {
        return false;
    };
    let headers = parse_csv_row(header);
    for line in lines {
        let fields = parse_csv_row(line);
        let matches = fields.iter().any(|field| {
            Path::new(&field.replace('\\', "/"))
                .file_name()
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(source_name))
        });
        if matches && successful_transit_row(&fields, &headers) {
            return true;
        }
    }
    false
}

pub(crate) fn parse_csv_row(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '"' {
            if quoted && chars.peek() == Some(&'"') {
                field.push('"');
                chars.next();
            } else {
                quoted = !quoted;
            }
        } else if character == ',' && !quoted {
            fields.push(std::mem::take(&mut field));
        } else {
            field.push(character);
        }
    }
    fields.push(field);
    fields
}

fn successful_transit_row(fields: &[String], headers: &[String]) -> bool {
    headers
        .iter()
        .position(|header| header.trim().eq_ignore_ascii_case("status"))
        .and_then(|index| fields.get(index))
        .is_some_and(|status| {
            matches!(
                status.trim().to_lowercase().as_str(),
                "ok" | "success" | "completed" | "skipped" | "skip" | "跳过" | "完成"
            )
        })
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

fn collect_files(folder: &Path, predicate: impl Fn(&Path) -> bool + Copy) -> Vec<PathBuf> {
    let mut result = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() && predicate(&path) {
                result.push(path);
            }
        }
    }
    result.sort_by_key(|path| path.to_string_lossy().to_lowercase());
    result
}

fn legacy_stack_exists(source: &Path) -> bool {
    let Some(parent) = source.parent() else {
        return false;
    };
    let stem = source
        .file_stem()
        .map_or_else(String::new, |value| value.to_string_lossy().into_owned());
    let mut folders = vec![parent.to_path_buf()];
    if let Ok(entries) = fs::read_dir(parent) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().to_lowercase().starts_with("as_"))
            {
                folders.push(path);
            }
        }
    }
    let source_modified = modified_ms(source);
    folders.into_iter().any(|folder| {
        collect_files(&folder, is_image)
            .into_iter()
            .any(|candidate| {
                let name = candidate
                    .file_stem()
                    .map_or_else(String::new, |value| value.to_string_lossy().into_owned());
                modified_ms(&candidate) >= source_modified
                    && (name.eq_ignore_ascii_case(&stem)
                        || starts_with_case_insensitive(&name, &format!("{stem}_"))
                        || starts_with_case_insensitive(&name, &format!("{stem}.")))
            })
    })
}

fn date_folder(root: &Path, source: &Path) -> PathBuf {
    if let Some(root_name) = root.file_name()
        && looks_like_date(&root_name.to_string_lossy())
    {
        return root.to_path_buf();
    }
    let relative_parent = source
        .parent()
        .and_then(|parent| parent.strip_prefix(root).ok());
    let mut path = root.to_path_buf();
    if let Some(relative_parent) = relative_parent {
        for component in relative_parent.components() {
            path.push(component.as_os_str());
            if looks_like_date(&component.as_os_str().to_string_lossy()) {
                return path;
            }
        }
    }
    source.parent().unwrap_or(root).to_path_buf()
}

fn looks_like_date(value: &str) -> bool {
    static DATE: OnceLock<Regex> = OnceLock::new();
    DATE.get_or_init(|| {
        Regex::new(
            r"(?:^|[^0-9])(?:19|20)[0-9]{2}(?:[-_.年]?[01]?[0-9])(?:[-_.月]?[0-3]?[0-9])(?:日|$|[^0-9])",
        )
        .expect("constant date regex")
    })
    .is_match(value)
}

fn capture_target(
    root: &Path,
    source: &Path,
    classification: &str,
    solar_names: &[String],
) -> String {
    let relative = source
        .strip_prefix(root)
        .unwrap_or(source)
        .to_string_lossy()
        .replace('\\', "/");
    let fallback = relative
        .split('/')
        .next()
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            root.file_name().map_or_else(
                || "未知天体".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            )
        });
    let mut names: Vec<String> = solar_names.to_vec();
    names.extend(
        [
            "月球",
            "月面",
            "月亮",
            "Moon",
            "Lunar",
            "木星",
            "Jupiter",
            "土星",
            "Saturn",
            "火星",
            "Mars",
            "金星",
            "Venus",
            "水星",
            "Mercury",
            "天王星",
            "Uranus",
            "海王星",
            "Neptune",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    for part in source
        .parent()
        .unwrap_or(root)
        .to_string_lossy()
        .replace('\\', "/")
        .split('/')
    {
        for name in &names {
            if !name.trim().is_empty() && contains_case_insensitive(part, name.trim()) {
                return part.to_owned();
            }
        }
    }
    for name in names {
        if !name.trim().is_empty() && contains_case_insensitive(classification, name.trim()) {
            return name;
        }
    }
    fallback
}

fn is_lunar_name(text: &str) -> bool {
    ["月球", "月面", "月亮", "moon", "lunar", "/月/"]
        .iter()
        .any(|name| contains_case_insensitive(text, name))
}

fn contains_case_insensitive(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn starts_with_case_insensitive(value: &str, prefix: &str) -> bool {
    value.to_lowercase().starts_with(&prefix.to_lowercase())
}

fn is_raw_capture(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("ser") || extension.eq_ignore_ascii_case("avi")
    })
}

fn is_image(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["tif", "tiff", "fit", "fits", "png"]
            .iter()
            .any(|candidate| extension.eq_ignore_ascii_case(candidate))
    }) && fs::metadata(path).is_ok_and(|metadata| metadata.len() > 0)
}

fn valid_subfolder(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
}

const fn stage_slug(stage: ProcessingStage) -> &'static str {
    match stage {
        ProcessingStage::Stack => "stack",
        ProcessingStage::Transit => "transit",
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    result
}

pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}
