# Horizon Lock Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The PC keeps the picture level (and lightly smoothed) from the phone's per-frame orientation, cropping a 1440×1080 capture to 1280×720 with dynamic zoom and no black corners.

**Architecture:** The phone captures 4:3, tags every RTP packet with its orientation quaternion (RFC 8285 header extension) and reports camera geometry in `started`. The daemon parses the extension into the access unit, decodes to I420, computes a rotation-only homography (pure `level` module) and warps straight into the YUYV output (`warp` module). Config `[level]` turns it on/off.

**Tech Stack:** Rust (receiver, openh264, std threads), Kotlin (Camera2, SensorManager, MediaCodec), JUnit 4, cargo test. No new crates unless a ruling justifies one.

**Spec:** `docs/superpowers/specs/2026-11-26-phonecam-horizon-level-design.md`

## Global Constraints

- Defaults: `[level] enabled = true`, `smooth_s = 0.25`, `capture_width = 1440`, `capture_height = 1080`; output stays config `width`×`height` (1280×720).
- Latency: capture→device p50 increase ≤ 20 ms vs 1280×720 on the same phone; warp ≤ 8 ms per 1280×720 frame (release build, this laptop).
- RTP header extension: one-byte form, profile `0xBEDE`, element ID 1, 8 bytes: `w, x, y, z` big-endian `i16` = round(value × 32767). On every packet of a frame that has orientation.
- Orientation sensor: `Sensor.TYPE_GAME_ROTATION_VECTOR`, `SENSOR_DELAY_FASTEST`, registered only while streaming; per-frame sample = slerp at the frame timestamp; no sample within 50 ms → no extension.
- Hold the last orientation ≤ 500 ms on frames without it; after that, centre crop 16:9 + scale, zoom state reset.
- Phone flat: optical axis within 15° of vertical → keep the last target roll.
- Zoom: zoom-in immediate, zoom-out eased with time constant 0.5 s; never a mapped corner outside the source.
- `enabled = false` → `start` without `orientation`/`capture_*`, today's pipeline byte-for-byte.
- Status line format: `level:    on (roll 12°, zoom 1.18x)` / `level:    off` / `level:    no orientation from phone`.
- Device→camera axes for the back camera by `sensor_orientation` (image x right, image y down, z forward):

  | SO | x_img | y_img | z |
  |---|---|---|---|
  | 0 | x_d | −y_d | −z_d |
  | 90 | −y_d | −x_d | −z_d |
  | 180 | −x_d | y_d | −z_d |
  | 270 | y_d | x_d | −z_d |

  (Android device frame: x right, y up, z out of the screen. Task 8 checks the signs on hardware; a wrong row is fixed there by ruling.)
- Commit style as `git log` (Conventional Commits, scopes `receiver`/`android`/`docs`).

## Review Focus

1. **Phone upright (roll ±90°) and upside down (180°)** — output upright, zoom at its largest but no black corners. → Task 1 tests `roll_90_levels_portrait`, `zoom_corners_inside_at_any_angle`.
2. **Packet loss drops the extension on some packets of a frame** — the AU still gets the orientation from any packet that has it. → Task 3 test `orientation_from_any_packet_of_the_au`.
3. **Old phone app (no extension, 1280×720 frames) with `enabled = true`** — plain output, status says no orientation, no errors. → Task 5 test `no_orientation_falls_back_to_centre_crop`.
4. **Daemon restarted with new settings while the phone stream survives** — new `start` goes out, new size arrives. → Task 4 test `surviving_stream_gets_current_start`.
5. **Sensor timestamps on a different clock from frame timestamps** (monotonic frames, realtime sensor events) — samples still matched. → Task 6 test `sampleAtConvertsClocks`.

---

### Task 1: Level geometry (Rust, pure)

**Files:** Create `receiver/src/level.rs` (+ `pub mod level;` in `lib.rs`). Tests in the module.

**Interfaces — Produces:**
- `#[derive(Clone, Copy, Debug, PartialEq)] pub struct Quat { pub w: f32, pub x: f32, pub y: f32, pub z: f32 }` with `fn from_i16(q: [i16; 4]) -> Quat` (normalised), `fn slerp(self, other: Quat, t: f32) -> Quat`, `fn to_mat3(self) -> [[f32; 3]; 3]` (device→world).
- `pub struct CameraModel { pub width: usize, pub height: usize, pub hfov_deg: f32, pub sensor_orientation: u16 }` with `fn focal_px(&self) -> f32` (`(width/2)/tan(hfov/2)`).
- `pub struct Leveler` — `fn new(cam: CameraModel, out_w: usize, out_h: usize, smooth_s: f32) -> Self`; `fn update(&mut self, q: Quat, dt_s: f32) -> LevelView`; `fn reset(&mut self)`.
- `#[derive(Clone, Copy, Debug)] pub struct LevelView { pub h: [[f32; 3]; 3] /* output pixel → source pixel */, pub roll_deg: f32, pub zoom: f32 }`.
- `pub fn centre_crop_view(src_w: usize, src_h: usize, out_w: usize, out_h: usize) -> LevelView` (largest centred out-aspect crop, scaled).

Algorithm (not determined by the signatures):
1. R_a (device→world) from q; camera axes via the Global Constraints table → R_a,cam (camera→world).
2. Smoothed R_s: slerp(previous R_s quaternion → q, α = 1 − exp(−dt/smooth_s)); `smooth_s = 0` → R_s = q.
3. Up in camera frame from R_s: u = R_s,camᵀ·(0,0,1). If |u_z| > cos 15° → roll = last roll; else roll φ = atan2(u_x, −u_y). Target R_t = R_s,cam · Rz(φ) (rotate about the optical axis so world-up maps to image-up).
4. Correction (camera frame) C = R_a,camᵀ · R_t. Source pixel for output ray: p_src ~ K · C · K_out⁻¹ · p_out, where K_out = K with focal scaled by `zoom` and principal point at the output centre.
5. Zoom: smallest `zoom ≥ zoom_min` such that the 4 output corners map inside the source (binary search, 20 iterations); `zoom_min` = the 16:9 centre-crop zoom at 0°. Smoothing: if needed > current → current = needed; else current += (needed − current)·(1 − exp(−dt/0.5)), then re-check corners and bump up if outside.

- [ ] **Step 1: Failing tests** (synthetic camera 1440×1080, hfov 70°, SO 90, output 1280×720, smooth 0):
  - `level_phone_landscape_is_identity_like` — device held in landscape so that world-up maps to image −y (with SO 90: device −x up) → `roll_deg.abs() < 0.5`, `zoom` == centre-crop zoom ±1%.
  - `roll_90_levels_portrait` — natural portrait (device y up) → |roll| ≈ 90° ±0.5, and mapping the output centre column's top→bottom points goes along the source x axis.
  - `zoom_corners_inside_at_any_angle` — for roll every 5° in 0..360: all 4 output corners map inside `[0,w)×[0,h)`.
  - `flat_phone_keeps_last_roll` — tilt to 30°, then lay flat (optical axis vertical) → roll stays 30°.
  - `smoothing_lags_then_converges` — `smooth_s = 0.25`: step of 10° roll; after 1 frame (dt 1/30) |roll| < 10°, after 2 s within 0.2° of 10°.
  - `zoom_in_immediate_out_eased` — 0° → 45° jump: zoom at once ≥ needed; back to 0°: next frame still > zoom_min, after 3 s ≈ zoom_min.
  - `centre_crop_view_maps_corners` — 1440×1080 → 1280×720: output (0,0) maps to (0, 135), (1279,719) to ≈ (1439, 944).
- [ ] **Step 2: Run** `cd receiver && cargo test level::` → compile errors.
- [ ] **Step 3: Implement** per Interfaces/algorithm (hand-written 3×3 math; no new crate).
- [ ] **Step 4: Run** `cargo test level:: && cargo clippy --all-targets -- -D warnings` → pass.
- [ ] **Step 5: Commit** — `feat(receiver): horizon-level geometry`

---

### Task 2: Warp I420 → YUYV through a homography (Rust)

**Files:** Create `receiver/src/warp.rs` (+ `pub mod warp;`). Tests in the module; timing test in `receiver/tests/warp_timing.rs` (`#[ignore]`).

**Interfaces:** Consumes `LevelView` (Task 1), `I420` (`yuv.rs`). Produces `pub fn warp_to_yuyv(src: &I420, view: &LevelView, out_w: usize, out_h: usize, out: &mut [u8])` — bilinear Y, bilinear U/V at half resolution, samples clamped to the source edge; rows split over `std::thread::available_parallelism()` scoped threads.

- [ ] **Step 1: Failing tests**
  - `identity_view_equals_i420_to_yuyv` — same-size source, identity `h` → output byte-equal to `i420_to_yuyv`.
  - `centre_crop_view_crops` — a source with a distinct colour band in the top 135 rows → that colour absent from the output.
  - `rotation_180_flips` — `h` for 180° about the centre on a gradient source → output pixel (0,0) equals source (w−1,h−1) ±1.
  - `never_reads_outside` — random views from `Leveler` at many angles on a 1440×1080 source → no panic.
  - `warp_1280x720_under_8ms` (`#[ignore]`, release) — 30 warps of a 1440×1080 frame at roll 30°: median < 8 ms; prints the median.
- [ ] **Step 2: Run** `cargo test warp` → compile errors.
- [ ] **Step 3: Implement.** If the ignored timing test exceeds 8 ms in `cargo test --release --test warp_timing -- --ignored`, switch to exact mapping every 8×8 block with bilinear interpolation of source coordinates inside the block (ledger a ruling).
- [ ] **Step 4: Run** `cargo test warp && cargo test --release --test warp_timing -- --ignored --nocapture` → pass, median printed < 8 ms.
- [ ] **Step 5: Commit** — `feat(receiver): warp decoded frames to the levelled output`

---

### Task 3: Orientation RTP header extension (Rust)

**Files:** Modify `receiver/src/rtp.rs` (`RtpPacket.orientation: Option<[i16; 4]>`), `receiver/src/depacketize.rs` (`AccessUnit.orientation: Option<[i16; 4]>`).

- [ ] **Step 1: Failing tests**
  - `rtp.rs`: `parses_orientation_extension` — header with X bit, `BE DE 00 03`, element `0x17` (ID 1, len 8) + 8 bytes + 3 bytes padding → `orientation == Some([…])`, payload unchanged; `ignores_other_extension_ids` (ID 2) → `None`; `two_byte_profile_ignored` (`0x1000`) → `None`.
  - `depacketize.rs`: `orientation_from_any_packet_of_the_au` — FU-A AU of 3 packets, only the 2nd carries the extension → AU `orientation == Some`; none carry it → `None`.
- [ ] **Step 2: Run** `cargo test rtp depacketize` → fail.
- [ ] **Step 3: Implement** (parse one-byte elements: ID 0 = padding byte, ID 15 = stop; take ID 1 with length 8). Existing `skips_csrc_and_extension` must still pass.
- [ ] **Step 4: Run** `cargo test` → pass.
- [ ] **Step 5: Commit** — `feat(receiver): read per-frame orientation from RTP`

---

### Task 4: Protocol, config, status, stale-stream fix (Rust)

**Files:** `receiver/src/control/proto.rs`, `control/client.rs`, `config.rs`, `main.rs`, `daemon.rs`, `status.rs`, `cli.rs`, `README.md`; tests in `tests/daemon_e2e.rs`, `tests/status_socket.rs`, module tests.

**Interfaces — Produces:**
- `Msg::Start` gains `#[serde(default, skip_serializing_if = …)] orientation: Option<bool>, capture_width: Option<u32>, capture_height: Option<u32>`.
- `Msg::Started` gains `#[serde(default, skip_serializing_if = "Option::is_none")] camera: Option<CameraInfo>`; `#[derive(…, Serialize, Deserialize)] pub struct CameraInfo { pub hfov_deg: f32, pub sensor_orientation: u16, pub capture_width: u32, pub capture_height: u32, pub orientation: bool }` (unknown fields allowed — wire type, newer phones may add some). `SessionEvent::Started` carries `camera: Option<CameraInfo>`.
- `Config.level: Option<LevelConfig>`; `#[serde(deny_unknown_fields)] pub struct LevelConfig { enabled: Option<bool>, smooth_s: Option<f32>, capture_width: Option<u32>, capture_height: Option<u32> }`; `DaemonConfig.level: LevelSettings { enabled: bool, smooth_s: f32, capture_width: u32, capture_height: u32 }` with the Global defaults; validation: `smooth_s` in 0..=5, capture sizes even, ≥ output size, ≤ 4096.
- `Action::Level(Option<CameraInfo>)` on `Started` (None when absent or `enabled = false`); shell forwards as `VideoCtl::Level(…)`.
- `StatusSnapshot.level: Option<LevelStatus>` (`#[serde(default)]`), `LevelStatus { state: String /* "on" | "off" | "no_orientation" */, roll_deg: f32, zoom: f32 }`; filled from the video thread's stats (Task 5).

- [ ] **Step 1: Failing tests**
  - proto: `start_level_fields_roundtrip`, `start_without_level_fields_unchanged` (byte-identical JSON to today when `None`), `started_camera_roundtrip`, `started_camera_tolerates_unknown_fields`.
  - config/main: `config_level_defaults`, `config_level_overrides`, `config_level_rejects_bad_values` (`smooth_s = -1`, capture 1281, capture smaller than output).
  - daemon_e2e: `start_asks_for_orientation_when_enabled` (Start carries `orientation: Some(true)`, 1440, 1080); `start_plain_when_level_disabled` (all three `None`); `started_camera_emits_level_action`; `surviving_stream_gets_current_start` — authenticated, consumer active, phone announces `Started` on (re)connect before any Start was sent this session → the core sends `start_msg()` anyway.
  - status_socket: `status_shows_level_line` for the three states, exact Global format.
- [ ] **Step 2: Run** `cd receiver && cargo test` → compile errors.
- [ ] **Step 3: Implement.** Stale-stream fix: track `start_sent_this_session`; on `Started` without it while a consumer is active, push `Send(start_msg())` (the phone no-ops an identical start). README `[level]` block with the fallback note (`capture_width = 1280`, `capture_height = 960` = lower latency).
- [ ] **Step 4: Run** `cargo test && cargo clippy --all-targets -- -D warnings` → pass.
- [ ] **Step 5: Commit** — `feat(receiver): level settings, camera info and orientation request on the wire`

---

### Task 5: Levelled pipeline (Rust)

**Files:** `receiver/src/decode.rs` (`fn decode_frame<R>(&mut self, au: &AccessUnit, f: impl FnOnce(&I420) -> R) -> anyhow::Result<Option<R>>`; `decode_into` becomes a wrapper), `receiver/src/pipeline.rs`, `receiver/src/daemon.rs` (video thread handles `VideoCtl::Level`, reports level stats), `receiver/tests/pipeline_e2e.rs`.

**Interfaces:** Consumes Tasks 1–4. `Pipeline::set_level(&mut self, cam: Option<CameraInfo>, smooth_s: f32)`; `PipelineStats` gains `level_state`, `roll_deg`, `zoom`, `mean_warp_ms`.

Behaviour: with a `CameraInfo` whose `orientation` is true, decode at the decoded picture's own size; AU with orientation → `Leveler::update(q, dt from RTP timestamps)` → `warp_to_yuyv`; without → reuse the last `LevelView` if the last orientation is ≤ 500 ms old (RTP time), else `centre_crop_view` + `Leveler::reset`. No `CameraInfo` but decoded size ≠ output size → `centre_crop_view` (old phone or level off with a mismatched phone). Same size and no camera → today's `i420_to_yuyv` path.

- [ ] **Step 1: Failing tests** (`pipeline_e2e.rs`, using `testutil::encode_test_frames` at 1440×1080 and an RTP helper that adds the extension):
  - `levelled_frames_written_at_output_size` — frames with orientation → sink receives 1280×720 frames; `stats().level_state == "on"`.
  - `no_orientation_falls_back_to_centre_crop` — 1280×720 frames, `enabled = true`, no camera info → frames written, `level_state == "no_orientation"`, no decode errors.
  - `short_gap_reuses_last_view` — orientation, one AU without, orientation → `level_state` stays "on" and `zoom` unchanged across the gap.
  - `long_gap_resets_after_500ms` — gap of 600 ms RTP time → `level_state == "no_orientation"` for that frame.
- [ ] **Step 2: Run** `cargo test --test pipeline_e2e` → fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test && cargo clippy --all-targets -- -D warnings` → pass.
- [ ] **Step 5: Commit** — `feat(receiver): level and crop the stream on the PC`

---

### Task 6: Phone — orientation samples, packet extension, protocol (Kotlin, pure parts)

**Files:** Create `android/.../stream/OrientationBuffer.kt`; modify `rtp/RtpPacketizer.kt`, `control/ControlSession.kt` (parse `start.orientation`/`capture_*`; `started.camera`), `stream/StreamConfig.kt`; tests `stream/OrientationBufferTest.kt`, `rtp/RtpPacketizerTest.kt`, `control/ControlSessionTest.kt`.

**Interfaces — Produces:**
- `class OrientationBuffer(capacity: Int = 400) { fun add(tsNs: Long, w: Float, x: Float, y: Float, z: Float); fun sampleAt(tsNs: Long): ShortArray? }` — slerp between neighbours, null if nearest sample > 50 ms away; returns `[w,x,y,z]` × 32767 rounded.
- `fun frameTsToSensorNs(framePtsUs: Long, frameRealtime: Boolean, monoNowNs: Long, realtimeNowNs: Long): Long` (sensor events are `elapsedRealtimeNanos`).
- `RtpPacketizer.packetize(au, ts90k, orientation: ShortArray? = null)` — adds the extension (X bit, `BEDE 0003`, `0x17`, 8 bytes, 3 zero bytes) to every packet when non-null; `maxPayload` reduced by 12 bytes when present.
- `SessionAction.StartCamera` gains `orientation: Boolean = false, captureWidth: Int? = null, captureHeight: Int? = null`; `StreamConfig` gains the same.
- `data class CameraInfo(val hfovDeg: Float, val sensorOrientation: Int, val captureWidth: Int, val captureHeight: Int, val orientation: Boolean)`; `ControlSession.onCameraStarted(ssrc, clock, camera: CameraInfo? = null)` adds `camera` to `started`.
- `fun hfovDeg(focalMm: Float, sensorWidthMm: Float, activeW: Int, activeH: Int, captureW: Int, captureH: Int): Float` — accounts for the 4:3 crop of the active array.
- `fun pickCaptureSize(supported: List<Pair<Int,Int>>, want: Pair<Int,Int>, minHeight: Int): Pair<Int,Int>?` — exact match, else closest 4:3 (by pixel count) with height ≥ minHeight, else null.

- [ ] **Step 1: Failing tests**
  - `interpolatesBetweenSamples`, `nullWhenNoSampleWithin50ms`, `sampleAtConvertsClocks`.
  - `extensionOnEveryPacket` (3-packet FU-A AU: every packet has X bit and the 12 extension bytes, payload still reassembles), `noExtensionWithoutOrientation` (byte-identical to today).
  - `startParsesLevelFields`, `startWithoutLevelFieldsIsUnchanged`, `startedCarriesCameraInfo`.
  - `hfovForFullWidth4by3` (focal 5.0 mm, sensor 6.4 mm, active 4000×3000, capture 1440×1080 → 2·atan(3.2/5.0) ≈ 65.2°), `pickCaptureSizeExactOrNearest4by3OrNull`.
- [ ] **Step 2: Run** `cd android && ./gradlew -q testDebugUnitTest` → compile errors.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** → pass.
- [ ] **Step 5: Commit** — `feat(android): orientation samples, RTP extension and level fields`

---

### Task 7: Phone — wiring (Kotlin)

**Files:** `stream/CameraStreamer.kt`, `stream/H264Encoder.kt` (level 4.0 for > 1280×720 already; 1440×1080 fits), `ReadyService.kt`.

- [ ] **Step 1:** When `StreamConfig.orientation`: pick capture size (`pickCaptureSize` over `getOutputSizes(MediaCodec::class.java)`, want `capture_*`, minHeight = output height); null → stream output size, `orientation = false`. Register `TYPE_GAME_ROTATION_VECTOR` at `SENSOR_DELAY_FASTEST` on a sensor thread into `OrientationBuffer`; unregister in `stop()`. Each AU: `sampleAt(frameTsToSensorNs(...))` → `packetize(..., orientation)`. `onCapturing` passes `CameraInfo` (hfov from characteristics) to `ControlSession.onCameraStarted`.
- [ ] **Step 2: Run** `./gradlew -q testDebugUnitTest assembleDebug` → pass, APK built.
- [ ] **Step 3: Commit** — `feat(android): stream 4:3 with orientation when the PC asks`

---

### Task 8: Hardware verification, findings

Needs the user (install tap, moving the phone, Meet). Phone: the paired Nothing A059 (and the Redmi if re-paired).

- [ ] **Step 1:** Release build, restart daemon (no config → level on), install APK, open app.
- [ ] **Step 2:** Phone level on a stand → `phonecam status` `level: on (roll ~0°, zoom ~1.00x)`; Meet self-view framing like before. If roll reads ~±90°/180° here, the axis table row is wrong → fix by ruling + test vector update.
- [ ] **Step 3:** Rotate slowly to portrait and back; grim screenshots at 0/30/60/90°: horizon level, no black corners.
- [ ] **Step 4:** Tap the stand with `smooth_s = 0.25` vs `0` → visibly calmer.
- [ ] **Step 5:** Latency: 1-min samples, level on vs `enabled = false`: p50 increase ≤ 20 ms; log `mean_warp_ms`.
- [ ] **Step 6:** 4 vs 6 Mbps still-scene A/B at 1440×1080; change the default only if 6 is visibly sharper.
- [ ] **Step 7:** `docs/findings/2026-11-horizon-level.md` with tables; commit `docs: horizon lock results on hardware`.
