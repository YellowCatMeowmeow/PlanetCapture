# Rust rewrite decisions

## ADR-001: Phase parity across a runnable vertical slice

Status: accepted (2026-12-08)

Context: The current application has about 74,000 lines of C++ and Qt code
across capture, drivers, automation, science and networking. A single
all-at-once replacement would leave the product unavailable for a long time.

Decision: Target full R6.7.48 parity, but deliver runnable vertical slices.
The first slice covers the simulator, frame pipeline, live preview and SER
recording.

Consequences: Each wave must preserve end-to-end operation and add tests
before later subsystems depend on it.

## ADR-002: Windows 10/11 x64 first

Status: accepted (2026-12-08)

Context: ASCOM COM, the current vendor camera SDKs and the supported hardware
workflows target Windows.

Decision: Ship the first Rust application on Windows 10/11 x64. Keep platform
specific code behind driver traits so other platforms remain possible.

Consequences: The first release does not pay the cost of cross-platform device
validation.

## ADR-003: eframe and egui_dock for the desktop UI

Status: accepted (2026-12-08)

Context: The new UI needs a full-window dock workspace, custom image widgets
and direct control over GPU-backed preview rendering.

Decision: Use `eframe` 0.38 with `egui_dock` 0.23. Build capture and preview
widgets as reusable components.

Consequences: The UI is rebuilt in Rust. The result aligns feature behavior
and may use a new layout.

## ADR-004: Preserve external contracts, redesign internals

Status: accepted (2026-12-08)

Context: Users and QuickStart depend on recorded files, naming templates,
sequence scripts and the local automation API.

Decision: Keep SER, FITS and AVI compatibility. Keep sequence grammar and
HTTP endpoint contracts. Migrate useful old settings where practical. Allow
the internal configuration model and UI layout to change.

Consequences: File and automation compatibility are release gates. QSettings
names and pixel-identical Qt layouts are not.

## ADR-005: Native SDK DLLs through Rust FFI

Status: accepted (2026-12-08)

Context: Vendor camera capabilities are exposed as native SDKs. Porting the
vendor SDK itself is outside the project scope.

Decision: Load ZWO, QHY and ToupTek runtimes from Rust. Use the `windows`
crate for ASCOM COM. Keep each vendor behind a neutral camera trait.

Consequences: The Rust application still ships vendor DLLs and their licenses,
but does not require Qt or a C++ application build.

## ADR-006: Independent recorder and preview queues

Status: accepted (2026-12-08)

Context: Preview and analysis may drop frames. Recorder lossless behavior and
drop accounting are core product requirements.

Decision: Give the simulator and every real camera separate bounded queues for
recording, preview and analysis. Preview keeps the latest frame. Recorder
drops are counted and surfaced.

Consequences: A slow UI cannot stall raw frame writing.
