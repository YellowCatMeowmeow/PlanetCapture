use std::sync::Arc;
use std::time::{Instant, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PixelFormat {
    Mono8,
    Mono16,
    Raw8,
    Raw16,
    Rgb24,
    Bgr24,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Mono8 | Self::Raw8 => 1,
            Self::Mono16 | Self::Raw16 => 2,
            Self::Rgb24 | Self::Bgr24 => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum BayerPattern {
    #[default]
    None,
    Rggb,
    Grbg,
    Gbrg,
    Bggr,
}

#[derive(Debug, Clone)]
pub struct FrameDescriptor {
    pub sequence: u64,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub pixel_format: PixelFormat,
    pub bayer_pattern: BayerPattern,
    pub received_at: Instant,
    pub utc_received_at: SystemTime,
}

impl FrameDescriptor {
    pub fn mono8(width: u32, height: u32, sequence: u64) -> Self {
        Self {
            sequence,
            width,
            height,
            stride_bytes: width,
            pixel_format: PixelFormat::Mono8,
            bayer_pattern: BayerPattern::None,
            received_at: Instant::now(),
            utc_received_at: SystemTime::now(),
        }
    }

    pub fn required_bytes(&self) -> Option<usize> {
        let minimum_stride = self
            .width
            .checked_mul(self.pixel_format.bytes_per_pixel())?;
        if self.stride_bytes < minimum_stride {
            return None;
        }
        self.stride_bytes
            .checked_mul(self.height)
            .map(|value| value as usize)
    }
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub descriptor: FrameDescriptor,
    pub data: Arc<[u8]>,
}

impl Frame {
    pub fn new(descriptor: FrameDescriptor, data: Vec<u8>) -> Result<Self, FrameError> {
        let required = descriptor
            .required_bytes()
            .ok_or(FrameError::InvalidDescriptor)?;
        if data.len() < required {
            return Err(FrameError::BufferTooSmall {
                required,
                actual: data.len(),
            });
        }
        Ok(Self {
            descriptor,
            data: data.into(),
        })
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FrameError {
    #[error("frame descriptor has an invalid stride or overflow")]
    InvalidDescriptor,
    #[error("frame buffer has {actual} bytes, but {required} are required")]
    BufferTooSmall { required: usize, actual: usize },
}
