# Raw frame metrics native A/B benchmark

Date: 2026-12-08

## Method

- CPU: Intel Core i7-10700
- OS: Windows x86_64
- C++ compiler: MSVC 19.44, `/O2 /std:c++20`
- Rust compiler: 1.100.0, release profile
- Cases: 640x480 Mono8, 1920x1080 Mono8, 640x480 RGB24
- Each executable run used 20 warm-up calls and five measured rounds of 100
  calls per case.
- The reported result is the median across nine separate, alternating
  executable runs.
- The measured region contains a direct native function call. It contains no
  C ABI, FFI, JSON serialization, dynamic-library loading, or process bridge.

## Results

| Case | C++ | Rust | Rust speedup | Rust reduction |
|---|---:|---:|---:|---:|
| Mono8 640x480 | 1.21 ms | 0.75 ms | 1.62x | 38.1% |
| Mono8 1920x1080 | 1.32 ms | 0.82 ms | 1.61x | 38.0% |
| RGB24 640x480 | 4.35 ms | 0.98 ms | 4.42x | 77.4% |

The sampled-pixel, mean-luma, and sharpness checksums matched exactly after
rounding to the reported decimals. The largest absolute checksum difference
was 4.3e-8. `fast-anything` separately compared the complete result vector
within its 1e-9 relative float tolerance over 21 recorded and held-out calls.
