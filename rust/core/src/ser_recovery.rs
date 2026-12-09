use crate::ser::{SerColorId, SerFormat};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const HEADER_SIZE: u64 = 178;
const BYTE_ORDER_OFFSET: u64 = 22;
const FRAME_COUNT_OFFSET: u64 = 38;

#[derive(Debug, Clone)]
pub struct SerFileInspection {
    pub valid_header: bool,
    pub finalized: bool,
    pub has_timestamp_trailer: bool,
    pub format: SerFormat,
    pub declared_frames: u32,
    pub recoverable_frames: u64,
    pub trailing_partial_bytes: u64,
    pub message: String,
}

impl Default for SerFileInspection {
    fn default() -> Self {
        Self {
            valid_header: false,
            finalized: false,
            has_timestamp_trailer: false,
            format: SerFormat {
                width: 0,
                height: 0,
                pixel_depth_per_plane: 0,
                color_id: SerColorId::Mono,
                little_endian_pixels: true,
            },
            declared_frames: 0,
            recoverable_frames: 0,
            trailing_partial_bytes: 0,
            message: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerRepairResult {
    pub repaired: bool,
    pub recovered_frames: u32,
    pub discarded_bytes: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerByteOrderRepairResult {
    pub changed: bool,
    pub message: String,
}

pub fn inspect_ser_file(path: impl AsRef<Path>) -> SerFileInspection {
    inspect_ser_file_impl(path.as_ref())
}

fn inspect_ser_file_impl(path: &Path) -> SerFileInspection {
    let mut result = SerFileInspection::default();
    let file_size = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) => {
            result.message = format!("unable to read SER file size: {error}");
            return result;
        }
    };
    if file_size < HEADER_SIZE {
        result.message = "file is smaller than the SER header".to_owned();
        return result;
    }
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) => {
            result.message = format!("unable to open SER file: {error}");
            return result;
        }
    };
    let mut identifier = [0_u8; 14];
    if let Err(error) = file.read_exact(&mut identifier) {
        result.message = format!("unable to read SER identifier: {error}");
        return result;
    }
    if &identifier != b"LUCAM-RECORDER" {
        result.message = "SER identifier is invalid".to_owned();
        return result;
    }
    if let Err(message) = read_u32(&mut file) {
        result.message = message;
        return result;
    }
    let color_id = match read_u32(&mut file) {
        Ok(value) => value,
        Err(message) => {
            result.message = message;
            return result;
        }
    };
    let little_endian_marker = match read_u32(&mut file) {
        Ok(value) => value,
        Err(message) => {
            result.message = message;
            return result;
        }
    };
    if little_endian_marker > 1 {
        result.message = "SER byte-order marker is invalid".to_owned();
        return result;
    }
    let width = match read_u32(&mut file) {
        Ok(value) => value,
        Err(message) => {
            result.message = message;
            return result;
        }
    };
    let height = match read_u32(&mut file) {
        Ok(value) => value,
        Err(message) => {
            result.message = message;
            return result;
        }
    };
    let pixel_depth = match read_u32(&mut file) {
        Ok(value) => value,
        Err(message) => {
            result.message = message;
            return result;
        }
    };
    let declared_frames = match read_u32(&mut file) {
        Ok(value) => value,
        Err(message) => {
            result.message = message;
            return result;
        }
    };
    let Some(color_id) = color_id_from_u32(color_id) else {
        result.message = "SER color id is unsupported".to_owned();
        return result;
    };
    result.format = SerFormat {
        width,
        height,
        pixel_depth_per_plane: pixel_depth,
        color_id,
        little_endian_pixels: little_endian_marker == 0,
    };
    let frame_bytes = match result.format.frame_bytes() {
        Ok(value) if value > 0 => value,
        _ => {
            result.message = "SER dimensions or pixel depth are invalid".to_owned();
            return result;
        }
    };
    result.valid_header = true;
    result.declared_frames = declared_frames;
    let data_bytes = file_size - HEADER_SIZE;
    if declared_frames > 0 {
        let declared_payload = u64::from(declared_frames).saturating_mul(frame_bytes);
        let with_timestamps = declared_payload.saturating_add(u64::from(declared_frames) * 8);
        result.has_timestamp_trailer = data_bytes == with_timestamps;
        result.finalized = data_bytes == declared_payload || result.has_timestamp_trailer;
        result.recoverable_frames = u64::from(declared_frames);
        result.trailing_partial_bytes = data_bytes.saturating_sub(with_timestamps);
        result.message = if result.finalized {
            "SER file is finalized".to_owned()
        } else {
            "SER frame count does not match file size".to_owned()
        };
        return result;
    }

    result.recoverable_frames = data_bytes / frame_bytes;
    result.trailing_partial_bytes = data_bytes % frame_bytes;
    result.message = if result.recoverable_frames > 0 {
        "incomplete SER contains recoverable frames".to_owned()
    } else {
        "incomplete SER contains no complete frames".to_owned()
    };
    result
}

pub fn repair_incomplete_ser_file(path: impl AsRef<Path>) -> SerRepairResult {
    let path = path.as_ref();
    let inspection = inspect_ser_file(path);
    if !inspection.valid_header {
        return SerRepairResult {
            repaired: false,
            recovered_frames: 0,
            discarded_bytes: 0,
            message: inspection.message,
        };
    }
    if inspection.finalized || inspection.declared_frames > 0 {
        return SerRepairResult {
            repaired: false,
            recovered_frames: inspection.declared_frames,
            discarded_bytes: 0,
            message: if inspection.finalized {
                "SER file is already finalized".to_owned()
            } else {
                "refusing to alter inconsistent finalized SER".to_owned()
            },
        };
    }
    let recovered_frames = u32::try_from(inspection.recoverable_frames).ok();
    let Some(recovered_frames) = recovered_frames.filter(|frames| *frames > 0) else {
        return SerRepairResult {
            repaired: false,
            recovered_frames: 0,
            discarded_bytes: inspection.trailing_partial_bytes,
            message: "no recoverable frame count can be written".to_owned(),
        };
    };
    let Ok(frame_bytes) = inspection.format.frame_bytes() else {
        return SerRepairResult {
            repaired: false,
            recovered_frames: 0,
            discarded_bytes: inspection.trailing_partial_bytes,
            message: "unable to calculate SER frame size".to_owned(),
        };
    };
    let repaired_size = HEADER_SIZE.saturating_add(u64::from(recovered_frames) * frame_bytes);
    if let Err(error) = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.set_len(repaired_size))
    {
        return SerRepairResult {
            repaired: false,
            recovered_frames: 0,
            discarded_bytes: inspection.trailing_partial_bytes,
            message: format!("unable to remove partial frame: {error}"),
        };
    }
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) => {
            return SerRepairResult {
                repaired: false,
                recovered_frames: 0,
                discarded_bytes: inspection.trailing_partial_bytes,
                message: format!("unable to reopen SER for frame-count repair: {error}"),
            };
        }
    };
    if let Err(error) = file
        .seek(SeekFrom::Start(FRAME_COUNT_OFFSET))
        .and_then(|_| file.write_all(&recovered_frames.to_le_bytes()))
        .and_then(|_| file.flush())
        .and_then(|_| file.sync_all())
    {
        return SerRepairResult {
            repaired: false,
            recovered_frames: 0,
            discarded_bytes: inspection.trailing_partial_bytes,
            message: format!("unable to write repaired SER frame count: {error}"),
        };
    }
    SerRepairResult {
        repaired: true,
        recovered_frames,
        discarded_bytes: inspection.trailing_partial_bytes,
        message: "recovered complete frames; timestamp trailer was unavailable".to_owned(),
    }
}

pub fn mark_ser_pixels_little_endian(path: impl AsRef<Path>) -> SerByteOrderRepairResult {
    let path = path.as_ref();
    let inspection = inspect_ser_file(path);
    if !inspection.valid_header {
        return SerByteOrderRepairResult {
            changed: false,
            message: inspection.message,
        };
    }
    if inspection.format.little_endian_pixels {
        return SerByteOrderRepairResult {
            changed: false,
            message: "SER is already marked as little-endian".to_owned(),
        };
    }
    let result = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .and_then(|mut file| {
            file.seek(SeekFrom::Start(BYTE_ORDER_OFFSET))?;
            file.write_all(&0_u32.to_le_bytes())?;
            file.flush()?;
            file.sync_all()
        });
    match result {
        Ok(()) => SerByteOrderRepairResult {
            changed: true,
            message: "marked little-endian without rewriting image frames".to_owned(),
        },
        Err(error) => SerByteOrderRepairResult {
            changed: false,
            message: format!("unable to write SER little-endian marker: {error}"),
        },
    }
}

fn read_u32(file: &mut File) -> Result<u32, String> {
    let mut bytes = [0_u8; 4];
    file.read_exact(&mut bytes)
        .map_err(|_| "SER header is truncated".to_owned())?;
    Ok(u32::from_le_bytes(bytes))
}

const fn color_id_from_u32(value: u32) -> Option<SerColorId> {
    match value {
        0 => Some(SerColorId::Mono),
        8 => Some(SerColorId::BayerRggb),
        9 => Some(SerColorId::BayerGrbg),
        10 => Some(SerColorId::BayerGbrg),
        11 => Some(SerColorId::BayerBggr),
        100 => Some(SerColorId::Rgb),
        101 => Some(SerColorId::Bgr),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ser::{SerMetadata, SerWriter};

    fn write_sample(path: &Path) {
        let mut writer = SerWriter::open(
            path,
            SerFormat {
                width: 4,
                height: 3,
                pixel_depth_per_plane: 8,
                color_id: SerColorId::Mono,
                little_endian_pixels: true,
            },
            SerMetadata::default(),
        )
        .unwrap();
        writer.append_frame(&[0x12; 12], 300).unwrap();
        writer.append_frame(&[0x34; 12], 400).unwrap();
        writer.close().unwrap();
    }

    #[test]
    fn inspects_finalized_and_repairs_incomplete_ser() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("capture.ser");
        write_sample(&path);
        let finalized = inspect_ser_file(&path);
        assert!(finalized.valid_header);
        assert!(finalized.finalized);
        assert!(finalized.has_timestamp_trailer);
        assert_eq!(finalized.declared_frames, 2);

        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(HEADER_SIZE + 24 + 5).unwrap();
        drop(file);
        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start(FRAME_COUNT_OFFSET)).unwrap();
        file.write_all(&0_u32.to_le_bytes()).unwrap();
        drop(file);

        let incomplete = inspect_ser_file(&path);
        assert!(incomplete.valid_header);
        assert!(!incomplete.finalized);
        assert_eq!(incomplete.recoverable_frames, 2);
        assert_eq!(incomplete.trailing_partial_bytes, 5);
        let repaired = repair_incomplete_ser_file(&path);
        assert!(repaired.repaired);
        assert_eq!(repaired.recovered_frames, 2);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), HEADER_SIZE + 24);
        let after = inspect_ser_file(&path);
        assert!(after.finalized);
        assert!(!after.has_timestamp_trailer);
    }

    #[test]
    fn repairs_only_the_historical_byte_order_marker() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("capture.ser");
        write_sample(&path);
        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start(BYTE_ORDER_OFFSET)).unwrap();
        file.write_all(&1_u32.to_le_bytes()).unwrap();
        drop(file);

        let legacy = inspect_ser_file(&path);
        assert!(legacy.valid_header);
        assert!(!legacy.format.little_endian_pixels);
        let repaired = mark_ser_pixels_little_endian(&path);
        assert!(repaired.changed);
        let normalized = inspect_ser_file(&path);
        assert!(normalized.valid_header);
        assert!(normalized.format.little_endian_pixels);
        assert_eq!(normalized.declared_frames, 2);
    }

    #[test]
    fn refuses_to_repair_a_file_without_complete_frames() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("empty.ser");
        let mut writer = SerWriter::open(
            &path,
            SerFormat {
                width: 10,
                height: 10,
                pixel_depth_per_plane: 8,
                color_id: SerColorId::Mono,
                little_endian_pixels: true,
            },
            SerMetadata::default(),
        )
        .unwrap();
        writer.close().unwrap();
        let result = repair_incomplete_ser_file(&path);
        assert!(!result.repaired);
        assert_eq!(result.recovered_frames, 0);
    }
}
