# phonecam — design

Date: 2026-11-25
Status: draft, awaiting approval

## Intent

Turn a spare Android phone into a WiFi webcam for an Arch Linux (Omarchy/Hyprland)
laptop. Existing tools (DroidCam, Iriun, IP Webcam + ffmpeg) already do this; the
point of this project is to **do it better and own the whole stack** — phone app
and Linux receiver both written by us, no third-party apps, no ads, no accounts.

"Better" means, in priority order:

1. **Low latency.** Video calls should feel like a USB webcam. Target: < 100 ms
   glass-to-glass at the 50th percentile on the home LAN, ideally 50–80 ms.
2. **Quality as high as the latency budget allows.** Quality is the variable that
   gives; latency is not. When the network degrades, drop bitrate/resolution
   before adding buffering.
3. **Smooth day-to-day use.** Open Zoom/Meet/OBS/browser → the camera is there.
   No typing IPs, no opening an app on the phone, no manual start.

## Context (verified 2026-11-25)

**Phone** (dedicated, spare; will be mounted and permanently powered):
- Xiaomi Redmi Note 11 (`2201117TY`, codename `spesn`), Snapdragon 680 (SM6225, `bengal`)
- Android 13 (SDK 33), MIUI/HyperOS build `V816.0.1.0.TGKEUXM`
- Camera2 hardware level **FULL** (level 3) on all cameras; back main camera has
  `MANUAL_SENSOR`, `MANUAL_POST_PROCESSING`, `RAW`, `CONSTRAINED_HIGH_SPEED_VIDEO`
- Hardware encoders: `OMX.qcom.video.encoder.avc` (H.264), `OMX.qcom.video.encoder.hevc`
- WiFi: 5 GHz, but at its current spot RSSI −75 dBm, link 130 Mbps. Placement
  matters; expect loss/retry-induced jitter. Design must tolerate packet loss.

**PC:**
- Arch Linux, kernel 7.2, Hyprland/Omarchy, waybar
- `v4l2loopback-dkms` 0.15.4 installed (supports `V4L2_EVENT_PRI_CLIENT_USAGE`,
  i.e. the receiver can be notified when a consumer opens/closes the device)
- Rust 1.98, ffmpeg 9 (libavcodec), GStreamer 1.28, Android SDK + NDK present
- Same LAN as phone (both 192.168.1.0/24). **Laptop is also on WiFi**
  (`wlp0s20f3`, same AP) — every packet crosses the air twice; loss/jitter
  handling must assume that.
- PipeWire 1.6 + WirePlumber 0.5 running.

**Consumers that must work (user's actual usage):** Firefox (native package
`firefox-bin` 152, not Flatpak) running Google Meet and Microsoft Teams (web).
Nothing else is required for v1. Chrome, Zoom, OBS are nice-to-have, untested.

## Goals

- Phone app streams the back main camera as H.264 over UDP to the PC.
- PC daemon receives, decodes, and writes frames to a v4l2loopback device that
  any V4L2 consumer (browser, Zoom, OBS) sees as a normal webcam.
- Zero-touch: phone app starts on boot; PC daemon runs as a systemd user service;
  PC discovers phone via mDNS.
- **On-demand streaming:** phone camera is idle until a consumer opens the
  loopback device; stops (after a short grace period) when the last consumer closes.
- Adaptive quality: receiver reports loss/latency; phone adjusts bitrate (and
  resolution as a second step) to keep latency within budget.
- Fast recovery from loss: corrupted frames trigger a keyframe request; no
  multi-second smear/freeze.
- **USB fallback:** when the phone is connected to the laptop by USB, the same
  stream is carried over USB instead of WiFi automatically (see Transport
  selection). Unplugging falls back to WiFi without the consumer noticing
  beyond a brief placeholder/freeze.
- Fixed-webcam camera tuning: ability to lock exposure/focus/white balance
  (via config on the PC side, pushed to the phone over the control channel).

## Non-goals (v1)

- Audio. PC microphone is used.
- iOS, or any phone other than this one (don't actively break other Android
  devices, but don't test/tune for them).
- Multiple phones / multiple simultaneous cameras.
- Streaming beyond the LAN (no NAT traversal, no internet, no relays).
- A polished phone UI. The phone is an appliance; a minimal status screen and a
  settings screen for pairing are enough.
- Windows/macOS receivers.
- Recording to file.

## Anti-goals (would make it a failure even if it "works")

- Latency that creeps up over a long call (unbounded buffers, queue growth).
- Needing to touch the phone in normal use.
- Phone overheating or battery swelling from running the camera 24/7 — hence
  on-demand streaming.
- Anyone on the LAN being able to view the camera (see Security).
- Consumer apps seeing a device that disappears/changes format mid-call when the
  phone reconnects or bitrate adapts. The loopback device format stays fixed.

## Approaches considered

**A. Native Android app + custom UDP stream + Rust receiver → v4l2loopback. (CHOSEN)**
Camera2 → MediaCodec hardware H.264 in low-latency configuration → RTP over UDP.
PC daemon depacketizes, decodes, writes to v4l2loopback. Lowest achievable latency
(~50–80 ms realistic), full manual camera control, everything is ours. Cost: most
code; loss handling and rate adaptation are ours to build.

**B. WebRTC (native libwebrtc on both ends).** Congestion control, FEC/NACK and
adaptive bitrate come for free — attractive on weak WiFi. Rejected: heavy,
painful-to-build dependency; jitter buffer we don't fully control (~100–150 ms);
less "ours".

**C. Phone browser page (getUserMedia → WebRTC).** No install. Rejected: browser
must stay foreground, no manual camera control, no auto-start — fails "smooth
day-to-day" outright.

The user picked A.

## Architecture

```
 PHONE (Kotlin app)                                PC (Rust daemon, systemd --user)
 ┌──────────────────────────────┐                  ┌───────────────────────────────────┐
 │ Camera2 (back main, manual)  │                  │ mDNS browse  _phonecam._tcp       │
 │   │ Surface                  │                  │                                   │
 │ MediaCodec qcom H.264 enc    │   RTP/UDP video  │ UDP recv → RTP depacketize        │
 │   │ NAL units                ├─────────────────►│   → minimal reorder (≤1 frame)    │
 │ RTP packetizer (RFC 6184)    │                  │   → H.264 decode (libavcodec)     │
 │                              │  TCP control     │   → convert to loopback format    │
 │ Control server  ◄────────────┼──────────────────┤ Control client                    │
 │  start/stop, keyframe req,   │                  │  start/stop, stats, IDR request,  │
 │  bitrate/res, camera params  │                  │  camera params                    │
 │ NsdManager advertise         │                  │ v4l2loopback writer /dev/videoN   │
 │ Foreground service, boot     │                  │  + CLIENT_USAGE event watcher     │
 └──────────────────────────────┘                  └───────────────────────────────────┘
```

### Phone app (Kotlin, Android 13 target)

- **Device owner (decided by user).** The app is provisioned as Device Owner
  via `adb shell dpm set-device-owner …`. This requires the phone to be
  factory-reset with no accounts added; the phone is a dedicated spare, so this
  is accepted. Reason: Android 12+ "while-in-use" restrictions likely block a
  camera foreground service started from `BOOT_COMPLETED` from opening the
  camera with no user interaction; Device Owner apps are exempt, and DO also
  defeats MIUI's autostart/battery killers (DO can whitelist itself, set
  lock-task/kiosk mode, keep-awake policy). Builder should first confirm the
  restriction on this device (cheap test) — but DO is the chosen path either way
  for the MIUI reasons. Provisioning steps go in the README.
- **Lifecycle:** foreground service of type `camera`, started on
  `BOOT_COMPLETED` and kept alive. Camera is opened **only** when the PC sends
  `start`; closed on `stop`. Screen may be off while streaming.
- **Capture:** Camera2 directly (not CameraX — need fine control of manual
  sensor settings and the encoder input surface). Back main camera by default.
  Encoder input surface as the capture target (zero-copy).
- **Encode:** MediaCodec `video/avc`, hardware codec only (fail loudly if only
  software is available). Low-latency config:
  - `KEY_LOW_LATENCY = 1`, `KEY_PRIORITY = 0` (realtime)
  - Baseline/Constrained High profile, **no B-frames**
  - CBR or constrained VBR; bitrate changed live via `setParameters(PARAMETER_KEY_VIDEO_BITRATE)`
  - Long-ish IDR interval (e.g. 2–5 s) plus on-demand `PARAMETER_KEY_REQUEST_SYNC_FRAME`
  - Intra-refresh if the qcom encoder supports it (`KEY_INTRA_REFRESH_PERIOD`) —
    builder to verify; it smooths bitrate spikes vs. full IDRs
  - Repeat SPS/PPS before every IDR
- **Transport:** RTP over UDP, H.264 payload per RFC 6184 (single NAL + FU-A).
  Using standard RTP is deliberate: the stream can be debugged with
  `ffplay`/`gst-launch` using an SDP file, independent of our receiver.
  Packets ≤ ~1200 bytes payload to avoid IP fragmentation.
- **Control channel:** TCP server on the phone (the same port as advertised via
  mDNS). Simple length-prefixed message protocol (JSON or a tiny binary format —
  builder's choice). Messages at minimum: `hello/auth`, `start{w,h,fps,bitrate,udp_port}`,
  `stop`, `request_keyframe`, `set_bitrate`, `set_resolution`, `set_camera{...}`,
  `stats` (phone → PC: encoder fps, actual bitrate, temperature).
- **Discovery:** advertise `_phonecam._tcp` via `NsdManager`.
- **MIUI survival:** handled mostly by Device Owner policies. Anything DO can't
  set (if MIUI Autostart still needs a manual toggle) is documented as a one-time
  setup step. The service must survive a WiFi reconnect (re-advertise on network
  change).
- **Thermal:** read battery/skin temperature; report in `stats`; if a threshold
  is crossed, reduce fps/resolution and tell the PC.

### Transport selection (WiFi / USB)

> **Parked 2026-11-26 (Plan 4).** The user rarely connects the phone by USB, so it is
> low value; WiFi already gives 0 % loss and p50 ~95 ms (Plan 3 findings).
> Revisit if WiFi becomes unreliable. Cheapest option then: USB tethering, so
> the existing UDP path runs unchanged.

- Same protocol on both: TCP control + RTP video. Over USB the daemon uses
  `adb forward` / `adb reverse` (adb is installed at
  `~/Android/Sdk/platform-tools/adb`). adb has no UDP forwarding, so over USB
  the RTP packets travel inside the TCP control connection or a second TCP
  connection using RFC 4571 framing (2-byte length prefix). Loss doesn't happen
  over USB, so TCP's head-of-line blocking is not a concern there.
- The daemon watches for the phone appearing on USB (udev or polling
  `adb devices` for the paired device's serial). USB present → prefer USB;
  USB gone → WiFi. Switching sends a keyframe request; consumer sees at most a
  brief placeholder.
- USB debugging must stay enabled on the phone (Device Owner can keep it on).
- Alternative the builder may pick instead of adb: USB tethering (RNDIS/NCM),
  which gives a real IP link and lets plain UDP run unchanged. Builder decides
  after a quick test; adb forward is the default because it needs no network
  config on the PC.

### PC daemon (Rust)

- **Runs as** a systemd user service. v4l2loopback is loaded at boot via
  `/etc/modules-load.d` + `/etc/modprobe.d` with a stable device number,
  `card_label="Phone Camera"`, `exclusive_caps=1` (needed for Chrome/WebRTC to
  list it as a capture device).
- **Output format:** fixed, e.g. 1280×720 or 1920×1080 at 30 fps, YUYV or NV12
  (builder to pick based on what browsers/Zoom accept best with exclusive_caps;
  YUYV is the safest). The loopback format **never changes** at runtime; if the
  stream resolution drops for adaptation, the daemon scales up to the fixed
  output size.
- **Idle frame:** when the phone is not streaming (connecting, lost), the daemon
  writes a placeholder frame (e.g. "phone camera connecting…") so consumers never
  see a dead device. This is also required for exclusive_caps devices to stay
  listed as capture devices.
- **On-demand:** subscribe to `V4L2_EVENT_PRI_CLIENT_USAGE` on the loopback
  device. First consumer opens → send `start`. Last consumer closes → wait a
  grace period (~10 s) → send `stop`.
- **Risk — PipeWire/WirePlumber:** Firefox 152 may access cameras through
  PipeWire (pref `media.webrtc.camera.allow-pipewire`) and WirePlumber monitors
  V4L2 devices. If WirePlumber keeps the loopback open or probes it repeatedly,
  the usage signal becomes useless and the phone would stream 24/7 (thermal
  anti-goal). **First build step: test this** with Firefox + Meet. Fixes in order
  of preference: (1) it works as-is because WirePlumber closes suspended nodes;
  (2) count only "streaming" clients (`STREAMON`) rather than opens, if
  v4l2loopback exposes that; (3) WirePlumber rule to ignore the loopback device
  and set Firefox to direct V4L2. Whatever is chosen gets documented.
- **Receive path:** UDP socket → RTP depacketize → at most ~1 frame of reorder
  tolerance → decode immediately → write. **No jitter buffer beyond that.** Late
  packets for an already-displayed frame are dropped. Missing packets → frame is
  dropped/concealed and `request_keyframe` is sent (rate-limited).
- **Decode:** libavcodec (via `ffmpeg-next` or equivalent) with
  `AV_CODEC_FLAG_LOW_DELAY`, no frame threading. VAAPI hardware decode is
  optional — software decode of 1080p30 baseline H.264 is cheap; builder may
  add VAAPI if CPU usage is a concern.
- **Rate adaptation:** receiver computes loss rate and inter-arrival jitter per
  ~500 ms window and sends a target bitrate. Rules: loss or rising one-way
  delay → cut bitrate fast (e.g. ×0.7); clean windows → raise slowly (e.g. +5%).
  Below a floor bitrate, step resolution down (1080p → 720p → 540p); step back
  up with hysteresis. Simple AIMD is enough for v1; no need for GCC/BBR.
- **Config:** `~/.config/phonecam/config.toml` — output resolution/fps, bitrate
  bounds, camera settings (lock exposure/focus/WB, chosen lens), grace period.
- **CLI:** `phonecam status` (connected? streaming? current bitrate/resolution,
  loss, estimated latency), `phonecam pair`, `phonecam set camera.exposure=...`.

### Security

- Only the paired PC can command the phone. Pairing: one-time, the phone shows a
  short code (or a QR code) and the PC user enters it via `phonecam pair`; both
  sides store a shared secret. Control channel authenticates with it
  (HMAC challenge-response is enough on a LAN).
- The phone only sends video to the IP of the authenticated control connection.
- Video encryption on the LAN is **not** required in v1 (home LAN, latency
  budget). Builder may add it later if cheap (e.g. SRTP).

### Latency budget (target, 1080p30)

| Stage | Budget |
|---|---|
| Sensor exposure + ISP | ~15–33 ms (one frame time) |
| Hardware encode | ~5–10 ms |
| Packetize + WiFi | ~5–15 ms (spikes on retries) |
| Reorder wait | ≤ 1 frame worst case, usually 0 |
| Decode | ~3–8 ms |
| Convert + write loopback | ~2–5 ms |
| Consumer app pipeline | out of our control |

Measure it: a debug mode where the phone films the PC screen showing a
millisecond clock, and the receiver displays/overlays it, gives glass-to-glass
numbers. Also log per-frame timestamps (phone capture time vs. PC write time,
with clock offset from the control channel) to track latency continuously.

**Where latency is measured (Claude's call):** the hard target applies at our
loopback output (capture → frame written to `/dev/videoN`), since that is what
we control. Latency as seen inside Meet/Teams in Firefox is also measured
(screen-filming test) and reported, but is informational. Default 30 fps;
60 fps at 720p is a config option if in-call delay feels sluggish.

## Success criteria

- Phone mounted, powered; PC boots; user opens Google Meet or Teams in Firefox →
  "Phone Camera" is listed and shows video within ~2 s of selecting it, without
  touching the phone.
- Latency (at loopback output) p50 < 100 ms, p95 < 150 ms over WiFi at the
  phone's intended spot; lower over USB.
- Plugging/unplugging USB mid-call switches transport without the call losing
  the camera.
- Leaving a call stops the phone camera within the grace period (with Firefox +
  PipeWire in the loop).
- A 1-hour call shows no latency growth and no freezes longer than ~0.5 s.
- Closing the call stops the camera on the phone within the grace period.
- Phone reboot or WiFi blip → stream recovers automatically.

## Repository layout (proposal)

```
phonecam/
  android/          Gradle project, Kotlin app
  receiver/         Cargo project, Rust daemon + CLI
  packaging/        systemd user unit, modprobe/modules-load snippets, PKGBUILD later
  docs/
```

## Decided by the user

- Build our own (not glue existing apps).
- Priorities: low latency first, quality as high as latency allows, smooth daily use.
- Dedicated spare phone (the Redmi Note 11 above).
- Approach A.
- Device Owner provisioning (factory reset of the spare phone accepted).
- Consumers: Firefox with Meet and Teams.
- USB as automatic fallback/preference when connected.

## Calls made by Claude (user can override)

- Latency target measured at loopback output; in-call latency informational.
- USB transport via adb forward with RTP-over-TCP framing (tethering as an
  alternative the builder may pick).
- Orientation/mirroring as a config option.

- Kotlin + Camera2 on the phone; Rust on the PC.
- RTP/RFC 6184 framing over UDP; TCP control channel; mDNS discovery.
- On-demand streaming via v4l2loopback client-usage events.
- Fixed loopback format with scaling; placeholder frame when idle.
- No audio, LAN only, pairing-code security, no video encryption in v1.
- Waybar status indicator: **later phase**, not v1 (the `phonecam status` CLI is
  the hook it will use). **Done 2026-12** as an Omarchy bar widget plus a
  `phonecam tray` StatusNotifierItem for other desktops
  (`2026-11-29-phonecam-linux-indicator-design.md`).

## Left to the builder

- Control message encoding (JSON vs. binary), exact ports.
- Exact loopback pixel format (YUYV vs. NV12) after testing with Chrome/Firefox/Zoom.
- Whether to use VAAPI decode.
- Exact AIMD constants and resolution ladder.
- Whether the qcom encoder's intra-refresh is usable.
- Placeholder frame design.
