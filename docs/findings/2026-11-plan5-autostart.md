# Plan 5 results — start after reboot without Device Owner

Date: 2026-11-26. Redmi Note 11 (Android 13, MIUI), paired with the laptop;
consumer = `v4l2-ctl` streaming from `/dev/video10` (no touch on the phone).

## Spike (branch `spike/boot`, not merged)

| Case | Result |
|---|---|
| Boot receiver, MIUI Autostart off | never called, no log |
| Autostart on, service started from the receiver | runs; camera open fails `CAMERA_DISABLED … disabled by policy` |
| Receiver → invisible activity (overlay allowed) → service | camera opens |
| Overlay set with `adb shell appops set` | MIUI resets it at reboot; must be set in Settings |

## Verified on hardware (as built)

| Check | Result |
|---|---|
| Checklist on the main screen | ✓ overlay, ✗ battery (then fixed via its Open button), `?` for the three MIUI rows; MIUI Open button lands on phonecam's MIUI permission page |
| Reboot, no touch, consumer | `boot: TRAMPOLINE` → ready → streaming 720p30, p50 104 / p95 121 ms |
| `am crash` → sticky restart, consumer | streaming again (p50 126 ms) |
| Overlay off, reboot, consumer | `boot: DIRECT`; phone `camera_blocked: … disabled by policy`; test card "Phone camera blocked - open phonecam on the phone once"; `phonecam status` hint line |

## Notes

- Boot start arrives ~30–40 s after `sys.boot_completed` (MIUI delivers
  `BOOT_COMPLETED` late).
- MIUI blocks `adb shell input` (needs the SIM-gated "USB debugging (Security
  settings)"), so UI checks need the user's hands.
- Device Owner not implemented; README says so.

## After the final review (fixes, re-verified on hardware)

| Check | Result |
|---|---|
| Overlay off, reboot, consumer watching, user opens the app | daemon retries every 10 s → streaming again, hint gone (p50 102 ms) |
| Overlay on, reboot (trampoline + 5 s fallback check) | `boot: TRAMPOLINE` → streaming, no false fallback (p50 108 ms) |

## Second phone: Nothing A059, Android 17 (SDK 37), screen lock with PIN

| Check | Result |
|---|---|
| Main screen | content was hidden under the app bar (Android 15+ edge-to-edge) → fixed with window insets |
| Battery row "Open" | now the system "always run in background" prompt → Allow → ✓ |
| Baseline (app opened by hand) | 30 fps, edge=2 nr=3 sharpness=4 applied (Qualcomm HAL) |
| Overlay on, reboot, unlock | boot event ~1–2 min after unlock; trampoline ran (`last_boot_mode=TRAMPOLINE`); Meet in Firefox got video untouched |
| Overlay off, reboot (before the fix) | service start allowed, camera FGS type refused (`allowWiu:-1`), process killed as empty after 17 s; PC "searching" |
| Overlay off, reboot (after the fix) | `boot: DIRECT` → Android ≥ 14 → "phonecam is not running" notification; tap → app opens → streaming |

- Phones with a PIN start the app only after the first unlock (documented).
- Latency on this phone was higher right after boot (p50 156 / p95 289 ms, 12
  AUs dropped by the send queue); not investigated.
