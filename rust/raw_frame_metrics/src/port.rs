//! Rust port of PlanetCapture's raw frame metric extraction.
//! Check it with fast-anything verify.
#![allow(non_snake_case)]

pub const SAMPLED_PIXELS: usize = 0;
pub const HISTOGRAM_OFFSET: usize = 1;
pub const MINIMUM_LUMA: usize = 257;
pub const MAXIMUM_LUMA: usize = 258;
pub const MEAN_LUMA: usize = 259;
pub const PERCENTILE_01: usize = 260;
pub const PERCENTILE_50: usize = 261;
pub const PERCENTILE_95: usize = 262;
pub const PERCENTILE_99: usize = 263;
pub const CONTRAST: usize = 264;
pub const SATURATED_FRACTION: usize = 265;
pub const SHARPNESS: usize = 266;
pub const FEATURE_X: usize = 267;
pub const FEATURE_Y: usize = 268;
pub const FEATURE_SCORE: usize = 269;
pub const FEATURE_DETECTED: usize = 270;
pub const RED_MINUS_GREEN_X: usize = 271;
pub const RED_MINUS_GREEN_Y: usize = 272;
pub const RED_MINUS_GREEN_VALID: usize = 273;
pub const BLUE_MINUS_GREEN_X: usize = 274;
pub const BLUE_MINUS_GREEN_Y: usize = 275;
pub const BLUE_MINUS_GREEN_VALID: usize = 276;
pub const VALUE_COUNT: usize = 277;

#[derive(Clone, Copy)]
struct PixelValue {
    luma: f64,
    red: f64,
    green: f64,
    blue: f64,
    maximum_channel: f64,
}

fn bytes_per_pixel(format: i32) -> Result<u32, String> {
    match format {
        0 | 2 => Ok(1),
        1 | 3 => Ok(2),
        4 | 5 => Ok(3),
        _ => Err("Unsupported raw frame pixel format".to_owned()),
    }
}

#[inline(always)]
fn read_pixel(pixels: &[u8], x: u32, y: u32, stride_bytes: u32, pixel_format: i32) -> PixelValue {
    let row = y as usize * stride_bytes as usize;
    if pixel_format == 0 || pixel_format == 2 {
        let value = pixels[row + x as usize] as f64;
        return PixelValue {
            luma: value,
            red: value,
            green: value,
            blue: value,
            maximum_channel: value,
        };
    }
    if pixel_format == 1 || pixel_format == 3 {
        let offset = row + x as usize * 2;
        let value16 = pixels[offset] as u16 | ((pixels[offset + 1] as u16) << 8);
        let value = value16 as f64 / 257.0;
        return PixelValue {
            luma: value,
            red: value,
            green: value,
            blue: value,
            maximum_channel: value,
        };
    }

    let offset = row + x as usize * 3;
    let bgr = pixel_format == 5;
    let red = pixels[offset + if bgr { 2 } else { 0 }] as f64;
    let green = pixels[offset + 1] as f64;
    let blue = pixels[offset + if bgr { 0 } else { 2 }] as f64;
    PixelValue {
        luma: 0.2126 * red + 0.7152 * green + 0.0722 * blue,
        red,
        green,
        blue,
        maximum_channel: red.max(green).max(blue),
    }
}

fn percentile_from_histogram(histogram: &[f64; 256], sampled_pixels: u64, fraction: f64) -> f64 {
    let rank = (fraction * sampled_pixels as f64).ceil() as u64;
    let mut cumulative = 0_u64;
    for (bin, count) in histogram.iter().enumerate() {
        cumulative += *count as u64;
        if cumulative >= rank.max(1) {
            return bin as f64;
        }
    }
    255.0
}

#[allow(clippy::too_many_arguments)] // This wrapper keeps fast-anything verification reproducible.
pub fn analyzeRawFrameMetrics(
    pixels: Vec<u8>,
    frameWidth: u32,
    frameHeight: u32,
    strideBytes: u32,
    pixelFormat: i32,
    regionX: u32,
    regionY: u32,
    regionWidth: u32,
    regionHeight: u32,
) -> Result<Vec<f64>, String> {
    analyzeRawFrameMetricsSlice(
        &pixels,
        frameWidth,
        frameHeight,
        strideBytes,
        pixelFormat,
        regionX,
        regionY,
        regionWidth,
        regionHeight,
    )
}

#[allow(clippy::too_many_arguments)] // The argument list mirrors the C++ boundary.
pub fn analyzeRawFrameMetricsSlice(
    pixels: &[u8],
    frameWidth: u32,
    frameHeight: u32,
    strideBytes: u32,
    pixelFormat: i32,
    mut regionX: u32,
    mut regionY: u32,
    mut regionWidth: u32,
    mut regionHeight: u32,
) -> Result<Vec<f64>, String> {
    let pixel_bytes = bytes_per_pixel(pixelFormat)?;
    let required_bytes = strideBytes as u64 * frameHeight as u64;
    if frameWidth == 0
        || frameHeight == 0
        || (strideBytes as u64) < frameWidth as u64 * pixel_bytes as u64
        || (pixels.len() as u64) < required_bytes
    {
        return Err("Raw frame buffer is smaller than its descriptor".to_owned());
    }

    if regionWidth == 0 || regionHeight == 0 {
        regionX = 0;
        regionY = 0;
        regionWidth = frameWidth;
        regionHeight = frameHeight;
    }
    regionX = regionX.min(frameWidth);
    regionY = regionY.min(frameHeight);
    regionWidth = regionWidth.min(frameWidth - regionX);
    regionHeight = regionHeight.min(frameHeight - regionY);

    let mut metrics = vec![0.0_f64; VALUE_COUNT];
    if regionWidth == 0 || regionHeight == 0 {
        return Ok(metrics);
    }

    let region_pixels = regionWidth as u64 * regionHeight as u64;
    let sample_stride = (1.0_f64).max((region_pixels as f64 / 100_000.0).sqrt().ceil()) as u32;

    let mut histogram = [0.0_f64; 256];
    let mut sampled_pixels = 0_u64;
    let mut saturated_pixels = 0.0_f64;
    let mut sum = 0.0_f64;
    let mut sum_squares = 0.0_f64;
    let mut minimum = 255.0_f64;
    let mut maximum = 0.0_f64;
    let mut gradient_sum = 0.0_f64;
    let mut strongest_feature = 0.0_f64;
    let mut gradient_samples = 0_u64;
    let mut red_weight = 0.0_f64;
    let mut red_x = 0.0_f64;
    let mut red_y = 0.0_f64;
    let mut green_weight = 0.0_f64;
    let mut green_x = 0.0_f64;
    let mut green_y = 0.0_f64;
    let mut blue_weight = 0.0_f64;
    let mut blue_x = 0.0_f64;
    let mut blue_y = 0.0_f64;

    let region_end_x = regionX + regionWidth;
    let region_end_y = regionY + regionHeight;
    let mut y = regionY;
    while y < region_end_y {
        let mut x = regionX;
        while x < region_end_x {
            let pixel = read_pixel(pixels, x, y, strideBytes, pixelFormat);
            let bin = pixel.luma.clamp(0.0, 255.0) as usize;
            histogram[bin] += 1.0;
            sampled_pixels += 1;
            sum += pixel.luma;
            sum_squares += pixel.luma * pixel.luma;
            minimum = minimum.min(pixel.luma);
            maximum = maximum.max(pixel.luma);
            if pixel.maximum_channel >= 254.0 {
                saturated_pixels += 1.0;
            }

            red_weight += pixel.red;
            red_x += pixel.red * x as f64;
            red_y += pixel.red * y as f64;
            green_weight += pixel.green;
            green_x += pixel.green * x as f64;
            green_y += pixel.green * y as f64;
            blue_weight += pixel.blue;
            blue_x += pixel.blue * x as f64;
            blue_y += pixel.blue * y as f64;

            if x + sample_stride < region_end_x && y + sample_stride < region_end_y {
                let right = read_pixel(pixels, x + sample_stride, y, strideBytes, pixelFormat);
                let down = read_pixel(pixels, x, y + sample_stride, strideBytes, pixelFormat);
                let dx = right.luma - pixel.luma;
                let dy = down.luma - pixel.luma;
                gradient_sum += (dx * dx + dy * dy) / (2.0 * 255.0 * 255.0);
                let feature_score = (dx * dy).abs() + 0.25 * (dx * dx + dy * dy);
                if feature_score > strongest_feature {
                    strongest_feature = feature_score;
                    metrics[FEATURE_X] = x as f64 + sample_stride as f64 * 0.5;
                    metrics[FEATURE_Y] = y as f64 + sample_stride as f64 * 0.5;
                }
                gradient_samples += 1;
            }
            x += sample_stride;
        }
        y += sample_stride;
    }

    if sampled_pixels == 0 {
        return Ok(metrics);
    }
    for (destination, source) in metrics[HISTOGRAM_OFFSET..HISTOGRAM_OFFSET + 256]
        .iter_mut()
        .zip(histogram)
    {
        *destination = source;
    }
    metrics[SAMPLED_PIXELS] = sampled_pixels as f64;
    metrics[MINIMUM_LUMA] = minimum;
    metrics[MAXIMUM_LUMA] = maximum;
    metrics[MEAN_LUMA] = sum / sampled_pixels as f64;
    metrics[PERCENTILE_01] = percentile_from_histogram(&histogram, sampled_pixels, 0.01);
    metrics[PERCENTILE_50] = percentile_from_histogram(&histogram, sampled_pixels, 0.50);
    metrics[PERCENTILE_95] = percentile_from_histogram(&histogram, sampled_pixels, 0.95);
    metrics[PERCENTILE_99] = percentile_from_histogram(&histogram, sampled_pixels, 0.99);
    metrics[SATURATED_FRACTION] = saturated_pixels / sampled_pixels as f64;
    metrics[SHARPNESS] = if gradient_samples == 0 {
        0.0
    } else {
        gradient_sum / gradient_samples as f64
    };
    metrics[FEATURE_SCORE] = strongest_feature / (255.0 * 255.0);
    metrics[FEATURE_DETECTED] = if metrics[FEATURE_SCORE] >= 0.005 {
        1.0
    } else {
        0.0
    };
    let variance =
        (sum_squares / sampled_pixels as f64 - metrics[MEAN_LUMA] * metrics[MEAN_LUMA]).max(0.0);
    metrics[CONTRAST] = variance.sqrt() / 255.0;

    let color = pixelFormat == 4 || pixelFormat == 5;
    if color && red_weight > 0.0 && green_weight > 0.0 && blue_weight > 0.0 {
        let gx = green_x / green_weight;
        let gy = green_y / green_weight;
        metrics[RED_MINUS_GREEN_X] = red_x / red_weight - gx;
        metrics[RED_MINUS_GREEN_Y] = red_y / red_weight - gy;
        metrics[RED_MINUS_GREEN_VALID] = 1.0;
        metrics[BLUE_MINUS_GREEN_X] = blue_x / blue_weight - gx;
        metrics[BLUE_MINUS_GREEN_Y] = blue_y / blue_weight - gy;
        metrics[BLUE_MINUS_GREEN_VALID] = 1.0;
    }
    Ok(metrics)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_an_unknown_pixel_format() {
        let error = analyzeRawFrameMetricsSlice(&[0; 4], 2, 2, 2, 99, 0, 0, 2, 2).unwrap_err();
        assert_eq!(error, "Unsupported raw frame pixel format");
    }

    #[test]
    fn rejects_a_truncated_frame() {
        let error = analyzeRawFrameMetricsSlice(&[0; 3], 2, 2, 2, 0, 0, 0, 2, 2).unwrap_err();
        assert_eq!(error, "Raw frame buffer is smaller than its descriptor");
    }

    #[test]
    fn computes_mono8_histogram_and_statistics() {
        let metrics =
            analyzeRawFrameMetricsSlice(&[10, 20, 30, 40], 2, 2, 2, 0, 0, 0, 2, 2).unwrap();
        assert_eq!(metrics.len(), VALUE_COUNT);
        assert_eq!(metrics[SAMPLED_PIXELS], 4.0);
        assert_eq!(metrics[HISTOGRAM_OFFSET + 10], 1.0);
        assert_eq!(metrics[HISTOGRAM_OFFSET + 20], 1.0);
        assert_eq!(metrics[HISTOGRAM_OFFSET + 30], 1.0);
        assert_eq!(metrics[HISTOGRAM_OFFSET + 40], 1.0);
        assert_eq!(metrics[MINIMUM_LUMA], 10.0);
        assert_eq!(metrics[MAXIMUM_LUMA], 40.0);
        assert_eq!(metrics[MEAN_LUMA], 25.0);
        assert_eq!(metrics[PERCENTILE_01], 10.0);
        assert_eq!(metrics[PERCENTILE_50], 20.0);
        assert_eq!(metrics[PERCENTILE_95], 40.0);
        assert_eq!(metrics[PERCENTILE_99], 40.0);
        assert_eq!(metrics[SATURATED_FRACTION], 0.0);
    }
}
