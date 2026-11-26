# Plan 3 — Camera Quality Settings Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the spike's sharp picture the phone's default and let `config.toml` override edge mode, noise reduction, sharpness and bitrate, carried to the phone in `start`.

**Architecture:** One shared Rust type `CameraSettings` (serde) is both the `[camera]` TOML section and the optional `camera` object in the `start` JSON message. The phone parses it leniently into `CameraTuning` (defaults = spike winners), resolves it against what the camera advertises (pure function), and sets the Camera2 request keys.

**Tech Stack:** Rust (serde, toml, serde_json), Kotlin (Camera2, org.json), JUnit 4.

**Spec:** `docs/superpowers/specs/2026-11-26-phonecam-plan3-quality-design.md`

## Global Constraints

- Phone defaults: edge `hq` (EDGE_MODE 2), noise_reduction `minimal` (NOISE_REDUCTION_MODE 3), sharpness `4`.
- Wire/config strings: edge `off|fast|hq`; noise_reduction `off|fast|hq|minimal`; sharpness integer `0..=6`.
- Camera2 values: EDGE OFF=0 FAST=1 HIGH_QUALITY=2; NR OFF=0 FAST=1 HIGH_QUALITY=2 MINIMAL=3.
- Vendor tag (Qualcomm only): request/result key `org.codeaurora.qcamera3.sharpness.strength` (Int), characteristic `org.codeaurora.qcamera3.sharpness.range` (int[2]).
- `start.camera` and each of its fields are optional; omitted = phone default. Old phone ignores it; new phone without it uses defaults.
- An unsupported setting never stops streaming: skipped with one log line.
- `DEFAULT_BITRATE` stays 4_000_000 unless Task 5's A/B shows 8 Mbps visibly sharper.
- No latency regression: capture→device p50 ≲ 110 ms, p95 ≲ 150 ms (Plan 2: 107/120).
- Commit messages: Conventional Commits, scope `receiver`/`android`/`docs`, as in `git log`.

## Review Focus

1. **Typo in `[camera]`** (`noise_reducton = "minimal"`, `edge = "high"`) — expect daemon start to fail with a message naming the key, not a silent default. → Task 2 test `config_camera_typo_is_an_error`.
2. **Newer PC sends a value this phone doesn't know** (`"edge":"zsl"`, `"sharpness":9`) — expect the phone to stream with its default for that field, not close the connection. → Task 3 test `unknownCameraValuesFallBackToDefaults`.
3. **Phone camera lacks the vendor sharpness tag or a mode** (any non-Qualcomm phone) — expect streaming with template values for those fields. → Task 4 tests `missingCapabilitiesLeaveTemplate`, `sharpnessClampedToRange`.
4. **Changed camera config with same size/bitrate** — expect the phone to restart the stream (not treat it as identical). → Task 3 test `cameraChangeRestartsStream`.
5. **Empty `[camera]` section / no section** — expect `start` without `camera` (byte-identical to Plan 2's message). → Task 1 test `start_without_camera_omits_field`, Task 2 test `config_camera_empty_sends_nothing`.

---

### Task 1: `CameraSettings` type and `start.camera` on the wire (Rust)

**Files:**
- Modify: `receiver/src/control/proto.rs` (types, `Msg::Start`, tests)
- Modify (add `camera: None` to every `Msg::Start` literal): `receiver/src/daemon.rs:569`, `receiver/tests/control_e2e.rs:29`, `receiver/tests/daemon_e2e.rs:79,810`, `receiver/tests/fake_phone/mod.rs:612`

**Interfaces:**
- Produces (in `phonecam::control::proto`):
  - `#[serde(rename_all = "lowercase")] pub enum EdgeMode { Off, Fast, Hq }`
  - `#[serde(rename_all = "lowercase")] pub enum NoiseReduction { Off, Fast, Hq, Minimal }`
  - `#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)] #[serde(deny_unknown_fields)] pub struct CameraSettings { pub edge: Option<EdgeMode>, pub noise_reduction: Option<NoiseReduction>, pub sharpness: Option<u8> }` — every field `#[serde(default, skip_serializing_if = "Option::is_none")]`.
  - `impl CameraSettings { pub const MAX_SHARPNESS: u8 = 6; pub fn is_empty(&self) -> bool }`
  - `Msg::Start { …existing…, #[serde(default, skip_serializing_if = "Option::is_none")] camera: Option<CameraSettings> }`

- [ ] **Step 1: Write failing tests in `proto.rs` `mod tests`**

```rust
#[test]
fn start_without_camera_omits_field() {
    let m = Msg::Start { width: 1280, height: 720, fps: 30, bitrate: 4_000_000, udp_port: 5004, camera: None };
    let body = serde_json::to_string(&m).unwrap();
    assert_eq!(body, r#"{"t":"start","width":1280,"height":720,"fps":30,"bitrate":4000000,"udp_port":5004}"#);
}

#[test]
fn start_camera_wire_format() {
    let cam = CameraSettings { edge: Some(EdgeMode::Hq), noise_reduction: Some(NoiseReduction::Minimal), sharpness: Some(4) };
    let m = Msg::Start { width: 1280, height: 720, fps: 30, bitrate: 4_000_000, udp_port: 5004, camera: Some(cam) };
    let body = serde_json::to_string(&m).unwrap();
    assert!(body.ends_with(r#""camera":{"edge":"hq","noise_reduction":"minimal","sharpness":4}}"#), "{body}");
    let partial = CameraSettings { sharpness: Some(2), ..Default::default() };
    assert_eq!(serde_json::to_string(&partial).unwrap(), r#"{"sharpness":2}"#);
    assert!(CameraSettings::default().is_empty() && !partial.is_empty());
}
```

Also add a `Msg::Start { …, camera: Some(CameraSettings { edge: Some(EdgeMode::Off), noise_reduction: Some(NoiseReduction::Fast), sharpness: Some(0) }) }` entry to `all()` so `roundtrip_all_variants` covers it.

- [ ] **Step 2: Run, expect compile failure** — `cd receiver && cargo test --lib proto` → error: no field `camera` / unknown type `CameraSettings`.

- [ ] **Step 3: Implement the types and field** as in Interfaces; add `camera: None` to every existing `Msg::Start` literal listed under Files (daemon's `start_msg` gets `camera: None` for now; Task 2 wires it).

- [ ] **Step 4: Run** `cd receiver && cargo test` → all pass (including e2e suites).

- [ ] **Step 5: Commit** — `git commit -am "feat(receiver): optional camera settings in start"`

---

### Task 2: `bitrate` and `[camera]` in `config.toml` (Rust)

**Files:**
- Modify: `receiver/src/config.rs` (fields, module doc example, tests)
- Modify: `receiver/src/main.rs` (`daemon_config`, tests)
- Modify: `receiver/src/daemon.rs` (`DaemonConfig.camera`, `start_msg`)
- Modify: `receiver/tests/daemon_e2e.rs` (`cfg()` gets `camera: None`; new test)
- Modify: `README.md:87-95` (config example)

**Interfaces:**
- Consumes: `CameraSettings` from Task 1.
- Produces: `Config { …, pub bitrate: Option<u32>, pub camera: Option<CameraSettings> }`; `DaemonConfig { …, pub camera: Option<CameraSettings> }` (None when absent or `is_empty()`).

- [ ] **Step 1: Failing tests**

In `config.rs`:
```rust
#[test]
fn config_parses_camera_and_bitrate() {
    let p = tmp("cam").join("config.toml");
    std::fs::write(&p, "bitrate = 8000000\n[camera]\nedge = \"hq\"\nnoise_reduction = \"minimal\"\nsharpness = 4\n").unwrap();
    let c = load_config(&p).unwrap();
    assert_eq!(c.bitrate, Some(8_000_000));
    assert_eq!(c.camera, Some(CameraSettings { edge: Some(EdgeMode::Hq), noise_reduction: Some(NoiseReduction::Minimal), sharpness: Some(4) }));
}

#[test]
fn config_camera_typo_is_an_error() {
    for bad in ["[camera]\nnoise_reducton = \"minimal\"\n", "[camera]\nedge = \"high\"\n"] {
        let p = tmp("camtypo").join("config.toml");
        std::fs::write(&p, bad).unwrap();
        assert!(load_config(&p).is_err(), "{bad}");
    }
}
```

In `main.rs` tests:
```rust
#[test]
fn daemon_config_camera_and_bitrate() {
    let file = Config { bitrate: Some(8_000_000), camera: Some(CameraSettings { sharpness: Some(5), ..Default::default() }), ..Default::default() };
    let c = daemon_config(&args(&[]), &file, Path::new("/p.json")).unwrap();
    assert_eq!(c.bitrate, 8_000_000);
    assert_eq!(c.camera.unwrap().sharpness, Some(5));
}

#[test]
fn daemon_config_rejects_bad_camera_values() {
    let sharp = Config { camera: Some(CameraSettings { sharpness: Some(7), ..Default::default() }), ..Default::default() };
    let e = daemon_config(&args(&[]), &sharp, Path::new("/p.json")).unwrap_err();
    assert!(format!("{e:#}").contains("sharpness"), "{e:#}");
    for br in [0, 99_999, 50_000_001] {
        let c = Config { bitrate: Some(br), ..Default::default() };
        assert!(daemon_config(&args(&[]), &c, Path::new("/p.json")).is_err(), "{br}");
    }
}

#[test]
fn config_camera_empty_sends_nothing() {
    let c = Config { camera: Some(CameraSettings::default()), ..Default::default() };
    assert_eq!(daemon_config(&args(&[]), &c, Path::new("/p.json")).unwrap().camera, None);
}
```
Extend `daemon_config_defaults` with `assert_eq!(c.camera, None);`.

In `daemon_e2e.rs` (core-level, next to `usage_triggers_start_and_grace_stop`): `start_carries_camera_settings` — build a core with `DaemonConfig { camera: Some(CameraSettings { edge: Some(EdgeMode::Hq), ..Default::default() }), ..cfg() }`, connect + authenticate as `connected()` does, send `DaemonInput::Usage(1)`, assert `sends(&actions)` contains a `Msg::Start` whose `camera == Some(that settings)`.

- [ ] **Step 2: Run** `cd receiver && cargo test` → new tests fail (missing fields).

- [ ] **Step 3: Implement**
  - `Config`: add `bitrate`, `camera` (serde default). `CameraSettings` already denies unknown fields; `Config` stays lenient at top level.
  - `daemon_config`: `bitrate = config.bitrate.unwrap_or(DEFAULT_BITRATE)`, error `"config bitrate: must be between 100000 and 50000000 bps, got {v}"` outside `100_000..=50_000_000`; sharpness > `CameraSettings::MAX_SHARPNESS` → `"config camera.sharpness: must be 0..=6, got {v}"`; `camera = config.camera.filter(|c| !c.is_empty())`.
  - `DaemonConfig.camera`; `start_msg` sends `camera: self.cfg.camera`.
  - `config.rs` module doc and `README.md` config block: add the TOML from the spec's Design section (bitrate + `[camera]` with the three keys and their allowed values, noting sharpness is Qualcomm-only).

- [ ] **Step 4: Run** `cd receiver && cargo test && cargo clippy --all-targets -- -D warnings` → pass, no warnings.

- [ ] **Step 5: Commit** — `git commit -am "feat(receiver): bitrate and [camera] settings in config.toml"`

---

### Task 3: Phone parses `start.camera` (Kotlin)

**Files:**
- Create: `android/app/src/main/java/io/github/chaingenhash/phonecam/stream/CameraTuning.kt`
- Modify: `android/app/src/main/java/io/github/chaingenhash/phonecam/control/ControlSession.kt` (`StartCamera`, `onStart`)
- Create: `android/app/src/test/java/io/github/chaingenhash/phonecam/stream/CameraTuningTest.kt`
- Modify: `android/app/src/test/java/io/github/chaingenhash/phonecam/control/ControlSessionTest.kt`

**Interfaces:**
- Produces:
  - `data class CameraTuning(val edgeMode: Int = 2, val noiseReductionMode: Int = 3, val sharpness: Int = 4)` (Camera2 ints; use `CaptureRequest.EDGE_MODE_HIGH_QUALITY` etc. constants — they are compile-time ints).
  - `companion object { fun fromJson(o: JSONObject?): CameraTuning }` — lenient: null/absent field → default; unknown string, non-string, or sharpness outside 0..6 → default for that field, `Log.w` once per field. Never throws.
  - `SessionAction.StartCamera(…existing…, val tuning: CameraTuning = CameraTuning())` — keep it the last parameter so existing positional test constructions compile.

- [ ] **Step 1: Failing tests**

`CameraTuningTest`:
```kotlin
@Test fun absentMeansSpikeDefaults() {
    assertEquals(CameraTuning(2, 3, 4), CameraTuning.fromJson(null))
    assertEquals(CameraTuning(2, 3, 4), CameraTuning.fromJson(JSONObject()))
}
@Test fun parsesAllValues() {
    val o = JSONObject("""{"edge":"off","noise_reduction":"hq","sharpness":0}""")
    assertEquals(CameraTuning(0, 2, 0), CameraTuning.fromJson(o))
    assertEquals(1, CameraTuning.fromJson(JSONObject("""{"edge":"fast"}""")).edgeMode)
    assertEquals(3, CameraTuning.fromJson(JSONObject("""{"noise_reduction":"minimal"}""")).noiseReductionMode)
}
@Test fun unknownCameraValuesFallBackToDefaults() {
    val o = JSONObject("""{"edge":"zsl","noise_reduction":7,"sharpness":9,"future_key":true}""")
    assertEquals(CameraTuning(), CameraTuning.fromJson(o))
}
```
(`Log` is stubbed on the JVM: if `Log.w` throws "not mocked", add `unitTests.isReturnDefaultValues = true` to `android/app/build.gradle.kts` `testOptions` or route the warning through an injectable `(String) -> Unit` — check how `ControlSession` logs today and follow that.)

`ControlSessionTest`:
```kotlin
@Test fun startCarriesCameraTuning() {
    val m = JSONObject(startMsg.toString()).put("camera", JSONObject().put("sharpness", 2))
    assertEquals(listOf<SessionAction>(StartCamera(1280, 720, 30, 4_000_000, 5004, peer, CameraTuning(sharpness = 2))), authed().onMessage(m, t0 + 20))
}
@Test fun cameraChangeRestartsStream() {
    // running with defaults (as in startAfterAuthStartsCamera's running state), then same start + camera.edge=fast
    // → one StartCamera with CameraTuning(edgeMode = 1); identical start again → emptyList()
}
```
Write `cameraChangeRestartsStream` with the same `CameraState`/`started` setup the existing "Identical parameters while streaming: no-op" test uses.

- [ ] **Step 2: Run** `cd android && ./gradlew -q testDebugUnitTest` → compile failure (no `CameraTuning`).

- [ ] **Step 3: Implement** `CameraTuning.kt` per Interfaces; in `onStart` pass `tuning = CameraTuning.fromJson(msg.optJSONObject("camera"))`. The existing `camera?.start == req` comparison then includes tuning (data class).

- [ ] **Step 4: Run** `./gradlew -q testDebugUnitTest` → all pass.

- [ ] **Step 5: Commit** — `git commit -am "feat(android): parse camera tuning from start"`

---

### Task 4: Phone applies the tuning to the camera (Kotlin)

**Files:**
- Modify: `android/app/src/main/java/io/github/chaingenhash/phonecam/stream/CameraTuning.kt` (resolver)
- Modify: `android/app/src/main/java/io/github/chaingenhash/phonecam/stream/StreamConfig.kt` (`tuning` field)
- Modify: `android/app/src/main/java/io/github/chaingenhash/phonecam/ReadyService.kt:204-205` (pass `req.tuning`, include it in the log line)
- Modify: `android/app/src/main/java/io/github/chaingenhash/phonecam/stream/CameraStreamer.kt` (`onConfigured` request build)
- Modify: `android/app/src/test/java/io/github/chaingenhash/phonecam/stream/CameraTuningTest.kt`

**Interfaces:**
- Consumes: `CameraTuning` (Task 3).
- Produces:
  - `data class ResolvedTuning(val edgeMode: Int?, val noiseReductionMode: Int?, val sharpness: Int?)` — null = leave the template value.
  - `fun resolveTuning(t: CameraTuning, edgeModes: IntArray?, nrModes: IntArray?, sharpRange: IntArray?): ResolvedTuning` — mode kept only if in the advertised array; sharpness clamped to `[range[0], range[1]]`, null if range is null or not length 2.
  - `StreamConfig(…, val tuning: CameraTuning = CameraTuning())`.

- [ ] **Step 1: Failing tests** in `CameraTuningTest`:
```kotlin
@Test fun supportedValuesPassThrough() {
    assertEquals(ResolvedTuning(2, 3, 4), resolveTuning(CameraTuning(), intArrayOf(1, 2, 0, 3), intArrayOf(0, 1, 2, 3, 4), intArrayOf(0, 6)))
}
@Test fun missingCapabilitiesLeaveTemplate() {
    assertEquals(ResolvedTuning(null, null, null), resolveTuning(CameraTuning(), null, null, null))
    assertEquals(ResolvedTuning(null, 3, null), resolveTuning(CameraTuning(), intArrayOf(0, 1), intArrayOf(3), intArrayOf(0)))
}
@Test fun sharpnessClampedToRange() {
    assertEquals(2, resolveTuning(CameraTuning(sharpness = 4), null, null, intArrayOf(0, 2)).sharpness)
}
```

- [ ] **Step 2: Run** `./gradlew -q testDebugUnitTest` → fails (no `resolveTuning`).

- [ ] **Step 3: Implement**
  - `resolveTuning` per Interfaces.
  - `CameraStreamer`: read `EDGE_AVAILABLE_EDGE_MODES`, `NOISE_REDUCTION_AVAILABLE_NOISE_REDUCTION_MODES`, and `CameraCharacteristics.Key("org.codeaurora.qcamera3.sharpness.range", IntArray::class.java)` (wrap the vendor `get` in try/catch → null) where `openCamera` already reads characteristics. Log one line: requested tuning, resolved tuning, and each skipped field (`"camera: sharpness not supported, using template"`).
  - In the `TEMPLATE_RECORD` builder set non-null resolved fields; vendor request key `CaptureRequest.Key("org.codeaurora.qcamera3.sharpness.strength", Int::class.javaObjectType)` set inside try/catch (failure → log, continue).
  - Capture callback: on the 30th completed result only, log `EDGE_MODE`, `NOISE_REDUCTION_MODE`, sharpness result key (try/catch), `SENSOR_SENSITIVITY`, `SENSOR_EXPOSURE_TIME` (spike pattern, `spike/quality:CameraStreamer.kt applyKnobs`). Then stop logging.
  - `StreamConfig.tuning`; `ReadyService` builds `StreamConfig(…, req.tuning)`.

- [ ] **Step 4: Run** `./gradlew -q testDebugUnitTest assembleDebug` → pass, APK built.

- [ ] **Step 5: Commit** — `git commit -am "feat(android): sharp defaults, camera tuning applied where supported"`

---

### Task 5: Hardware verification, default bitrate, findings

**Files:**
- Create: `docs/findings/2026-11-plan3-quality.md`
- Maybe modify: `receiver/src/main.rs` `DEFAULT_BITRATE` (+ `daemon_config_defaults` test) per step 4
- Modify: `docs/superpowers/specs/2026-11-26-phonecam-plan3-quality-design.md` (only if something changed, "as implemented" note)

Steps need the user (phone install tap, Meet open on screen). Tools: `adb`, `grim -g "<Meet window geometry from hyprctl clients -j>"`, `phonecam status`.

- [ ] **Step 1: Install** — `cd receiver && cargo build --release`; restart the daemon; `adb install -r android/app/build/outputs/apk/debug/app-debug.apk` (user taps); `adb shell am start -n io.github.chaingenhash.phonecam/.MainActivity`. Remove the spike file: `adb shell rm -f /sdcard/Android/data/io.github.chaingenhash.phonecam/files/spike.properties`.
- [ ] **Step 2: Defaults applied** — no config file; Meet on; `adb logcat -d -s phonecam | grep camera:` shows result `edge=2 nr=3 sharp=4`. Grim crop of the self-view next to the spike's `hq_nrmin_sharp4_8M` crop: comparable sharpness (user confirms).
- [ ] **Step 3: Override reaches camera** — `[camera] noise_reduction = "fast"` + daemon restart + stream restart → logcat result `nr=1`, waxy look returns. Remove it after.
- [ ] **Step 4: Bitrate A/B** — phone held still (user), `bitrate = 4000000` vs `8000000`, grim crops of each. Keep `DEFAULT_BITRATE = 4_000_000` unless 8 Mbps is visibly sharper; if changed, update the constant, `daemon_config_defaults`, README, and commit `feat(receiver): default bitrate 8 Mbps`.
- [ ] **Step 5: Latency** — 1-minute Meet call, `phonecam status` latency line sampled ~every 10 s: p50 ≲ 110 ms, p95 ≲ 150 ms. If worse, record it and try `noise_reduction = "fast"` to isolate.
- [ ] **Step 6: Optional 1080p** — `width = 1920`, `height = 1080` (loopback re-opens at 1080p), crop comparison, informational only; restore.
- [ ] **Step 7: Findings + commit** — write `docs/findings/2026-11-plan3-quality.md` (tables: settings applied, A/B verdicts, latency numbers, ISO/exposure seen); `git commit -m "docs: Plan 3 results on hardware"`.
