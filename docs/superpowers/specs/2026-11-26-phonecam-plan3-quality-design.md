# Plan 3 — image quality (camera tuning from the PC)

Date: 2026-11-26. Short design (small change). Builds on Plan 2's control channel.

## Intent

The user finds latency good enough (p50 107 ms) and wants a **sharper picture**:
the Meet self-view looked soft and waxy next to a photo from the same back
camera. Plan 3 makes the fix found in the spike permanent and tunable from the PC
without reinstalling the APK (each install needs a tap on the phone under MIUI).

## What the spike found (branch `spike/quality`, throwaway)

- Indoors the sensor runs at **ISO 1200–3200, 1/30–1/40 s**. `TEMPLATE_RECORD`
  defaults to `EDGE_MODE=FAST`, `NOISE_REDUCTION_MODE=FAST` and the Qualcomm
  vendor tag `org.codeaurora.qcamera3.sharpness.strength=1` (range 0–6). FAST
  noise reduction smears high-ISO noise into the waxy look.
- `edge=HIGH_QUALITY`, `nr=MINIMAL`, `sharpness=4` (+ 8 Mbps) → stubble, hair,
  wood grain visible; user: "the image is very good now". NR fully off was
  noisier with no extra detail; sharpness alone helped edges but not skin.
- Not isolated: 4 vs 8 Mbps, 1080p.

## Goals

- Phone defaults become the spike's winning set, so the picture is good even
  with no PC config.
- PC config can override each setting; the values travel in `start`.
- Settings the phone's camera does not support are skipped, not fatal (keeps
  the "any phone" APK goal open).

## Non-goals / anti-goals

- No live `phonecam set` during a stream (approach C, later if wanted).
- No exposure/white-balance/focus control, no adaptive bitrate (later plans).
- Anti-goal: any latency regression. HIGH_QUALITY edge/NR run in the ISP; the
  plan must re-measure capture→device latency (p50 must stay ≲110 ms).
- Anti-goal: a phone that refuses to stream because a setting is unsupported.

## Approaches (user picked B)

- A. Hard-code new defaults in the app — smallest, but every tweak needs a
  reinstall + tap, and the vendor tag breaks portability unless guarded.
- **B. New defaults on the phone + optional overrides from `config.toml`, sent in
  `start`; phone applies only what the camera advertises.** Picked: locks in the
  result, no reinstall for tuning, matches the original spec ("camera tuning via
  config on the PC side").
- C. B plus live `phonecam set camera.x=y` via a new `set_camera` message — more
  protocol and daemon work; only worth it for ongoing fiddling.

## Design

**Config (PC), all optional:**

```toml
bitrate = 8000000            # bps, sent as start.bitrate
[camera]
edge = "hq"                  # off | fast | hq
noise_reduction = "minimal"  # off | fast | hq | minimal
sharpness = 4                # 0..6 (Qualcomm vendor tag; ignored elsewhere)
```

Invalid values fail daemon start with a clear message (as `width`/`height` do).

**Protocol:** `start` gains an optional `camera` object with the same three
fields, each optional; omitted field = phone default. Strings for the modes.
Backward compatible both ways: an old phone ignores the unknown field (Kotlin
`JSONObject`); a new phone with an old daemon gets no `camera` → defaults.
The camera settings are part of the "same parameters → no-op" comparison in
`ControlSession.onStart`.

**Phone:**
- Defaults: edge `hq`, noise_reduction `minimal`, sharpness `4`.
- Before building the repeating request, check support: edge/NR value in
  `EDGE_AVAILABLE_EDGE_MODES` / `NOISE_REDUCTION_AVAILABLE_NOISE_REDUCTION_MODES`;
  sharpness only if the camera exposes `org.codeaurora.qcamera3.sharpness.range`,
  clamped to that range. Unsupported → keep the template value, log once.
- Log the applied values from the first capture result (as the spike did), so
  a silently ignored setting is visible in `logcat`.

**Default bitrate:** decided at hardware verification — compare 4 vs 8 Mbps
with the phone held still (Meet self-view + grim crops, as in the spike). Keep
4 Mbps unless 8 is visibly sharper (less WiFi load = fewer freezes).

## Hardware verification

1. Default config: self-view as sharp as the spike's best (grim crops vs
   `spike/quality` screenshots).
2. 4 vs 8 Mbps still-phone A/B → pick default bitrate.
3. Optional: 1080p (`width=1920 height=1080`) A/B, informational only.
4. Latency p50/p95 over a 1-min Meet call: no regression vs 107/120 ms.
5. Override path: `noise_reduction = "fast"` in config → waxy look returns
   (proves the PC value reaches the camera).

## Left to the builder

- Rust/Kotlin type names, where the config section is parsed, how capability
  checks are structured and tested (pure function over advertised modes, like
  `hasFixedFpsRange`).
- Whether `phonecam status` shows the camera settings (nice, not required).
- Delete nothing from `spike/quality`; it is not merged.
