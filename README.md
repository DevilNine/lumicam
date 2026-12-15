<div align="center">

<img src="desktop/assets/icon.png" alt="" width="96" height="96">

# Lumicam

**Turn your Android phone into a Windows 11 webcam and PC speaker. Over Wi-Fi, encrypted, no account.**

AI background blur, chroma key and color filters run on the PC, so the phone only does what its hardware does best.

[![Latest release](https://img.shields.io/github/v/release/DevilNine/lumicam?label=download&color=C6F432&labelColor=18181b)](https://github.com/DevilNine/lumicam/releases/latest)
[![CI](https://github.com/DevilNine/lumicam/actions/workflows/ci.yml/badge.svg)](https://github.com/DevilNine/lumicam/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-C6F432?labelColor=18181b)](LICENSE)
[![Made with Rust](https://img.shields.io/badge/made%20with-Rust-C6F432?labelColor=18181b&logo=rust&logoColor=white)](https://www.rust-lang.org)

[Português](README.pt-BR.md) · English

</div>

<p align="center">
  <img src="docs/screenshots/desktop.png" alt="Lumicam on Windows: camera controls on the right, preview paused" width="880">
</p>

## Why Lumicam

Good webcams are expensive, and the camera in your pocket is better than most of them.
Lumicam makes that phone show up in Windows as a real camera, named **Lumicam Camera**, that any app can pick:
Zoom, Teams, Meet, Discord, OBS, the Camera app, your browser.

It does one job and tries to do it very well:

- **Looks better than your webcam.** 1080p at up to 60 FPS from the phone's main camera, with
  AI background blur or replacement, chroma key and 7 color looks, all processed on the PC.
- **Stays in sync.** Lumicam measures the delay all the time and recovers from Wi-Fi hiccups in
  seconds instead of piling up lag ([numbers below](#measured-not-promised)).
- **Spares the phone's battery.** The camera feeds the phone's hardware H.264 encoder directly,
  without passing through the CPU. The PC's sound arrives as plain PCM, so the phone does not decode anything.
- **Private by design.** Paired with a 6-digit code, end-to-end encrypted, nothing leaves your local network.
- **One file.** A single portable `Lumicam.exe` (~28 MB) with the virtual camera and the AI model inside it. No installer, no runtime, no account.

## Download

| | Download | Needs |
|---|---|---|
| **Windows** | [Lumicam.exe](https://github.com/DevilNine/lumicam/releases/latest/download/Lumicam.exe) | Windows 11, 64-bit |
| **Android** | [Lumicam.apk](https://github.com/DevilNine/lumicam/releases/latest/download/Lumicam.apk) | Android 11 or newer, 64-bit ARM |

Each release lists the SHA-256 of both files.

> [!NOTE]
> The `.exe` is not code-signed yet, so SmartScreen may warn the first time: choose **More info**, then **Run anyway**.
> On Android, allow your browser or file manager to install apps when asked.

## How to use

1. Install the APK on the phone and open **Lumicam**. Allow the camera once.
2. Run `Lumicam.exe` on the PC. The first time it asks for administrator permission once, to register the
   **Lumicam Camera** in Windows.
3. Click **Pair** next to your phone and type the 6-digit code shown on the phone.
4. Pick **Lumicam Camera** in any app. Done.

From then on the PC finds the phone by itself, even if its IP changes, and only talks to phones you paired.
You can pair several: Lumicam connects to the one that is open, and asks which to use only when two are open at once.
The phone can sit with its screen off (tap **Turn screen dark**): the camera keeps going and the battery lasts much longer.

**Phone as a speaker:** turn on **Sound** in the PC window. Pick **Low latency** (~80 ms, for videos and calls)
or **Battery saver** (~300 ms, for music).

Closing the window only hides it in the tray; **Quit** turns the camera off.
Command line for scripts and shortcuts: `Lumicam.exe --cmd show|hide|pair|reconnect|pause|resume|swap|sound|quit`.

> [!TIP]
> **Coming from Lente 2.0?** Lumicam is the same project with a new name. Install the new APK and run the new `.exe`:
> your settings move over by themselves, and the camera is registered again under a new name. Then uninstall the old
> Lente app from the phone and delete `C:\Program Files\Lente`, and pair once more.

<p align="center">
  <img src="docs/screenshots/phone.png" alt="Lumicam on the phone: live, camera and sound status, button to turn the screen off" width="300">
</p>

## Features

**Camera**
- Back, front and extra back lenses, 720p or 1080p, 24/30/60 FPS, bitrate from 2 to 20 Mb/s.
- Zoom, exposure, flashlight, rotation and mirror, controlled from the PC.
- When the phone camera offers them: face-priority exposure, auto framing (Android 14+), its own background blur and
  stabilization. These run on the phone's camera chip, so the PC spends nothing on them.

**Effects (on the PC)**
- **AI background:** blur, image or solid color, cut out by MediaPipe Selfie Segmentation running on the CPU (~23 ms per run on its own thread).
  It only runs again when the picture moves (up to 20 times a second) and once a second when you sit still.
  The mask is smoothed more where the picture is still and follows fast where it moved; on **High**, a light wrap lets
  the background light spill a few pixels over your edge, so you no longer look pasted on.
  **Quality: High** snaps the edge to hair and shoulders with a fast guided filter (~5 ms per frame at 960×540);
  **Fast** skips it to save CPU. The blur ignores your own pixels, so there is no bright halo around your head.
- **Chroma key** for a green screen.
- **7 looks** plus custom brightness, contrast, saturation, temperature, tint, shadows and sharpness.
- **Auto light:** brightens a dark picture gradually and leaves a good one alone (one table lookup per pixel).
- **LUT (.cube):** load the same look you use in Premiere, DaVinci or Photoshop (~5 ms per 1080p frame, only when on).
- **Faster decoding:** H.264 goes through Windows' own Media Foundation decoder, with OpenH264 as a fallback. Measured
  with a phone at 1080p30 10 Mb/s: 7.7 ms per frame instead of 12 ms, same CPU, less RAM. The graphics card path exists
  (`LUMICAM_DECODER=gpu`) but is off: it saved little CPU, doubled the time per frame and used ~70 MB more RAM.

**Sound**
- The PC's sound plays on the phone (WASAPI loopback, 48 kHz PCM). Silence is not sent.
- Two modes: low latency or battery saver.

**Reliability**
- Automatic discovery and reconnection, even when the phone's IP changes.
- Delay control on both ends (see [Architecture](#architecture)).
- Interface in English and Portuguese.
- Updates itself: a window offers each new version, then downloads it, checks the SHA-256 and reopens.

## Measured, not promised

Measured on a Motorola Moto G54 (MediaTek Dimensity 7020) and a Windows 11 PC on the same Wi-Fi, 1080p.

| What | Result |
|---|---|
| Frame rate with AI background blur | **60 FPS**: 600 frames in 10 s, 0 dropped |
| Extra delay while the phone uploads 32 MB/s in parallel | **3–19 ms** |
| Recovery after the PC app froze for 3 s | 2,709 ms right after → **16 ms** 10 s later; bitrate dropped 10 → 2.5 Mb/s and came back |
| H.264 decode on the PC | ~3–9 ms per frame at 1080p30, 0 errors |
| Windows camera seen by other apps | **~57 FPS**: 567 frames in 10 s read by `ffmpeg` (DirectShow), phone at 1080p60 |
| Sound, low-latency mode | 48,000 samples/s played; queue drops from 239 to ~95 ms within 2 s |
| Sound, battery-saver mode | 48,000 samples/s played; queue holds at ~310–350 ms, as designed |
| Image freezes over 150 ms seen by an app (150 s, 1080p30) | **2** (worst 0.19 s), down from 16 (worst 1.5 s) before 2.1.3 |
| PC app CPU while streaming 1080p30 | **~34%** of one core, down from ~141% before 2.1.3 |
| PC app CPU with the window closed (X) or in the tray | **under 1%** of one core, down from ~133% before 2.1.3 |
| Phone battery, screen off | idle ~230 mA · sound only ~305–340 mA · camera 1080p60 ~865 mA |

How it was measured: [`docs/measurements.md`](docs/measurements.md).

## Compared with NectarLink

[NectarLink](https://github.com/thtbee/nectarlink) is a great all-in-one phone companion
(notifications, messages, calls, files, screen mirroring, webcam, speaker, microphone) for Windows and Linux.
If you want all of that in one app, use it. Lumicam is narrower on purpose: it only does camera and sound, and goes deeper there.

| | Lumicam | NectarLink |
|---|---|---|
| Phone as Windows 11 webcam | Yes | Yes |
| Phone as PC speaker | Yes | Yes |
| AI background blur / replace, chroma key, color looks | Yes, on the PC | Not listed in its README |
| Continuous delay measurement and recovery | Yes, [measured](#measured-not-promised) | Not listed in its README |
| Notifications, SMS, calls, files, mirroring, phone mic | No | Yes |
| Linux PC | No | Yes |
| Android version | 11+ (64-bit ARM) | 8.0+ |
| PC download | One portable `.exe`, ~28 MB | Installer |
| License | MIT | GPL-3.0 (apps) / MPL-2.0 (core) |
| Account or cloud | None | None |

## Privacy and security

- **Pairing:** [SPAKE2](https://datatracker.ietf.org/doc/rfc9382/) with the 6-digit code shown on the phone.
  Someone on your network cannot get the key without seeing the phone's screen, and every wrong try burns the code.
- **Every connection after that:** both sides prove they hold the key with an HMAC-SHA256 challenge and fresh nonces.
- **Traffic:** video, sound and control messages are all encrypted with **ChaCha20-Poly1305**.
- **Brute force:** the phone takes one pairing attempt at a time, waits 2 s after each wrong code and locks pairing
  for 1 minute after 5 wrong codes. It also refuses more than 8 connections at once.
- **On the PC** the pairing key is encrypted with Windows DPAPI, and the shared memory that carries the camera
  frames can only be opened by you, administrators and the Windows camera service (not by other users of the PC).
- **No cloud, no account.** Video and sound never leave your network. The only internet access is the
  update check: the PC app asks GitHub for the latest release when it opens and every 6 hours (you can turn it
  off in *App*), and an update is installed only if its SHA-256 matches the release's `SHA256SUMS.txt`.
- **Performance report, off by default.** If you turn it on, Lumicam keeps FPS, freezes, decode time, CPU use and
  error lines on your PC only, without images, IPs, PC, user or phone names, keys or identifiers. It leaves the PC
  only if you click *Send via GitHub*, which opens a pre-filled issue you can read before sending.

See [SECURITY.md](SECURITY.md) to report a vulnerability.

## Architecture

```mermaid
flowchart LR
  subgraph Phone["Android phone (Rust + tiny Java shim)"]
    CAM["Camera2 (NDK)"] -- "surface, zero copy" --> ENC["Hardware H.264 encoder"]
    ENC --> VQ["Send queue<br/>drops to next keyframe,<br/>adapts bitrate"]
    SPK["AAudio speaker"]
  end
  subgraph PC["Windows 11 PC (Lumicam.exe, Rust)"]
    DEC["H.264 decoder: Media Foundation,<br/>OpenH264 fallback (own thread)"] --> FX["Effects<br/>AI cutout (ONNX), chroma key, looks"]
    FX --> SHM["Shared memory<br/>NV12 + BGRA"]
    SHM --> VCAM["Lumicam camera<br/>Media Foundation virtual camera (C++)"]
    VCAM --> APPS["Zoom · Teams · Discord · OBS · browser"]
    LOOP["WASAPI loopback<br/>48 kHz PCM"]
  end
  VQ -- "Wi-Fi · TCP · ChaCha20-Poly1305" --> DEC
  LOOP -- "Wi-Fi · encrypted" --> SPK
```

- **Discovery:** the PC sends a UDP probe (broadcast, last known IP and a sweep of the subnet); the phone answers.
- **Delay control, phone side:** it watches how many bytes the TCP socket has not delivered yet. When the link chokes,
  it drops frames up to the next keyframe and cuts the bitrate by 30%; after 2 s of calm it raises it 15%.
- **Delay control, PC side:** a short queue, decoding on one thread and effects on another with room for only one frame,
  and an "extra delay" figure (arrival − timestamp, against the 10 s minimum) shown live in the window.
- **Sound:** the phone measures its smallest playback queue every 2 s and trims any fixed delay above the target.

| Folder | What |
|---|---|
| `proto/` | Shared protocol: discovery, framing, SPAKE2 pairing, HMAC, encryption (with tests) |
| `desktop/` | Windows app: egui window, tray, decoder, effects, sound capture, camera installer |
| `android/` | Phone app: Rust core (`src/`), minimal Java shim (`java/`), APK build without Gradle |
| `camera/` | Windows 11 virtual camera (C++, adapted from [VCamSample](https://github.com/smourier/VCamSample)) |
| `tools/` | Icon generator, SDK download, window capture, camera and battery measurement scripts |

## Build from source

You need Windows 11, [Rust](https://rustup.rs) and Visual Studio 2022 (or newer) with the C++ desktop workload.

```powershell
# 1. Windows virtual camera (C++). Its binaries are embedded into Lumicam.exe.
nuget restore camera\VCamSample.sln
msbuild camera\VCamSample.sln /p:Configuration=Release /p:Platform=x64 /p:PlatformToolset=v143

# 2. PC app
cargo test -p lumicam-proto -p lumicam
cargo build --release -p lumicam          # -> target\release\Lumicam.exe

# 3. Phone app (downloads the Android SDK/NDK once, from dl.google.com)
powershell -ExecutionPolicy Bypass -File tools\baixar-sdk.ps1
rustup target add aarch64-linux-android
powershell -ExecutionPolicy Bypass -File android\build-apk.ps1   # -> android\build\Lumicam.apk
```

The APK is built without Gradle (`aapt2` + `d8` + `apksigner`). Without a signing key it signs with a
throwaway debug key. To use your own, create `%USERPROFILE%\.android\lumicam-signing.properties` with
`keystore=` and `password=` lines.

Install the camera by hand (optional, the app does it on first run): `Lumicam.exe --install-camera` from an
administrator prompt. Logs: `%APPDATA%\Lumicam\lumicam.log`.

## Contributing

Bug reports, phone compatibility reports and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE). Third-party parts (VCamSample, Geist, Phosphor, MediaPipe model, OpenH264) keep their own
licenses, listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
