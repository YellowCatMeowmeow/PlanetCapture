use crate::frame::PixelFormat;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy)]
struct IndexEntry {
    offset: u32,
    size: u32,
}

#[derive(Debug)]
pub struct AviWriter {
    file: Option<File>,
    height: u32,
    row_bytes: u32,
    stored_row_bytes: u32,
    image_bytes: u32,
    frame_bytes: usize,
    frame_count: u32,
    swap_rgb: bool,
    riff_size_offset: u64,
    main_frame_count_offset: u64,
    stream_frame_count_offset: u64,
    movi_list_start: u64,
    movi_size_offset: u64,
    index: Vec<IndexEntry>,
    finalized: bool,
}

impl AviWriter {
    pub fn open(
        path: impl AsRef<Path>,
        width: u32,
        height: u32,
        pixel_format: PixelFormat,
        frames_per_second: f64,
    ) -> Result<Self, AviError> {
        if width == 0
            || height == 0
            || width > 32_767
            || height > 32_767
            || !frames_per_second.is_finite()
            || frames_per_second <= 0.0
        {
            return Err(AviError::InvalidFormat);
        }
        if !matches!(
            pixel_format,
            PixelFormat::Mono8 | PixelFormat::Raw8 | PixelFormat::Bgr24 | PixelFormat::Rgb24
        ) {
            return Err(AviError::UnsupportedPixelFormat);
        }
        let path = path.as_ref().to_path_buf();
        let bytes_per_pixel = if matches!(pixel_format, PixelFormat::Rgb24 | PixelFormat::Bgr24) {
            3
        } else {
            1
        };
        let row_bytes = width
            .checked_mul(bytes_per_pixel)
            .ok_or(AviError::FrameSizeOverflow)?;
        let stored_row_bytes = row_bytes
            .checked_add(3)
            .map(|value| value & !3)
            .ok_or(AviError::FrameSizeOverflow)?;
        let image_bytes = stored_row_bytes
            .checked_mul(height)
            .ok_or(AviError::FrameSizeOverflow)?;
        let frame_bytes = row_bytes
            .checked_mul(height)
            .map(|value| value as usize)
            .ok_or(AviError::FrameSizeOverflow)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| AviError::Create {
                path: path.clone(),
                error,
            })?;

        write_fourcc(&mut file, b"RIFF")?;
        let riff_size_offset = stream_position(&mut file)?;
        write_u32(&mut file, 0)?;
        write_fourcc(&mut file, b"AVI ")?;
        let hdrl_start = stream_position(&mut file)?;
        write_fourcc(&mut file, b"LIST")?;
        let hdrl_size_offset = stream_position(&mut file)?;
        write_u32(&mut file, 0)?;
        write_fourcc(&mut file, b"hdrl")?;

        write_fourcc(&mut file, b"avih")?;
        write_u32(&mut file, 56)?;
        write_u32(&mut file, (1_000_000.0 / frames_per_second).round() as u32)?;
        write_u32(
            &mut file,
            (image_bytes as f64 * frames_per_second)
                .min(u32::MAX as f64)
                .round() as u32,
        )?;
        write_u32(&mut file, 0)?;
        write_u32(&mut file, 0x10)?;
        let main_frame_count_offset = stream_position(&mut file)?;
        write_u32(&mut file, 0)?;
        write_u32(&mut file, 0)?;
        write_u32(&mut file, 1)?;
        write_u32(&mut file, image_bytes)?;
        write_u32(&mut file, width)?;
        write_u32(&mut file, height)?;
        for _ in 0..4 {
            write_u32(&mut file, 0)?;
        }

        let strl_start = stream_position(&mut file)?;
        write_fourcc(&mut file, b"LIST")?;
        let strl_size_offset = stream_position(&mut file)?;
        write_u32(&mut file, 0)?;
        write_fourcc(&mut file, b"strl")?;
        write_fourcc(&mut file, b"strh")?;
        write_u32(&mut file, 56)?;
        write_fourcc(&mut file, b"vids")?;
        write_fourcc(&mut file, b"DIB ")?;
        write_u32(&mut file, 0)?;
        write_u16(&mut file, 0)?;
        write_u16(&mut file, 0)?;
        write_u32(&mut file, 0)?;
        write_u32(&mut file, 1000)?;
        write_u32(&mut file, (frames_per_second * 1000.0).round() as u32)?;
        write_u32(&mut file, 0)?;
        let stream_frame_count_offset = stream_position(&mut file)?;
        write_u32(&mut file, 0)?;
        write_u32(&mut file, image_bytes)?;
        write_i32(&mut file, -1)?;
        write_u32(&mut file, 0)?;
        write_i16(&mut file, 0)?;
        write_i16(&mut file, 0)?;
        write_i16(&mut file, width.min(32_767) as i16)?;
        write_i16(&mut file, height.min(32_767) as i16)?;

        let palette_bytes = if bytes_per_pixel == 1 { 1024 } else { 0 };
        write_fourcc(&mut file, b"strf")?;
        write_u32(&mut file, 40 + palette_bytes)?;
        write_u32(&mut file, 40)?;
        write_i32(&mut file, width as i32)?;
        write_i32(&mut file, height as i32)?;
        write_u16(&mut file, 1)?;
        write_u16(&mut file, (bytes_per_pixel * 8) as u16)?;
        write_u32(&mut file, 0)?;
        write_u32(&mut file, image_bytes)?;
        write_i32(&mut file, 0)?;
        write_i32(&mut file, 0)?;
        let colors = if bytes_per_pixel == 1 { 256 } else { 0 };
        write_u32(&mut file, colors)?;
        write_u32(&mut file, colors)?;
        if bytes_per_pixel == 1 {
            for value in 0_u16..=255 {
                let component = value as u8;
                file.write_all(&[component, component, component, 0])
                    .map_err(AviError::Write)?;
            }
        }
        let strl_end = stream_position(&mut file)?;
        patch_u32(
            &mut file,
            strl_size_offset,
            checked_u32(strl_end - strl_start - 8)?,
        )?;
        let hdrl_end = stream_position(&mut file)?;
        patch_u32(
            &mut file,
            hdrl_size_offset,
            checked_u32(hdrl_end - hdrl_start - 8)?,
        )?;

        let movi_list_start = stream_position(&mut file)?;
        write_fourcc(&mut file, b"LIST")?;
        let movi_size_offset = stream_position(&mut file)?;
        write_u32(&mut file, 0)?;
        write_fourcc(&mut file, b"movi")?;
        file.flush().map_err(AviError::Write)?;

        Ok(Self {
            file: Some(file),
            height,
            row_bytes,
            stored_row_bytes,
            image_bytes,
            frame_bytes,
            frame_count: 0,
            swap_rgb: pixel_format == PixelFormat::Rgb24,
            riff_size_offset,
            main_frame_count_offset,
            stream_frame_count_offset,
            movi_list_start,
            movi_size_offset,
            index: Vec::new(),
            finalized: false,
        })
    }

    pub fn append_frame(&mut self, frame: &[u8]) -> Result<(), AviError> {
        if self.finalized {
            return Err(AviError::WriterClosed);
        }
        if frame.len() < self.frame_bytes {
            return Err(AviError::WrongFrameLength {
                expected: self.frame_bytes,
                actual: frame.len(),
            });
        }
        let file = self.file.as_mut().ok_or(AviError::WriterClosed)?;
        let chunk_position = stream_position(file)?;
        write_fourcc(file, b"00db")?;
        write_u32(file, self.image_bytes)?;
        let row_padding = self.stored_row_bytes - self.row_bytes;
        for row in 0..self.height {
            let source_row = self.height - 1 - row;
            let offset = source_row as usize * self.row_bytes as usize;
            if self.swap_rgb {
                let mut output_row = Vec::with_capacity(self.stored_row_bytes as usize);
                for pixel in frame[offset..offset + self.row_bytes as usize]
                    .as_chunks::<3>()
                    .0
                {
                    output_row.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
                }
                output_row.resize(self.stored_row_bytes as usize, 0);
                file.write_all(&output_row).map_err(AviError::Write)?;
            } else {
                file.write_all(&frame[offset..offset + self.row_bytes as usize])
                    .map_err(AviError::Write)?;
                if row_padding > 0 {
                    file.write_all(&vec![0; row_padding as usize])
                        .map_err(AviError::Write)?;
                }
            }
        }
        if self.image_bytes & 1 != 0 {
            file.write_all(&[0]).map_err(AviError::Write)?;
        }
        let relative = chunk_position - (self.movi_list_start + 8);
        self.index.push(IndexEntry {
            offset: checked_u32(relative)?,
            size: self.image_bytes,
        });
        self.frame_count = self
            .frame_count
            .checked_add(1)
            .ok_or(AviError::TooManyFrames)?;
        Ok(())
    }

    pub fn close(&mut self) -> Result<(), AviError> {
        if self.file.is_none() {
            return Ok(());
        }
        if !self.finalized {
            self.finalize()?;
        }
        self.file.take();
        Ok(())
    }

    pub const fn frame_count(&self) -> u32 {
        self.frame_count
    }

    pub const fn expected_frame_bytes(&self) -> usize {
        self.frame_bytes
    }

    fn finalize(&mut self) -> Result<(), AviError> {
        let file = self.file.as_mut().ok_or(AviError::WriterClosed)?;
        let movi_end = stream_position(file)?;
        patch_u32(
            file,
            self.movi_size_offset,
            checked_u32(movi_end - self.movi_list_start - 8)?,
        )?;
        write_fourcc(file, b"idx1")?;
        write_u32(
            file,
            checked_u32((self.index.len() as u64).saturating_mul(16))?,
        )?;
        for entry in &self.index {
            write_fourcc(file, b"00db")?;
            write_u32(file, 0x10)?;
            write_u32(file, entry.offset)?;
            write_u32(file, entry.size)?;
        }
        let end = stream_position(file)?;
        patch_u32(file, self.main_frame_count_offset, self.frame_count)?;
        patch_u32(file, self.stream_frame_count_offset, self.frame_count)?;
        patch_u32(file, self.riff_size_offset, checked_u32(end - 8)?)?;
        file.flush().map_err(AviError::Write)?;
        file.sync_all().map_err(AviError::Write)?;
        self.finalized = true;
        Ok(())
    }
}

impl Drop for AviWriter {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[derive(Debug, Clone)]
pub struct AviInfo {
    pub width: u32,
    pub height: u32,
    pub frames_per_second: f64,
    pub pixel_format: PixelFormat,
    pub frame_count: usize,
}

#[derive(Debug, Clone, Copy)]
struct AviFrameChunk {
    offset: u64,
    size: u32,
}

pub struct AviReader {
    file: File,
    info: AviInfo,
    frames: Vec<AviFrameChunk>,
    row_bytes: u32,
    stored_row_bytes: u32,
}

impl AviReader {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AviReadError> {
        let path = path.as_ref();
        let mut file = File::open(path).map_err(|error| AviReadError::Open {
            path: path.to_path_buf(),
            error,
        })?;
        let file_size = file.metadata().map_err(AviReadError::Read)?.len();
        if read_fourcc(&mut file)? != *b"RIFF" {
            return Err(AviReadError::Invalid("missing RIFF header"));
        }
        let _riff_size = read_u32(&mut file)?;
        if read_fourcc(&mut file)? != *b"AVI " {
            return Err(AviReadError::Invalid("RIFF payload is not AVI"));
        }
        let mut width = 0_u32;
        let mut height = 0_u32;
        let mut bits_per_pixel = 0_u16;
        let mut microseconds_per_frame = 0_u32;
        let mut stream_scale = 0_u32;
        let mut stream_rate = 0_u32;
        let mut frames = Vec::new();
        while file.stream_position().map_err(AviReadError::Read)? + 8 <= file_size {
            let chunk_start = file.stream_position().map_err(AviReadError::Read)?;
            let id = read_fourcc(&mut file)?;
            let size = read_u32(&mut file)?;
            let data_start = file.stream_position().map_err(AviReadError::Read)?;
            let data_end = data_start
                .checked_add(u64::from(size) + u64::from(size & 1))
                .ok_or(AviReadError::SizeOverflow)?;
            if data_end > file_size {
                return Err(AviReadError::Invalid("chunk exceeds file length"));
            }
            if id == *b"LIST" {
                let list_type = read_fourcc(&mut file)?;
                match &list_type {
                    b"hdrl" => parse_avi_headers(
                        &mut file,
                        data_start + 4,
                        data_start + u64::from(size),
                        &mut width,
                        &mut height,
                        &mut bits_per_pixel,
                        &mut microseconds_per_frame,
                        &mut stream_scale,
                        &mut stream_rate,
                    )?,
                    b"movi" => parse_movi(
                        &mut file,
                        data_start + 4,
                        data_start + u64::from(size),
                        &mut frames,
                    )?,
                    _ => {}
                }
            } else if id == *b"idx1" && frames.is_empty() {
                parse_legacy_index(
                    &mut file,
                    data_start,
                    data_start + u64::from(size),
                    chunk_start,
                    &mut frames,
                )?;
            }
            file.seek(SeekFrom::Start(data_end))
                .map_err(AviReadError::Read)?;
        }
        if width == 0 || height == 0 || frames.is_empty() {
            return Err(AviReadError::Invalid("AVI has no video frames"));
        }
        let pixel_format = match bits_per_pixel {
            8 => PixelFormat::Mono8,
            24 => PixelFormat::Bgr24,
            _ => return Err(AviReadError::UnsupportedPixelFormat(bits_per_pixel)),
        };
        let frames_per_second = if microseconds_per_frame > 0 {
            1_000_000.0 / f64::from(microseconds_per_frame)
        } else if stream_scale > 0 && stream_rate > 0 {
            f64::from(stream_rate) / f64::from(stream_scale)
        } else {
            30.0
        };
        let row_bytes = width
            .checked_mul(pixel_format.bytes_per_pixel())
            .ok_or(AviReadError::SizeOverflow)?;
        let stored_row_bytes = row_bytes
            .checked_add(3)
            .map(|value| value & !3)
            .ok_or(AviReadError::SizeOverflow)?;
        Ok(Self {
            file,
            info: AviInfo {
                width,
                height,
                frames_per_second,
                pixel_format,
                frame_count: frames.len(),
            },
            frames,
            row_bytes,
            stored_row_bytes,
        })
    }

    pub const fn info(&self) -> &AviInfo {
        &self.info
    }

    pub fn read_frame(&mut self, index: usize) -> Result<Vec<u8>, AviReadError> {
        let chunk = *self
            .frames
            .get(index)
            .ok_or(AviReadError::FrameOutOfRange(index))?;
        self.file
            .seek(SeekFrom::Start(chunk.offset))
            .map_err(AviReadError::Read)?;
        let expected = self
            .stored_row_bytes
            .checked_mul(self.info.height)
            .ok_or(AviReadError::SizeOverflow)?;
        if chunk.size < expected {
            return Err(AviReadError::Invalid(
                "video chunk is smaller than its frame",
            ));
        }
        let mut stored = vec![0_u8; expected as usize];
        self.file
            .read_exact(&mut stored)
            .map_err(AviReadError::Read)?;
        let output_bytes = self
            .row_bytes
            .checked_mul(self.info.height)
            .ok_or(AviReadError::SizeOverflow)? as usize;
        let mut output = vec![0_u8; output_bytes];
        for row in 0..self.info.height {
            let source_row = self.info.height - 1 - row;
            let source = source_row as usize * self.stored_row_bytes as usize;
            let destination = row as usize * self.row_bytes as usize;
            output[destination..destination + self.row_bytes as usize]
                .copy_from_slice(&stored[source..source + self.row_bytes as usize]);
        }
        Ok(output)
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_avi_headers(
    file: &mut File,
    start: u64,
    end: u64,
    width: &mut u32,
    height: &mut u32,
    bits_per_pixel: &mut u16,
    microseconds_per_frame: &mut u32,
    stream_scale: &mut u32,
    stream_rate: &mut u32,
) -> Result<(), AviReadError> {
    let mut position = start;
    while position + 8 <= end {
        file.seek(SeekFrom::Start(position))
            .map_err(AviReadError::Read)?;
        let id = read_fourcc(file)?;
        let size = read_u32(file)?;
        let data_start = position + 8;
        let data_end = data_start + u64::from(size);
        if data_end > end {
            return Err(AviReadError::Invalid("header chunk exceeds LIST"));
        }
        if id == *b"avih" && size >= 12 {
            *microseconds_per_frame = read_u32(file)?;
        } else if id == *b"LIST" {
            let list_type = read_fourcc(file)?;
            if list_type == *b"strl" {
                parse_stream_header(
                    file,
                    data_start + 4,
                    data_end,
                    width,
                    height,
                    bits_per_pixel,
                    stream_scale,
                    stream_rate,
                )?;
            }
        }
        position = data_end + u64::from(size & 1);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn parse_stream_header(
    file: &mut File,
    start: u64,
    end: u64,
    width: &mut u32,
    height: &mut u32,
    bits_per_pixel: &mut u16,
    stream_scale: &mut u32,
    stream_rate: &mut u32,
) -> Result<(), AviReadError> {
    let mut position = start;
    while position + 8 <= end {
        file.seek(SeekFrom::Start(position))
            .map_err(AviReadError::Read)?;
        let id = read_fourcc(file)?;
        let size = read_u32(file)?;
        let data_start = position + 8;
        let data_end = data_start + u64::from(size);
        if data_end > end {
            return Err(AviReadError::Invalid("stream chunk exceeds LIST"));
        }
        if id == *b"strh" && size >= 36 {
            let mut data = vec![0_u8; size as usize];
            file.read_exact(&mut data).map_err(AviReadError::Read)?;
            if &data[..4] == b"vids" {
                *stream_scale = u32_at(&data, 20)?;
                *stream_rate = u32_at(&data, 24)?;
            }
        } else if id == *b"strf" && size >= 16 {
            let mut data = vec![0_u8; size as usize];
            file.read_exact(&mut data).map_err(AviReadError::Read)?;
            let bitmap_size = u32_at(&data, 0)?;
            if bitmap_size >= 40 {
                let parsed_width = i32_at(&data, 4)?;
                let parsed_height = i32_at(&data, 8)?;
                if parsed_width <= 0 || parsed_height == 0 {
                    return Err(AviReadError::Invalid("invalid BITMAPINFOHEADER size"));
                }
                *width = parsed_width as u32;
                *height = parsed_height.unsigned_abs();
                *bits_per_pixel = u16_at(&data, 14)?;
            }
        }
        position = data_end + u64::from(size & 1);
    }
    Ok(())
}

fn parse_movi(
    file: &mut File,
    start: u64,
    end: u64,
    frames: &mut Vec<AviFrameChunk>,
) -> Result<(), AviReadError> {
    let mut position = start;
    while position + 8 <= end {
        file.seek(SeekFrom::Start(position))
            .map_err(AviReadError::Read)?;
        let id = read_fourcc(file)?;
        let size = read_u32(file)?;
        let data_start = position + 8;
        let data_end = data_start + u64::from(size);
        if data_end > end {
            return Err(AviReadError::Invalid("movi chunk exceeds LIST"));
        }
        if id == *b"00db" || id == *b"00dc" {
            frames.push(AviFrameChunk {
                offset: data_start,
                size,
            });
        } else if id == *b"LIST" && size >= 4 {
            let list_end = data_start + u64::from(size);
            parse_movi(file, data_start + 4, list_end, frames)?;
        }
        position = data_end + u64::from(size & 1);
    }
    Ok(())
}

fn parse_legacy_index(
    file: &mut File,
    start: u64,
    end: u64,
    movi_list_start: u64,
    frames: &mut Vec<AviFrameChunk>,
) -> Result<(), AviReadError> {
    let mut position = start;
    while position + 16 <= end {
        file.seek(SeekFrom::Start(position))
            .map_err(AviReadError::Read)?;
        let id = read_fourcc(file)?;
        let _flags = read_u32(file)?;
        let offset = read_u32(file)?;
        let size = read_u32(file)?;
        if id == *b"00db" || id == *b"00dc" {
            frames.push(AviFrameChunk {
                offset: movi_list_start + 8 + u64::from(offset),
                size,
            });
        }
        position += 16;
    }
    Ok(())
}

fn read_fourcc(file: &mut File) -> Result<[u8; 4], AviReadError> {
    let mut value = [0_u8; 4];
    file.read_exact(&mut value).map_err(AviReadError::Read)?;
    Ok(value)
}

fn read_u32(file: &mut File) -> Result<u32, AviReadError> {
    let mut value = [0_u8; 4];
    file.read_exact(&mut value).map_err(AviReadError::Read)?;
    Ok(u32::from_le_bytes(value))
}

fn u16_at(data: &[u8], offset: usize) -> Result<u16, AviReadError> {
    data.get(offset..offset + 2)
        .and_then(|value| value.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or(AviReadError::Invalid("truncated AVI field"))
}

fn u32_at(data: &[u8], offset: usize) -> Result<u32, AviReadError> {
    data.get(offset..offset + 4)
        .and_then(|value| value.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or(AviReadError::Invalid("truncated AVI field"))
}

fn i32_at(data: &[u8], offset: usize) -> Result<i32, AviReadError> {
    data.get(offset..offset + 4)
        .and_then(|value| value.try_into().ok())
        .map(i32::from_le_bytes)
        .ok_or(AviReadError::Invalid("truncated AVI field"))
}

fn write_fourcc(file: &mut File, value: &[u8; 4]) -> Result<(), AviError> {
    file.write_all(value).map_err(AviError::Write)
}

fn write_u32(file: &mut File, value: u32) -> Result<(), AviError> {
    file.write_all(&value.to_le_bytes())
        .map_err(AviError::Write)
}

fn write_i32(file: &mut File, value: i32) -> Result<(), AviError> {
    file.write_all(&value.to_le_bytes())
        .map_err(AviError::Write)
}

fn write_u16(file: &mut File, value: u16) -> Result<(), AviError> {
    file.write_all(&value.to_le_bytes())
        .map_err(AviError::Write)
}

fn write_i16(file: &mut File, value: i16) -> Result<(), AviError> {
    file.write_all(&value.to_le_bytes())
        .map_err(AviError::Write)
}

fn patch_u32(file: &mut File, offset: u64, value: u32) -> Result<(), AviError> {
    let current = stream_position(file)?;
    file.seek(SeekFrom::Start(offset))
        .map_err(AviError::Write)?;
    write_u32(file, value)?;
    file.seek(SeekFrom::Start(current))
        .map_err(AviError::Write)?;
    Ok(())
}

fn stream_position(file: &mut File) -> Result<u64, AviError> {
    file.stream_position().map_err(AviError::Write)
}

fn checked_u32(value: u64) -> Result<u32, AviError> {
    u32::try_from(value).map_err(|_| AviError::SizeOverflow)
}

#[derive(Debug, thiserror::Error)]
pub enum AviError {
    #[error("AVI dimensions or frame rate are invalid")]
    InvalidFormat,
    #[error("AVI supports Mono8/Raw8/RGB24/BGR24 frames")]
    UnsupportedPixelFormat,
    #[error("AVI frame size overflow")]
    FrameSizeOverflow,
    #[error("AVI size exceeds its 32-bit RIFF limit")]
    SizeOverflow,
    #[error("AVI frame is {actual} bytes, expected {expected}")]
    WrongFrameLength { expected: usize, actual: usize },
    #[error("AVI frame count overflow")]
    TooManyFrames,
    #[error("AVI writer is closed")]
    WriterClosed,
    #[error("unable to create AVI file {path}: {error}")]
    Create {
        path: PathBuf,
        #[source]
        error: std::io::Error,
    },
    #[error("AVI write failed: {0}")]
    Write(std::io::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum AviReadError {
    #[error("unable to open AVI file {path}: {error}")]
    Open {
        path: PathBuf,
        #[source]
        error: std::io::Error,
    },
    #[error("unable to read AVI file: {0}")]
    Read(std::io::Error),
    #[error("invalid AVI: {0}")]
    Invalid(&'static str),
    #[error("AVI size overflow")]
    SizeOverflow,
    #[error("AVI bit depth {0} is unsupported")]
    UnsupportedPixelFormat(u16),
    #[error("AVI frame index {0} is out of range")]
    FrameOutOfRange(usize),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_uncompressed_avi_with_frame_index() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("capture.avi");
        let mut writer = AviWriter::open(&path, 8, 6, PixelFormat::Mono8, 30.0).unwrap();
        let frame = (0_u8..48).collect::<Vec<_>>();
        writer.append_frame(&frame).unwrap();
        writer.append_frame(&frame).unwrap();
        writer.close().unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"AVI ");
        assert!(bytes.windows(4).any(|window| window == b"idx1"));
        assert!(bytes.windows(4).any(|window| window == b"00db"));
    }

    #[test]
    fn reads_frames_written_by_the_ava_reader_writer_pair() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("roundtrip.avi");
        let first = (0_u8..48).collect::<Vec<_>>();
        let second = (48_u8..96).collect::<Vec<_>>();
        let mut writer = AviWriter::open(&path, 8, 6, PixelFormat::Mono8, 25.0).unwrap();
        writer.append_frame(&first).unwrap();
        writer.append_frame(&second).unwrap();
        writer.close().unwrap();

        let mut reader = AviReader::open(&path).unwrap();
        assert_eq!(reader.info().width, 8);
        assert_eq!(reader.info().height, 6);
        assert_eq!(reader.info().frame_count, 2);
        assert!((reader.info().frames_per_second - 25.0).abs() < 1e-9);
        assert_eq!(reader.read_frame(0).unwrap(), first);
        assert_eq!(reader.read_frame(1).unwrap(), second);
    }

    #[test]
    fn reads_24_bit_bgr_frames_in_top_down_order() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("color.avi");
        let frame = (0_u8..36).collect::<Vec<_>>();
        let mut writer = AviWriter::open(&path, 4, 3, PixelFormat::Bgr24, 30.0).unwrap();
        writer.append_frame(&frame).unwrap();
        writer.close().unwrap();
        let mut reader = AviReader::open(&path).unwrap();
        assert_eq!(reader.info().pixel_format, PixelFormat::Bgr24);
        assert_eq!(reader.read_frame(0).unwrap(), frame);
    }
}
