# Release APK — results

Date: 2026-11-26. Nothing A059 (Android 17), Linux laptop receiver.

| Check | Result |
|---|---|
| `assembleRelease` without signing properties | stops with "Release signing not configured: …" naming the four properties; debug build and unit tests unaffected |
| `assembleRelease` with the user's key | `phonecam-1.0.0.apk`, APK Signature Scheme v2, `CN=phonecam` |
| Install next to the debug build | two apps, `phonecam` and `phonecam (debug)` (old debug-signed install had to be removed once: same ID, different key) |
| Fresh setup following `docs/INSTALL-phone.md` | permissions, checklist (no MIUI rows on the Nothing), version line `phonecam 1.0.0`, no "not available" line |
| Pairing the release app | new phone ID; paired with code, connected |
| Meet with the release app | streaming 1280×720@30, `level: on` |
| Upside down (180° roll) | `roll 180°, zoom 1.07x`; picture upright, no black corners |

Implausible camera geometry (hfov outside (1°, 170°), sensor orientation not
0/90/180/270, odd/oversized capture) is now treated as "no orientation" on the
PC (unit + daemon tests; no phone available that sends it).
