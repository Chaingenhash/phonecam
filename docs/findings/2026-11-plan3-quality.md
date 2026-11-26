# Plan 3 results — camera quality settings

Date: 2026-11-26. Redmi Note 11 (back main camera, Qualcomm HAL) over 5 GHz WiFi
→ laptop → `phonecam daemon` → `/dev/video10` → Firefox 152 (Meet self-view).

## Why

The Meet self-view looked soft and waxy next to a photo from the same back camera.
Spike (`spike/quality`, not merged) showed the cause: indoors the sensor runs at
ISO 1200–3200, and `TEMPLATE_RECORD`'s defaults (`EDGE_MODE=FAST`,
`NOISE_REDUCTION_MODE=FAST`, vendor sharpness 1 of 6) smear that noise.
High-quality edges + minimal noise reduction + sharpness 4 fixed it ("the image
is very good now").

## Verified on hardware (as built)

| Check | Result |
|---|---|
| Defaults, no config | logcat `camera: applied edge=2 nr=3 sharpness=4` |
| Override from `config.toml` (`[camera] noise_reduction = "fast"`) | logcat `nr=1` — PC value reaches the camera |
| Bitrate 4 vs 8 Mbps, phone propped, static scene | no visible difference at 1:1 crop; 8 Mbps slightly softer only from AF re-settling after restart → **default stays 4 Mbps** |
| 1080p | not tested (informational only; skipped) |

## Latency (capture → `/dev/video10`, `phonecam status`, 10 s windows)

| Setting | p50 | p95 | max |
|---|---|---|---|
| defaults 4 Mbps | 94–97 ms | 99–104 ms | 114–120 ms |
| defaults 8 Mbps | 99 ms | 106 ms | 125–128 ms |
| noise_reduction fast | 95 ms | 102 ms | 112 ms |

Plan 2 measured p50 107 / p95 120 ms. No regression from HQ edge / minimal NR. The
room was brighter this time (ISO 395–865 vs 1200–3200), so part of the
improvement is lighting, not code.

## Notes

- Exposure is 1/40 s (25 ms) at 30 fps; ISO swings with room light. Low light is
  still the main quality limit; minimal NR keeps grain rather than smear.
- Sharpness uses Qualcomm vendor tag `org.codeaurora.qcamera3.sharpness.strength`
  (range from `…sharpness.range`); other HALs skip it with a log line.
