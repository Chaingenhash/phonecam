# Plan 1 findings — PipeWire usage events and latency

Date: 2026-11-26. Setup: Redmi Note 11 (Android 13, OMX.qcom.video.encoder.avc) over
5 GHz WiFi (RSSI −72 dBm at test spot) → laptop also on WiFi (same AP) →
`phonecam-receiver --watch-usage` → `/dev/video10` (v4l2loopback 0.15.4,
`exclusive_caps=1`, YUYV 1280×720) → Firefox 152 (`firefox-bin`, native).
Stream: 1280×720 @ 30 fps, 4 Mbps, Constrained Baseline, IDR every 1 s.

## Consumers

| Consumer | Result |
|---|---|
| Google Meet in Firefox | "Phone Camera" listed and live; user: "working good" |
| Microsoft Teams (web) in Firefox | listed and live; self-view mirrored by Teams (normal) |

## Client-usage events (on-demand streaming signal for Plan 2)

- v4l2loopback's `V4L2_EVENT_PRI_CLIENT_USAGE` (0x10E00001) reports whether a
  consumer holds the capture token (is streaming) — not mere opens.
  `v4l2-ctl --all` (open/query, no streaming) produces no event.
- Meet: `count=1` when Meet took the camera (00:19:16), `count=0` the moment
  the user left (00:22:16).
- **No spurious events for 19 minutes** with Firefox/WirePlumber running and no
  call using the camera. WirePlumber's device monitoring does not take the
  capture token. **No PipeWire workaround needed**; `media.webrtc.camera.allow-pipewire`
  left at default.
- Teams flaps while joining (preview → call): 1/0/1/0/1/0/1 within ~23 s.
  ⇒ Plan 2 must keep the spec's ~10 s grace period before sending `stop`, and
  should start immediately on `count=1`.
- No initial event on subscribe (flags=0, no `V4L2_EVENT_SUB_FL_SEND_INITIAL`).
  Plan 2 should set that flag so the daemon learns the current state at startup.

## Stream health (WiFi)

| Window | Packets | Lost | Frames written | Frames dropped | Decode errors | Decode+write |
|---|---|---|---|---|---|---|
| first 3 min (Meet) | 88,882 | 4 | 6,127 | 75 | 0 | 4.1 ms |
| full 25 min | 632,422 | 6 | 44,710 | 91 | 0 | 3.3 ms |

- 30 of the dropped frames are the startup wait for the first SPS-led IDR (≤1 s).
- Remaining ~60 dropped frames over 25 min = a handful of loss events, each
  recovered at the next IDR (≤1 s, frozen last frame — no placeholder flash).
- Decode+write is 3–6 ms at 720p even though OpenH264 was built without `nasm`;
  no need for VAAPI or nasm at 720p.

## Latency (glass-to-glass, inside Teams self-view — informational)

Phone filmed a `Date.now()` ms clock on the laptop screen; the Teams self-view
showed it next to the live clock; 5 full-resolution screenshots (`grim`):

| Real | Filmed | Δ |
|---|---|---|
| 88335 | ≈88180 | ~155 ms |
| 89201 | ≈89080 | ~120 ms |
| 90045 | ≈89880 | ~165 ms |
| 91712 | ≈91586 | ~126 ms |
| 93389 | ≈93270 | ~120 ms |

**p50 ≈ 125 ms, max ≈ 165 ms** in-call (Firefox WebRTC capture + Teams render
+ display included). Readings are ±~30 ms (blurred, mirrored digits; one
exposure + one display frame of quantisation).

The spec's hard target (< 100 ms p50 at the loopback output) **cannot be
measured yet**: it needs phone/PC clock sync, which arrives with Plan 2's
control channel. Rough split: Firefox+Teams pipeline typically adds 30–60 ms,
so loopback-output latency is likely ~70–100 ms — at or just under target,
unconfirmed.

Known contributors and levers (for Plan 3):
- Encoder has **no low-latency mode** (`FEATURE_LowLatency` not advertised);
  it may hold a frame. Try `KEY_OPERATING_RATE`/`KEY_PRIORITY` variations and
  measure.
- 30 fps capture = up to 33 ms exposure+readout; 60 fps at 720p is the
  configured fallback lever.
- WiFi on both ends (double air hop).

## Surprises affecting Plans 2–5

- MIUI: "USB debugging (Security settings)" needs a SIM, so `adb install` /
  `pm grant` require a tap on the phone. Device Owner provisioning (Plan 5)
  must be checked against this restriction early.
- Host firewall (ufw) blocks UDP 5004 by default — README documents the rule.
- Host ffmpeg is broken (libbluray); tests use `v4l2-ctl`.

## Deferred review items still open after Plan 1

(Fixed in the final fix wave and not listed: EINTR on recv/write, S_FMT
read-back, width/height validation, SO_RCVBUF read-back, v4l2-ctl hardware
test with timeout, `rust-version`, packetizer `require(maxPayload >= 3)`,
camera-thread exceptions, encoder-callback-after-stop race, codec leak on
configure failure, require_idr on decode error.)

- Receiver depacketizer: O(n²) completion scan (fine at ~150 packets/IDR);
  multiple marker packets handled nondeterministically; `min_back` misnamed;
  same-SSRC timestamp discontinuity has no recovery path; `lost` over-counted
  on cross-boundary reorder; FU-A continuation type unchecked; `drop_incomplete`
  sets `prev_end` to highest held seq; `reassemble()` re-scans for the marker.
  Test gaps: duplicates, valid STAP-A round-trip.
- Receiver decode: concealed frames of the right size return `Ok(true)`;
  no damaged-IDR test; mismatch rate limit untested.
- Receiver YUV/pipeline tests: conversion tests only width 2; short-plane panic
  contract undocumented; weak placeholder test; `on_datagram` sink-error path
  untested.
- `--watch-usage`: POLLERR/POLLHUP ends the watcher without a comment; no
  `V4L2_EVENT_SUB_FL_SEND_INITIAL` (Plan 2 needs it).
- Android packetizer: extra `trailing_zero_8bits` kept; FU-A copies bytes three
  times; `mapIndexed` with side-effecting seq.
- Android lifecycle (Plan 5): host-resolve failure only logged; `onFatal` uses
  bare `stopSelf()`; no-host path skips `startForeground`; start/stop on the
  main thread (≤2 s wait); MainActivity re-applies its intent on recreation;
  no launcher icon/theme.
- Sender-side drops show up as `lost` on the receiver (no separate stat until
  Plan 2's control channel).
- `cargo fmt --check` flags `receiver/tests/decode.rs`.
