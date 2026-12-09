use crate::frame::{Frame, PixelFormat};

#[derive(Debug, Clone, Default)]
pub struct PreviewCalibration {
    dark: Option<Frame>,
    flat: Option<Frame>,
    flat_mean: f64,
    hot_pixels: Vec<usize>,
}

impl PreviewCalibration {
    pub fn set_dark(&mut self, frame: Frame) -> Result<(), String> {
        self.validate_reference(&frame)?;
        self.dark = Some(frame);
        Ok(())
    }

    pub fn set_flat(&mut self, frame: Frame) -> Result<(), String> {
        self.validate_reference(&frame)?;
        self.flat_mean = frame_mean(&frame);
        self.flat = Some(frame);
        Ok(())
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn set_hot_pixels(&mut self, mut indices: Vec<usize>) {
        indices.sort_unstable();
        indices.dedup();
        self.hot_pixels = indices;
    }

    pub fn has_dark(&self) -> bool {
        self.dark.is_some()
    }

    pub fn has_flat(&self) -> bool {
        self.flat.is_some()
    }

    pub fn hot_pixel_count(&self) -> usize {
        self.hot_pixels.len()
    }

    pub fn apply(&self, frame: &Frame) -> Result<Frame, String> {
        if self.dark.is_none() && self.flat.is_none() && self.hot_pixels.is_empty() {
            return Ok(frame.clone());
        }
        if let Some(reference) = self.dark.as_ref() {
            self.validate_compatible(frame, reference)?;
        }
        if let Some(reference) = self.flat.as_ref() {
            self.validate_compatible(frame, reference)?;
        }
        let width = frame.descriptor.width as usize;
        let height = frame.descriptor.height as usize;
        let stride = frame.descriptor.stride_bytes as usize;
        let bytes_per_pixel = frame.descriptor.pixel_format.bytes_per_pixel() as usize;
        let sixteen = matches!(
            frame.descriptor.pixel_format,
            PixelFormat::Mono16 | PixelFormat::Raw16
        );
        let maximum = if sixteen { 65_535.0 } else { 255.0 };
        let mut output = frame.data.to_vec();
        for y in 0..height {
            for x in 0..width {
                let index = y * stride + x * bytes_per_pixel;
                let mut sample = read_sample(&frame.data, index, sixteen) as f64;
                if let Some(dark) = &self.dark {
                    sample -= read_sample(&dark.data, index, sixteen) as f64;
                }
                if let Some(flat) = &self.flat {
                    let dark_reference = self
                        .dark
                        .as_ref()
                        .map_or(0.0, |dark| read_sample(&dark.data, index, sixteen) as f64);
                    let flat_value =
                        (read_sample(&flat.data, index, sixteen) as f64 - dark_reference).max(0.0);
                    let denominator = (self.flat_mean - dark_reference).max(1.0);
                    sample *= denominator / flat_value.max(1.0);
                }
                let corrected = sample.round().clamp(0.0, maximum) as u32;
                write_sample(&mut output, index, corrected, sixteen);
            }
        }
        for &index in &self.hot_pixels {
            if let Some(value) =
                neighbor_median(frame, index, bytes_per_pixel, stride, width, height)
            {
                write_sample(&mut output, index, value, sixteen);
            }
        }
        Frame::new(frame.descriptor.clone(), output).map_err(|error| error.to_string())
    }

    fn validate_reference(&self, frame: &Frame) -> Result<(), String> {
        if frame.descriptor.width == 0
            || frame.descriptor.height == 0
            || frame
                .descriptor
                .required_bytes()
                .is_none_or(|required| frame.data.len() < required)
        {
            return Err("calibration reference frame is invalid".to_owned());
        }
        Ok(())
    }

    fn validate_compatible(&self, frame: &Frame, reference: &Frame) -> Result<(), String> {
        if frame.descriptor.width != reference.descriptor.width
            || frame.descriptor.height != reference.descriptor.height
            || frame.descriptor.pixel_format != reference.descriptor.pixel_format
            || frame.descriptor.bayer_pattern != reference.descriptor.bayer_pattern
        {
            return Err(
                "calibration reference geometry or pixel format does not match the live frame"
                    .to_owned(),
            );
        }
        Ok(())
    }
}

pub fn detect_hot_pixels(frame: &Frame, sigma_threshold: f64) -> Result<Vec<usize>, String> {
    if !sigma_threshold.is_finite() || sigma_threshold <= 0.0 {
        return Err("hot-pixel threshold must be positive".to_owned());
    }
    let width = frame.descriptor.width as usize;
    let height = frame.descriptor.height as usize;
    let stride = frame.descriptor.stride_bytes as usize;
    let bytes = frame.descriptor.pixel_format.bytes_per_pixel() as usize;
    let sixteen = matches!(
        frame.descriptor.pixel_format,
        PixelFormat::Mono16 | PixelFormat::Raw16
    );
    let mut samples = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            samples.push(read_sample(&frame.data, y * stride + x * bytes, sixteen) as f64);
        }
    }
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let mut sorted = samples.clone();
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let median = sorted[sorted.len() / 2];
    let mut deviations = samples
        .iter()
        .map(|value| (value - median).abs())
        .collect::<Vec<_>>();
    deviations.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let sigma = (1.4826 * deviations[deviations.len() / 2]).max(1.0);
    let mut result = Vec::new();
    for y in 1..height.saturating_sub(1) {
        for x in 1..width.saturating_sub(1) {
            let index = y * stride + x * bytes;
            let value = read_sample(&frame.data, index, sixteen) as f64;
            let neighbors = [
                read_sample(&frame.data, index - stride, sixteen),
                read_sample(&frame.data, index + stride, sixteen),
                read_sample(&frame.data, index - bytes, sixteen),
                read_sample(&frame.data, index + bytes, sixteen),
            ];
            let median = median_u32(&neighbors) as f64;
            if value > mean + sigma_threshold * sigma && value > median + sigma_threshold * sigma {
                result.push(index);
            }
        }
    }
    Ok(result)
}

fn frame_mean(frame: &Frame) -> f64 {
    let width = frame.descriptor.width as usize;
    let height = frame.descriptor.height as usize;
    let stride = frame.descriptor.stride_bytes as usize;
    let bytes = frame.descriptor.pixel_format.bytes_per_pixel() as usize;
    let sixteen = matches!(
        frame.descriptor.pixel_format,
        PixelFormat::Mono16 | PixelFormat::Raw16
    );
    let mut sum = 0.0;
    for y in 0..height {
        for x in 0..width {
            sum += read_sample(&frame.data, y * stride + x * bytes, sixteen) as f64;
        }
    }
    sum / (width * height).max(1) as f64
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

fn neighbor_median(
    frame: &Frame,
    index: usize,
    bytes: usize,
    stride: usize,
    width: usize,
    height: usize,
) -> Option<u32> {
    let y = index / stride;
    let x = (index % stride) / bytes;
    if x == 0 || y == 0 || x + 1 >= width || y + 1 >= height {
        return None;
    }
    let sixteen = matches!(
        frame.descriptor.pixel_format,
        PixelFormat::Mono16 | PixelFormat::Raw16
    );
    Some(median_u32(&[
        read_sample(&frame.data, index - stride, sixteen),
        read_sample(&frame.data, index + stride, sixteen),
        read_sample(&frame.data, index - bytes, sixteen),
        read_sample(&frame.data, index + bytes, sixteen),
    ]))
}

fn median_u32(values: &[u32; 4]) -> u32 {
    let mut sorted = *values;
    sorted.sort_unstable();
    ((u64::from(sorted[1]) + u64::from(sorted[2])) / 2) as u32
}

pub fn subtract_reference(frame: &Frame, reference: &Frame) -> Result<Frame, String> {
    if frame.descriptor.width != reference.descriptor.width
        || frame.descriptor.height != reference.descriptor.height
        || frame.descriptor.pixel_format != reference.descriptor.pixel_format
    {
        return Err("reference frame dimensions or format do not match".to_owned());
    }
    let sixteen = matches!(
        frame.descriptor.pixel_format,
        PixelFormat::Mono16 | PixelFormat::Raw16
    );
    let bytes = frame.descriptor.pixel_format.bytes_per_pixel() as usize;
    let stride = frame.descriptor.stride_bytes as usize;
    let mut output = frame.data.to_vec();
    for y in 0..frame.descriptor.height as usize {
        for x in 0..frame.descriptor.width as usize {
            let offset = y * stride + x * bytes;
            let value = read_sample(&frame.data, offset, sixteen).saturating_sub(read_sample(
                &reference.data,
                offset,
                sixteen,
            ));
            write_sample(&mut output, offset, value, sixteen);
        }
    }
    Frame::new(frame.descriptor.clone(), output).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Instant, SystemTime};

    use crate::frame::FrameDescriptor;

    use super::*;

    fn frame(width: u32, height: u32, pixels: Vec<u8>) -> Frame {
        Frame {
            descriptor: FrameDescriptor {
                sequence: 1,
                width,
                height,
                stride_bytes: width,
                pixel_format: PixelFormat::Mono8,
                bayer_pattern: Default::default(),
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            data: Arc::from(pixels),
        }
    }

    #[test]
    fn dark_and_flat_are_applied_without_changing_the_source() {
        let source = frame(3, 3, vec![30; 9]);
        let dark = frame(3, 3, vec![10; 9]);
        let flat = frame(3, 3, vec![20; 9]);
        let mut calibration = PreviewCalibration::default();
        calibration.set_dark(dark).unwrap();
        calibration.set_flat(flat).unwrap();
        let output = calibration.apply(&source).unwrap();
        assert_eq!(output.data.as_ref(), vec![20; 9].as_slice());
        assert_eq!(source.data.as_ref(), vec![30; 9].as_slice());
    }

    #[test]
    fn hot_pixels_are_replaced_from_neighbors() {
        let source = frame(3, 3, vec![10, 10, 10, 10, 255, 10, 10, 10, 10]);
        let hot = detect_hot_pixels(&source, 3.0).unwrap();
        assert_eq!(hot, vec![4]);
        let mut calibration = PreviewCalibration::default();
        calibration.set_hot_pixels(hot);
        let output = calibration.apply(&source).unwrap();
        assert_eq!(output.data[4], 10);
    }
}
