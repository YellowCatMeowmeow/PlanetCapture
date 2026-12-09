# fast-anything behavior verification

Date: 2026-12-08

Tool: `fast-anything 1.8.1`

The verification workload exercised:

- Mono8
- Raw8
- Mono16
- Raw16
- RGB24
- BGR24
- full-frame and cropped ROIs

`fast-anything verify` replayed 21 C++ calls against the Rust core:

```text
21/21 calls give the same result
17 recorded + 4 held out
```

The generated bridge was used only for behavioral comparison. It is not part
of the native performance benchmark and is not enabled in the application.
