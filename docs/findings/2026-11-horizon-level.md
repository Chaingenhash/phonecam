# Horizon lock — results on hardware

Date: 2026-11-26. Nothing A059 (Android 17, Qualcomm HAL, sensor_orientation 90)
on WiFi → laptop daemon → `/dev/video10` → Firefox / Google Meet. Capture
1440×1080, output 1280×720.

## Levelling

| Pose | `phonecam status` | Meet self-view |
|---|---|---|
| Landscape on a stand, level | `on (roll -1…-2°, zoom 1.01–1.02x)` | same framing as before |
| Upright (portrait) | `on (roll 89°, zoom 1.34x)` | upright, railing vertical, no black corners |
| Tilted ~33° | `on (roll 33°, zoom 1.40x)` | horizon level, no black corners |
| Back to level | `on (roll -1°, zoom 1.01x)` | full framing again |

The device→camera axis table (SO 90 row) was right on the first try; no sign
fix needed. Zoom at 90° matches the expected 1440/1080 = 1.33.

## Shake smoothing (user judging the Meet self-view while tapping the stand)

| `smooth_s` | Verdict |
|---|---|
| 0 (levelling only) | wobbly |
| 0.25 (plan default) | wobbly, same as 0 |
| 1.0 | **best** |
| 2.0 | worse than 1.0 |

Default changed to **1.0 s**. The correction is capped at 4° (Task 1 ruling),
so intentional moves are not delayed; tilting "works good" (user).
Remaining wobble is likely the phone shifting on the stand (translation),
which a rotation-only correction cannot remove.

## Latency (60 s each, phone still, Meet consuming)

| | p50 | p95 | decode+write | warp |
|---|---|---|---|---|
| Level off (1280×720 capture) | 85 ms | 108 ms | 11.4 ms | — |
| Level on (1440×1080, smooth 1.0) | 100 ms | 138 ms | 21.5 ms | 6.9 ms |

+15 ms p50 (budget +20 ms), +30 ms p95.

## Bitrate

4 vs 6 Mbps at 1440×1080, still scene, 1:1 crops of the Meet self-view: no
visible difference → default stays 4 Mbps.

## Not tested here

Old APK against the new daemon (covered by unit/e2e tests: plain crop,
`no orientation from phone`); the Redmi (not paired during this run).
