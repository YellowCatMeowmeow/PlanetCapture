use image::{ImageBuffer, Rgb};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DisplayColorMode {
    #[default]
    Natural,
    SolarHAlpha,
    CalciumK,
    LunarWarm,
    Thermal,
    Inverted,
    NightVision,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayTone {
    pub stf_enabled: bool,
    pub shadows: f64,
    pub midtones: f64,
    pub highlights: f64,
    pub curves_enabled: bool,
    pub channels: Vec<Vec<[u8; 2]>>,
    #[serde(default)]
    pub color_mode: DisplayColorMode,
}

impl Default for DisplayTone {
    fn default() -> Self {
        Self {
            stf_enabled: false,
            shadows: 0.0,
            midtones: 0.5,
            highlights: 1.0,
            curves_enabled: false,
            channels: vec![vec![[0, 0], [255, 255]]; 4],
            color_mode: DisplayColorMode::Natural,
        }
    }
}

impl DisplayTone {
    pub const fn identity(&self) -> bool {
        !self.stf_enabled && !self.curves_enabled
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.shadows.is_finite()
            || !self.midtones.is_finite()
            || !self.highlights.is_finite()
            || !(0.0..=1.0).contains(&self.shadows)
            || !(0.0..=1.0).contains(&self.highlights)
            || !(0.000_1..=0.999_9).contains(&self.midtones)
            || self.highlights - self.shadows < 0.001
        {
            return Err("display tone STF values are invalid".to_owned());
        }
        if self.channels.len() != 4 {
            return Err("display tone requires four channels".to_owned());
        }
        for channel in &self.channels {
            if !(2..=16).contains(&channel.len()) {
                return Err("display tone channel must contain 2 to 16 points".to_owned());
            }
            if channel.first().map(|point| point[0]) != Some(0)
                || channel.last().map(|point| point[0]) != Some(255)
            {
                return Err("display tone curve must cover 0 through 255".to_owned());
            }
            if channel.windows(2).any(|pair| pair[0][0] >= pair[1][0]) {
                return Err("display tone curve x coordinates must increase".to_owned());
            }
        }
        Ok(())
    }

    pub fn lookup(&self) -> Result<[[u8; 256]; 3], String> {
        self.validate()?;
        let mut result = [[0_u8; 256]; 3];
        for input in 0_u16..=255 {
            let mut value = f64::from(input) / 255.0;
            if self.stf_enabled {
                value = ((value - self.shadows) / (self.highlights - self.shadows)).clamp(0.0, 1.0);
                if value > 0.0 && value < 1.0 {
                    value = (self.midtones - 1.0) * value
                        / ((2.0 * self.midtones - 1.0) * value - self.midtones);
                }
            }
            if self.curves_enabled {
                value = curve_value(&self.channels[0], value);
            }
            for channel in 0..3 {
                let output = if self.curves_enabled {
                    curve_value(&self.channels[channel + 1], value)
                } else {
                    value
                };
                result[channel][input as usize] = (output * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        Ok(result)
    }

    pub fn apply(&self, image: &mut ImageBuffer<Rgb<u8>, Vec<u8>>) -> Result<(), String> {
        if self.identity() && self.color_mode == DisplayColorMode::Natural {
            return Ok(());
        }
        let lookup = self.lookup()?;
        for pixel in image.pixels_mut() {
            let [red, green, blue] = pixel.0;
            *pixel = Rgb([
                lookup[0][red as usize],
                lookup[1][green as usize],
                lookup[2][blue as usize],
            ]);
        }
        apply_color_mode(image, self.color_mode);
        Ok(())
    }
}

fn apply_color_mode(image: &mut ImageBuffer<Rgb<u8>, Vec<u8>>, mode: DisplayColorMode) {
    if mode == DisplayColorMode::Natural {
        return;
    }
    for pixel in image.pixels_mut() {
        let [red, green, blue] = pixel.0;
        let luminance =
            0.2126 * f32::from(red) + 0.7152 * f32::from(green) + 0.0722 * f32::from(blue);
        let x = (luminance / 255.0).clamp(0.0, 1.0);
        *pixel = Rgb(match mode {
            DisplayColorMode::Natural => [red, green, blue],
            DisplayColorMode::SolarHAlpha => gradient(x, [8, 0, 0], [255, 70, 10], [255, 240, 190]),
            DisplayColorMode::CalciumK => gradient(x, [2, 0, 12], [130, 35, 255], [245, 225, 255]),
            DisplayColorMode::LunarWarm => [
                (255.0 * x).round() as u8,
                (238.0 * x).round() as u8,
                (210.0 * x).round() as u8,
            ],
            DisplayColorMode::Thermal => thermal(x),
            DisplayColorMode::Inverted => [255 - red, 255 - green, 255 - blue],
            DisplayColorMode::NightVision => [
                (20.0 * x).round() as u8,
                (255.0 * x).round() as u8,
                (35.0 * x).round() as u8,
            ],
        });
    }
}

fn gradient(x: f32, low: [u8; 3], mid: [u8; 3], high: [u8; 3]) -> [u8; 3] {
    let (from, to, t) = if x < 0.5 {
        (low, mid, x * 2.0)
    } else {
        (mid, high, (x - 0.5) * 2.0)
    };
    std::array::from_fn(|channel| {
        (f32::from(from[channel]) * (1.0 - t) + f32::from(to[channel]) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    })
}

fn thermal(x: f32) -> [u8; 3] {
    if x < 0.25 {
        gradient(x * 4.0, [0, 0, 20], [0, 60, 255], [0, 255, 255])
    } else if x < 0.75 {
        gradient(
            (x - 0.25) * 2.0,
            [0, 255, 255],
            [60, 255, 40],
            [255, 230, 0],
        )
    } else {
        gradient(
            (x - 0.75) * 4.0,
            [255, 230, 0],
            [255, 70, 0],
            [255, 255, 255],
        )
    }
}

fn curve_value(points: &[[u8; 2]], x: f64) -> f64 {
    if points.len() < 2 {
        return x;
    }
    let x_values = points
        .iter()
        .map(|point| f64::from(point[0]) / 255.0)
        .collect::<Vec<_>>();
    let y_values = points
        .iter()
        .map(|point| f64::from(point[1]) / 255.0)
        .collect::<Vec<_>>();
    let count = points.len();
    let mut slopes = vec![0.0; count - 1];
    for index in 0..count - 1 {
        slopes[index] =
            (y_values[index + 1] - y_values[index]) / (x_values[index + 1] - x_values[index]);
    }
    let mut tangents = vec![0.0; count];
    tangents[0] = slopes[0];
    tangents[count - 1] = slopes[count - 2];
    for index in 1..count - 1 {
        if slopes[index - 1] * slopes[index] <= 0.0 {
            tangents[index] = 0.0;
        } else {
            let left = x_values[index] - x_values[index - 1];
            let right = x_values[index + 1] - x_values[index];
            tangents[index] = 3.0 * (left + right)
                / ((left + 2.0 * right) / slopes[index - 1] + (2.0 * left + right) / slopes[index]);
        }
    }
    let upper = x_values.partition_point(|value| *value <= x);
    let index = upper.saturating_sub(1).min(count - 2);
    let width = x_values[index + 1] - x_values[index];
    let t = ((x - x_values[index]) / width).clamp(0.0, 1.0);
    ((2.0 * t.powi(3) - 3.0 * t.powi(2) + 1.0) * y_values[index]
        + (t.powi(3) - 2.0 * t.powi(2) + t) * width * tangents[index]
        + (-2.0 * t.powi(3) + 3.0 * t.powi(2)) * y_values[index + 1]
        + (t.powi(3) - t.powi(2)) * width * tangents[index + 1])
        .clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_tone_preserves_pixels_and_stf_changes_midtone() {
        let mut image = ImageBuffer::from_pixel(1, 1, Rgb([64, 128, 192]));
        DisplayTone::default().apply(&mut image).unwrap();
        assert_eq!(image.get_pixel(0, 0).0, [64, 128, 192]);

        let tone = DisplayTone {
            stf_enabled: true,
            shadows: 0.05,
            midtones: 0.35,
            highlights: 0.95,
            ..Default::default()
        };
        tone.apply(&mut image).unwrap();
        assert_ne!(image.get_pixel(0, 0).0, [64, 128, 192]);
    }

    #[test]
    fn invalid_curve_is_rejected() {
        let mut tone = DisplayTone {
            curves_enabled: true,
            ..Default::default()
        };
        tone.channels[0] = vec![[0, 0], [100, 200], [100, 255], [255, 255]];
        assert!(tone.validate().is_err());
    }

    #[test]
    fn false_color_modes_preserve_dimensions_and_invert_pixels() {
        let mut image = ImageBuffer::from_pixel(1, 1, Rgb([50, 100, 150]));
        let mode = DisplayColorMode::Inverted;
        let tone = DisplayTone {
            color_mode: mode,
            ..Default::default()
        };
        tone.apply(&mut image).unwrap();
        assert_eq!(image.get_pixel(0, 0).0, [205, 155, 105]);
    }
}
