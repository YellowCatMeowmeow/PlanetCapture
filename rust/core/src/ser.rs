use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const HEADER_SIZE: u64 = 178;
const FRAME_COUNT_OFFSET: u64 = 38;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum SerColorId {
    Mono = 0,
    BayerRggb = 8,
    BayerGrbg = 9,
    BayerGbrg = 10,
    BayerBggr = 11,
    Rgb = 100,
    Bgr = 101,
}

impl SerColorId {
    fn channels(self) -> u64 {
        match self {
            Self::Rgb | Self::Bgr => 3,
            _ => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerFormat {
    pub width: u32,
    pub height: u32,
    pub pixel_depth_per_plane: u32,
    pub color_id: SerColorId,
    pub little_endian_pixels: bool,
}

impl SerFormat {
    pub fn frame_bytes(&self) -> Result<u64, SerError> {
        if self.width == 0 || self.height == 0 {
            return Err(SerError::InvalidDimensions);
        }
        if !(1..=16).contains(&self.pixel_depth_per_plane) {
            return Err(SerError::InvalidPixelDepth);
        }
        let bytes_per_plane = if self.pixel_depth_per_plane <= 8 {
            1
        } else {
            2
        };
        self.width
            .cast_unsigned()
            .checked_mul(self.height.cast_unsigned())
            .and_then(|value| value.checked_mul(bytes_per_plane))
            .and_then(|value| value.checked_mul(self.color_id.channels()))
            .ok_or(SerError::FrameSizeOverflow)
    }
}

#[derive(Debug, Clone, Default)]
pub struct SerMetadata {
    pub observer: String,
    pub instrument: String,
    pub telescope: String,
    pub camera: String,
    pub target: String,
    pub filter: String,
    pub session_note: String,
    pub exposure_microseconds: i64,
    pub gain: i64,
    pub binning: u32,
    pub start_time_local: u64,
    pub start_time_utc: u64,
}

#[derive(Debug)]
pub struct SerWriter {
    file: Option<File>,
    path: PathBuf,
    frame_bytes: u64,
    frame_count: u32,
    timestamps: VecDeque<u64>,
}

impl SerWriter {
    pub fn open(
        path: impl AsRef<Path>,
        format: SerFormat,
        metadata: SerMetadata,
    ) -> Result<Self, SerError> {
        let path = path.as_ref().to_path_buf();
        let frame_bytes = format.frame_bytes()?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| SerError::Create {
                path: path.clone(),
                error,
            })?;
        write_header(&mut file, &format, &metadata)?;
        Ok(Self {
            file: Some(file),
            path,
            frame_bytes,
            frame_count: 0,
            timestamps: VecDeque::new(),
        })
    }

    pub fn append_frame(&mut self, bytes: &[u8], timestamp: u64) -> Result<(), SerError> {
        if bytes.len() as u64 != self.frame_bytes {
            return Err(SerError::WrongFrameLength {
                expected: self.frame_bytes,
                actual: bytes.len(),
            });
        }
        if self.frame_count == u32::MAX {
            return Err(SerError::TooManyFrames);
        }
        let file = self.file.as_mut().ok_or(SerError::WriterClosed)?;
        file.write_all(bytes).map_err(SerError::Write)?;
        self.timestamps.push_back(timestamp);
        self.frame_count += 1;
        Ok(())
    }

    pub fn close(&mut self) -> Result<(), SerError> {
        let Some(mut file) = self.file.take() else {
            return Ok(());
        };
        for timestamp in self.timestamps.drain(..) {
            file.write_all(&timestamp.to_le_bytes())
                .map_err(SerError::Write)?;
        }
        file.seek(SeekFrom::Start(FRAME_COUNT_OFFSET))
            .map_err(SerError::Write)?;
        file.write_all(&self.frame_count.to_le_bytes())
            .map_err(SerError::Write)?;
        file.flush().map_err(SerError::Write)?;
        file.sync_all().map_err(SerError::Write)?;
        Ok(())
    }

    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }

    pub fn frame_bytes(&self) -> u64 {
        self.frame_bytes
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SerWriter {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn write_header(
    file: &mut File,
    format: &SerFormat,
    metadata: &SerMetadata,
) -> Result<(), SerError> {
    write_fixed_ascii(file, b"LUCAM-RECORDER", 14)?;
    write_u32(file, 0)?;
    write_u32(file, format.color_id as u32)?;
    write_u32(file, if format.little_endian_pixels { 0 } else { 1 })?;
    write_u32(file, format.width)?;
    write_u32(file, format.height)?;
    write_u32(file, format.pixel_depth_per_plane)?;
    write_u32(file, 0)?;
    write_fixed_ascii(file, metadata.observer.as_bytes(), 40)?;
    write_fixed_ascii(file, metadata.instrument.as_bytes(), 40)?;
    write_fixed_ascii(file, metadata.telescope.as_bytes(), 40)?;
    file.write_all(&metadata.start_time_local.to_le_bytes())
        .map_err(SerError::Write)?;
    file.write_all(&metadata.start_time_utc.to_le_bytes())
        .map_err(SerError::Write)?;
    let position = file.stream_position().map_err(SerError::Write)?;
    if position != HEADER_SIZE {
        return Err(SerError::InvalidHeaderSize(position));
    }
    Ok(())
}

fn write_fixed_ascii(file: &mut File, bytes: &[u8], size: usize) -> Result<(), SerError> {
    let mut field = vec![0_u8; size];
    let count = bytes.len().min(size);
    field[..count].copy_from_slice(&bytes[..count]);
    file.write_all(&field).map_err(SerError::Write)
}

fn write_u32(file: &mut File, value: u32) -> Result<(), SerError> {
    file.write_all(&value.to_le_bytes())
        .map_err(SerError::Write)
}

#[derive(Debug, thiserror::Error)]
pub enum SerError {
    #[error("SER dimensions must be non-zero")]
    InvalidDimensions,
    #[error("SER pixel depth must be in [1, 16]")]
    InvalidPixelDepth,
    #[error("SER frame size overflow")]
    FrameSizeOverflow,
    #[error("unable to create SER file {path}: {error}")]
    Create {
        path: PathBuf,
        #[source]
        error: std::io::Error,
    },
    #[error("frame byte count is {actual}, but SER requires {expected}")]
    WrongFrameLength { expected: u64, actual: usize },
    #[error("SER frame count exceeds the 32-bit format limit")]
    TooManyFrames,
    #[error("SER writer is closed")]
    WriterClosed,
    #[error("SER write failed: {0}")]
    Write(std::io::Error),
    #[error("internal SER header size is {0}, expected 178")]
    InvalidHeaderSize(u64),
}

trait CastUnsigned {
    fn cast_unsigned(self) -> u64;
}

impl CastUnsigned for u32 {
    fn cast_unsigned(self) -> u64 {
        self as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn writes_compatible_ser_header_and_timestamp_trailer() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("frame.ser");
        let mut writer = SerWriter::open(
            &path,
            SerFormat {
                width: 4,
                height: 3,
                pixel_depth_per_plane: 8,
                color_id: SerColorId::Mono,
                little_endian_pixels: true,
            },
            SerMetadata {
                observer: "Observer".to_owned(),
                instrument: "Simulator".to_owned(),
                telescope: "Test Scope".to_owned(),
                camera: "Simulator".to_owned(),
                target: "Jupiter".to_owned(),
                filter: "L".to_owned(),
                session_note: "test".to_owned(),
                exposure_microseconds: 10_000,
                gain: 100,
                binning: 1,
                start_time_local: 100,
                start_time_utc: 200,
            },
        )
        .unwrap();
        let mut first = vec![0_u8; 12];
        first[0] = 0x12;
        let mut second = vec![0_u8; 12];
        second[0] = 0x34;
        writer.append_frame(&first, 300).unwrap();
        writer.append_frame(&second, 400).unwrap();
        writer.close().unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 178 + 24 + 16);
        assert_eq!(&bytes[..14], b"LUCAM-RECORDER");
        assert_eq!(u32::from_le_bytes(bytes[18..22].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(bytes[22..26].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(bytes[26..30].try_into().unwrap()), 4);
        assert_eq!(u32::from_le_bytes(bytes[30..34].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(bytes[34..38].try_into().unwrap()), 8);
        assert_eq!(u32::from_le_bytes(bytes[38..42].try_into().unwrap()), 2);
        assert_eq!(bytes[178], 0x12);
        assert_eq!(
            u64::from_le_bytes(bytes[178 + 24..178 + 32].try_into().unwrap()),
            300
        );
        assert_eq!(
            u64::from_le_bytes(bytes[178 + 32..178 + 40].try_into().unwrap()),
            400
        );

        let mut file = File::open(path).unwrap();
        let mut first_pixel = [0_u8; 1];
        file.seek(SeekFrom::Start(178)).unwrap();
        file.read_exact(&mut first_pixel).unwrap();
        assert_eq!(first_pixel[0], 0x12);
    }

    #[test]
    fn refuses_to_overwrite() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("frame.ser");
        std::fs::write(&path, b"existing").unwrap();
        let result = SerWriter::open(
            path,
            SerFormat {
                width: 1,
                height: 1,
                pixel_depth_per_plane: 8,
                color_id: SerColorId::Mono,
                little_endian_pixels: true,
            },
            SerMetadata::default(),
        );
        assert!(matches!(result, Err(SerError::Create { .. })));
    }
}
