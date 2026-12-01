# Contributing to Lumicam

Thanks for wanting to help! Bug reports, phone compatibility reports and pull requests are all welcome.

## Before you start

- For anything bigger than a small fix, open an issue first so we can agree on the approach.
- Keep pull requests focused: one change per PR.

## Building

See [Build from source](README.md#build-from-source) in the README.

## Checks before sending a PR

```powershell
cargo fmt --all
cargo test -p lumicam-proto -p lumicam
cargo build --release -p lumicam
```

If you touched the Android app, build the APK with `android\build-apk.ps1` and test on a real phone.
If you touched the video or audio path, please say in the PR what you measured (FPS, delay, battery).

## Code style

- Rust: `cargo fmt`, no new warnings.
- Comments explain *why*, not *what*.
- UI text goes through the translation tables (`desktop/src/i18n.rs`, `android/java/com/devilnine/lumicam/Strings.java`) in English and Portuguese.

## Phone compatibility reports

Lumicam uses each phone's hardware H.264 encoder, which behaves differently between vendors.
If it works (or not) on your phone, an issue with the model, Android version and FPS you got helps a lot.

By contributing you agree that your contribution is licensed under the MIT License.
