use crate::frame::Frame;
use crate::preview_image::frame_to_rgb_image;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct MosaicTile {
    pub row: u32,
    pub column: u32,
    pub center_x: f64,
    pub center_y: f64,
}

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MosaicPulseAxis {
    pub polarity: i32,
    pub calibrated: bool,
    pub rate_scale: f64,
}

impl Default for MosaicPulseAxis {
    fn default() -> Self {
        Self {
            polarity: 1,
            calibrated: false,
            rate_scale: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MosaicAxisObservation {
    Unresolved,
    Calibrated,
    Reversed,
    Consistent,
    Unsafe,
}

impl MosaicPulseAxis {
    pub fn observe(
        &mut self,
        coordinate_delta: f64,
        nominal_direction: i32,
        nominal_travel: f64,
    ) -> MosaicAxisObservation {
        if !coordinate_delta.is_finite()
            || !nominal_travel.is_finite()
            || nominal_travel <= 0.0
            || nominal_direction == 0
        {
            return MosaicAxisObservation::Unsafe;
        }
        if coordinate_delta.abs() < 1.0 / 3600.0 {
            return MosaicAxisObservation::Unresolved;
        }
        let response = coordinate_delta / (f64::from(nominal_direction) * nominal_travel);
        if response.abs() > 4.0 {
            return MosaicAxisObservation::Unsafe;
        }
        let observed_polarity = if response < 0.0 { -1 } else { 1 };
        if self.calibrated && observed_polarity != self.polarity {
            return MosaicAxisObservation::Unsafe;
        }
        let first = !self.calibrated;
        let reversed = first && observed_polarity != self.polarity;
        self.polarity = observed_polarity;
        self.calibrated = true;
        self.rate_scale = response.abs().clamp(0.25, 4.0);
        if reversed {
            MosaicAxisObservation::Reversed
        } else if first {
            MosaicAxisObservation::Calibrated
        } else {
            MosaicAxisObservation::Consistent
        }
    }

    pub fn direction_sign(&self, axis_error: f64) -> i32 {
        (if axis_error > 0.0 { 1 } else { -1 }) * self.polarity
    }

    pub fn duration_milliseconds(&self, axis_error: f64, nominal_rate: f64) -> i32 {
        let rate = nominal_rate * self.rate_scale;
        let seconds = axis_error.abs().mul_add(0.7, 0.0).min(0.005) / rate;
        (seconds * 1000.0).round().clamp(80.0, 1000.0) as i32
    }

    pub fn axis_duration_milliseconds(&self, axis_error: f64, rate: f64) -> i32 {
        let travel = if self.calibrated {
            (axis_error.abs() * 0.75 / self.rate_scale).min(0.010)
        } else {
            (axis_error.abs() * 0.5).min(0.0025)
        };
        (travel / rate * 1000.0)
            .round()
            .clamp(50.0, if self.calibrated { 1000.0 } else { 200.0 }) as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MosaicRateRange {
    pub minimum: f64,
    pub maximum: f64,
}

pub fn mosaic_supported_axis_rate(ranges: &[MosaicRateRange]) -> f64 {
    const MAXIMUM: f64 = 8.0 * 360.0 / 86_164.090_5;
    let mut result: f64 = 0.0;
    for range in ranges {
        if !range.minimum.is_finite()
            || !range.maximum.is_finite()
            || range.minimum < 0.0
            || range.maximum < range.minimum
            || range.minimum > MAXIMUM
        {
            continue;
        }
        result = result.max(range.maximum.min(MAXIMUM));
    }
    if result >= 3.0 * 360.0 / 86_164.090_5 {
        result
    } else {
        0.0
    }
}

pub fn mosaic_may_use_axis_motion(alignment: i32, tracking: bool, rate: f64, error: f64) -> bool {
    matches!(alignment, 1 | 2)
        && tracking
        && rate.is_finite()
        && rate > 0.0
        && rate <= 8.0 * 360.0 / 86_164.090_5
        && error.abs() > 14.0 / 3600.0
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MosaicRegistrationHint {
    pub expected_displacement_pixels: Option<(f64, f64)>,
    pub expected_magnitude_pixels: f64,
    pub tolerance_pixels: f64,
}

impl Default for MosaicRegistrationHint {
    fn default() -> Self {
        Self {
            expected_displacement_pixels: None,
            expected_magnitude_pixels: -1.0,
            tolerance_pixels: f64::INFINITY,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MosaicTranslationRegistration {
    pub camera_center_displacement_pixels: (f64, f64),
    pub score: f64,
    pub overlap: f64,
    pub valid: bool,
}

pub fn plan_mosaic(
    target_width: f64,
    target_height: f64,
    field_width: f64,
    field_height: f64,
    overlap_fraction: f64,
) -> Result<Vec<MosaicTile>, String> {
    if !target_width.is_finite()
        || !target_height.is_finite()
        || !field_width.is_finite()
        || !field_height.is_finite()
        || target_width <= 0.0
        || target_height <= 0.0
        || field_width <= 0.0
        || field_height <= 0.0
        || !overlap_fraction.is_finite()
        || !(0.0..1.0).contains(&overlap_fraction)
    {
        return Err("Invalid mosaic dimensions or overlap".to_owned());
    }
    let step_x = field_width * (1.0 - overlap_fraction);
    let step_y = field_height * (1.0 - overlap_fraction);
    let columns = (((target_width - field_width).max(0.0) / step_x).ceil() + 1.0).max(1.0) as u32;
    let rows = (((target_height - field_height).max(0.0) / step_y).ceil() + 1.0).max(1.0) as u32;
    let covered_width = field_width + f64::from(columns - 1) * step_x;
    let covered_height = field_height + f64::from(rows - 1) * step_y;
    let start_x = (target_width - covered_width) * 0.5 + field_width * 0.5;
    let start_y = (target_height - covered_height) * 0.5 + field_height * 0.5;
    let mut tiles = Vec::with_capacity((rows * columns) as usize);
    for row in 0..rows {
        for order in 0..columns {
            let column = if row % 2 == 0 {
                order
            } else {
                columns - 1 - order
            };
            tiles.push(MosaicTile {
                row,
                column,
                center_x: start_x + f64::from(column) * step_x,
                center_y: start_y + f64::from(row) * step_y,
            });
        }
    }
    Ok(tiles)
}

pub fn plan_elliptical_mosaic(
    target_width: f64,
    target_height: f64,
    field_width: f64,
    field_height: f64,
    overlap_fraction: f64,
) -> Result<Vec<MosaicTile>, String> {
    let mut tiles = plan_mosaic(
        target_width,
        target_height,
        field_width,
        field_height,
        overlap_fraction,
    )?;
    let radius_x = target_width * 0.5;
    let radius_y = target_height * 0.5;
    let center_x = radius_x;
    let center_y = radius_y;
    let inset_x = radius_x.min(field_width * 0.42);
    let inset_y = radius_y.min(field_height * 0.42);
    for tile in &mut tiles {
        tile.center_x = tile.center_x.clamp(inset_x, target_width - inset_x);
        tile.center_y = tile.center_y.clamp(inset_y, target_height - inset_y);
    }
    tiles.retain(|tile| {
        let mut inside = 0;
        const SAMPLES: i32 = 11;
        for y in 0..SAMPLES {
            for x in 0..SAMPLES {
                let px =
                    tile.center_x + (f64::from(x) / f64::from(SAMPLES - 1) - 0.5) * field_width;
                let py =
                    tile.center_y + (f64::from(y) / f64::from(SAMPLES - 1) - 0.5) * field_height;
                let nx = (px - center_x) / radius_x;
                let ny = (py - center_y) / radius_y;
                if nx * nx + ny * ny <= 1.0 {
                    inside += 1;
                }
            }
        }
        inside >= 12
    });
    let mut unique = Vec::with_capacity(tiles.len());
    for tile in tiles {
        if !unique.iter().any(|item: &MosaicTile| {
            (item.center_x - tile.center_x).abs() < 1e-9
                && (item.center_y - tile.center_y).abs() < 1e-9
        }) {
            unique.push(tile);
        }
    }
    Ok(unique)
}

pub fn register_mosaic_translation(
    first: &Frame,
    second: &Frame,
    hint: MosaicRegistrationHint,
) -> MosaicTranslationRegistration {
    let Some(first_rgb) = frame_to_rgb_image(first).ok() else {
        return invalid_registration();
    };
    let Some(second_rgb) = frame_to_rgb_image(second).ok() else {
        return invalid_registration();
    };
    let first = exchange::grayscale_resized(&first_rgb, 128, 128);
    let second = exchange::grayscale_resized(&second_rgb, 128, 128);
    let mut best = SearchBest::default();
    let mut raw = SearchBest::default();
    for y in (-108..=108).step_by(2) {
        for x in (-108..=108).step_by(2) {
            consider(
                &first,
                &second,
                x,
                y,
                128,
                hint,
                first_rgb.width(),
                first_rgb.height(),
                &mut best,
                Some(&mut raw),
            );
        }
    }
    let coarse_x = best.x;
    let coarse_y = best.y;
    for y in coarse_y - 5..=coarse_y + 5 {
        for x in coarse_x - 5..=coarse_x + 5 {
            if x.abs() <= 108 && y.abs() <= 108 {
                consider(
                    &first,
                    &second,
                    x,
                    y,
                    128,
                    hint,
                    first_rgb.width(),
                    first_rgb.height(),
                    &mut best,
                    None,
                );
            }
        }
    }

    let fine_first = exchange::grayscale_resized(&first_rgb, 512, 512);
    let fine_second = exchange::grayscale_resized(&second_rgb, 512, 512);
    let first_threshold = foreground_threshold(&fine_first);
    let second_threshold = foreground_threshold(&fine_second);
    let available_foreground = foreground_samples(&fine_first, first_threshold)
        .min(foreground_samples(&fine_second, second_threshold));
    let mut fine_best = SearchBest::default();
    let seed_x = best.x * 4;
    let seed_y = best.y * 4;
    for raw_seed in [
        Some((seed_x, seed_y)),
        (raw.x != best.x || raw.y != best.y).then_some((raw.x * 4, raw.y * 4)),
    ]
    .into_iter()
    .flatten()
    {
        for y in raw_seed.1 - 12..=raw_seed.1 + 12 {
            for x in raw_seed.0 - 12..=raw_seed.0 + 12 {
                consider_fine(
                    &fine_first,
                    &fine_second,
                    x,
                    y,
                    first_threshold,
                    second_threshold,
                    available_foreground,
                    hint,
                    first_rgb.width(),
                    first_rgb.height(),
                    &mut fine_best,
                );
            }
        }
    }
    let (x, y, score, overlap) = if fine_best.score >= -1.0 {
        (fine_best.x, fine_best.y, fine_best.score, fine_best.overlap)
    } else {
        (best.x, best.y, best.score, best.overlap)
    };
    let scale_x = first_rgb.width() as f64
        / if fine_best.score >= -1.0 {
            512.0
        } else {
            128.0
        };
    let scale_y = first_rgb.height() as f64
        / if fine_best.score >= -1.0 {
            512.0
        } else {
            128.0
        };
    let displacement = (f64::from(x) * scale_x, f64::from(y) * scale_y);
    let hint_satisfied = if let Some(expected) = hint.expected_displacement_pixels {
        hint.tolerance_pixels.is_infinite()
            || ((displacement.0 - expected.0).powi(2) + (displacement.1 - expected.1).powi(2))
                .sqrt()
                <= hint.tolerance_pixels
    } else if hint.expected_magnitude_pixels >= 0.0 {
        hint.tolerance_pixels.is_infinite()
            || (displacement.0.hypot(displacement.1) - hint.expected_magnitude_pixels).abs()
                <= hint.tolerance_pixels
    } else {
        true
    };
    let strong_texture = score >= 0.82
        && overlap >= 0.35
        && displacement.0.abs() <= f64::from(first_rgb.width()) * 0.48
        && displacement.1.abs() <= f64::from(first_rgb.height()) * 0.48;
    MosaicTranslationRegistration {
        camera_center_displacement_pixels: displacement,
        score,
        overlap,
        valid: score.is_finite()
            && score >= 0.12
            && overlap >= 0.10
            && (hint_satisfied || strong_texture),
    }
}

#[derive(Debug, Clone, Copy)]
struct SearchBest {
    x: i32,
    y: i32,
    score: f64,
    overlap: f64,
    ranked: f64,
}

impl Default for SearchBest {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            score: -2.0,
            overlap: 0.0,
            ranked: f64::NEG_INFINITY,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn consider(
    first: &[u8],
    second: &[u8],
    dx: i32,
    dy: i32,
    size: usize,
    hint: MosaicRegistrationHint,
    source_width: u32,
    source_height: u32,
    best: &mut SearchBest,
    raw: Option<&mut SearchBest>,
) {
    let (score, overlap) = correlate(first, second, size, dx, dy, 2, 2, None, None);
    if let Some(raw) = raw
        && score > raw.score
    {
        raw.x = dx;
        raw.y = dy;
        raw.score = score;
    }
    let displacement = (
        f64::from(dx) * f64::from(source_width) / size as f64,
        f64::from(dy) * f64::from(source_height) / size as f64,
    );
    let ranked = score + overlap.min(0.70) * 0.22 - hint_penalty(displacement, hint, 0.32);
    if ranked > best.ranked {
        *best = SearchBest {
            x: dx,
            y: dy,
            score,
            overlap,
            ranked,
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn consider_fine(
    first: &[u8],
    second: &[u8],
    dx: i32,
    dy: i32,
    first_threshold: u8,
    second_threshold: u8,
    available_foreground: usize,
    hint: MosaicRegistrationHint,
    source_width: u32,
    source_height: u32,
    best: &mut SearchBest,
) {
    let (score, overlap) = correlate(
        first,
        second,
        512,
        dx,
        dy,
        3,
        5,
        Some((first_threshold, second_threshold)),
        Some(available_foreground),
    );
    if score < -1.0 {
        return;
    }
    let displacement = (
        f64::from(dx) * f64::from(source_width) / 512.0,
        f64::from(dy) * f64::from(source_height) / 512.0,
    );
    let ranked = score + overlap.min(1.0) * 0.12 - hint_penalty(displacement, hint, 0.08);
    if ranked > best.ranked {
        *best = SearchBest {
            x: dx,
            y: dy,
            score,
            overlap,
            ranked,
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn correlate(
    first: &[u8],
    second: &[u8],
    size: usize,
    dx: i32,
    dy: i32,
    step: usize,
    margin: i32,
    thresholds: Option<(u8, u8)>,
    available_foreground: Option<usize>,
) -> (f64, f64) {
    let mut first_sum = 0.0;
    let mut second_sum = 0.0;
    let mut first_squared = 0.0;
    let mut second_squared = 0.0;
    let mut product = 0.0;
    let mut samples = 0;
    let start = margin.max(2) as usize;
    for y in (start..size - start).step_by(step) {
        let second_y = y as i32 - dy;
        if second_y < margin || second_y >= size as i32 - margin {
            continue;
        }
        for x in (start..size - start).step_by(step) {
            let second_x = x as i32 - dx;
            if second_x < margin || second_x >= size as i32 - margin {
                continue;
            }
            let a = first[y * size + x];
            let b = second[second_y as usize * size + second_x as usize];
            if let Some((first_threshold, second_threshold)) = thresholds
                && (a <= first_threshold || b <= second_threshold)
            {
                continue;
            }
            first_sum += f64::from(a);
            second_sum += f64::from(b);
            first_squared += f64::from(a) * f64::from(a);
            second_squared += f64::from(b) * f64::from(b);
            product += f64::from(a) * f64::from(b);
            samples += 1;
        }
    }
    let minimum_samples = if thresholds.is_some() { 45 } else { 220 };
    if samples < minimum_samples || available_foreground.is_some_and(|available| available < 45) {
        return (-2.0, 0.0);
    }
    let n = samples as f64;
    let first_variance = first_squared - first_sum * first_sum / n;
    let second_variance = second_squared - second_sum * second_sum / n;
    if first_variance < 100.0 || second_variance < 100.0 {
        return (-2.0, 0.0);
    }
    let score = (product - first_sum * second_sum / n) / (first_variance * second_variance).sqrt();
    let overlap = available_foreground.map_or_else(
        || samples as f64 / ((size as f64 / 2.0 - 2.0) * (size as f64 / 2.0 - 2.0)),
        |available| samples as f64 / available as f64,
    );
    (score, overlap)
}

fn hint_penalty(displacement: (f64, f64), hint: MosaicRegistrationHint, weight: f64) -> f64 {
    let tolerance = hint.tolerance_pixels.max(1.0);
    if let Some(expected) = hint.expected_displacement_pixels {
        weight
            * ((displacement.0 - expected.0).hypot(displacement.1 - expected.1) / tolerance)
                .min(4.0)
    } else if hint.expected_magnitude_pixels >= 0.0 {
        weight
            * ((displacement.0.hypot(displacement.1) - hint.expected_magnitude_pixels).abs()
                / tolerance)
                .min(4.0)
    } else {
        0.0
    }
}

fn foreground_threshold(image: &[u8]) -> u8 {
    let mut histogram = [0_u32; 256];
    for y in (0..512).step_by(3) {
        for x in (0..512).step_by(3) {
            histogram[image[y * 512 + x] as usize] += 1;
        }
    }
    let total = 512_u32.div_ceil(3) * 512_u32.div_ceil(3);
    let percentile = |numerator: u32, denominator: u32| {
        let mut count = 0;
        for (level, value) in histogram.iter().enumerate() {
            count += value;
            if count * denominator >= total * numerator {
                return level as u8;
            }
        }
        255
    };
    let background = percentile(5, 100);
    let highlight = percentile(99, 100);
    (u16::from(background) + u16::from(highlight.saturating_sub(background).max(2) / 25))
        .clamp(2, 250) as u8
}

fn foreground_samples(image: &[u8], threshold: u8) -> usize {
    let mut count = 0;
    for y in (5..507).step_by(3) {
        for x in (5..507).step_by(3) {
            count += usize::from(image[y * 512 + x] > threshold);
        }
    }
    count
}

fn invalid_registration() -> MosaicTranslationRegistration {
    MosaicTranslationRegistration {
        camera_center_displacement_pixels: (0.0, 0.0),
        score: 0.0,
        overlap: 0.0,
        valid: false,
    }
}

mod exchange {
    use image::{RgbImage, imageops::FilterType};

    pub fn grayscale_resized(image: &RgbImage, width: u32, height: u32) -> Vec<u8> {
        let resized = image::imageops::resize(image, width, height, FilterType::Triangle);
        let mut result = Vec::with_capacity((width * height) as usize);
        for pixel in resized.pixels() {
            result.push(
                (0.2126 * f32::from(pixel[0])
                    + 0.7152 * f32::from(pixel[1])
                    + 0.0722 * f32::from(pixel[2]))
                .round()
                .clamp(0.0, 255.0) as u8,
            );
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{BayerPattern, FrameDescriptor, PixelFormat};
    use std::sync::Arc;
    use std::time::{Instant, SystemTime};

    #[test]
    fn planner_uses_edge_first_snake_and_disc_trimming() {
        let tiles = plan_mosaic(2.0, 1.8, 1.0, 1.0, 0.2).unwrap();
        assert_eq!(tiles.len(), 6);
        assert_eq!((tiles[0].row, tiles[0].column), (0, 0));
        assert_eq!((tiles[3].row, tiles[3].column), (1, 2));
        let disc = plan_elliptical_mosaic(0.55, 0.55, 0.0711, 0.0533, 0.25).unwrap();
        assert!(disc.len() < plan_mosaic(0.55, 0.55, 0.0711, 0.0533, 0.25).unwrap().len());
        assert!(!disc.is_empty());
    }

    #[test]
    fn pulse_axis_learns_either_polarity_and_stops_unsafe_reversal() {
        for physical_polarity in [-1, 1] {
            for target in [-0.04_f64, -0.006, 0.006, 0.04] {
                let mut axis = MosaicPulseAxis::default();
                let mut coordinate = 0.0_f64;
                let mut pulses = 0;
                while (target - coordinate).abs() > 3.0 / 3600.0 && pulses < 64 {
                    let error = target - coordinate;
                    let sign = axis.direction_sign(error);
                    let duration = axis.duration_milliseconds(error, 0.002_089);
                    let expected = 0.002_089 * f64::from(duration) / 1000.0;
                    let mut next =
                        coordinate + f64::from(physical_polarity) * f64::from(sign) * expected;
                    next = (next * 7200.0).round() / 7200.0;
                    assert_ne!(
                        axis.observe(next - coordinate, sign, expected),
                        MosaicAxisObservation::Unsafe
                    );
                    coordinate = next;
                    pulses += 1;
                }
                assert!(pulses < 64);
                assert_eq!(axis.polarity, physical_polarity);
            }
        }
        let mut changed = MosaicPulseAxis::default();
        assert_eq!(
            changed.observe(0.002, 1, 0.002),
            MosaicAxisObservation::Calibrated
        );
        assert_eq!(
            changed.observe(-0.002, 1, 0.002),
            MosaicAxisObservation::Unsafe
        );
    }

    #[test]
    fn supported_axis_rate_rejects_ambiguous_slow_ranges() {
        let maximum = 8.0 * 360.0 / 86_164.090_5;
        assert!(
            (mosaic_supported_axis_rate(&[MosaicRateRange {
                minimum: 0.0,
                maximum: 5.0
            }]) - maximum)
                .abs()
                < 1e-10
        );
        assert_eq!(
            mosaic_supported_axis_rate(&[MosaicRateRange {
                minimum: 0.1,
                maximum: 5.0
            }]),
            0.0
        );
        assert!(mosaic_may_use_axis_motion(2, true, maximum, 0.02));
        assert!(!mosaic_may_use_axis_motion(0, true, maximum, 0.02));
        assert!(!mosaic_may_use_axis_motion(2, false, maximum, 0.02));
        assert!(!mosaic_may_use_axis_motion(2, true, maximum, 0.001));
    }

    #[test]
    fn registration_recovers_a_synthetic_translation() {
        let base = texture_frame(0);
        let shifted = texture_frame(7);
        let result = register_mosaic_translation(
            &base,
            &shifted,
            MosaicRegistrationHint {
                expected_displacement_pixels: Some((7.0, 0.0)),
                expected_magnitude_pixels: 7.0,
                tolerance_pixels: 3.0,
            },
        );
        assert!(result.valid);
        assert!(result.camera_center_displacement_pixels.0 > 0.0);
    }

    fn texture_frame(shift_x: u32) -> Frame {
        let width = 256;
        let height = 256;
        let mut data = vec![0_u8; (width * height) as usize];
        for y in 32..224 {
            for x in 32..224 {
                let sample_x = (x + shift_x) % 256;
                let value = ((sample_x * 17 + y * 29 + (sample_x ^ y) * 7) & 0xff) as u8;
                data[(y * width + x) as usize] = value;
            }
        }
        Frame {
            descriptor: FrameDescriptor {
                sequence: 1,
                width,
                height,
                stride_bytes: width,
                pixel_format: PixelFormat::Mono8,
                bayer_pattern: BayerPattern::None,
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            data: Arc::from(data),
        }
    }
}
