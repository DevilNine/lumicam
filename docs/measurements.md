# How Lumicam was measured

All numbers in the README come from real runs, not estimates. Setup:

- **Phone:** Motorola Moto G54 5G (MediaTek Dimensity 7020), Android 16, back camera, Wi-Fi 5 GHz.
- **PC:** Windows 11, Intel Core i5-12400F, RTX 3060, same router. Video decoding and effects run on the CPU.
- **Lumicam 2.0.0**, 1080p, 10 Mb/s unless noted.

## Video

| Test | How | Result |
|---|---|---|
| Frame rate with AI background blur | `lumicam.log` reports every 10 s how many frames arrived, were decoded and were delivered | 600 frames in 10 s at 60 FPS, 0 dropped by the phone or the PC |
| Extra delay under load | Phone pushes 32 MB/s of other traffic over the same Wi-Fi while streaming; the PC logs "extra delay" (arrival time minus frame timestamp, against the lowest value of the last 10 s) | 3–19 ms |
| Recovery from a stall | `Lumicam.exe` frozen for 3 s with `NtSuspendProcess` | 2,709 ms extra delay right after, 16 ms 10 s later; the phone cut the bitrate from 10 to 2.5 Mb/s and raised it back |
| Windows camera | `tools/testar-camera.ps1`: `ffmpeg` opens **Lumicam Camera** through DirectShow like any app | 567 frames in 10 s (~57 FPS) with the phone at 1080p60; ~21 FPS of the still image while paused |

### Lumicam 2.1.3: freezes and CPU

| Test | How | Before (2.1.2) | 2.1.3 |
|---|---|---|---|
| Image freezes | `tools/detectar-congelamento.ps1 -Segundos 150`: `ffmpeg` reads **Lumicam Camera** like any app and lists every gap over 150 ms between frames that changed (phone at 1080p30) | 16 freezes, worst 1.5 s | 2 freezes, worst 0.19 s |
| CPU while streaming | `Get-Process Lumicam` processor time over 10 s, 1080p30, window hidden; 100% = one core | ~141% | ~34% |
| CPU with the window closed by X | `WM_CLOSE` posted to the window, then processor time of the window thread (the first thread by start time) over 15 s, three times in a row | ~133% (the window loop never went back to sleep) | 0% (whole app 0.2–0.5%, phone not connected) |

Re-run on Lumicam 2.1.4 (2026-12-05, phone at 1080p30 10 Mb/s over Wi-Fi). The PC was busy: another
program was using ~8.5 cores and a screen recorder ~1 core, so decoding took longer than in the runs above.

| Test | 2.1.4 |
|---|---|
| Image freezes over 150 ms in 150 s | 2 (1.3 s and 0.27 s); the log shows 0 frames dropped and 0 decode errors around them, so they did not come from the network or the decoder (a still scene also counts as a freeze for this tool) |
| CPU while streaming, window hidden | 41% of one core over 60 s (35% in the video thread) |
| CPU while streaming, window open with preview | 62% of one core over 30 s (window thread 10%) |
| Network and decoding (log, every 10 s) | 300 of 300 frames, 0 dropped on the phone or the PC, extra delay 4–23 ms, decode 11–15 ms per packet |
| Optional performance report | Turned on for 1 min: FPS 29.5 (worst 10 s 27.2), 0 freezes, CPU 62%; no IP, PC, user or phone name in the file |

What changed: the app writes only NV12 and the camera DLL converts to RGB32 only when an app asks
for it; 4 worker threads instead of one per core; video threads at above-normal priority; a hidden
window builds no UI and is cloaked and minimized instead of hidden, so the eframe loop can sleep.

## Sound

The phone logs its AAudio stats every 2 s (frames written and played, queue size, drops).
For the tests below, a quiet 440 Hz tone played on a PC output nobody listens to, and the phone's media volume was 0.

| Mode | Result |
|---|---|
| Low latency | 96,480 frames written and ~96,300 played every 2 s (48 kHz stereo); queue 85–107 ms; ~16 short drops per minute |
| Battery saver | 97,920 frames written and 98,304 played every 2 s; queue 307–356 ms; ~7 short drops per minute |

## Battery

Phone off the charger, **screen off** (`mWakefulness=Dozing` checked), battery current read from
`/sys/class/power_supply/battery/current_now` over ADB every 5 s for 60 s, after 8 s to settle.
ADB over Wi-Fi itself keeps the phone a little more awake, so the absolute numbers are a bit high;
compare the modes with each other.

| Phone state (screen off) | Average current | Spread |
|---|---|---|
| App open, nothing streaming | ~230 mA | 210–242 mA over 3 runs |
| Sound only, low latency | 305 mA | ±8 mA |
| Sound only, battery saver | 338 mA | ±87 mA |
| Camera 1080p 60 FPS 10 Mb/s | 863 mA | ±125 mA |
| Camera + sound, low latency | 911 mA | ±98 mA |
| Camera + sound, battery saver | 875 mA | 707–1094 mA |

What this shows: the camera is what costs battery (~+630 mA over idle); sound adds ~75–110 mA.
**Battery saver did not use less than low latency in this test.** Its saving comes from letting the
phone's Wi-Fi doze between packets, and polling the phone over ADB-over-Wi-Fi every 5 s keeps the
Wi-Fi awake, so this method cannot show it. A longer test without ADB (battery % over an hour) is still to do.

Earlier run (Lumicam 1.x, 30 FPS, 5 min per mode, `tools/medir-consumo.ps1`): 1080p 8 Mb/s 750 mA;
720p 5 Mb/s 691 mA; the same image through scrcpy over ADB 775 mA. Most of the power goes to the
phone's own camera processing (~2 cores in `camerahalserver`), not to Lumicam (16% of one core).
Leaving the phone's screen on costs a lot: 933 mA in the same test.
