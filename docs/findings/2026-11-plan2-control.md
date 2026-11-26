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

## Open review items (deferred, from per-task and final reviews)

- **Pairing — online re-run grinding (parked, security):** a full MITM that also
  makes the real PC connect to it (mDNS spoof) can abort and restart pairing
  with the phone before code entry; those aborts don't count toward the
  3-attempt limit, so tens of thousands of re-runs in the 2-min window give a
  ~percent-level chance of matching codes (the code field visibly flickers).
  Cheap fix: count every `pair_reveal` toward the 3-attempt limit.
- Latency: stale-clock pong right after `started` can pin a wrong offset for
  ≤60 s (visible as "-" + warning); `started` now waits for the first encoded
  frame (check the PC start timeout).
- Placeholder: "Phone camera error" banner stays while idle after an error
  stop; first render of a card runs on the video thread (a few ms, once).
- Status socket server doesn't check the client's SO_PEERCRED (the 0600 socket
  in a 0700 dir enforces access); a failed `pair_ok` write after the PC saved
  leaves a PC-only pairing (status "rejected"; re-pair fixes).
- Discovery: unchanged endpoints re-sent, `ServiceRemoved` ignored, IPv6
  link-local scope dropped; `hello` phone_id not normalised.
- Daemon: stale `stop_at` can stop an unwatched stream without grace (benign);
  thread-spawn failure edge cases; `cargo fmt` differences in tests/decode.rs.
- Android: Cancel pairing doesn't close the pairing connection; accept loop can
  spin on EMFILE; eviction may hit a connection mid-auth under a flood;
  exported activity extras (accepted on a dedicated phone).
- Test-only: fake-phone timer thread leak; a few timing-sensitive tests.
