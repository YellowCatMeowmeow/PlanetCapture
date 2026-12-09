use crate::frame::BayerPattern;
use crate::frame::PixelFormat;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegerRange {
    pub minimum: i64,
    pub maximum: i64,
    pub step: i64,
    pub default_value: i64,
}

impl IntegerRange {
    pub const fn contains(self, value: i64) -> bool {
        value >= self.minimum && value <= self.maximum
    }

    pub const fn clamp(self, value: i64) -> i64 {
        if value < self.minimum {
            self.minimum
        } else if value > self.maximum {
            self.maximum
        } else {
            value
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roi {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Default for Roi {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraCapabilities {
    pub exposure_microseconds: IntegerRange,
    pub gain: IntegerRange,
    pub roi: Roi,
    pub pixel_formats: Vec<PixelFormat>,
    pub binning_modes: Vec<u32>,
    pub pixel_size_micrometers: f64,
    pub supports_cooling: bool,
    pub supports_usb_bandwidth: bool,
    pub bayer_pattern: BayerPattern,
    pub roi_x_alignment: u32,
    pub roi_y_alignment: u32,
    pub roi_width_alignment: u32,
    pub roi_height_alignment: u32,
}

impl Default for CameraCapabilities {
    fn default() -> Self {
        Self {
            exposure_microseconds: IntegerRange {
                minimum: 10,
                maximum: 60_000_000,
                step: 1,
                default_value: 10_000,
            },
            gain: IntegerRange {
                minimum: 0,
                maximum: 5_000,
                step: 1,
                default_value: 0,
            },
            roi: Roi::default(),
            pixel_formats: vec![PixelFormat::Mono8],
            binning_modes: vec![1],
            pixel_size_micrometers: 0.0,
            supports_cooling: false,
            supports_usb_bandwidth: false,
            bayer_pattern: BayerPattern::None,
            roi_x_alignment: 1,
            roi_y_alignment: 1,
            roi_width_alignment: 1,
            roi_height_alignment: 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CameraControlDescriptor {
    pub id: i32,
    pub key: String,
    pub display_name: String,
    pub description: String,
    pub range: IntegerRange,
    pub unit: String,
    pub display_scale: f64,
    pub display_decimals: u32,
    pub automatic_supported: bool,
    pub writable: bool,
    pub visible_by_default: bool,
    pub momentary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraControlValue {
    pub id: i32,
    pub value: i64,
    pub automatic: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraSettings {
    pub exposure_microseconds: i64,
    pub gain: i64,
    pub roi: Roi,
    pub binning: u32,
    pub pixel_format: PixelFormat,
    pub requested_frames_per_second: f64,
}

impl Default for CameraSettings {
    fn default() -> Self {
        Self {
            exposure_microseconds: 10_000,
            gain: 0,
            roi: Roi::default(),
            binning: 1,
            pixel_format: PixelFormat::Mono8,
            requested_frames_per_second: 30.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CameraDriverInfo {
    pub id: String,
    pub display_name: String,
    pub driver_name: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CaptureStats {
    pub produced_frames: u64,
    pub recorder_dropped_frames: u64,
    pub recorder_queue_depth: usize,
    pub driver_dropped_frames: u64,
    pub sdk_dropped_frames: u64,
}
