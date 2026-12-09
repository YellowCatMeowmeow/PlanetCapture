use crate::frame::{BayerPattern, Frame, PixelFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawBayerBalance {
    pub white_percent: [i32; 3],
    pub black_digital_numbers: [i32; 3],
}

impl Default for RawBayerBalance {
    fn default() -> Self {
        Self {
            white_percent: [100, 100, 100],
            black_digital_numbers: [0, 0, 0],
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RawBayerStatistics {
    pub midtone_mean: [f64; 3],
    pub low_percentile: [i32; 3],
    pub high_percentile: [i32; 3],
    pub midtone_count: [i32; 3],
    pub maximum_value: i32,
}

pub fn is_neutral_raw_bayer_balance(balance: &RawBayerBalance) -> bool {
    balance.white_percent == [100, 100, 100] && balance.black_digital_numbers == [0, 0, 0]
}

pub fn measure_raw_bayer_channels(frame: &Frame) -> Option<RawBayerStatistics> {
    if !valid_raw_frame(frame) {
        return None;
    }
    let sixteen = frame.descriptor.pixel_format == PixelFormat::Raw16;
    let maximum = if sixteen { 65_535 } else { 255 };
    let bins = maximum as usize + 1;
    let mut histogram = vec![0_u32; bins * 3];
    let mut sums = [0.0_f64; 3];
    let mut counts = [0_i32; 3];
    let mut all_counts = [0_i32; 3];
    for y in (0..frame.descriptor.height.saturating_sub(1)).step_by(16) {
        for x in (0..frame.descriptor.width.saturating_sub(1)).step_by(16) {
            for dy in 0..2 {
                for dx in 0..2 {
                    let offset = (y + dy) as usize * frame.descriptor.stride_bytes as usize
                        + (x + dx) as usize * if sixteen { 2 } else { 1 };
                    let value = read_sample(&frame.data, offset, sixteen);
                    let channel = bayer_channel(frame.descriptor.bayer_pattern, x + dx, y + dy);
                    histogram[channel * bins + value as usize] += 1;
                    all_counts[channel] += 1;
                    if value as f64 >= maximum as f64 * 0.03
                        && value as f64 <= maximum as f64 * 0.90
                    {
                        sums[channel] += value as f64;
                        counts[channel] += 1;
                    }
                }
            }
        }
    }
    if all_counts.iter().copied().min().unwrap_or_default() < 32 {
        return None;
    }
    let mut result = RawBayerStatistics {
        maximum_value: maximum,
        ..Default::default()
    };
    for channel in 0..3 {
        result.midtone_count[channel] = counts[channel];
        result.midtone_mean[channel] = if counts[channel] > 0 {
            sums[channel] / f64::from(counts[channel])
        } else {
            0.0
        };
        let mut cumulative = 0_i32;
        let mut low_found = false;
        for bin in 0..=maximum {
            cumulative += histogram[channel * bins + bin as usize] as i32;
            if !low_found && cumulative >= all_counts[channel] / 20 {
                result.low_percentile[channel] = bin;
                low_found = true;
            }
            if cumulative >= all_counts[channel] * 9 / 10 {
                result.high_percentile[channel] = bin;
                break;
            }
        }
    }
    Some(result)
}

pub fn recommend_raw_white_balance(
    statistics: &RawBayerStatistics,
    current: RawBayerBalance,
) -> Option<RawBayerBalance> {
    if statistics
        .midtone_count
        .into_iter()
        .min()
        .unwrap_or_default()
        < 32
        || statistics
            .midtone_mean
            .into_iter()
            .fold(f64::INFINITY, f64::min)
            <= 0.0
    {
        return None;
    }
    let black_scale = if statistics.maximum_value == 255 {
        257.0
    } else {
        1.0
    };
    let green =
        statistics.midtone_mean[1] - f64::from(current.black_digital_numbers[1]) / black_scale;
    if green <= 0.0 {
        return None;
    }
    let mut result = current;
    for channel in 0..3 {
        let value = statistics.midtone_mean[channel]
            - f64::from(current.black_digital_numbers[channel]) / black_scale;
        if value <= 0.0 {
            return None;
        }
        result.white_percent[channel] = (100.0 * green / value).round().clamp(25.0, 400.0) as i32;
    }
    result.white_percent[1] = 100;
    Some(result)
}

pub fn recommend_raw_black_balance(
    statistics: &RawBayerStatistics,
    current: RawBayerBalance,
) -> Option<RawBayerBalance> {
    if statistics.maximum_value <= 0
        || statistics
            .high_percentile
            .into_iter()
            .max()
            .unwrap_or_default()
            > statistics.maximum_value * 12 / 100
    {
        return None;
    }
    let mut result = current;
    result.black_digital_numbers = statistics.low_percentile;
    if statistics.maximum_value == 255 {
        for value in &mut result.black_digital_numbers {
            *value *= 257;
        }
    }
    Some(result)
}

pub fn apply_raw_bayer_balance(frame: &Frame, balance: &RawBayerBalance) -> Result<Frame, String> {
    if is_neutral_raw_bayer_balance(balance) {
        return Ok(frame.clone());
    }
    if !valid_raw_frame(frame) {
        return Err("RAW Bayer balance requires a valid Bayer frame".to_owned());
    }
    let sixteen = frame.descriptor.pixel_format == PixelFormat::Raw16;
    let maximum = if sixteen { 65_535 } else { 255 };
    let mut data = frame.data.to_vec();
    for y in 0..frame.descriptor.height {
        let row = y as usize * frame.descriptor.stride_bytes as usize;
        for x in 0..frame.descriptor.width {
            let channel = bayer_channel(frame.descriptor.bayer_pattern, x, y);
            let offset = row + x as usize * if sixteen { 2 } else { 1 };
            let original = read_sample(&data, offset, sixteen);
            let black = if sixteen {
                balance.black_digital_numbers[channel]
            } else {
                (balance.black_digital_numbers[channel] + 128) / 257
            };
            let corrected =
                (((original.saturating_sub(black)) * balance.white_percent[channel] + 50) / 100)
                    .clamp(0, maximum);
            data[offset] = (corrected & 0xff) as u8;
            if sixteen {
                data[offset + 1] = (corrected >> 8) as u8;
            }
        }
    }
    Frame::new(frame.descriptor.clone(), data).map_err(|error| error.to_string())
}

fn valid_raw_frame(frame: &Frame) -> bool {
    frame.descriptor.bayer_pattern != BayerPattern::None
        && matches!(
            frame.descriptor.pixel_format,
            PixelFormat::Raw8 | PixelFormat::Raw16
        )
        && frame.descriptor.width > 0
        && frame.descriptor.height > 0
        && frame
            .descriptor
            .required_bytes()
            .is_some_and(|required| frame.data.len() >= required)
}

const fn bayer_channel(pattern: BayerPattern, x: u32, y: u32) -> usize {
    let even_x = x & 1 == 0;
    let even_y = y & 1 == 0;
    match pattern {
        BayerPattern::Rggb => {
            if even_y {
                if even_x { 0 } else { 1 }
            } else if even_x {
                1
            } else {
                2
            }
        }
        BayerPattern::Grbg => {
            if even_y {
                if even_x { 1 } else { 0 }
            } else if even_x {
                2
            } else {
                1
            }
        }
        BayerPattern::Gbrg => {
            if even_y {
                if even_x { 1 } else { 2 }
            } else if even_x {
                0
            } else {
                1
            }
        }
        BayerPattern::Bggr => {
            if even_y {
                if even_x { 2 } else { 1 }
            } else if even_x {
                1
            } else {
                0
            }
        }
        BayerPattern::None => 1,
    }
}

fn read_sample(data: &[u8], offset: usize, sixteen: bool) -> i32 {
    i32::from(data[offset])
        + if sixteen {
            i32::from(data[offset + 1]) << 8
        } else {
            0
        }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Instant, SystemTime};

    use crate::frame::FrameDescriptor;

    use super::*;

    fn bayer_frame(width: u32, height: u32, values: impl Fn(u32, u32) -> u8) -> Frame {
        let mut data = vec![0_u8; (width * height) as usize];
        for y in 0..height {
            for x in 0..width {
                data[(y * width + x) as usize] = values(x, y);
            }
        }
        Frame {
            descriptor: FrameDescriptor {
                sequence: 1,
                width,
                height,
                stride_bytes: width,
                pixel_format: PixelFormat::Raw8,
                bayer_pattern: BayerPattern::Rggb,
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            data: Arc::from(data),
        }
    }

    #[test]
    fn measures_and_balances_raw_bayer_channels() {
        let frame = bayer_frame(128, 128, |x, y| {
            let channel = bayer_channel(BayerPattern::Rggb, x, y);
            [40, 80, 20][channel] as u8
        });
        let statistics = measure_raw_bayer_channels(&frame).unwrap();
        assert!((statistics.midtone_mean[0] - 40.0).abs() < 1e-9);
        assert!((statistics.midtone_mean[1] - 80.0).abs() < 1e-9);
        assert!((statistics.midtone_mean[2] - 20.0).abs() < 1e-9);
        let white = recommend_raw_white_balance(&statistics, RawBayerBalance::default()).unwrap();
        assert_eq!(white.white_percent, [200, 100, 400]);
        let balanced = apply_raw_bayer_balance(&frame, &white).unwrap();
        assert_eq!(balanced.data[0], 80);
        assert_eq!(balanced.data[1], 80);
        assert_eq!(balanced.data[64], 80);
    }

    #[test]
    fn neutral_balance_preserves_pixels() {
        let frame = bayer_frame(4, 4, |x, y| (x + y) as u8);
        let balanced = apply_raw_bayer_balance(&frame, &RawBayerBalance::default()).unwrap();
        assert_eq!(balanced.data, frame.data);
    }
}
