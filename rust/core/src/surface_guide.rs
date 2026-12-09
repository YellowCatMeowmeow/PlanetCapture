use crate::frame::{BayerPattern, Frame, PixelFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuideRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct SurfaceGuideReference {
    search: GuideRect,
    patch: GuideRect,
    template: Vec<f32>,
    template_sum: f32,
    template_square_sum: f32,
    anchor_x: f64,
    anchor_y: f64,
    frame_width: u32,
    frame_height: u32,
    pixel_format: PixelFormat,
    bayer_pattern: BayerPattern,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SurfaceGuideMatch {
    pub x: f64,
    pub y: f64,
    pub score: f64,
    pub valid: bool,
}

#[derive(Debug, Clone)]
struct GrayImage {
    width: u32,
    height: u32,
    pixels: Vec<f32>,
}

pub fn lock_surface_guide(
    frame: &Frame,
    search: GuideRect,
    x: f64,
    y: f64,
    generation: u64,
) -> Option<SurfaceGuideReference> {
    let search = clip_rect(frame, search)?;
    if !x.is_finite()
        || !y.is_finite()
        || x < f64::from(search.x)
        || y < f64::from(search.y)
        || x >= f64::from(search.x + search.width)
        || y >= f64::from(search.y + search.height)
    {
        return None;
    }
    let side = 64_u32.min(search.width / 2).min(search.height / 2);
    if side < 16 {
        return None;
    }
    let patch_x = (x - f64::from(side) / 2.0).round().clamp(
        f64::from(search.x),
        f64::from(search.x + search.width - side),
    ) as u32;
    let patch_y = (y - f64::from(side) / 2.0).round().clamp(
        f64::from(search.y),
        f64::from(search.y + search.height - side),
    ) as u32;
    let patch = GuideRect {
        x: patch_x,
        y: patch_y,
        width: side,
        height: side,
    };
    let image = gray_patch(frame, patch)?;
    let mean = image.pixels.iter().sum::<f32>() / image.pixels.len() as f32;
    let variance = image
        .pixels
        .iter()
        .map(|value| {
            let delta = *value - mean;
            delta * delta
        })
        .sum::<f32>()
        / image.pixels.len() as f32;
    if variance.sqrt() < 0.0015 {
        return None;
    }
    let template_sum = image.pixels.iter().sum();
    let template_square_sum = image.pixels.iter().map(|value| value * value).sum();
    Some(SurfaceGuideReference {
        search,
        patch,
        template: image.pixels,
        template_sum,
        template_square_sum,
        anchor_x: x,
        anchor_y: y,
        frame_width: frame.descriptor.width,
        frame_height: frame.descriptor.height,
        pixel_format: frame.descriptor.pixel_format,
        bayer_pattern: frame.descriptor.bayer_pattern,
        generation,
    })
}

pub fn match_surface_guide(frame: &Frame, reference: &SurfaceGuideReference) -> SurfaceGuideMatch {
    let descriptor = &frame.descriptor;
    if descriptor.width != reference.frame_width
        || descriptor.height != reference.frame_height
        || descriptor.pixel_format != reference.pixel_format
        || descriptor.bayer_pattern != reference.bayer_pattern
    {
        return SurfaceGuideMatch::default();
    }
    let Some(current) = gray_patch(frame, reference.search) else {
        return SurfaceGuideMatch::default();
    };
    let template_width = reference.patch.width as usize;
    let template_height = reference.patch.height as usize;
    if template_width > current.width as usize || template_height > current.height as usize {
        return SurfaceGuideMatch::default();
    }
    let factor = coarse_factor(template_width);
    let mut best_full = Score {
        x: 0,
        y: 0,
        value: f32::NEG_INFINITY,
    };
    if factor > 1 {
        let coarse_search = downsample(&current, factor);
        let template =
            downsample_template(&reference.template, template_width, template_height, factor);
        if let Some(coarse) = best_score(&coarse_search, &template) {
            let full_x = coarse.x * factor;
            let full_y = coarse.y * factor;
            let radius = factor * 4 + 2;
            best_full = best_score_in_window(
                &current,
                &reference.template,
                template_width,
                template_height,
                full_x as i32 - radius as i32,
                full_y as i32 - radius as i32,
                u32::try_from(full_x + radius).unwrap_or(u32::MAX),
                u32::try_from(full_y + radius).unwrap_or(u32::MAX),
                reference,
            );
        }
    }
    if !best_full.value.is_finite() || best_full.value < 0.65 {
        best_full = best_score_in_window(
            &current,
            &reference.template,
            template_width,
            template_height,
            0,
            0,
            current.width.saturating_sub(template_width as u32),
            current.height.saturating_sub(template_height as u32),
            reference,
        );
    }
    if !best_full.value.is_finite() || best_full.value < 0.65 {
        return SurfaceGuideMatch::default();
    }
    let subpixel = subpixel_offset(
        &current,
        &reference.template,
        template_width,
        template_height,
        best_full.x as i32,
        best_full.y as i32,
        reference,
    );
    let exclusion = 4_usize.max(template_width / 4);
    let second = second_peak(
        &current,
        &reference.template,
        template_width,
        template_height,
        best_full,
        exclusion,
        reference,
    );
    if best_full.value - second < 0.035 {
        return SurfaceGuideMatch::default();
    }
    SurfaceGuideMatch {
        x: reference.anchor_x
            + f64::from(reference.search.x)
            + best_full.x as f64
            + f64::from(subpixel.0)
            - f64::from(reference.patch.x),
        y: reference.anchor_y
            + f64::from(reference.search.y)
            + best_full.y as f64
            + f64::from(subpixel.1)
            - f64::from(reference.patch.y),
        score: f64::from(best_full.value),
        valid: true,
    }
}

#[derive(Clone, Copy)]
struct Score {
    x: usize,
    y: usize,
    value: f32,
}

fn best_score(search: &GrayImage, template: &GrayImage) -> Option<Score> {
    best_score_bounds(search, template, 0, 0, None)
}

#[allow(clippy::too_many_arguments)]
fn best_score_in_window(
    search: &GrayImage,
    template: &[f32],
    template_width: usize,
    template_height: usize,
    minimum_x: i32,
    minimum_y: i32,
    maximum_x: u32,
    maximum_y: u32,
    reference: &SurfaceGuideReference,
) -> Score {
    let minimum_x = minimum_x.max(0) as u32;
    let minimum_y = minimum_y.max(0) as u32;
    let maximum_x = maximum_x.min(search.width.saturating_sub(template_width as u32));
    let maximum_y = maximum_y.min(search.height.saturating_sub(template_height as u32));
    if minimum_x > maximum_x || minimum_y > maximum_y {
        return Score {
            x: 0,
            y: 0,
            value: f32::NEG_INFINITY,
        };
    }
    let mut best = Score {
        x: minimum_x as usize,
        y: minimum_y as usize,
        value: f32::NEG_INFINITY,
    };
    for y in minimum_y..=maximum_y {
        for x in minimum_x..=maximum_x {
            let value = normalized_correlation(
                search,
                template,
                template_width,
                template_height,
                x as usize,
                y as usize,
                reference,
            );
            if value > best.value {
                best = Score {
                    x: x as usize,
                    y: y as usize,
                    value,
                };
            }
        }
    }
    best
}

fn best_score_bounds(
    search: &GrayImage,
    template: &GrayImage,
    minimum_x: u32,
    minimum_y: u32,
    exclusion: Option<(usize, usize, usize)>,
) -> Option<Score> {
    if template.width > search.width || template.height > search.height {
        return None;
    }
    let mut best = Score {
        x: 0,
        y: 0,
        value: f32::NEG_INFINITY,
    };
    for y in minimum_y..=search.height - template.height {
        for x in minimum_x..=search.width - template.width {
            if exclusion.is_some_and(|(ex, ey, radius)| {
                (x as usize).abs_diff(ex) <= radius && (y as usize).abs_diff(ey) <= radius
            }) {
                continue;
            }
            let value = normalized_correlation_image(search, template, x as usize, y as usize);
            if value > best.value {
                best = Score {
                    x: x as usize,
                    y: y as usize,
                    value,
                };
            }
        }
    }
    best.value.is_finite().then_some(best)
}

fn second_peak(
    search: &GrayImage,
    template: &[f32],
    template_width: usize,
    template_height: usize,
    best: Score,
    exclusion: usize,
    reference: &SurfaceGuideReference,
) -> f32 {
    let mut second = f32::NEG_INFINITY;
    let maximum_x = search.width.saturating_sub(template_width as u32);
    let maximum_y = search.height.saturating_sub(template_height as u32);
    for y in 0..=maximum_y {
        for x in 0..=maximum_x {
            if x.abs_diff(best.x as u32) <= exclusion as u32
                && y.abs_diff(best.y as u32) <= exclusion as u32
            {
                continue;
            }
            second = second.max(normalized_correlation(
                search,
                template,
                template_width,
                template_height,
                x as usize,
                y as usize,
                reference,
            ));
        }
    }
    second
}

fn subpixel_offset(
    search: &GrayImage,
    template: &[f32],
    template_width: usize,
    template_height: usize,
    best_x: i32,
    best_y: i32,
    reference: &SurfaceGuideReference,
) -> (f32, f32) {
    if best_x <= 0
        || best_y <= 0
        || best_x + 1 >= search.width.saturating_sub(template_width as u32) as i32
        || best_y + 1 >= search.height.saturating_sub(template_height as u32) as i32
    {
        return (0.0, 0.0);
    }
    let score = |x: i32, y: i32| {
        normalized_correlation(
            search,
            template,
            template_width,
            template_height,
            x as usize,
            y as usize,
            reference,
        )
    };
    let peak = score(best_x, best_y);
    let gx = (score(best_x + 1, best_y) - score(best_x - 1, best_y)) / 2.0;
    let gy = (score(best_x, best_y + 1) - score(best_x, best_y - 1)) / 2.0;
    let xx = score(best_x + 1, best_y) + score(best_x - 1, best_y) - 2.0 * peak;
    let yy = score(best_x, best_y + 1) + score(best_x, best_y - 1) - 2.0 * peak;
    let xy = (score(best_x + 1, best_y + 1)
        - score(best_x + 1, best_y - 1)
        - score(best_x - 1, best_y + 1)
        + score(best_x - 1, best_y - 1))
        / 4.0;
    let determinant = xx * yy - xy * xy;
    if xx >= 0.0 || yy >= 0.0 || determinant <= 1e-10 {
        return (0.0, 0.0);
    }
    (
        ((-yy * gx + xy * gy) / determinant).clamp(-0.75, 0.75),
        ((xy * gx - xx * gy) / determinant).clamp(-0.75, 0.75),
    )
}

fn normalized_correlation_image(
    search: &GrayImage,
    template: &GrayImage,
    x: usize,
    y: usize,
) -> f32 {
    normalized_correlation_image_inner(search, template, x, y)
}

fn normalized_correlation_image_inner(
    search: &GrayImage,
    template: &GrayImage,
    x: usize,
    y: usize,
) -> f32 {
    let count = template.pixels.len() as f32;
    let template_sum = template.pixels.iter().sum::<f32>();
    let template_square_sum = template
        .pixels
        .iter()
        .map(|value| value * value)
        .sum::<f32>();
    let mut sum = 0.0;
    let mut square_sum = 0.0;
    let mut product_sum = 0.0;
    for template_y in 0..template.height as usize {
        let search_row = (y + template_y) * search.width as usize + x;
        let template_row = template_y * template.width as usize;
        for template_x in 0..template.width as usize {
            let image_value = search.pixels[search_row + template_x];
            let template_value = template.pixels[template_row + template_x];
            sum += image_value;
            square_sum += image_value * image_value;
            product_sum += image_value * template_value;
        }
    }
    let numerator = product_sum - template_sum * sum / count;
    let template_variance = template_square_sum - template_sum * template_sum / count;
    let image_variance = square_sum - sum * sum / count;
    let denominator = (template_variance.max(0.0) * image_variance.max(0.0)).sqrt();
    if denominator <= 1e-12 {
        0.0
    } else {
        numerator / denominator
    }
}

#[allow(clippy::too_many_arguments)]
fn normalized_correlation(
    search: &GrayImage,
    template: &[f32],
    template_width: usize,
    template_height: usize,
    x: usize,
    y: usize,
    reference: &SurfaceGuideReference,
) -> f32 {
    let count = (template_width * template_height) as f32;
    let mut sum = 0.0;
    let mut square_sum = 0.0;
    let mut product_sum = 0.0;
    for template_y in 0..template_height {
        let search_row = (y + template_y) * search.width as usize + x;
        let template_row = template_y * template_width;
        for template_x in 0..template_width {
            let image_value = search.pixels[search_row + template_x];
            let template_value = template[template_row + template_x];
            sum += image_value;
            square_sum += image_value * image_value;
            product_sum += image_value * template_value;
        }
    }
    let numerator = product_sum - reference.template_sum * sum / count;
    let template_variance =
        reference.template_square_sum - reference.template_sum * reference.template_sum / count;
    let image_variance = square_sum - sum * sum / count;
    let denominator = (template_variance.max(0.0) * image_variance.max(0.0)).sqrt();
    if denominator <= 1e-12 {
        0.0
    } else {
        numerator / denominator
    }
}

fn coarse_factor(template_width: usize) -> usize {
    if template_width >= 48 {
        4
    } else if template_width >= 32 {
        3
    } else if template_width >= 24 {
        2
    } else {
        1
    }
}

fn downsample(image: &GrayImage, factor: usize) -> GrayImage {
    downsample_values(&image.pixels, image.width, image.height, factor)
}

fn downsample_template(pixels: &[f32], width: usize, height: usize, factor: usize) -> GrayImage {
    downsample_values(pixels, width as u32, height as u32, factor)
}

fn downsample_values(pixels: &[f32], width: u32, height: u32, factor: usize) -> GrayImage {
    let factor = factor.max(1);
    let output_width = width as usize / factor;
    let output_height = height as usize / factor;
    let mut result = vec![0.0; output_width * output_height];
    for output_y in 0..output_height {
        for output_x in 0..output_width {
            let mut sum = 0.0;
            for dy in 0..factor {
                let row = (output_y * factor + dy) * width as usize + output_x * factor;
                for dx in 0..factor {
                    sum += pixels[row + dx];
                }
            }
            result[output_y * output_width + output_x] = sum / (factor * factor) as f32;
        }
    }
    GrayImage {
        width: output_width as u32,
        height: output_height as u32,
        pixels: result,
    }
}

fn gray_patch(frame: &Frame, rect: GuideRect) -> Option<GrayImage> {
    let clipped = clip_rect(frame, rect)?;
    if clipped != rect {
        return None;
    }
    let descriptor = &frame.descriptor;
    let mut pixels = Vec::with_capacity((rect.width * rect.height) as usize);
    let bytes_per_pixel = descriptor.pixel_format.bytes_per_pixel() as usize;
    for y in rect.y..rect.y + rect.height {
        let row = y as usize * descriptor.stride_bytes as usize;
        for x in rect.x..rect.x + rect.width {
            let offset = row + x as usize * bytes_per_pixel;
            let value = match descriptor.pixel_format {
                PixelFormat::Mono8 | PixelFormat::Raw8 => {
                    f32::from(*frame.data.get(offset)?) / 255.0
                }
                PixelFormat::Mono16 | PixelFormat::Raw16 => {
                    let bytes = [*frame.data.get(offset)?, *frame.data.get(offset + 1)?];
                    f32::from(u16::from_le_bytes(bytes)) / 65_535.0
                }
                PixelFormat::Rgb24 | PixelFormat::Bgr24 => {
                    let first = f32::from(*frame.data.get(offset)?);
                    let second = f32::from(*frame.data.get(offset + 1)?);
                    let third = f32::from(*frame.data.get(offset + 2)?);
                    (first + second + third) / (3.0 * 255.0)
                }
            };
            pixels.push(value);
        }
    }
    Some(GrayImage {
        width: rect.width,
        height: rect.height,
        pixels,
    })
}

fn clip_rect(frame: &Frame, rect: GuideRect) -> Option<GuideRect> {
    if rect.width == 0 || rect.height == 0 {
        return None;
    }
    let frame_width = frame.descriptor.width;
    let frame_height = frame.descriptor.height;
    if rect.x >= frame_width || rect.y >= frame_height {
        return None;
    }
    Some(GuideRect {
        x: rect.x,
        y: rect.y,
        width: rect.width.min(frame_width - rect.x),
        height: rect.height.min(frame_height - rect.y),
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Instant, SystemTime};

    use super::{GuideRect, lock_surface_guide, match_surface_guide};
    use crate::frame::{BayerPattern, Frame, FrameDescriptor, PixelFormat};

    #[test]
    fn tracks_a_shifted_local_texture_with_subpixel_accuracy() {
        let first = synthetic_frame(0, 0);
        let reference = lock_surface_guide(
            &first,
            GuideRect {
                x: 20,
                y: 15,
                width: 160,
                height: 120,
            },
            100.0,
            75.0,
            7,
        )
        .expect("lock textured guide patch");
        let shifted = synthetic_frame(7, -4);
        let matched = match_surface_guide(&shifted, &reference);
        assert!(matched.valid, "match={matched:?}");
        assert!((matched.x - 107.0).abs() < 0.8, "x={}", matched.x);
        assert!((matched.y - 71.0).abs() < 0.8, "y={}", matched.y);
        assert!(matched.score > 0.8, "score={}", matched.score);
        assert_eq!(reference.generation, 7);
    }

    #[test]
    fn rejects_a_featureless_guide_patch() {
        let frame = frame_from_pixels(128, 128, vec![120; 128 * 128]);
        assert!(
            lock_surface_guide(
                &frame,
                GuideRect {
                    x: 16,
                    y: 16,
                    width: 96,
                    height: 96,
                },
                64.0,
                64.0,
                1,
            )
            .is_none()
        );
    }

    fn synthetic_frame(shift_x: i64, shift_y: i64) -> Frame {
        let width = 200_usize;
        let height = 150_usize;
        let mut pixels = vec![0_u8; width * height];
        for y in 0..height {
            for x in 0..width {
                let source_x = x as i64 - shift_x;
                let source_y = y as i64 - shift_y;
                pixels[y * width + x] = procedural_texture(source_x, source_y);
            }
        }
        frame_from_pixels(width as u32, height as u32, pixels)
    }

    fn procedural_texture(x: i64, y: i64) -> u8 {
        let x = x.rem_euclid(251);
        let y = y.rem_euclid(241);
        ((x * 37 + y * 73 + x * y * 3 + x * x * 5) % 251) as u8
    }

    fn frame_from_pixels(width: u32, height: u32, pixels: Vec<u8>) -> Frame {
        Frame::new(
            FrameDescriptor {
                sequence: 1,
                width,
                height,
                stride_bytes: width,
                pixel_format: PixelFormat::Mono8,
                bayer_pattern: BayerPattern::None,
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            pixels,
        )
        .expect("valid frame")
    }
}
