use crate::frame::PixelFormat;
use chrono::{DateTime, Utc};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Default)]
pub struct FitsSequenceMetadata {
    pub observer: String,
    pub instrument: String,
    pub telescope: String,
}

#[derive(Debug)]
pub struct FitsSequenceWriter {
    base_path: PathBuf,
    width: u32,
    height: u32,
    pixel_format: PixelFormat,
    metadata: FitsSequenceMetadata,
    frame_count: u32,
    frame_bytes: usize,
}

impl FitsSequenceWriter {
    pub fn open(
        base_path: impl AsRef<Path>,
        width: u32,
        height: u32,
        pixel_format: PixelFormat,
        metadata: FitsSequenceMetadata,
    ) -> Result<Self, FitsError> {
        if width == 0 || height == 0 {
            return Err(FitsError::InvalidDimensions);
        }
        if !matches!(
            pixel_format,
            PixelFormat::Mono8 | PixelFormat::Raw8 | PixelFormat::Mono16 | PixelFormat::Raw16
        ) {
            return Err(FitsError::UnsupportedPixelFormat);
        }
        let frame_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|value| value.checked_mul(pixel_format.bytes_per_pixel() as usize))
            .ok_or(FitsError::FrameSizeOverflow)?;
        Ok(Self {
            base_path: base_path.as_ref().to_path_buf(),
            width,
            height,
            pixel_format,
            metadata,
            frame_count: 0,
            frame_bytes,
        })
    }

    pub fn append_frame(&mut self, frame: &[u8], utc: SystemTime) -> Result<(), FitsError> {
        if frame.len() < self.frame_bytes {
            return Err(FitsError::WrongFrameLength {
                expected: self.frame_bytes,
                actual: frame.len(),
            });
        }
        let one_based = self
            .frame_count
            .checked_add(1)
            .ok_or(FitsError::TooManyFrames)?;
        let path = self.frame_path(one_based);
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| FitsError::Create {
                path: path.clone(),
                error,
            })?;
        let sixteen_bit = matches!(self.pixel_format, PixelFormat::Mono16 | PixelFormat::Raw16);
        let mut header = String::new();
        header.push_str(&card("SIMPLE", &scalar("T"), "conforms to FITS standard"));
        header.push_str(&card(
            "BITPIX",
            &scalar(if sixteen_bit { "16" } else { "8" }),
            "",
        ));
        header.push_str(&card("NAXIS", &scalar("2"), ""));
        header.push_str(&card("NAXIS1", &scalar(&self.width.to_string()), ""));
        header.push_str(&card("NAXIS2", &scalar(&self.height.to_string()), ""));
        header.push_str(&card("EXTEND", &scalar("T"), ""));
        if sixteen_bit {
            header.push_str(&card("BZERO", &scalar("32768"), ""));
            header.push_str(&card("BSCALE", &scalar("1"), ""));
        }
        let date = DateTime::<Utc>::from(utc)
            .format("%Y-%m-%dT%H:%M:%S%.3f")
            .to_string();
        header.push_str(&card("DATE-OBS", &fits_string(&date), ""));
        if !self.metadata.observer.is_empty() {
            header.push_str(&card("OBSERVER", &fits_string(&self.metadata.observer), ""));
        }
        if !self.metadata.instrument.is_empty() {
            header.push_str(&card(
                "INSTRUME",
                &fits_string(&self.metadata.instrument),
                "",
            ));
        }
        if !self.metadata.telescope.is_empty() {
            header.push_str(&card(
                "TELESCOP",
                &fits_string(&self.metadata.telescope),
                "",
            ));
        }
        header.push_str(&card("END", "", ""));
        output
            .write_all(header.as_bytes())
            .map_err(FitsError::Write)?;
        write_padding(&mut output, header.len(), b' ')?;
        if sixteen_bit {
            let mut converted = Vec::with_capacity(self.frame_bytes);
            for pair in frame[..self.frame_bytes].as_chunks::<2>().0 {
                let value = u16::from_le_bytes([pair[0], pair[1]]) ^ 0x8000;
                converted.extend_from_slice(&value.to_be_bytes());
            }
            output.write_all(&converted).map_err(FitsError::Write)?;
        } else {
            output
                .write_all(&frame[..self.frame_bytes])
                .map_err(FitsError::Write)?;
        }
        write_padding(&mut output, self.frame_bytes, b'\0')?;
        output.flush().map_err(FitsError::Write)?;
        self.frame_count = one_based;
        Ok(())
    }

    pub fn close(&mut self) {}

    pub const fn frame_count(&self) -> u32 {
        self.frame_count
    }

    pub const fn expected_frame_bytes(&self) -> usize {
        self.frame_bytes
    }

    fn frame_path(&self, one_based: u32) -> PathBuf {
        let parent = self.base_path.parent().unwrap_or_else(|| Path::new("."));
        let stem = self
            .base_path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("PlanetCapture");
        parent.join(format!("{stem}_{one_based:06}.fits"))
    }
}

fn card(key: &str, value: &str, comment: &str) -> String {
    let mut result = format!("{key:<8}");
    if !value.is_empty() {
        result.push_str("= ");
        result.push_str(value);
    }
    if !comment.is_empty() {
        result.push_str(" / ");
        result.push_str(comment);
    }
    result = result
        .chars()
        .map(
            |character| {
                if character.is_ascii() { character } else { '?' }
            },
        )
        .collect();
    result.truncate(80);
    while result.len() < 80 {
        result.push(' ');
    }
    result
}

fn scalar(value: &str) -> String {
    format!("{value:>20}")
}

fn fits_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn write_padding(file: &mut File, bytes: usize, fill: u8) -> Result<(), FitsError> {
    let padding = (2880 - bytes % 2880) % 2880;
    file.write_all(&vec![fill; padding])
        .map_err(FitsError::Write)
}

#[derive(Debug, thiserror::Error)]
pub enum FitsError {
    #[error("FITS dimensions must be non-zero")]
    InvalidDimensions,
    #[error("FITS sequence supports mono/raw 8/16-bit frames")]
    UnsupportedPixelFormat,
    #[error("FITS frame size overflow")]
    FrameSizeOverflow,
    #[error("FITS frame size is {actual}, expected {expected}")]
    WrongFrameLength { expected: usize, actual: usize },
    #[error("FITS frame count overflow")]
    TooManyFrames,
    #[error("unable to create FITS frame {path}: {error}")]
    Create {
        path: PathBuf,
        #[source]
        error: std::io::Error,
    },
    #[error("FITS write failed: {0}")]
    Write(std::io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn writes_standard_2880_byte_fits_blocks() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = FitsSequenceWriter::open(
            directory.path().join("capture.fits"),
            8,
            6,
            PixelFormat::Mono8,
            FitsSequenceMetadata {
                observer: "tester".to_owned(),
                instrument: "simulator".to_owned(),
                telescope: "test scope".to_owned(),
            },
        )
        .unwrap();
        let frame = (0_u8..48).collect::<Vec<_>>();
        writer.append_frame(&frame, SystemTime::now()).unwrap();
        writer.close();
        let path = directory.path().join("capture_000001.fits");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 5760);
        let mut file = File::open(path).unwrap();
        let mut header = vec![0_u8; 2880];
        file.read_exact(&mut header).unwrap();
        assert!(header.starts_with(b"SIMPLE  =                    T"));
        assert_eq!(&header[80..110], b"BITPIX  =                    8");
    }

    #[test]
    fn converts_unsigned_16_bit_samples_to_fits_signed_order() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = FitsSequenceWriter::open(
            directory.path().join("capture.fits"),
            2,
            1,
            PixelFormat::Mono16,
            FitsSequenceMetadata::default(),
        )
        .unwrap();
        writer
            .append_frame(&[0x34, 0x12, 0xcd, 0xab], SystemTime::now())
            .unwrap();
        let bytes = std::fs::read(directory.path().join("capture_000001.fits")).unwrap();
        let data = &bytes[2880..2884];
        assert_eq!(data, &[0x92, 0x34, 0x2b, 0xcd]);
    }
}
