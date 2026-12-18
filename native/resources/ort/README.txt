Tauri bundles the per-platform ONNX Runtime CPU shared library from this
directory. Run this from the project root before packaging:

  python3 scripts/fetch-ort.py

This downloads the pinned official Microsoft ONNX Runtime 1.31.0 CPU release
for the current host, verifies its SHA-256, and installs:

  Linux x86_64/aarch64: libonnxruntime.so
  macOS arm64:          libonnxruntime.dylib
  Windows x64/arm64:    onnxruntime.dll

The fetched binaries are gitignored. The app also discovers a library placed
next to the executable, in Tauri's resource directory (`ort/` or
`resources/ort/`), or via WATCHTOWER_ORT_LIB / ORT_DYLIB_PATH. The library must
be a compatible CPU build (ONNX Runtime 1.31+ with API level 31; 1.31.0 is
tested). See docs/DESKTOP.md for packaging, parity, and troubleshooting details.
