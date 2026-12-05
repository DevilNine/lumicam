# Security policy

Lumicam sends your camera and your PC's sound over your local network, so security bugs matter.

## Reporting a vulnerability

Please **do not open a public issue**. Use
[GitHub private vulnerability reporting](https://github.com/DevilNine/lumicam/security/advisories/new)
instead. You should get an answer within 7 days.

## Supported versions

Only the latest release gets security fixes.

## How Lumicam protects the stream

- **Pairing:** SPAKE2 with the 6-digit code shown on the phone screen. Someone on the same network
  cannot learn the key without seeing the screen, and every wrong guess burns the code.
- **Every later connection:** mutual HMAC-SHA256 challenge with fresh nonces on both sides;
  two session keys are derived from it.
- **Traffic:** all control messages, video and audio are encrypted with ChaCha20-Poly1305.
- **Storage:** on the PC, the pairing key is encrypted with Windows DPAPI (only your Windows
  account on that PC can read it).
- **No cloud, no account.** Video, sound and keys never leave your local network. The PC app only asks GitHub for the latest release (update check, can be turned off) and installs an update only if its SHA-256 matches the release. The optional performance report stays on the PC unless you send it yourself.

Out of scope: an attacker who already controls the phone or the PC.
