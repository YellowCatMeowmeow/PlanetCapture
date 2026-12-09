use crate::model::ProcessingStage;
use crate::scanner::sha256_file;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessingProfile {
    pub id: String,
    pub stage: ProcessingStage,
    pub name: String,
    pub path: PathBuf,
    #[serde(default)]
    pub source: PathBuf,
    pub sha256: String,
    #[serde(rename = "savedUtc")]
    pub saved_utc: String,
}

pub fn record_processing_profile(
    stage: ProcessingStage,
    name: &str,
    source: &Path,
    library: &Path,
) -> Result<ProcessingProfile, String> {
    if name.trim().is_empty() {
        return Err("请填写参数名称".to_owned());
    }
    let bytes = fs::read(source).map_err(|error| format!("无法读取软件保存的参数文件：{error}"))?;
    match stage {
        ProcessingStage::Stack => validate_as4_session(&bytes, source)?,
        ProcessingStage::Transit => {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| "请选择凌日软件保存的有效 JSON 参数文件".to_owned())?;
            if !value.is_object() {
                return Err("请选择凌日软件保存的有效 JSON 参数文件".to_owned());
            }
        }
    }
    fs::create_dir_all(library).map_err(|error| format!("无法创建参数库目录：{error}"))?;
    let id = Uuid::new_v4().simple().to_string();
    let extension = match stage {
        ProcessingStage::Stack => "as3",
        ProcessingStage::Transit => "json",
    };
    let path = library.join(format!("{id}.{extension}"));
    fs::write(&path, &bytes).map_err(|error| format!("参数快照保存失败：{error}"))?;
    let sha256 = sha256_bytes(&bytes);
    Ok(ProcessingProfile {
        id,
        stage,
        name: name.trim().to_owned(),
        path,
        source: fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf()),
        sha256,
        saved_utc: Utc::now().to_rfc3339(),
    })
}

pub fn verify_profile(profile: &ProcessingProfile, stage: ProcessingStage) -> Result<(), String> {
    if profile.stage != stage {
        return Err("参数预设与当前处理阶段不匹配".to_owned());
    }
    let actual = sha256_file(&profile.path)
        .map_err(|error| format!("日期参数预设缺失或无法读取：{error}"))?;
    if actual != profile.sha256 {
        return Err(format!(
            "日期参数预设文件已被修改，请重新记录并选择：{}",
            profile.path.display()
        ));
    }
    Ok(())
}

pub(crate) fn validate_as4_session(bytes: &[u8], source: &Path) -> Result<(), String> {
    let text = decode_ansi(bytes);
    let valid = text.contains("<AutoStakkert>")
        && text.contains("_as_version")
        && text.contains("_working_directory")
        && text.contains("Footer")
        && find_section(&text, "Files", "Settings").is_some();
    if !valid {
        return Err(format!(
            "请选择 AS4 通过 Save Session 保存的完整会话文件：{}",
            source.display()
        ));
    }
    Ok(())
}

pub(crate) fn decode_ansi(bytes: &[u8]) -> String {
    #[cfg(windows)]
    {
        if let Some(text) = windows_ansi_to_string(bytes) {
            return text;
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

pub(crate) fn encode_ansi(value: &str) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        if let Some(bytes) = string_to_windows_ansi(value) {
            return windows_ansi_to_string(&bytes)
                .filter(|round_trip| round_trip == value)
                .map(|_| bytes);
        }
    }
    Some(value.as_bytes().to_vec())
}

pub(crate) fn find_section(text: &str, start: &str, end: &str) -> Option<(usize, usize)> {
    let start_marker = format!("\n{start}");
    let end_marker = format!("\n{end}");
    let normalized = text.replace("\r\n", "\n");
    let start = normalized.find(&start_marker)?;
    let content_start = start + start_marker.len();
    let end = normalized[content_start..].find(&end_marker)? + content_start;
    Some((content_start, end))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    crate::scanner::hex(&hasher.finalize())
}

#[cfg(windows)]
fn windows_ansi_to_string(bytes: &[u8]) -> Option<String> {
    use windows_sys::Win32::Globalization::{CP_ACP, MB_ERR_INVALID_CHARS, MultiByteToWideChar};
    if bytes.is_empty() {
        return Some(String::new());
    }
    // SAFETY: The input buffer and output capacity satisfy the Windows API
    // contract. No pointer escapes this function.
    let length = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            bytes.len() as i32,
            std::ptr::null_mut(),
            0,
        )
    };
    if length <= 0 {
        return None;
    }
    let mut wide = vec![0_u16; length as usize];
    // SAFETY: `wide` has the exact capacity returned by the sizing call.
    let written = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            wide.len() as i32,
        )
    };
    if written <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&wide[..written as usize]))
}

#[cfg(windows)]
fn string_to_windows_ansi(value: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::Globalization::{CP_ACP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
    let wide: Vec<u16> = value.encode_utf16().collect();
    if wide.is_empty() {
        return Some(Vec::new());
    }
    let mut used_default = 0;
    // SAFETY: The UTF-16 input buffer is valid and the sizing call receives a
    // writable boolean output.
    let length = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            &mut used_default,
        )
    };
    if length <= 0 || used_default != 0 {
        return None;
    }
    let mut bytes = vec![0_u8; length as usize];
    used_default = 0;
    // SAFETY: `bytes` has the exact capacity returned by the sizing call.
    let written = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            bytes.as_mut_ptr(),
            bytes.len() as i32,
            std::ptr::null(),
            &mut used_default,
        )
    };
    if written <= 0 || used_default != 0 {
        return None;
    }
    bytes.truncate(written as usize);
    Some(bytes)
}
