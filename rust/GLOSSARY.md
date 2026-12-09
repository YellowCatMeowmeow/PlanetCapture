# PlanetCapture Rust glossary

| Term | Meaning | Rust name |
|---|---|---|
| Frame | One raw image plus timing and layout metadata | `Frame` |
| Frame descriptor | Geometry, pixel format and timestamps for a frame | `FrameDescriptor` |
| Camera driver | Enumerates and controls one camera backend | `CameraDriver` |
| Simulator camera | Deterministic camera source for development and tests | `SimulatorCamera` |
| Frame channel | Bounded handoff with an explicit overflow policy | `FrameChannel` |
| Preview latest | Replaceable one-frame display path | `PreviewLatest` |
| SER writer | Lossless raw sequence writer using the SER v3 layout | `SerWriter` |
| Capture session | One run that records frames and metrics | `CaptureSession` |
| Dock workspace | User-arranged collection of dockable panels | `DockState<AppTab>` |
