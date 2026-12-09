# PlanetCapture R6.7.48 parity audit

Updated: 2026-12-09

This audit separates implemented software from acceptance that requires real
hardware, third-party applications or an owned public network endpoint.

## Implemented

| Area | Implementation | Verification |
|---|---|---|
| Capture formats | SER v3, FITS sequence, uncompressed AVI, playback and interrupted-SER repair | Unit and round-trip tests |
| Camera path | Simulator, ZWO, QHY, ToupTek, Player One, DirectShow/UVC, RTSP/RTMPS/HTTP(S)/RTMP/HTTP-FLV | Driver builds, SDK symbol probes and synthetic/network tests |
| Vendor controls | Dynamic ZWO/QHY/ToupTek/Player One controls, auto modes, cooling, frame rate, bandwidth, balances and recovery | Unit tests and DLL enumeration |
| ASCOM | Ten device classes, registry discovery, STA worker, methods/properties, `AxisRates`, bounded `MoveAxis`, pulse guide and emergency abort | OmniSim focuser acceptance and software tests |
| Native filter wheel | Player One Phoenix wheel positions, aliases, focus offsets, one-way mode, custom name and reset through `PlayerOnePW.dll` | SDK V1.2.3 symbol probe; physical motion acceptance remains |
| Capture workflow | Limits, markers, quality samples, pre-record buffer, live stack, calibration, frozen/ghost/difference modes | Unit and capture tests |
| Automation | Original sequence grammar, blocks, triggers, retries, resume, scheduling, safety latch and local authenticated API | Parser, engine, API and fake-server tests |
| Guiding | PHD2 JSON-RPC plus internal centroid/local-feature guiding, orientation projection and divergence protection | Synthetic integration tests |
| Analysis | Histogram, object geometry, radial/annular profiles, point sources, spectrum, ADC, sensor metrics and transients | Unit tests |
| Solar | GOES flux, flares, SUVI locations, NOAA active regions, Helioviewer images and cache | Parsers and explicit live-network test |
| Lunar | Full 9087-feature IAU catalog, NASA Dial-A-Moon metadata/images, cache and image registration | Catalog tests, synthetic registration and live-network test |
| Targets | Built-in catalog, JPL planets/satellites, CDS Sesame, HR/HIP/Gaia VizieR query, target navigator, WCS and telescope optics | Parser and live-network tests |
| Mosaic | Rectangular/elliptical planning, lunar phase trim, overlap registration, closed-loop movement, capture and restore | Planner/registration/workspace tests |
| Browser/OBS | MJPEG, snapshot, HTTPS, ACME, password sessions, visitor tone/curves/color and all 24 vector layers | HTTP/HTTPS integration tests |
| UI | eframe/egui dock, visible workspace navigation, telescope profiles, preview sharpening/RGB alignment/focus peaking | Build and GUI smoke checks |
| Compatibility | Legacy QSettings migration, original naming tokens, script grammar, local API routes and QuickStart JSON | Migration/parser/API tests |
| QuickStart | Scan, merge, preview/transit stages, hard-link staging, AS4 session replacement, parameter freeze, resume, lock and output verification | Library, integration and mock-processor tests |

## External acceptance blockers

| Requirement | Blocker on this host |
|---|---|
| Public trusted certificate | Need an owned public domain or IP, TCP 80 forwarding and acceptance of the CA terms |
| ZWO/QHY/ToupTek live video and cooling | No attached camera delivers frames |
| Player One live video, cooling and filter-wheel motion | SDK DLLs load, but no Player One hardware is attached |
| UVC live video | DaHeng device enumerates but its driver fails to open |
| ASCOM mount movement | No physical mount; OmniSim covers the software path |
| Focuser, rotator, dome, switch, cover/calibrator, weather and safety devices | No physical devices |
| PHD2 acceptance | PHD2 is not running |
| ASTAP acceptance | ASTAP executable and catalog are absent |
| AS4 processing | `AutoStakkert.exe` is absent at the configured path |
| Transit processing | `SunTransitDetector.exe` is absent at the configured path |

## Verification baseline

- Rust unit/integration suite passes 141 regular tests across core, app,
  QuickStart and raw-frame metrics. Five live-network tests were run separately.
- `cargo clippy --workspace --all-targets -- -D warnings` passes.
- C++ CTest passes 4/4.
- Raw-frame behavior is 21/21 equivalent.
- Performance evidence is in `raw_frame_metrics/evidence/CORE_AB_REPORT.md`.
