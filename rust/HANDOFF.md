# Rust rewrite handoff

Updated: 2026-12-09

## Current state

The current Rust build includes:

- `eframe`/`egui_dock` capture workspace with simulator, ZWO, QHY, ToupTek and
  Player One camera selection.
- Player One Camera SDK V3.11.0 integration with continuous exposure, RAW8,
  RAW16, RGB24, MONO8, ROI, binning, cooling, fan/heater, white balance,
  sensor modes and dynamic SDK controls.
- Player One Phoenix filter wheel SDK V1.2.3 integration with position
  movement, aliases, focus offsets, one-way rotation, custom name and reset.
  The active filter alias updates capture metadata automatically.
- Schema-versioned settings and capture profiles, 48 naming tokens, output
  extension handling, path safety and duration/frame/byte stop limits.
- Compatible SER v3, FITS sequence and uncompressed AVI writers plus AVI playback.
- SER v3 inspection/repair CLI and UI, historical byte-order repair, sequence
  run manifests with SHA-256 and safe resume, recent-session browser.
- Recording markers, sampled quality distributions, pre-record ring buffer and
  enhanced session sidecars.
- ASCOM late-bound COM client for 10 device classes, with a dedicated STA
  worker and operation panels.
- PHD2 persistent JSON-RPC, internal centroid and local-feature tracking,
  correction controller, synthetic drift and ASCOM pulse output.
- Multi-camera synchronized orchestration with independent engines, rollback
  and per-camera output.
- FFmpeg UVC and RTSP/RTMPS/HTTP(S)/RTMP/HTTP-FLV camera path, with a probe CLI.
- Camera SDK dynamic-control ABI and ZWO vendor controls; per-camera settings
  persistence and named device profiles.
- Sequence parser/engine with original grammar, blocks, triggers, retries,
  cancellation, UI execution, persisted output and authenticated automation
  API jobs. The dynamic catalog includes camera controls, focus, multi-camera
  and ASCOM actions.
- Local HTTP API with status, capture start/stop and `catalog/job/run`
  automation endpoints. Non-loopback binding is not enabled for the control
  API.
- Browser/OBS preview at `/`, `/stream.mjpg` and `/frame.jpg`, with latest
  frame dropping, viewer limits, LAN opt-in, HTTPS self-signed certificates,
  optional PBKDF2 password sessions, same-origin login checks, persistent STF,
  per-channel curves, false-color modes and certificate export.
- Preview-only dark/flat calibration, robust hot-pixel replacement, mean or
  sigma-clipped startup, alignment, brightness normalization, freeze, blink,
  ghost and difference display.
- Observation-driven science: disk geometry, radial/annular profiles, lunar
  north, point sources, spectra, atmospheric dispersion, sensor
  characterization, transient detection and CSV export.
- ASTAP plate-solve request/result and WCS projection core with a target and
  ASTAP workspace. A local ASTAP installation is currently absent on this host.
- Dynamic QHY and ToupTek SDK catalogs, automatic controls, cooling, white and
  black balance, thermal telemetry and stream interruption recovery.
- ASCOM `AxisRates` discovery and bounded `MoveAxis` execution on the dedicated
  STA worker, with zero-rate stop, `Slewing` confirmation and `AbortSlew`
  fallback. Mosaic movement uses mount-coordinate closed-loop feedback.
- Solar NOAA GOES/SUVI/active-region downloads, Helioviewer reference images,
  NASA Dial-A-Moon metadata and images, cached fallbacks, and image registration.
- JPL Horizons, CDS Sesame and VizieR HR/HIP/Gaia online target resolution,
  multi-telescope optical profiles, and one-time migration of common legacy
  QSettings values.
- Browser-server vector overlays with all 24 layers, independent visitor tone,
  curves, dimensions, stroke and color settings, plus solar/lunar reference
  image endpoints.
- Pure Rust QuickStart with recursive scan, AS4 session rewriting, transit
  batching, hard-link staging, parameter freeze, resume, locking, verification
  and machine-readable failure output.

## Verified evidence

- ZWO driver compiles through dynamic DLL loading; no ASI hardware attached.
- QHY `qhyccd.dll` loaded and enumerated successfully with zero devices.
- ToupTek driver compiles and uses pointer-free device snapshots.
- Player One Camera V3.11.0 and Filter Wheel V1.2.3 DLLs load successfully
  through their C ABI. No Player One hardware was attached for frame and
  movement acceptance.
- ASCOM Focuser discovery found eight registered drivers. OmniSim connection,
  property reads, `Move`, completion polling, worker responses and disconnect
  passed through the authenticated automation API.
- PHD2 fake-server integration passed handshake, `guide`, state events and
  final-response parsing. PHD2 was not running for hardware acceptance.
- Internal feature matching passed a synthetic shifted-texture test. Guiding UI
  demonstrated lock and three-jump safety stop.
- HTTP API returned live status, started/stopped capture and completed an
  authenticated `CAPTURE_FRAMES 3` script job.
- Edge loaded the HTTP preview page and `/stream.mjpg` delivered multipart JPEG
  data.
- HTTPS handshake and JPEG retrieval passed a certificate-validating client.
  Password login, cross-origin rejection and cookie-protected JPEG passed tests.
- Automation catalog returned 32 actions before device connection and exposed
  connected-device actions afterward. Dynamic simulator exposure control
  completed through the API.
- FFmpeg enumerated one DirectShow video device. Its vendor driver did not open
  for a frame test. A synthetic UDP MPEG-TS stream decoded three 1280x720
  BGR24 frames successfully.
- Live NOAA GOES, SUVI and active-region data parsed successfully.
- Live Helioviewer GONG H-alpha metadata and PNG image download succeeded.
- Live NASA Dial-A-Moon metadata and high-resolution image download succeeded,
  with reduction to a bounded display texture.
- Live JPL Horizons and CDS Sesame target resolution returned valid coordinates.
- Live VizieR Bright Star, Hipparcos and Gaia DR3 querying returned catalog
  records for a synthetic M31 field.
- Live JPL Horizons queries returned all four Galilean satellite positions.
- Synthetic lunar texture registration recovered the expected north angle.
- Browser page, 24-layer overlay JSON, solar reference endpoint and lunar
  reference endpoint passed HTTP integration tests.
- `ctest --test-dir build/ninja-release --output-on-failure` passed 4/4.
- The regular workspace suite passes 141 tests. Five network tests are marked
  ignored for normal offline runs and were executed explicitly against the live
  NOAA/Helioviewer, NASA SVS, JPL Horizons/CDS Sesame and CDS VizieR endpoints.

## Commands

From `D:\Unity\PlanetCapture\rust`:

```powershell
cargo build -p planetcapture-app
cargo run -p planetcapture-app
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

`planetcapture-app` declares `default-run = "planetcapture-app"` because the
package also contains smoke-test, SER-repair and FFmpeg-probe binaries.

For a distributable build, use the size-optimized release profile:

```powershell
cargo build -p planetcapture-app --release
```

The profile enables Fat LTO, a single code-generation unit, symbol stripping,
no debug information and panic abort. The current Windows x64 release binary is
19,740,672 bytes (18.83 MiB). Its embedded 9,087-item lunar catalog is gzip
compressed and decompressed on first use.

For a runtime automation smoke:

```powershell
$env:PLANETCAPTURE_AUTOMATION_TOKEN = "test-token"
cargo run -p planetcapture-app -- --automation-port 8650
```

## Relevant files

- `MAP.md`
- `README.md`
- `DECISIONS.md`
- `GLOSSARY.md`
- `core/src/capture.rs`
- `core/src/calibration.rs`
- `core/src/live_stack.rs`
- `core/src/ser_recovery.rs`
- `core/src/sequence_run.rs`
- `core/src/plate_solver.rs`
- `core/src/scientific_tools.rs`
- `core/src/simulator.rs`
- `core/src/ser.rs`
- `core/src/ffmpeg_camera.rs`
- `core/src/playerone_camera.rs`
- `core/src/playerone_filter_wheel.rs`
- `app/src/main.rs`
- `app/src/calibration_workspace.rs`
- `app/src/multi_camera_workspace.rs`
- `app/src/target_planner_workspace.rs`
- `app/src/solar_observing.rs`
- `app/src/lunar_reference.rs`
- `app/src/mosaic_workspace.rs`
- `app/src/telescope_workspace.rs`
- `app/src/playerone_filter_wheel.rs`
- `app/assets/preview_viewer.js`
- `quickstart/src/`
- `raw_frame_metrics/evidence/CORE_AB_REPORT.md`

## Next unit

The remaining work cannot be completed on this host without external products or
hardware:

- Run a real Let's Encrypt issuance for an owned public hostname/IP with TCP 80
  forwarded to the configured HTTP-01 validation port.
- Exercise live video from ZWO, QHY and ToupTek cameras, including disconnect,
  reconnect, cooling and vendor-control readback.
- Exercise Player One camera frames, cooling and controls, plus Player One
  filter-wheel movement, aliases and focus offsets on physical hardware.
- Repair or replace the DaHeng UVC driver, which enumerates but cannot deliver a
  frame.
- Accept ASCOM `AxisRates`, `MoveAxis`, pulse guiding and mosaic movement against
  a physical mount; also accept focuser, rotator, dome, switch, cover/calibrator,
  observing-conditions and safety-monitor hardware.
- Accept PHD2 against a running PHD2 instance.
- Install and exercise ASTAP; the local binary/catalog is absent.
- Install and exercise AutoStakkert! 4 and the solar transit detector; their
  configured executables are absent.
