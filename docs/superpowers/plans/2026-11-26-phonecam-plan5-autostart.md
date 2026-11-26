# Plan 5 — Auto-start After Reboot Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** After a phone reboot the app starts itself in a way that may open the camera; the app shows a setup checklist for the one-time settings; the PC explains a blocked camera on the test card.

**Architecture:** A `BOOT_COMPLETED` receiver decides (pure `BootPolicy`) between an invisible trampoline activity (overlay permission granted) and a direct service start. Camera-open failures caused by Android's policy are sent to the PC as `error` text prefixed `camera_blocked:`; the daemon shows a dedicated banner. The main screen gains a checklist built by a pure `setupRows` function.

**Tech Stack:** Kotlin (Android 13, Camera2, plain Views), Rust daemon (existing banner/status machinery), JUnit 4, cargo test.

**Spec:** `docs/superpowers/specs/2026-11-26-phonecam-plan5-autostart-design.md`

## Global Constraints

- Banner text (ASCII only, card font): `Phone camera blocked - open phonecam on the phone once`.
- Error prefix on the wire: `camera_blocked:` (then a space and the detail).
- Trampoline: translucent, `noHistory`, `excludeFromRecents`, `taskAffinity=""`, `setShowWhenLocked(true)`, `setTurnScreenOn(true)`, finishes after 1500 ms.
- Boot does nothing when the phone has no pairing.
- MIUI detection: system property `ro.miui.ui.version.name` non-empty.
- MIUI permission editor intent: action `miui.intent.action.APP_PERM_EDITOR`, extra `extra_pkgname` = package; fall back to `Settings.ACTION_APPLICATION_DETAILS_SETTINGS`.
- No Device Owner code. README mentions it only as an optional fallback.
- Commit style as `git log` (Conventional Commits, scopes `android`/`receiver`/`docs`).

## Review Focus

1. **Overlay permission missing at boot** — expect a direct service start (PC still connects, test card says camera blocked), never no start at all. → Task 3 test `bootWithoutOverlayStartsServiceDirectly`.
2. **Unpaired phone reboots** — expect nothing started at boot (no foreground notification for a phone nobody uses). → Task 3 test `bootWithoutPairingDoesNothing`.
3. **Camera blocked reported through either path** (exception from `openCamera` *or* `StateCallback.onError(ERROR_CAMERA_DISABLED)`) — both must produce the `camera_blocked:` prefix. → Task 2 tests `accessDisabledIsBlocked`, `deviceErrorDisabledIsBlocked`.
4. **Banner clears when the camera later starts** (user opened the app) — expect normal video, not a stuck blocked banner. → Task 1 test `camera_blocked_banner_until_started`.
5. **Non-MIUI phone** — checklist shows no MIUI rows (no buttons into missing MIUI screens). → Task 4 test `nonMiuiHasNoMiuiRows`.

---

### Task 1: PC shows "camera blocked" (Rust)

**Files:**
- Modify: `receiver/src/card.rs` (`Banner::CameraBlocked`, `ALL`, `text`)
- Modify: `receiver/src/daemon.rs:199,248,416,430-436,536,559` (flag next to `phone_error`, banner choice, snapshot)
- Modify: `receiver/src/status.rs:69-90` (`StatusSnapshot.camera_blocked: bool`, `#[serde(default)]`)
- Modify: `receiver/src/cli.rs` (hint line)
- Test: `receiver/tests/daemon_e2e.rs`, `receiver/src/cli.rs` tests

**Interfaces:**
- Produces: `Banner::CameraBlocked`; `pub const CAMERA_BLOCKED_PREFIX: &str = "camera_blocked:"` in `daemon.rs`; `StatusSnapshot.camera_blocked`.

- [ ] **Step 1: Failing tests** in `daemon_e2e.rs`, next to `banner_phone_error_until_started_again`:
```rust
#[test]
fn camera_blocked_banner_until_started() {
    let (mut c, t0) = connected("10.0.0.2:5005");
    c.handle(DaemonInput::Usage(1), t0);
    let acts = c.handle(session(SessionEvent::PhoneError("camera_blocked: CAMERA_DISABLED (1)".into())), t0);
    assert_eq!(banners(&acts), vec![Banner::CameraBlocked]);
    assert!(status(&c).camera_blocked);
    // manual start, as in banner_phone_error_until_started_again, then:
    c.handle(started(2), t0 + s(2));
    assert_ne!(c.banner(), Banner::CameraBlocked);
    assert!(!status(&c).camera_blocked);
}

#[test]
fn other_phone_errors_keep_generic_banner() {
    let (mut c, t0) = connected("10.0.0.2:5005");
    c.handle(DaemonInput::Usage(1), t0);
    c.handle(started(1), t0);
    let acts = c.handle(session(SessionEvent::PhoneError("camera: error 4".into())), t0);
    assert_eq!(banners(&acts), vec![Banner::PhoneError]);
}
```
Write the restart part of the first test the way `banner_phone_error_until_started_again` does after its "A manual start asks again" comment. In `cli.rs` tests: rendering a snapshot with `camera_blocked: true` contains `"open phonecam on the phone once"`.

- [ ] **Step 2: Run** `cd receiver && cargo test` → compile errors (`CameraBlocked`, `camera_blocked`).

- [ ] **Step 3: Implement.** `camera_blocked` is set on `PhoneError(m)` when `m.starts_with(CAMERA_BLOCKED_PREFIX)` (also sets `phone_error`), cleared everywhere `phone_error` is cleared. `banner()`: `Conn::Connected(_) if self.camera_blocked => Banner::CameraBlocked` placed before the `phone_error` arm. CLI: when `camera_blocked`, print `hint:     phone camera blocked by Android - open phonecam on the phone once` after the `phone:` line.

- [ ] **Step 4: Run** `cd receiver && cargo test && cargo clippy --all-targets -- -D warnings` → pass (card's ASCII test covers the new text through `Banner::ALL`).

- [ ] **Step 5: Commit** — `feat(receiver): explain a policy-blocked phone camera`

---

### Task 2: Phone reports a blocked camera (Kotlin)

**Files:**
- Create: `android/app/src/main/java/io/github/chaingenhash/phonecam/stream/CameraFailure.kt`
- Modify: `android/app/src/main/java/io/github/chaingenhash/phonecam/stream/CameraStreamer.kt` (`onError` → `fail(...)`)
- Modify: `android/app/src/main/java/io/github/chaingenhash/phonecam/ReadyService.kt:216` (catch around `CameraStreamer.start`)
- Test: `android/app/src/test/java/io/github/chaingenhash/phonecam/stream/CameraFailureTest.kt`

**Interfaces:**
- Produces: `object CameraFailure { const val BLOCKED_PREFIX = "camera_blocked:"; fun message(accessReason: Int?, deviceError: Int?, detail: String): String }` — blocked when `accessReason == CameraAccessException.CAMERA_DISABLED` (1) or `deviceError == CameraDevice.StateCallback.ERROR_CAMERA_DISABLED` (3) → `"camera_blocked: $detail"`, else `"camera: $detail"`. (Pure: takes ints because `CameraAccessException` is a stub in JVM tests.)

- [ ] **Step 1: Failing tests**
```kotlin
@Test fun accessDisabledIsBlocked() =
    assertEquals("camera_blocked: disabled by policy", CameraFailure.message(1, null, "disabled by policy"))
@Test fun deviceErrorDisabledIsBlocked() =
    assertEquals("camera_blocked: error 3", CameraFailure.message(null, 3, "error 3"))
@Test fun otherFailuresAreGeneric() {
    assertEquals("camera: error 4", CameraFailure.message(null, 4, "error 4"))
    assertEquals("camera: busy", CameraFailure.message(2, null, "busy"))
}
```
- [ ] **Step 2: Run** `cd android && ./gradlew -q testDebugUnitTest` → unresolved `CameraFailure`.
- [ ] **Step 3: Implement** `CameraFailure`; `CameraStreamer.onError(device, error)` calls `fail(CameraFailure.message(null, error, "error $error"))`; `ReadyService`'s catch passes `(e as? CameraAccessException)?.reason` and `e.message`. When blocked, `Log.w` once: `"ready: camera blocked by Android policy (app not started from the screen; check Display over other apps)"`.
- [ ] **Step 4: Run** `./gradlew -q testDebugUnitTest` → pass.
- [ ] **Step 5: Commit** — `feat(android): report a policy-blocked camera to the PC`

---

### Task 3: Start at boot (Kotlin)

**Files:**
- Create: `android/app/src/main/java/io/github/chaingenhash/phonecam/BootReceiver.kt`, `BootTrampolineActivity.kt`, `ready/BootPolicy.kt`
- Modify: `android/app/src/main/AndroidManifest.xml` (permissions `RECEIVE_BOOT_COMPLETED`, `SYSTEM_ALERT_WINDOW`; receiver for `BOOT_COMPLETED` only, exported; activity per Global Constraints)
- Modify: `android/app/src/main/java/io/github/chaingenhash/phonecam/Prefs.kt` (`lastBoot`)
- Test: `android/app/src/test/java/io/github/chaingenhash/phonecam/ready/BootPolicyTest.kt`

Reference: `spike/boot` branch has a working receiver + trampoline (no policy, no prefs).

**Interfaces:**
- Produces: `enum class BootStart { NONE, TRAMPOLINE, DIRECT }`; `object BootPolicy { fun decide(paired: Boolean, overlayAllowed: Boolean): BootStart }`; `data class LastBoot(val atMs: Long, val mode: BootStart)` with `Prefs.lastBoot: LastBoot?` (get/set; keys `last_boot_ms`, `last_boot_mode`).

- [ ] **Step 1: Failing tests**
```kotlin
@Test fun bootWithoutPairingDoesNothing() {
    assertEquals(BootStart.NONE, BootPolicy.decide(paired = false, overlayAllowed = true))
    assertEquals(BootStart.NONE, BootPolicy.decide(paired = false, overlayAllowed = false))
}
@Test fun bootWithOverlayUsesTrampoline() =
    assertEquals(BootStart.TRAMPOLINE, BootPolicy.decide(paired = true, overlayAllowed = true))
@Test fun bootWithoutOverlayStartsServiceDirectly() =
    assertEquals(BootStart.DIRECT, BootPolicy.decide(paired = true, overlayAllowed = false))
```
- [ ] **Step 2: Run** `./gradlew -q testDebugUnitTest` → unresolved `BootPolicy`.
- [ ] **Step 3: Implement.** Receiver: `decide(Prefs(ctx).pairing != null, Settings.canDrawOverlays(ctx))`; TRAMPOLINE → `startActivity(… FLAG_ACTIVITY_NEW_TASK)`, and if that throws, start the service directly; DIRECT → `ReadyService.start(ctx)` in try/catch; store `Prefs.lastBoot = LastBoot(System.currentTimeMillis(), mode)`; one `Log.i` line with the decision. Trampoline as in `spike/boot`, delay 1500 ms.
- [ ] **Step 4: Run** `./gradlew -q testDebugUnitTest assembleDebug` → pass.
- [ ] **Step 5: Commit** — `feat(android): start at boot, via an invisible activity when allowed`

---

### Task 4: Setup checklist on the main screen (Kotlin)

**Files:**
- Create: `android/app/src/main/java/io/github/chaingenhash/phonecam/ready/SetupChecklist.kt`
- Modify: `android/app/src/main/java/io/github/chaingenhash/phonecam/MainActivity.kt` (rows under the status, refreshed by the existing 1 s ticker; "Last boot" line)
- Test: `android/app/src/test/java/io/github/chaingenhash/phonecam/ready/SetupChecklistTest.kt`

**Interfaces:**
- Produces: `enum class SetupItem { OVERLAY, BATTERY, MIUI_AUTOSTART, MIUI_BACKGROUND_POPUPS, MIUI_LOCK_SCREEN }`; `enum class SetupState { OK, MISSING, CHECK }`; `data class SetupRow(val item: SetupItem, val label: String, val state: SetupState)`; `fun setupRows(isMiui: Boolean, overlayAllowed: Boolean, batteryUnrestricted: Boolean): List<SetupRow>`; `fun lastBootText(last: LastBoot?, nowMs: Long): String`.
- Labels (exact): `Display over other apps`, `Battery: no restrictions`, `MIUI Autostart`, `MIUI: pop-ups while in background`, `MIUI: show on lock screen`.

- [ ] **Step 1: Failing tests**
```kotlin
@Test fun nonMiuiHasNoMiuiRows() =
    assertEquals(listOf(SetupItem.OVERLAY, SetupItem.BATTERY), setupRows(false, true, true).map { it.item })
@Test fun miuiRowsAreAlwaysCheck() {
    val rows = setupRows(true, overlayAllowed = false, batteryUnrestricted = true)
    assertEquals(5, rows.size)
    assertEquals(SetupState.MISSING, rows.first { it.item == SetupItem.OVERLAY }.state)
    assertEquals(SetupState.OK, rows.first { it.item == SetupItem.BATTERY }.state)
    assertTrue(rows.filter { it.item.name.startsWith("MIUI") }.all { it.state == SetupState.CHECK })
}
@Test fun lastBootTexts() {
    assertEquals("Last boot: not seen yet", lastBootText(null, 0))
    assertTrue(lastBootText(LastBoot(0, BootStart.TRAMPOLINE), 60_000).startsWith("Last boot: started automatically"))
    assertTrue(lastBootText(LastBoot(0, BootStart.DIRECT), 60_000).contains("camera may be blocked"))
    assertTrue(lastBootText(LastBoot(0, BootStart.NONE), 60_000).contains("not paired"))
}
```
- [ ] **Step 2: Run** `./gradlew -q testDebugUnitTest` → unresolved names.
- [ ] **Step 3: Implement** the pure functions, then the UI: one row per `SetupRow` (`✓`/`✗`/`?` + label + "Open" button). Open targets: OVERLAY → `ACTION_MANAGE_OVERLAY_PERMISSION` with `package:` URI; BATTERY → `ACTION_APPLICATION_DETAILS_SETTINGS`; MIUI rows → MIUI permission editor (Global Constraints), falling back to app details if `startActivity` throws. `lastBootText` formats the time as `HH:mm` local and the mode text: TRAMPOLINE "started automatically at HH:mm", DIRECT "started at HH:mm, camera may be blocked - allow Display over other apps", NONE "not paired, nothing started".
- [ ] **Step 4: Run** `./gradlew -q testDebugUnitTest assembleDebug` → pass.
- [ ] **Step 5: Commit** — `feat(android): setup checklist for start-at-boot settings`

---

### Task 5: README, hardware verification, findings

**Files:**
- Modify: `README.md` ("Keeping the app alive on MIUI / HyperOS" section)
- Create: `docs/findings/2026-11-plan5-autostart.md`

Needs the user (install tap, toggles, reboots). Daemon runs from `receiver/target/release/phonecam daemon` (rebuild first).

- [ ] **Step 1: README** — replace the MIUI section: open phonecam → follow the checklist (each "Open" button), then reboot to test; one line on Device Owner: "would make this sturdier but needs a factory reset; not supported yet".
- [ ] **Step 2: Install + checklist** — `adb install -r …` (user taps); open app; every row ✓ or set via its button (user).
- [ ] **Step 3: Reboot test** — `adb reboot`; don't touch the phone; consumer (Meet or `v4l2-ctl -d /dev/video10 --stream-mmap --stream-count=300 --stream-to=/dev/null`) → `phonecam status` shows streaming; app shows "Last boot: started automatically".
- [ ] **Step 4: Crash test** — `adb shell am crash io.github.chaingenhash.phonecam` → next consumer streams.
- [ ] **Step 5: Blocked test** — overlay off (checklist button), reboot, consumer → test card shows the blocked banner, `phonecam status` shows the hint, app shows ✗ and "camera may be blocked". Turn overlay back on.
- [ ] **Step 6: Findings + commit** — `docs/findings/2026-11-plan5-autostart.md` with the table of results; `git commit -m "docs: Plan 5 results on hardware"`.
