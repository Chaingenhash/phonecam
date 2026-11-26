# Plan 5 — auto-start after reboot, no Device Owner

Date: 2026-11-26. Short design (small change). Replaces the original spec's
"Device Owner (decided by user)" for Plan 5: the user later decided Device
Owner must be **optional** (no factory reset; keep the "APK for any phone" goal).

## Intent

After a phone reboot, or when MIUI kills the app, joining Meet must just work —
nobody touches the phone. Today nothing runs after a reboot until the app is
opened by hand.

## What the spike found (branch `spike/boot`, throwaway; Redmi Note 11, Android 13, MIUI)

| Case | Result |
|---|---|
| `BOOT_COMPLETED` receiver, MIUI Autostart off | receiver never called, no log |
| Autostart on, receiver starts the camera FGS directly | service runs (~40 s after boot); camera open fails `CAMERA_DISABLED … disabled by policy` (while-in-use rule for FGS started from background) |
| Receiver opens an invisible activity that starts the FGS (needs "Display over other apps") | ✓ camera streams on consumer, no touch |
| Without "Display over other apps" | `Abort background activity starts` |
| `am crash` → START_STICKY restart in background (no trampoline) | ✓ camera still opens (likely the overlay permission exempts it) |
| `appops set … SYSTEM_ALERT_WINDOW allow` via adb | MIUI reset it at reboot; must be set in Settings |

One-time phone settings needed: MIUI **Autostart**, MIUI **Display pop-up windows
while running in the background**, MIUI **Show on Lock screen**, Android **Display
over other apps**.

## Goals / non-goals / anti-goals

- Goal: reboot → service up and able to open the camera without a touch.
- Goal: the user can find and verify each one-time setting from the app.
- Goal: when the camera is blocked anyway, the PC says why on the test card.
- Non-goal: Device Owner (README documents it as an optional fallback only).
- Non-goal: thermal handling, other Plan-5 MIUI hardening beyond the above.
- Anti-goal: a visible flash/screen that stays up, or an app that misbehaves on
  non-MIUI phones because of MIUI-only steps.

## Approaches (user picked A)

- **A. Boot receiver + invisible "trampoline" activity** (with the overlay
  permission). Proven in the spike; no reset; portable.
- B. Device Owner (factory reset + `dpm set-device-owner`). Most robust; costs a
  wipe; user wants it optional only.
- C. Accept manual open after reboot. No work; fails the intent.

## Design

1. **Boot:** `BootReceiver` (`BOOT_COMPLETED`, exported, `RECEIVE_BOOT_COMPLETED`)
   starts `BootTrampolineActivity` (translucent, no history, excluded from
   recents, own task affinity, `showWhenLocked`, `turnScreenOn`). The activity
   calls `ReadyService.start` and finishes after ~1.5 s. Only when a pairing
   exists (unpaired phone: do nothing at boot). If the activity start throws,
   fall back to starting the service directly and log that the camera may be
   blocked.
2. **Setup checklist in the app** (main screen, below status): one row per
   setting with state and an "Open" button:
   - Display over other apps — state from `Settings.canDrawOverlays`; opens
     `ACTION_MANAGE_OVERLAY_PERMISSION` for the package.
   - Battery: unrestricted — state from `PowerManager.isIgnoringBatteryOptimizations`;
     opens the app's battery settings.
   - MIUI only (detected via `ro.miui.ui.version.name` system property):
     Autostart, Pop-ups in background, Show on lock screen — state unknown
     (shown as "check"), "Open" goes to MIUI's per-app permission editor
     (`miui.intent.action.APP_PERM_EDITOR`, extra `extra_pkgname`), falling
     back to the app's system details page.
   Last boot outcome shown too ("Last boot: started automatically at 16:04" /
   "not started — check the settings above"), from a timestamp the receiver
   stores.
3. **Camera-blocked reporting:** when the camera open fails with
   `CameraAccessException.CAMERA_DISABLED`, the phone's `error` message text
   starts with `camera_blocked:`. The daemon maps that to a new banner
   `Banner::CameraBlocked` = "Phone camera blocked - open phonecam on the phone
   once" (ASCII), and `phonecam status` shows the same hint.
4. **README:** "Keeping the app alive" section rewritten around the checklist;
   Device Owner documented as optional fallback.

## Hardware verification

1. Fresh install of the new APK, settings set through the checklist.
2. Reboot, don't touch the phone → Meet → video within a few seconds.
3. `adb shell am crash io.github.chaingenhash.phonecam` → video again on next consumer.
4. Turn "Display over other apps" off, reboot → test card shows the
   camera-blocked banner; checklist shows ✗ with working "Open" button.

## Left to the builder

Layout of the checklist; exact MIUI intent fallback chain; whether the
trampoline delay can be shorter; test structure (pure functions for "which rows
to show" and error-text mapping, unit-tested on both sides).
