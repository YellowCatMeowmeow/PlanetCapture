use std::sync::Arc;

use crate::frame::{Frame, FrameDescriptor, PixelFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveStackMode {
    Mean,
    SigmaClipped,
}

#[derive(Debug, Default)]
pub struct LiveStack {
    width: u32,
    height: u32,
    pixel_format: Option<PixelFormat>,
    channels: usize,
    count: u64,
    reference_mean: f64,
    sum: Vec<f64>,
    sum_squares: Vec<f64>,
    output: Vec<u8>,
}

impl LiveStack {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn add(
        &mut self,
        frame: &Frame,
        shift_x: i32,
        shift_y: i32,
        normalize_brightness: bool,
        mode: LiveStackMode,
        sigma_threshold: f64,
    ) -> Result<Frame, String> {
        validate_frame(frame)?;
        if self.pixel_format.is_some_and(|format| {
            format != frame.descriptor.pixel_format
                || self.width != frame.descriptor.width
                || self.height != frame.descriptor.height
        }) {
            return Err("live stack frame geometry or format changed".to_owned());
        }
        if self.pixel_format.is_none() {
            self.width = frame.descriptor.width;
            self.height = frame.descriptor.height;
            self.pixel_format = Some(frame.descriptor.pixel_format);
            self.channels = frame.descriptor.pixel_format.bytes_per_pixel() as usize;
            let samples = self.width as usize * self.height as usize * self.channels;
            self.sum = vec![0.0; samples];
            self.sum_squares = vec![0.0; samples];
            self.output = vec![0; samples];
            self.reference_mean = frame_mean(frame);
        }
        let scale = if normalize_brightness {
            let mean = frame_mean(frame);
            if mean > 1e-9 {
                self.reference_mean / mean
            } else {
                1.0
            }
        } else {
            1.0
        };
        let source_bytes = frame.descriptor.pixel_format.bytes_per_pixel() as usize;
        let stride = frame.descriptor.stride_bytes as usize;
        let sixteen = matches!(
            frame.descriptor.pixel_format,
            PixelFormat::Mono16 | PixelFormat::Raw16
        );
        let maximum = if sixteen { 65_535.0 } else { 255.0 };
        self.count = self.count.saturating_add(1);
        let count = self.count as f64;
        for y in 0..self.height as usize {
            for x in 0..self.width as usize {
                let source_x = x as i32 + shift_x;
                let source_y = y as i32 + shift_y;
                for channel in 0..self.channels {
                    let destination_index = (y * self.width as usize + x) * self.channels + channel;
                    let value = if source_x < 0
                        || source_y < 0
                        || source_x >= self.width as i32
                        || source_y >= self.height as i32
                    {
                        self.sum[destination_index] / (count - 1.0).max(1.0)
                    } else {
                        let offset =
                            source_y as usize * stride + source_x as usize * source_bytes + channel;
                        read_sample(&frame.data, offset, sixteen) as f64 * scale
                    };
                    let current_mean = self.sum[destination_index] / (count - 1.0).max(1.0);
                    let variance = (self.sum_squares[destination_index] / (count - 1.0).max(1.0)
                        - current_mean * current_mean)
                        .max(0.0);
                    let noise_floor = (current_mean.abs() * 0.05).max(1.0);
                    let accepted = if mode == LiveStackMode::SigmaClipped
                        && count > 1.0
                        && (value - current_mean).abs()
                            > sigma_threshold.max(0.1) * variance.sqrt().max(noise_floor)
                    {
                        current_mean
                    } else {
                        value
                    };
                    self.sum[destination_index] += accepted;
                    self.sum_squares[destination_index] += accepted * accepted;
                    let average = (self.sum[destination_index] / count).clamp(0.0, maximum);
                    write_sample(
                        &mut self.output,
                        destination_index,
                        average.round() as u32,
                        sixteen,
                    );
                }
            }
        }
        Ok(Frame {
            descriptor: FrameDescriptor {
                sequence: frame.descriptor.sequence,
                width: self.width,
                height: self.height,
                stride_bytes: self.width * self.channels as u32,
                pixel_format: frame.descriptor.pixel_format,
                bayer_pattern: frame.descriptor.bayer_pattern,
                received_at: frame.descriptor.received_at,
                utc_received_at: frame.descriptor.utc_received_at,
            },
            data: Arc::from(self.output.clone()),
        })
    }
}

fn validate_frame(frame: &Frame) -> Result<(), String> {
    if frame.descriptor.width == 0
        || frame.descriptor.height == 0
        || frame
            .descriptor
            .required_bytes()
            .is_none_or(|required| frame.data.len() < required)
    {
        return Err("live stack frame is invalid".to_owned());
    }
    Ok(())
}

fn frame_mean(frame: &Frame) -> f64 {
    let sixteen = matches!(
        frame.descriptor.pixel_format,
        PixelFormat::Mono16 | PixelFormat::Raw16
    );
    let bytes = frame.descriptor.pixel_format.bytes_per_pixel() as usize;
    let stride = frame.descriptor.stride_bytes as usize;
    let mut sum = 0.0;
    let mut count = 0_u64;
    for y in 0..frame.descriptor.height as usize {
        for x in 0..frame.descriptor.width as usize {
            for channel in 0..bytes {
                sum += read_sample(&frame.data, y * stride + x * bytes + channel, sixteen) as f64;
                count += 1;
            }
        }
    }
    sum / count.max(1) as f64
}

fn read_sample(bytes: &[u8], offset: usize, sixteen: bool) -> u32 {
    if sixteen {
        u32::from(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]))
    } else {
        u32::from(bytes[offset])
    }
}

fn write_sample(bytes: &mut [u8], offset: usize, value: u32, sixteen: bool) {
    bytes[offset] = value as u8;
    if sixteen {
        bytes[offset + 1] = (value >> 8) as u8;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Instant, SystemTime};

    use super::*;

    fn mono_frame(values: &[u8]) -> Frame {
        Frame {
            descriptor: FrameDescriptor {
                sequence: 1,
                width: values.len() as u32,
                height: 1,
                stride_bytes: values.len() as u32,
                pixel_format: PixelFormat::Mono8,
                bayer_pattern: Default::default(),
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            data: Arc::from(values.to_vec()),
        }
    }

    #[test]
    fn mean_stack_and_sigma_clipping_reduce_noise_spikes() {
        let mut stack = LiveStack::default();
        stack
            .add(
                &mono_frame(&[10, 20, 30]),
                0,
                0,
                false,
                LiveStackMode::Mean,
                3.0,
            )
            .unwrap();
        let output = stack
            .add(
                &mono_frame(&[12, 255, 32]),
                0,
                0,
                false,
                LiveStackMode::SigmaClipped,
                1.0,
            )
            .unwrap();
        assert!(output.data[0] <= 13);
        assert!(output.data[1] < 100);
        assert!(output.data[2] <= 33);
    }
}
