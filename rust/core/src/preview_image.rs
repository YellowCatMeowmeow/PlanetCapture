use image::{ImageBuffer, Rgb};

use crate::frame::{BayerPattern, Frame, PixelFormat};

pub fn frame_to_rgb_image(frame: &Frame) -> Result<ImageBuffer<Rgb<u8>, Vec<u8>>, String> {
    let width = frame.descriptor.width as usize;
    let height = frame.descriptor.height as usize;
    let stride = frame.descriptor.stride_bytes as usize;
    let required = frame
        .descriptor
        .required_bytes()
        .ok_or_else(|| "preview frame descriptor is invalid".to_owned())?;
    if width == 0 || height == 0 || frame.data.len() < required {
        return Err("preview frame buffer is incomplete".to_owned());
    }
    let mut output = ImageBuffer::new(width as u32, height as u32);
    match frame.descriptor.pixel_format {
        PixelFormat::Mono8 | PixelFormat::Raw8 => {
            let raw_bayer = frame.descriptor.pixel_format == PixelFormat::Raw8
                && frame.descriptor.bayer_pattern != BayerPattern::None;
            for y in 0..height {
                for x in 0..width {
                    let value = frame.data[y * stride + x];
                    let rgb = if raw_bayer {
                        debayer_pixel(frame, x, y, 1)
                    } else {
                        [value, value, value]
                    };
                    output.put_pixel(x as u32, y as u32, Rgb(rgb));
                }
            }
        }
        PixelFormat::Mono16 | PixelFormat::Raw16 => {
            let raw_bayer = frame.descriptor.pixel_format == PixelFormat::Raw16
                && frame.descriptor.bayer_pattern != BayerPattern::None;
            for y in 0..height {
                for x in 0..width {
                    let offset = y * stride + x * 2;
                    let value = u16::from_le_bytes([frame.data[offset], frame.data[offset + 1]]);
                    let gray = (value >> 8) as u8;
                    let rgb = if raw_bayer {
                        debayer_pixel(frame, x, y, 2)
                    } else {
                        [gray, gray, gray]
                    };
                    output.put_pixel(x as u32, y as u32, Rgb(rgb));
                }
            }
        }
        PixelFormat::Rgb24 | PixelFormat::Bgr24 => {
            let bgr = frame.descriptor.pixel_format == PixelFormat::Bgr24;
            for y in 0..height {
                for x in 0..width {
                    let offset = y * stride + x * 3;
                    output.put_pixel(
                        x as u32,
                        y as u32,
                        if bgr {
                            Rgb([
                                frame.data[offset + 2],
                                frame.data[offset + 1],
                                frame.data[offset],
                            ])
                        } else {
                            Rgb([
                                frame.data[offset],
                                frame.data[offset + 1],
                                frame.data[offset + 2],
                            ])
                        },
                    );
                }
            }
        }
    }
    Ok(output)
}

fn debayer_pixel(frame: &Frame, x: usize, y: usize, bytes: usize) -> [u8; 3] {
    let mut sums = [0.0_f64; 3];
    let mut counts = [0_u32; 3];
    for radius in 0..=1_i32 {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let sample_x = x as i32 + dx;
                let sample_y = y as i32 + dy;
                if sample_x < 0
                    || sample_y < 0
                    || sample_x >= frame.descriptor.width as i32
                    || sample_y >= frame.descriptor.height as i32
                {
                    continue;
                }
                let channel = bayer_channel(
                    frame.descriptor.bayer_pattern,
                    sample_x as u32,
                    sample_y as u32,
                );
                let offset = sample_y as usize * frame.descriptor.stride_bytes as usize
                    + sample_x as usize * bytes;
                let value = if bytes == 2 {
                    f64::from(u16::from_le_bytes([
                        frame.data[offset],
                        frame.data[offset + 1],
                    ])) / 257.0
                } else {
                    f64::from(frame.data[offset])
                };
                let weight = if radius == 0 { 4.0 } else { 1.0 };
                sums[channel] += value * weight;
                counts[channel] += if radius == 0 { 4 } else { 1 };
            }
        }
    }
    std::array::from_fn(|channel| {
        if counts[channel] == 0 {
            0
        } else {
            (sums[channel] / f64::from(counts[channel]))
                .round()
                .clamp(0.0, 255.0) as u8
        }
    })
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Instant, SystemTime};

    use crate::frame::FrameDescriptor;

    use super::*;

    #[test]
    fn debayers_rggb_raw_without_mutating_source() {
        let data = vec![
            100, 40, 110, 50, 30, 80, 35, 90, 105, 45, 115, 55, 32, 82, 37, 92,
        ];
        let original = data.clone();
        let frame = Frame {
            descriptor: FrameDescriptor {
                sequence: 1,
                width: 4,
                height: 4,
                stride_bytes: 4,
                pixel_format: PixelFormat::Raw8,
                bayer_pattern: BayerPattern::Rggb,
                received_at: Instant::now(),
                utc_received_at: SystemTime::now(),
            },
            data: Arc::from(data),
        };
        let image = frame_to_rgb_image(&frame).unwrap();
        let red = image.get_pixel(0, 0).0;
        assert!(red[0] > red[2]);
        assert_eq!(frame.data.as_ref(), original.as_slice());
    }
}
