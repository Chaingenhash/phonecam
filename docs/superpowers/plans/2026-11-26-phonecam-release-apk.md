# Release APK Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A signed `phonecam-1.0.0.apk` the user can hand to friends, hardened for phones other than the two test phones, with an install guide.

**Architecture:** Gradle release signing reads a local keystore via properties outside the repo; debug gets its own application ID. The PC validates the phone's camera geometry before levelling; the phone tells the user when horizon lock is unavailable. Docs explain key handling and phone setup.

**Tech Stack:** Android Gradle Plugin (Kotlin DSL), Kotlin, Rust (receiver), JUnit 4, cargo test.

**Spec:** `docs/superpowers/specs/2026-11-26-phonecam-release-apk-design.md`

## Global Constraints

- minSdk 33 stays; targetSdk 35; no R8/minify; no Play Store or CI work.
- Release: versionCode 2, versionName "1.0.0", applicationId `io.github.chaingenhash.phonecam`, output file `phonecam-1.0.0.apk`.
- Debug: `applicationIdSuffix = ".debug"`, app label `phonecam (debug)`.
- Signing properties (in `~/.gradle/gradle.properties`, never in git): `phonecamReleaseStoreFile`, `phonecamReleaseStorePassword`, `phonecamReleaseKeyAlias`, `phonecamReleaseKeyPassword`; default keystore path `~/.config/phonecam/release.jks`.
- Missing properties: only release tasks fail, with a message naming the missing property names; debug builds and unit tests never need them.
- Camera-geometry validity (PC): hfov_deg in (1, 170) exclusive, sensor_orientation ∈ {0, 90, 180, 270}, capture width/height even, > 0 and ≤ 4096; otherwise "no orientation".
- Phone copy (exact): `Horizon lock not available on this phone`.
- Commit style as `git log`.

## Review Focus

1. **Friend builds/uses the debug APK path by accident** (no signing props on a fresh machine) — `assembleDebug` and `testDebugUnitTest` still work. → Task 1 step `debugBuildNeedsNoSigningProps`.
2. **Phone sends hfov 0 / 180 / NaN or SO 45** — status "no orientation from phone", plain crop, log line with the reason. → Task 2 tests `invalid_camera_info_is_no_orientation`.
3. **Release APK installed over a debug install on the same phone** — they coexist (different IDs), the old debug pairing is not reused. → Task 4 hardware step.
4. **Phone without rotation sensor** — main screen shows the exact copy; streaming still works without levelling. → Task 3 test `noSensorMeansNotAvailable`.
5. **Phone upside down (180° roll)** — picture upright, no black corners. → Task 4 hardware step.

---

### Task 1: Release signing, debug suffix, version, icon (Android build)

**Files:** `android/app/build.gradle.kts`; create `android/app/src/main/res/drawable/ic_launcher_foreground.xml`, `res/mipmap-anydpi-v26/ic_launcher.xml` (adaptive, background color `#1F2A44`), `res/values/colors.xml`; `AndroidManifest.xml` (`android:icon`, label via `@string/app_name` with a debug override in `src/debug/res/values/strings.xml`); `MainActivity.kt` (version line); `README.md` (release build + key section); `.gitignore` (`*.jks`, `*.keystore`).

- [ ] **Step 1:** `signingConfigs { create("release") { … } }` filled from the four Global properties when all are present; release `buildType` uses it; when any is missing, register a `doFirst`-style check on release tasks (e.g. `tasks.matching { it.name.contains("Release") && (it.name.startsWith("assemble") || it.name.startsWith("package")) }`) that throws `GradleException("Release signing not configured: set phonecamReleaseStoreFile, phonecamReleaseStorePassword, phonecamReleaseKeyAlias, phonecamReleaseKeyPassword in ~/.gradle/gradle.properties (see README)")`. Output name via `applicationVariants`/`androidComponents` → `phonecam-${versionName}.apk` for release.
- [ ] **Step 2 (`debugBuildNeedsNoSigningProps`):** with no props: `./gradlew -q assembleDebug testDebugUnitTest` → pass; `./gradlew -q assembleRelease` → fails with the message above (paste output).
- [ ] **Step 3:** Create a throwaway test keystore in the scratch dir (`keytool -genkeypair -keystore /tmp/…/test.jks -alias phonecam -keyalg RSA -keysize 3072 -validity 10000 -storepass test123 -keypass test123 -dname "CN=phonecam test"`) and run `./gradlew assembleRelease -PphonecamReleaseStoreFile=… -PphonecamReleaseStorePassword=test123 -PphonecamReleaseKeyAlias=phonecam -PphonecamReleaseKeyPassword=test123` → `app/build/outputs/apk/release/phonecam-1.0.0.apk` exists; `apksigner verify --print-certs` shows `CN=phonecam test` (paste). Do NOT create the real key — the user does that (README).
- [ ] **Step 4:** Icon: simple camera glyph vector (body + lens circle), white on `#1F2A44`. Version line on the main screen below the status: `phonecam <versionName>` (from `BuildConfig.VERSION_NAME`; enable `buildFeatures { buildConfig = true }`).
- [ ] **Step 5:** README "Release build" section: create the key with the exact `keytool` command (store at `~/.config/phonecam/release.jks`, alias `phonecam`), the four properties, `./gradlew assembleRelease`, output path, and **back up the key — without it friends cannot get updates without uninstalling (and re-pairing)**.
- [ ] **Step 6:** `./gradlew -q testDebugUnitTest assembleDebug` → pass. Commit `feat(android): release signing, debug suffix, icon, version 1.0.0`.

---

### Task 2: Validate camera geometry from the phone (Rust)

**Files:** `receiver/src/control/proto.rs` (or `level.rs`), `receiver/src/daemon.rs` (`SessionEvent::Started` handling ≈ line 443), tests in `receiver/tests/daemon_e2e.rs` and module tests.

**Interfaces:** Produces `impl CameraInfo { pub fn validate(&self) -> Result<(), &'static str> }` (reason string, e.g. `"hfov_deg out of range"`).

- [ ] **Step 1: Failing tests**
  - module: `camera_info_validate` — valid (66.0, 90, 1440, 1080) → Ok; each of hfov 0, 1, 170, 180, NaN; SO 45; width 1441; height 0; width 8192 → Err with distinct reasons.
  - daemon_e2e: `invalid_camera_info_is_no_orientation` — `Started` with `orientation: true`, `hfov_deg: 0.0` → `Action::Level(None)` emitted (or no Level(Some)), status `level.state == "no_orientation"`.
- [ ] **Step 2: Run** `cd receiver && cargo test camera_info` → fail.
- [ ] **Step 3: Implement**: on `Started`, a camera with `orientation == true` that fails `validate()` is stored as `orientation: false` (so the existing no-orientation paths apply) and `warn!("phone camera info rejected ({reason}); horizon lock off")` once per session.
- [ ] **Step 4: Run** `cargo test && cargo clippy --all-targets -- -D warnings` → pass.
- [ ] **Step 5: Commit** `feat(receiver): ignore implausible camera geometry from the phone`

---

### Task 3: "Horizon lock not available" on the phone (Kotlin)

**Files:** create `android/.../ready/HorizonSupport.kt`; `MainActivity.kt`; test `android/.../ready/HorizonSupportTest.kt`.

**Interfaces:** Produces `fun horizonLockAvailable(hasRotationSensor: Boolean, encoderSizes: List<Pair<Int, Int>>): Boolean` = `hasRotationSensor && pickCaptureSize(encoderSizes, 1440 to 1080, minHeight = 720) != null` (uses Task-6-of-horizon `pickCaptureSize`).

- [ ] **Step 1: Failing tests** `noSensorMeansNotAvailable` (false, [1440×1080] → false), `no4by3SizeMeansNotAvailable` (true, [1280×720, 1920×1080] → false), `sensorAndSizeMeansAvailable` (true, [1280×720, 1440×1080] → true).
- [ ] **Step 2: Run** `./gradlew -q testDebugUnitTest` → unresolved.
- [ ] **Step 3: Implement**; MainActivity computes it once on create (SensorManager default sensor for `TYPE_GAME_ROTATION_VECTOR`; back camera `SCALER_STREAM_CONFIGURATION_MAP.getOutputSizes(MediaCodec::class.java)` via the existing `backCameraId`), in try/catch → false on error; when false, show the exact Global copy as a line under the version.
- [ ] **Step 4: Run** `./gradlew -q testDebugUnitTest assembleDebug` → pass.
- [ ] **Step 5: Commit** `feat(android): say when horizon lock is unavailable`

---

### Task 4: Install guide, hardware checks, findings

**Files:** create `docs/INSTALL-phone.md`; append to `docs/findings/2026-11-horizon-level.md` (180° row) or create `docs/findings/2026-11-release-apk.md`.

- [ ] **Step 1: Guide** (plain language, for a non-developer friend): get the APK file → allow "Install unknown apps" for the app you open it with (Files / browser / messaging app) → install → open phonecam → allow Camera + Notifications → work through "Start after reboot – one-time settings" (each **Open** button) → pair with the PC (tap **Pair new PC**, type the code the PC shows) → where things are on the phone afterwards. Note the PC side (Windows) comes with the Windows receiver. Note Android 13+ only. Link it from README.
- [ ] **Step 2 (user, real key):** user creates the real key per README; `./gradlew assembleRelease`; `apksigner verify` OK.
- [ ] **Step 3 (user):** install the release APK on the Nothing next to the debug build (two icons, "phonecam" and "phonecam (debug)"); pair the release app; Meet shows video; version line `phonecam 1.0.0`; no "not available" line.
- [ ] **Step 4 (user):** 180° roll (upside down) in Meet → picture upright, no black corners; screenshot.
- [ ] **Step 5:** findings + commit `docs: release APK results`.
