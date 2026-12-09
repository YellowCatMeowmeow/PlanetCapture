use planetcapture_raw_frame_metrics::{
    MEAN_LUMA, SAMPLED_PIXELS, SHARPNESS, analyzeRawFrameMetricsSlice,
};
use std::hint::black_box;
use std::time::Instant;

const WARMUP_ITERATIONS: usize = 20;
const BENCHMARK_ROUNDS: usize = 5;
const ITERATIONS: usize = 100;

#[derive(Clone, Copy)]
struct Case<'a> {
    name: &'a str,
    width: u32,
    height: u32,
    pixel_format: i32,
}

fn stride(case: Case<'_>) -> u32 {
    case.width
        * if case.pixel_format == 4 || case.pixel_format == 5 {
            3
        } else {
            1
        }
}

fn make_frame(width: u32, height: u32, pixel_format: i32) -> Vec<u8> {
    let channels = if pixel_format == 4 || pixel_format == 5 {
        3
    } else {
        1
    };
    let mut pixels = vec![0; width as usize * height as usize * channels];
    for y in 0..height {
        for x in 0..width {
            let index = (y as usize * width as usize + x as usize) * channels;
            let dx = x as f64 - width as f64 * 0.5;
            let dy = y as f64 - height as f64 * 0.5;
            let radius = (dx * dx + dy * dy).sqrt();
            let texture = ((x.wrapping_mul(13) + y.wrapping_mul(7)) % 251) as u8;
            let ring = ((radius as u32 + texture as u32) % 96) as u8;
            if channels == 1 {
                pixels[index] = texture / 3 + ring;
            } else {
                pixels[index] = texture;
                pixels[index + 1] = texture.wrapping_add(23);
                pixels[index + 2] = texture.wrapping_add(47);
            }
        }
    }
    pixels
}

fn analyze_borrowed(pixels: &[u8], case: Case<'_>) -> Vec<f64> {
    analyzeRawFrameMetricsSlice(
        black_box(pixels),
        case.width,
        case.height,
        stride(case),
        case.pixel_format,
        0,
        0,
        case.width,
        case.height,
    )
    .expect("benchmark frame should be valid")
}

fn time_case(case: Case<'_>, pixels: &[u8]) -> (f64, f64) {
    for _ in 0..WARMUP_ITERATIONS {
        black_box(analyze_borrowed(pixels, case));
    }

    let mut samples = Vec::with_capacity(BENCHMARK_ROUNDS);
    let mut observed_checksum = 0.0;
    for _ in 0..BENCHMARK_ROUNDS {
        let started = Instant::now();
        let mut checksum = 0.0;
        for _ in 0..ITERATIONS {
            let metrics = analyze_borrowed(pixels, case);
            checksum += metrics[SAMPLED_PIXELS] + metrics[MEAN_LUMA] + metrics[SHARPNESS];
        }
        black_box(checksum);
        observed_checksum = checksum;
        samples.push(started.elapsed().as_secs_f64() * 1000.0 / ITERATIONS as f64);
    }
    samples.sort_by(f64::total_cmp);
    (samples[BENCHMARK_ROUNDS / 2], observed_checksum)
}

fn main() {
    let cases = [
        Case {
            name: "mono8_640x480",
            width: 640,
            height: 480,
            pixel_format: 0,
        },
        Case {
            name: "mono8_1920x1080",
            width: 1920,
            height: 1080,
            pixel_format: 0,
        },
        Case {
            name: "rgb24_640x480",
            width: 640,
            height: 480,
            pixel_format: 4,
        },
    ];

    for case in cases {
        let pixels = make_frame(case.width, case.height, case.pixel_format);
        let (median_ms, checksum) = time_case(case, &pixels);
        println!("{},{:.6},{:.12}", case.name, median_ms, checksum);
    }
}
