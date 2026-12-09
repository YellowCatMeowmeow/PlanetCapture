# Raw frame metrics Rust pilot

This crate contains the first verified Rust port for PlanetCapture. It follows
the plain-data input boundary used while comparing the Rust implementation with
the original R6.7.48 raw-frame analyzer.

The native benchmark compared direct calls in both languages. It contained no
FFI, C ABI bridge, JSON serialization, or dynamic-library call in the measured
region. `fast-anything` was used only to verify behavior. The C++ benchmark
harness is development evidence and is excluded from the Rust-only change.

## Input boundary

The function accepts a complete raw byte buffer and scalar layout fields:

- frame width and height
- row stride
- `PixelFormat` numeric value
- analysis ROI

The result is a fixed 277-element `double` vector. The layout is defined in
the `raw_frame_metrics` namespace in the C++ header.

## Behavior verification

`fast-anything 1.8.1` recorded real C++ calls and replayed them against the
Rust implementation. All 21 calls matched, including 4 held-out calls.

The mixed-format verification covered Mono8, Raw8, Mono16, Raw16, RGB24 and
BGR24 inputs, including full-frame and cropped ROIs.

## Core A/B benchmark

The C++ and Rust benchmark programs use the same generated frames, warm-up
count, 100 iterations per round, five rounds, and median round time.

```text
mono8_640x480
mono8_1920x1080
rgb24_640x480
```

Build and run:

```powershell
cargo build --release --bin core_ab_bench
cargo run --release --bin core_ab_bench
```

Current results are recorded in
`evidence/CORE_AB_REPORT.md` and
`evidence/BEHAVIOR_VERIFICATION.md`.

## Check

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
```
