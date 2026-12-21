# Third-party notices

Lumicam is MIT-licensed. It ships or builds on the following third-party work.
Rust crates pulled by Cargo keep their own licenses (see `Cargo.lock`; almost all are MIT or Apache-2.0).

| Component | Where | License |
|---|---|---|
| [VCamSample](https://github.com/smourier/VCamSample) by Simon Mourier | `camera/` (adapted: Windows 11 virtual camera media source) | MIT, see [`camera/LICENSE`](camera/LICENSE) |
| [Geist / Geist Mono](https://github.com/vercel/geist-font) by Vercel | `desktop/assets/fonts`, `android/assets/fonts` | SIL Open Font License 1.1, see `OFL.txt` next to the fonts |
| [Phosphor Icons](https://github.com/phosphor-icons/core) | `egui-phosphor` crate (PC), `android/res/drawable/ph_*.xml` (converted SVGs) | MIT |
| [MediaPipe Selfie Segmentation (landscape)](https://github.com/google-ai-edge/mediapipe) by Google | `desktop/assets/models/selfie_landscape.onnx` (converted to ONNX, batch fixed to 1) | Apache-2.0 |
| [OpenH264](https://github.com/cisco/openh264) by Cisco, via the [`openh264`](https://crates.io/crates/openh264) crate | Fallback H.264 decoder compiled into `Lumicam.exe` (the main one is Windows' own Media Foundation decoder, which ships with Windows) | BSD-2-Clause |
| [`windows`](https://github.com/microsoft/windows-rs) crate by Microsoft | Media Foundation and Direct3D 11 bindings | MIT / Apache-2.0 |
| [tract](https://github.com/sonos/tract) by Sonos | ONNX inference, used only by the tests as a reference (not shipped in the program) | MIT / Apache-2.0 |
| [egui / eframe](https://github.com/emilk/egui) | PC window | MIT / Apache-2.0 |
| [spake2](https://crates.io/crates/spake2), [chacha20poly1305](https://crates.io/crates/chacha20poly1305), [hmac](https://crates.io/crates/hmac), [sha2](https://crates.io/crates/sha2) (RustCrypto) | pairing and encryption | MIT / Apache-2.0 |
| [Microsoft WIL](https://github.com/microsoft/wil), [C++/WinRT](https://github.com/microsoft/cppwinrt) | NuGet packages used to build `camera/` | MIT |
