# Horizon lock (+ light shake smoothing), processed on the PC

Date: 2026-11-26. Full design.

## Intent

The phone "moves around a bit" (user). The picture in calls must stay level —
the horizon horizontal — whatever the phone's roll, continuously (not 90° snaps),
with a little shake smoothing. Today nothing handles rotation at all: an upright
(portrait) phone gives a sideways picture.

## Decisions made with the user

- **Continuous levelling**, any roll angle; plus **light shake smoothing**.
- **Processed on the PC** (approach A): the phone sends a wider frame plus its
  orientation per frame; the daemon warps and crops. Reasons: Rust, unit-testable,
  tuning without APK installs (MIUI taps), phone app stays simple ("any phone"
  goal), the future Windows receiver reuses it.
- **Dynamic zoom (crop option A):** each frame uses the largest 16:9 crop that
  has no empty corners at the current angle; level = full width, tilted = zoomed
  in. The zoom is smoothed so it does not jitter ("breathes" with motion).

## Goals

1. Horizon level within ±1° in steady state, any roll in −180…180°.
2. Never an empty/black corner in the output.
3. Small shakes (hand bumps, a few degrees, > ~3 Hz) visibly calmer.
4. Added capture→device latency ≤ 20 ms p50 (user accepted ~+15 ms for
   1440×1080 sharpness); no frame buffering for smoothing (causal filters only).
   `capture_width = 1280, capture_height = 960` in config is the documented
   lower-latency fallback.
5. Works with an old phone app (no orientation data): plain centre crop, no
   levelling, no error.

## Non-goals

- Rolling-shutter correction, translation (walking) stabilisation, lens
  distortion correction.
- Doing the warp on the phone (approach B, rejected).
- Changing the output format (stays YUYV at config `width`×`height`, 1280×720).

## Anti-goals

- Black corners, ever. Visible jitter of the zoom or angle when the phone is still.
- Latency creep or a CPU cost that drops frames on the laptop.
- Breaking the existing stream for users who turn the feature off.

## Measured before design (Nothing A059, WiFi, phone propped, no warp yet)

| Capture | p50 | p95 | decode+write |
|---|---|---|---|
| 1280×720 (today) | 86 ms | 112 ms | — |
| 1440×1080 | 96 ms | 131 ms | 16.9 ms |
| 1920×1440 | 104 ms | 153 ms | 20.3 ms |

1440×1080 chosen (user). 1920×1440 ruled out. In the real pipeline only 720p is
written (less write cost), plus the warp.

**Found while measuring:** restarting the daemon with a different size while the
phone's stream survives (orphan grace) leaves the phone streaming the *old* size:
on reconnect the phone announces `started` and the daemon treats it as
streaming without sending `start`. Fix in this work: after authentication, when
the phone reports a surviving stream and a consumer is active, the daemon sends
its current `start` anyway (the phone already ignores an identical `start`).

## Approaches considered

- **A. PC-side (chosen):** wider 4:3 frame + per-frame orientation; daemon warps.
  Cost: more WiFi data; when upright, the level 16:9 crop is ~1080 px wide and
  is upscaled to 1280 (a bit softer). Mitigation later: 1920×1440 capture.
- B. Phone-side GPU warp before encoding: sharpest, no extra data; hard to test,
  every tweak needs an install, per-device GL quirks. Rejected by the user.
- Shake: Android's built-in video stabilisation (EIS) was considered; it buffers
  1–2 frames (30–60 ms). Not used.

## Design

### Phone (Kotlin)

- **Capture size:** when `start` asks for orientation (below), capture 4:3 at
  `capture_width`×`capture_height` from `start` (daemon default 1440×1080) instead
  of the output size. Encoder level must cover it (AVC level 4.0 for 1440×1080@30).
  If the camera does not offer that size for the encoder surface
  (`StreamConfigurationMap.getOutputSizes(MediaCodec::class.java)`), use the
  supported 4:3 size closest to it with height ≥ the output height; if there is
  none, stream the output size without orientation (today's behaviour). The size
  actually used is reported in `started` (*Builder check; implementer's call*).
- **Bitrate:** unchanged — `start.bitrate` from config (4 Mbps default). Hardware
  verification compares 4 vs 6 Mbps at 1440×1080; raise the default only if 6 is
  visibly sharper (*implementer's call*).
- **Orientation sensor:** `TYPE_GAME_ROTATION_VECTOR` (gyro+accel, no
  magnetometer; world Z = up, yaw arbitrary), fastest rate (≥ 100 Hz), registered
  only while streaming. Keep ~1 s of samples.
- **Per-frame orientation:** for each encoded frame, the orientation at the
  frame's capture timestamp (sensor timestamps are `elapsedRealtimeNanos`; convert
  if the frame clock is monotonic — the app already knows which clock frames use,
  see `ClockDomain`), interpolated (slerp) between the two neighbouring samples.
  No sample within 50 ms → no orientation for that frame.
- **Transport:** RTP header extension, RFC 8285 one-byte form (`0xBEDE`), ID 1,
  8 bytes: quaternion `w, x, y, z` as big-endian `i16` = value × 32767, device
  frame as Android defines it. On **every packet** of the frame (robust to loss;
  12 bytes per packet including the extension header). Frames without
  orientation carry no extension.
- **`started` gains** `camera`: `{ "hfov_deg": f32, "sensor_orientation": 0|90|180|270, "facing": "back", "capture_width": u32, "capture_height": u32, "orientation": bool }`
  — horizontal field of view of the *capture* (from `LENS_FOCAL_LENGTH`,
  `SENSOR_INFO_PHYSICAL_SIZE`, active array and the 4:3 crop), and
  `SENSOR_ORIENTATION`, so the PC can map device axes to image axes.
- Old daemon: does not ask → phone behaves as today (no extension, same size).

### Wire / protocol

- `start` gains optional `orientation: bool` and `capture_width`, `capture_height`
  (omitted = today's behaviour; old phones ignore them and send the output size,
  which the daemon detects from the decoded frame size and handles by plain
  scale/crop).
- `started` gains optional `camera` (above); absent → no levelling.

### PC daemon (Rust)

- **RTP:** parse the one-byte header extension, ID 1, into an optional
  `Orientation` (unit quaternion) per access unit (first packet that carries it).
- **Decode** at capture size (I420), then a new **warp stage** writes the YUYV
  output (replacing the plain `i420_to_yuyv` call when levelling is active).
- **Geometry** (pure, unit-tested):
  - Camera intrinsics K from `hfov_deg` and capture size; device→camera axis map
    from `sensor_orientation` (back camera).
  - Actual camera rotation R_a from the quaternion.
  - **Smoothed rotation R_s:** causal low-pass on the orientation (slerp toward
    the new sample with factor from `smooth_s`, default 0.25 s (changed to 1.0 after hardware A/B, see findings).
  - **Target rotation R_t:** R_s with its roll about the optical axis replaced so
    world-up projects to image-up (horizon level). When the optical axis is within
    15° of vertical (phone flat), roll is undefined → keep the last target roll.
  - Output→source mapping: homography H = K · R_a⁻¹ · R_t · K⁻¹ (rotation-only
    camera model), composed with the output crop/scale.
- **Dynamic zoom:** per frame, the largest centred 16:9 rectangle whose four
  corners, mapped through H, fall inside the source frame (binary search on the
  scale). Smoothed asymmetrically: zooming **in** applies immediately (never a
  black corner), zooming **out** eases over ~0.5 s. Hard clamp: if any mapped
  corner is outside, zoom in until it is not.
- **Warp:** per output pixel inverse-map through H, bilinear sample Y, bilinear
  (or nearest) sample U/V at half resolution, write YUYV directly. Parallel over
  rows. Budget ≤ 8 ms per 1280×720 frame on this laptop; if over, map 8×8 blocks
  exactly and interpolate inside blocks.
- **No orientation:** a frame without the extension reuses the last orientation
  for up to 500 ms (a lost packet or a short sensor gap must not flash an
  unlevelled frame); after that, or when the phone never sends orientation (old
  app, no sensor, `started.camera.orientation = false`), centre crop to 16:9 and
  scale, with the zoom smoothing reset (*implementer's call*).
- **Config:** `[level]` section: `enabled = true` (default), `smooth_s = 0.25` (changed to 1.0 after hardware A/B, see findings)
  (0 = no shake smoothing, levelling only), `capture_width = 1440`,
  `capture_height = 1080`. `enabled = false` → today's pipeline exactly (phone asked
  for output size, no orientation).
- **Status:** `phonecam status` shows `level: on (roll 12°, zoom 1.18x)` /
  `off` / `no orientation from phone`.

## Hardware verification

1. Phone on a stand, level → picture identical framing to today (zoom 1.0).
2. Roll the phone slowly 0 → 90 → 180°: horizon stays level, zoom grows and
   shrinks, never a black corner (grim screenshots in Meet).
3. Tap/bump the stand: visible shake reduced vs `smooth_s = 0`.
4. Latency over a 1-min call: p50 increase ≤ 20 ms (goal 4); warp time logged per frame.
5. `enabled = false` → identical to before. Old APK (no extension) → plain crop.

## Left to the builder

Struct/module names, quaternion/matrix code (hand-written or a small crate such
as `glam`; justify any new dependency), parallelism mechanism, exact smoothing
filter form, how warp timing is measured and reported, test vectors for the
geometry.
