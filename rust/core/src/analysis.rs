use crate::frame::{Frame, PixelFormat};
use planetcapture_raw_frame_metrics as raw;
use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct FrameAnalysis {
    pub sequence: u64,
    pub width: u32,
    pub height: u32,
    pub sampled_pixels: u64,
    pub histogram: [u64; 256],
    pub minimum_luma: f64,
    pub maximum_luma: f64,
    pub mean_luma: f64,
    pub percentile_01: f64,
    pub percentile_50: f64,
    pub percentile_95: f64,
    pub percentile_99: f64,
    pub contrast: f64,
    pub saturated_fraction: f64,
    pub sharpness: f64,
    pub feature_x: f64,
    pub feature_y: f64,
    pub feature_score: f64,
    pub feature_detected: bool,
    pub object_detected: bool,
    pub object_clipped: bool,
    pub centroid_x: f64,
    pub centroid_y: f64,
    pub equivalent_diameter: f64,
    pub object_detection_threshold: f64,
    pub outline_fit_reliable: bool,
    pub outline_angular_coverage: f64,
    pub outline_fit_rms_pixels: f64,
    pub quality_score: f64,
}

pub fn analyze_frame(frame: &Frame) -> Result<FrameAnalysis, AnalysisError> {
    let metrics = raw::analyzeRawFrameMetricsSlice(
        &frame.data,
        frame.descriptor.width,
        frame.descriptor.height,
        frame.descriptor.stride_bytes,
        pixel_format_code(frame.descriptor.pixel_format),
        0,
        0,
        frame.descriptor.width,
        frame.descriptor.height,
    )
    .map_err(AnalysisError::RawMetrics)?;
    let mut histogram = [0_u64; 256];
    for (destination, value) in histogram
        .iter_mut()
        .zip(metrics[raw::HISTOGRAM_OFFSET..raw::HISTOGRAM_OFFSET + 256].iter())
    {
        *destination = *value as u64;
    }
    let mean_luma = metrics[raw::MEAN_LUMA];
    let sharpness = metrics[raw::SHARPNESS];
    let saturated_fraction = metrics[raw::SATURATED_FRACTION];
    let focus_component = sharpness / (sharpness + 0.01);
    let exposure_penalty = (saturated_fraction * 10.0).clamp(0.0, 0.9);
    let percentile_999 = histogram_percentile(&histogram, 0.999);
    let robust_highlight = if percentile_999 > metrics[raw::PERCENTILE_01] + 4.0 {
        percentile_999
    } else {
        metrics[raw::MAXIMUM_LUMA]
    };
    let object_detection_threshold = (metrics[raw::PERCENTILE_01]
        + 0.20 * (robust_highlight - metrics[raw::PERCENTILE_01]).max(1.0))
    .clamp(1.0, 254.0);
    let object = detect_largest_object(frame, object_detection_threshold);
    Ok(FrameAnalysis {
        sequence: frame.descriptor.sequence,
        width: frame.descriptor.width,
        height: frame.descriptor.height,
        sampled_pixels: metrics[raw::SAMPLED_PIXELS] as u64,
        histogram,
        minimum_luma: metrics[raw::MINIMUM_LUMA],
        maximum_luma: metrics[raw::MAXIMUM_LUMA],
        mean_luma,
        percentile_01: metrics[raw::PERCENTILE_01],
        percentile_50: metrics[raw::PERCENTILE_50],
        percentile_95: metrics[raw::PERCENTILE_95],
        percentile_99: metrics[raw::PERCENTILE_99],
        contrast: metrics[raw::CONTRAST],
        saturated_fraction,
        sharpness,
        feature_x: metrics[raw::FEATURE_X],
        feature_y: metrics[raw::FEATURE_Y],
        feature_score: metrics[raw::FEATURE_SCORE],
        feature_detected: metrics[raw::FEATURE_DETECTED] != 0.0,
        object_detected: object.is_some(),
        object_clipped: object.is_some_and(|object| object.clipped),
        centroid_x: object.map_or(0.0, |object| object.x),
        centroid_y: object.map_or(0.0, |object| object.y),
        equivalent_diameter: object.map_or(0.0, |object| object.radius * 2.0),
        object_detection_threshold,
        outline_fit_reliable: object.is_some_and(|object| object.components >= 4),
        outline_angular_coverage: object.map_or(
            0.0,
            |object| {
                if object.clipped { 0.25 } else { 1.0 }
            },
        ),
        outline_fit_rms_pixels: 0.0,
        quality_score: 100.0 * focus_component * (1.0 - exposure_penalty),
    })
}

#[derive(Debug, Clone, Copy)]
struct DetectedObject {
    x: f64,
    y: f64,
    radius: f64,
    clipped: bool,
    components: usize,
}

fn detect_largest_object(frame: &Frame, threshold: f64) -> Option<DetectedObject> {
    let pixels = u64::from(frame.descriptor.width) * u64::from(frame.descriptor.height);
    let stride = ((pixels as f64 / 100_000.0).sqrt().ceil() as u32).max(1);
    let width = frame.descriptor.width.div_ceil(stride);
    let height = frame.descriptor.height.div_ceil(stride);
    let mut mask = vec![false; (width * height) as usize];
    for gy in 0..height {
        let y = (gy * stride).min(frame.descriptor.height - 1);
        for gx in 0..width {
            let x = (gx * stride).min(frame.descriptor.width - 1);
            mask[(gy * width + gx) as usize] = frame_luma(frame, x, y) > threshold;
        }
    }
    let mut visited = vec![false; mask.len()];
    let mut largest = Vec::new();
    for seed_y in 0..height {
        for seed_x in 0..width {
            let seed = (seed_y * width + seed_x) as usize;
            if !mask[seed] || visited[seed] {
                continue;
            }
            let mut queue = VecDeque::from([(seed_x, seed_y)]);
            let mut component = Vec::new();
            visited[seed] = true;
            while let Some((x, y)) = queue.pop_front() {
                component.push((x, y));
                for dy in -1_i32..=1 {
                    for dx in -1_i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = x as i32 + dx;
                        let ny = y as i32 + dy;
                        if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                            continue;
                        }
                        let index = ny as usize * width as usize + nx as usize;
                        if mask[index] && !visited[index] {
                            visited[index] = true;
                            queue.push_back((nx as u32, ny as u32));
                        }
                    }
                }
            }
            if component.len() > largest.len() {
                largest = component;
            }
        }
    }
    if largest.len() < 4 {
        return None;
    }
    let mut sum_x = 0.0;
    let mut sum_y = 0.0;
    let mut clipped = false;
    for (x, y) in &largest {
        sum_x += f64::from(*x);
        sum_y += f64::from(*y);
        clipped |= *x == 0 || *y == 0 || *x + 1 == width || *y + 1 == height;
    }
    let x = sum_x / largest.len() as f64 * f64::from(stride);
    let y = sum_y / largest.len() as f64 * f64::from(stride);
    let area = largest.len() as f64 * f64::from(stride * stride);
    Some(DetectedObject {
        x,
        y,
        radius: (area / std::f64::consts::PI).sqrt(),
        clipped,
        components: largest.len(),
    })
}

fn histogram_percentile(histogram: &[u64; 256], fraction: f64) -> f64 {
    let total = histogram.iter().sum::<u64>();
    if total == 0 {
        return 0.0;
    }
    let rank = (fraction * total as f64).ceil().max(1.0) as u64;
    let mut cumulative = 0_u64;
    for (value, count) in histogram.iter().enumerate() {
        cumulative += count;
        if cumulative >= rank {
            return value as f64;
        }
    }
    255.0
}

fn frame_luma(frame: &Frame, x: u32, y: u32) -> f64 {
    let row = y as usize * frame.descriptor.stride_bytes as usize;
    match frame.descriptor.pixel_format {
        PixelFormat::Mono8 | PixelFormat::Raw8 => f64::from(frame.data[row + x as usize]),
        PixelFormat::Mono16 | PixelFormat::Raw16 => {
            let offset = row + x as usize * 2;
            f64::from(u16::from_le_bytes([
                frame.data[offset],
                frame.data[offset + 1],
            ])) / 257.0
        }
        PixelFormat::Rgb24 | PixelFormat::Bgr24 => {
            let offset = row + x as usize * 3;
            let bgr = frame.descriptor.pixel_format == PixelFormat::Bgr24;
            let red = f64::from(frame.data[offset + usize::from(bgr) * 2]);
            let green = f64::from(frame.data[offset + 1]);
            let blue = f64::from(frame.data[offset + usize::from(!bgr) * 2]);
            0.2126 * red + 0.7152 * green + 0.0722 * blue
        }
    }
}

const fn pixel_format_code(format: PixelFormat) -> i32 {
    match format {
        PixelFormat::Mono8 => 0,
        PixelFormat::Mono16 => 1,
        PixelFormat::Raw8 => 2,
        PixelFormat::Raw16 => 3,
        PixelFormat::Rgb24 => 4,
        PixelFormat::Bgr24 => 5,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AnalysisError {
    #[error("raw frame analysis failed: {0}")]
    RawMetrics(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::FrameDescriptor;
    use std::time::{Instant, SystemTime};

    #[test]
    fn computes_live_metrics_for_a_mono_frame() {
        let descriptor = FrameDescriptor {
            sequence: 9,
            width: 2,
            height: 2,
            stride_bytes: 2,
            pixel_format: PixelFormat::Mono8,
            bayer_pattern: Default::default(),
            received_at: Instant::now(),
            utc_received_at: SystemTime::now(),
        };
        let frame = Frame::new(descriptor, vec![10, 20, 30, 40]).unwrap();
        let analysis = analyze_frame(&frame).unwrap();
        assert_eq!(analysis.sequence, 9);
        assert_eq!(analysis.sampled_pixels, 4);
        assert_eq!(analysis.histogram[20], 1);
        assert_eq!(analysis.mean_luma, 25.0);
        assert_eq!(analysis.minimum_luma, 10.0);
        assert_eq!(analysis.maximum_luma, 40.0);
    }

    #[test]
    fn detects_a_bright_disk_and_reports_center_and_diameter() {
        let width = 200;
        let height = 160;
        let mut data = vec![10_u8; width * height];
        for y in 0..height {
            for x in 0..width {
                if (x as f64 - 90.0).hypot(y as f64 - 80.0) <= 35.0 {
                    data[y * width + x] = 210;
                }
            }
        }
        let frame = Frame::new(
            FrameDescriptor {
                sequence: 2,
                width: width as u32,
                height: height as u32,
                stride_bytes: width as u32,
                pixel_format: PixelFormat::Mono8,
                bayer_pattern: Default::default(),
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            data,
        )
        .unwrap();
        let analysis = analyze_frame(&frame).unwrap();
        assert!(analysis.object_detected);
        assert!(!analysis.object_clipped);
        assert!((analysis.centroid_x - 90.0).abs() < 2.0);
        assert!((analysis.centroid_y - 80.0).abs() < 2.0);
        assert!((analysis.equivalent_diameter - 70.0).abs() < 5.0);
    }
}
