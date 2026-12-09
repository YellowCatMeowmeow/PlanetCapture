use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct StoragePreflightResult {
    pub ready: bool,
    pub directory: PathBuf,
    pub available_bytes: u64,
    pub required_bytes: u64,
    pub estimated_seconds_available: f64,
    pub message: String,
}

pub fn inspect_capture_target(
    output_file: impl AsRef<Path>,
    bytes_per_second: u64,
    reserve_bytes: u64,
    requested_seconds: f64,
) -> StoragePreflightResult {
    let output_file = output_file.as_ref();
    let directory = output_file
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let mut result = StoragePreflightResult {
        ready: false,
        directory: directory.clone(),
        available_bytes: 0,
        required_bytes: 0,
        estimated_seconds_available: 0.0,
        message: String::new(),
    };
    if !directory.is_dir() {
        result.message = "capture directory does not exist".to_owned();
        return result;
    }
    let Ok(available) = available_space(&directory) else {
        result.message = "unable to query free disk space".to_owned();
        return result;
    };
    result.available_bytes = available;
    let requested_seconds = if requested_seconds.is_finite() && requested_seconds > 0.0 {
        requested_seconds
    } else {
        0.0
    };
    let capture_bytes = (bytes_per_second as f64 * requested_seconds).ceil();
    result.required_bytes = capture_bytes.min(u64::MAX as f64).max(0.0) as u64 + reserve_bytes;
    result.estimated_seconds_available = if bytes_per_second == 0 {
        f64::INFINITY
    } else {
        available as f64 / bytes_per_second as f64
    };
    result.ready = available >= result.required_bytes;
    result.message = if result.ready {
        "capture target has sufficient free space".to_owned()
    } else {
        "insufficient free space for requested capture and reserve".to_owned()
    };
    result
}

pub fn estimate_buffer_seconds(
    available_frame_slots: usize,
    bytes_per_frame: usize,
    frames_per_second: f64,
) -> f64 {
    if bytes_per_frame == 0 || !frames_per_second.is_finite() || frames_per_second <= 0.0 {
        return 0.0;
    }
    available_frame_slots as f64 / frames_per_second
}

#[derive(Debug, Clone)]
pub struct StorageBenchmarkResult {
    pub completed: bool,
    pub cancelled: bool,
    pub bytes_written: u64,
    pub seconds: f64,
    pub megabytes_per_second: f64,
    pub safe_megabytes_per_second: f64,
    pub sustainable_frames_per_second: f64,
    pub message: String,
}

pub fn benchmark_capture_storage(
    directory: impl AsRef<Path>,
    test_bytes: u64,
    bytes_per_frame: u64,
    cancel: Arc<AtomicBool>,
) -> StorageBenchmarkResult {
    const MAXIMUM_TEST_BYTES: u64 = 1024 * 1024 * 1024;
    const CHUNK_BYTES: usize = 4 * 1024 * 1024;
    let directory = directory.as_ref();
    let mut result = StorageBenchmarkResult {
        completed: false,
        cancelled: false,
        bytes_written: 0,
        seconds: 0.0,
        megabytes_per_second: 0.0,
        safe_megabytes_per_second: 0.0,
        sustainable_frames_per_second: 0.0,
        message: String::new(),
    };
    if test_bytes == 0 || test_bytes > MAXIMUM_TEST_BYTES {
        result.message = "storage benchmark size is outside (0, 1 GiB]".to_owned();
        return result;
    }
    if !directory.is_dir() {
        result.message = "storage benchmark directory is unavailable".to_owned();
        return result;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = directory.join(format!(".planetcapture-benchmark-{stamp}.tmp"));
    let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(file) => file,
        Err(error) => {
            result.message = format!("unable to create storage benchmark file: {error}");
            return result;
        }
    };
    let chunk = vec![0_u8; CHUNK_BYTES];
    let started = Instant::now();
    while result.bytes_written < test_bytes && !cancel.load(Ordering::Acquire) {
        let remaining = (test_bytes - result.bytes_written) as usize;
        let count = remaining.min(chunk.len());
        if let Err(error) = file.write_all(&chunk[..count]) {
            result.message = format!("storage benchmark write failed: {error}");
            let _ = fs::remove_file(&path);
            return result;
        }
        result.bytes_written += count as u64;
    }
    if let Err(error) = file.flush().and_then(|_| file.sync_all()) {
        result.message = format!("storage benchmark flush failed: {error}");
        let _ = fs::remove_file(&path);
        return result;
    }
    drop(file);
    let _ = fs::remove_file(&path);
    result.seconds = started.elapsed().as_secs_f64();
    result.cancelled = cancel.load(Ordering::Acquire);
    result.completed = !result.cancelled && result.bytes_written == test_bytes;
    if result.seconds > 0.0 {
        result.megabytes_per_second =
            result.bytes_written as f64 / (1024.0 * 1024.0) / result.seconds;
        result.safe_megabytes_per_second = result.megabytes_per_second * 0.8;
        if bytes_per_frame > 0 {
            result.sustainable_frames_per_second =
                result.safe_megabytes_per_second * 1024.0 * 1024.0 / bytes_per_frame as f64;
        }
    }
    result.message = if result.cancelled {
        "storage benchmark cancelled".to_owned()
    } else {
        "storage benchmark completed".to_owned()
    };
    result
}

#[cfg(windows)]
fn available_space(directory: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let path = directory
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut available = 0_u64;
    // SAFETY: `path` is NUL-terminated and remains alive for the call. The
    // output pointers are either valid mutable u64 pointers or null as allowed
    // by GetDiskFreeSpaceExW.
    let success = unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if success == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(available)
    }
}

#[cfg(not(windows))]
fn available_space(_directory: &Path) -> std::io::Result<u64> {
    Err(std::io::Error::other(
        "free-space query is not implemented on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_sufficient_space_for_a_temporary_directory() {
        let directory = tempfile::tempdir().unwrap();
        let result = inspect_capture_target(directory.path().join("capture.ser"), 1024, 0, 1.0);
        assert!(result.ready);
        assert!(result.available_bytes >= 1024);
        assert_eq!(result.required_bytes, 1024);
    }

    #[test]
    fn benchmark_writes_and_removes_the_temporary_file() {
        let directory = tempfile::tempdir().unwrap();
        let result = benchmark_capture_storage(
            directory.path(),
            2 * 1024 * 1024,
            1024 * 1024,
            Arc::new(AtomicBool::new(false)),
        );
        assert!(result.completed);
        assert_eq!(result.bytes_written, 2 * 1024 * 1024);
        assert!(result.megabytes_per_second > 0.0);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }
}
