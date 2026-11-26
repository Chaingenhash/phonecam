# Plan 2 results — control channel, discovery, pairing, on-demand

Date: 2026-11-26. Redmi Note 11 (Android 13, MIUI) on 5 GHz WiFi → laptop on
WiFi (same AP) → `phonecam daemon` → `/dev/video10` → Firefox 152 (Meet).

## Verified on hardware

| Check | Result |
|---|---|
| mDNS discovery through ufw | works without a 5353 rule (daemon found `phonecam 2201117TY`) |
| Pairing (PC shows code, typed on phone) | "Paired with 2201117TY"; `pairing.json` mode 0600; daemon authenticated without restart |
| Unauthenticated client | `start` before auth → closed in 0.07 s; silent/trickling clients cut at ~5 s; camera never opened |
| Meet joins → camera on | `start` → phone streaming in **~2 s**, with the **phone screen off** (background camera works on MIUI) |
| Meet left → camera off | `stop` after the 10 s grace; camera closed (`Active Camera Clients: []`) |
| WiFi off ~5 s on the phone mid-call | session timeout → reconnect → `start` re-sent; video back after **~7 s**, no touch |
| Stream quality | 3 min: 4 of 87k packets lost, 0 decode errors; 30 fps, ~4 Mbps |
| Placeholder | TV test card with per-state status text (user request) |

## Latency (capture → frame written to `/dev/video10`)

Clock sync over the control channel (min-RTT ping/pong, RTT ~2 ms), per-frame
from the RTP timestamp. One-minute Meet call at 720p30:

**p50 107 ms, p95 120 ms, max 184 ms.**

Spec target: p50 < 100 ms (missed by ~7 ms), p95 < 150 ms (met).

Levers for Plan 3:
- Decode + write is ~16 ms per frame while Firefox reads the device (≈5 ms
  with no consumer) — investigate (v4l2loopback write contention, OpenH264
  without nasm).
- The encoder has no low-latency mode; try operating-rate / priority keys.
- 60 fps at 720p (halves exposure + frame interval).

## Bugs found on hardware and fixed during Plan 2

- Latency was −2.2 h: the phone reported the sensor's "realtime" clock but
  the encoder's timestamps were monotonic. The phone now detects the
  encoder's clock from the first frame; the PC drops out-of-range samples.

## Not tested on hardware (open)

- Laptop suspend/resume mid-call; phone app force-stop + reopen; phone reboot
  (needs the app opened once — Plan 5 auto-start).
- Teams join flapping with the new daemon (unit-tested; Plan 1 saw the pattern).
- Wrong-secret client on the device (covered by Rust/Kotlin tests).
