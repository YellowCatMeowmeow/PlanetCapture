# PlanetCapture Rust rewrite map

## Goal

Build a pure Rust Windows desktop application that eventually reaches
functional parity with PlanetCapture R6.7.48. Keep the C++ application as the
behavioral reference until the Rust application passes the agreed migration
checkpoints.

## Current checkpoint

Branch: `codex/fast-anything-frame-pilot`

Current wave: all planned software slices are runnable. Automated Rust and C++
verification is green. Remaining gaps are external hardware acceptance, a live
ACME issuance for an owned public host, and acceptance of AS4, the solar
transit detector, PHD2, ASTAP and physical ASCOM equipment.

## Units

| ID | Unit | State | Notes |
|---|---|---|---|
| CORE-001 | Raw frame analysis A/B | done | `fast-anything` behavior check and native benchmark recorded under `raw_frame_metrics/` |
| CORE-002 | Camera, frame, simulator, preview handoff | done | Rust simulator and latest-frame path; unit-tested |
| CORE-003 | SER writer and capture lifecycle | done | Header, frame payload and timestamp trailer verified |
| UI-001 | Dock workspace and preview | done | Three-panel eframe/egui_dock slice; GUI smoke-tested |
| CORE-004 | Settings and file naming | done | Schema v1 settings, v2/v3 capture profiles, 48 naming tokens, safe paths, stop limits |
| DRV-001 | ZWO ASI adapter | software-complete | Dynamic DLL loading, enumeration, connection, ROI, exposure, gain and stream routing |
| DRV-002 | QHY adapter | software-complete | Dynamic SDK catalog, exposure/gain/offset/readout/USB/cooling/temperature/white balance/HDR, reconnect and live stream |
| DRV-003 | ToupTek adapter | software-complete | Dynamic SDK catalog, auto controls, frame rate/bandwidth/cooling/fan/hot pixel/white-black balance, reconnect and live stream |
| DRV-004 | ASCOM COM devices | software-complete | 10 device types, registry discovery, STA worker, property/method access and operation panels; tested with OmniSim |
| DRV-005 | PHD2 and built-in guiding | software-complete | Persistent PHD2 JSON-RPC, event state, UI, internal centroid/feature tracking, controller, drift and pulse output |
| REC-001 | FITS sequence writer | done | |
| REC-002 | AVI writer and playback | done | Uncompressed writer/reader and AVI playback workspace |
| REC-003 | Recovery and session manifests | done | Interrupted SER inspection/repair, CLI, recent-session UI, markers and quality summaries |
| AUTO-001 | Sequence scripts and engine | done | Original grammar, blocks, triggers, retries, cancellation, run manifest and resume |
| AUTO-002 | Scheduler and safety interlock | software-complete | Persisted observation windows, live ASCOM altitude, auto-start, latching safety shutdown |
| SCI-001 | Live image analysis | done | Histogram, luminance, contrast, saturation, sharpness, quality and feature metrics |
| SCI-002 | Solar, lunar and planetary overlays | software-complete | Full IAU lunar catalog, solar NOAA/GOES/SUVI markers, planetary annotations, target navigation, browser vectors |
| SCI-003 | Spectroscopy and scientific tools | software-complete | Spectrum, peaks, accumulation, points, dispersion, sensor characterization, transients and CSV export |
| SCI-004 | Plate solving and mosaic | software-complete | ASTAP/PlateSolve3 integration, WCS projection, online target resolution, closed-loop ASCOM `AxisRates` / `MoveAxis`, registration and workspace |
| NET-001 | Local HTTP API | done | Status, capture commands, authenticated catalog/job/run and tested job lifecycle |
| NET-002 | Browser/OBS preview and TLS | software-complete | HTTP/HTTPS MJPEG, ACME lifecycle, password sessions, visitor STF/curves/color modes, all 24 vector layers and reference endpoints |
| CAM-001 | Multi-camera synchronization | software-complete | Independent engines, synchronized start/stop, rollback and per-camera outputs; real multi-device acceptance remains |
| DRV-006 | UVC and network cameras | software-complete | FFmpeg DirectShow and RTSP/RTMPS/HTTP(S)/RTMP/HTTP-FLV raw-video path plus probe CLI |
| DRV-007 | Player One camera and filter wheel | software-complete | Camera SDK V3.11.0 FFI, dynamic controls and Phoenix filter-wheel workspace; real hardware acceptance remains |
| PROC-001 | QuickStart batch processor | software-complete | Pure Rust GUI, scanner, NTFS staging, AS4 session rewriting, transit batching, profile freeze, recovery, locks and JSON CLI |
| PROC-002 | Solar, lunar and celestial reference data | software-complete | NOAA/Helioviewer, NASA Dial-A-Moon, VizieR stars, JPL satellites, caches and image registration |
| UI-002 | Full workspace navigation, persistence and optics profiles | software-complete | Category navigation, persistent/reset dock layout, multi-camera previews, telescope profiles, QSettings migration and preview enhancements |

## Waves

1. Foundation: simulator, frame model, bounded pipeline, SER, dock UI.
2. Capture services: settings, naming, persistence, recovery, multi-camera.
3. Native devices: ZWO, QHY, ToupTek, ASCOM, UVC and network cameras.
4. Automation: guides, filters, focus, scheduling, scripts and safety.
5. Analysis and science: live metrics, overlays, spectra and plate solving.
6. Network and packaging: API, web preview, TLS and portable distribution.
7. Full parity audit: compare every R6.7.48 feature and hardware workflow.

## Constraints

- Target Windows 10/11 x64 first.
- Keep SER, FITS and AVI files compatible.
- Keep sequence script and local HTTP API contracts compatible.
- Migrate old settings where practical. UI layout and visual design may change.
- Keep capture, preview and analysis queues independent.
- Vendor camera SDKs load as native DLLs through Rust FFI.
- Core algorithms use Rust crates. Qt and OpenCV are not required by the Rust app.

## Checkpoints

Stop for review after every wave and after the first runnable capture slice.
Update this map and `HANDOFF.md` at each checkpoint.

## Current runnable result

The Rust application launches, renders a live simulator with RAW debayer,
calibration and live stacking, records SER/FITS/AVI from a dedicated writer,
recovers interrupted SER files and resumes sequence manifests. It controls
ZWO/QHY/ToupTek, UVC/network cameras and ASCOM peripherals, runs PHD2 and
internal guiding, executes scheduled scripts, exposes authenticated automation
APIs, resolves targets through JPL Horizons and CDS Sesame, downloads NOAA and
NASA reference products, performs lunar/solar registration, and serves
browser/OBS HTTP or HTTPS streams with independent visitor tone, curves, color
modes and all 24 vector layers. QuickStart independently scans, stages,
processes, resumes and validates AS4/transit batches.
