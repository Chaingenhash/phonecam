# phonecam Plan 2 — control channel, discovery, pairing, on-demand streaming — design

Date: 2026-11-26
Status: implemented (branch `feat/plan2-control`; this doc includes every ruling made during the build and the final-review pairing redesign)
Parent spec: `docs/superpowers/specs/2026-11-25-phonecam-design.md` (still binding; this
doc details the parts Plan 2 implements). Plan 1 results:
`docs/findings/2026-11-pipewire-and-latency.md`.

## Intent

Plan 1 proved the video path (phone → RTP/UDP → `/dev/video10` → Firefox Meet/Teams,
~125 ms in-call). It is still manual: the user types the PC's IP into the phone,
starts streaming by hand, and the camera runs until stopped. Plan 2 delivers the
spec's "smooth day-to-day use":

- **No typing IPs** — the PC finds the phone on the LAN.
- **Camera only when needed** — the phone camera turns on when a call starts using
  "Phone Camera" and off ~10 s after the last one stops (heat/battery on a phone
  that is always plugged in).
- **Only my PC** — one-time pairing; nobody else on the LAN can start the camera.
- **Know the latency** — measure the spec's target (capture → frame written to
  `/dev/video10`, p50 < 100 ms) which Plan 1 could not, via clock sync.

## Goals

1. Phone app "ready" mode: a foreground service that, with the camera **closed**,
   advertises itself via mDNS and runs a TCP control server. Camera opens only on
   an authenticated `start`.
2. PC daemon (`phonecam daemon`, systemd user service) that discovers the phone,
   connects, authenticates, and drives start/stop from v4l2loopback client-usage
   events with a grace period.
3. One-time pairing with a 6-digit code shown on the PC (`phonecam pair`) and
   typed on the phone, resistant to passive sniffing, to a fake phone, and to a
   rogue PC on the LAN.
4. Clock sync over the control channel; per-frame capture→loopback latency
   computed on the PC.
5. `phonecam status` CLI showing connection/stream state, latency, loss, phone
   stats (fps, kbps, temperature, send-queue drops).
6. Robustness: daemon survives phone reboot, app restart, WiFi blips, PC
   suspend/resume — reconnects and resumes streaming if a consumer is still
   watching.

## Non-goals (Plan 2)

- Auto-start of the phone app on phone boot, MIUI hardening, Device Owner (Plan 5).
  Until then the user opens the app once after a phone reboot.
- Adaptive bitrate/resolution and keyframe requests (Plan 3) — the control
  channel is designed so these slot in as new messages.
- USB transport (Plan 4). Windows receiver (Plan 6). Release APK (Plan 7).
- Video encryption (spec: not required in v1).
- Multiple phones per PC, multiple PCs per phone streaming simultaneously.

## Anti-goals

- The phone camera stays on (or keeps restarting) when no call uses it.
- A call has to wait more than ~2.5 s for video after selecting "Phone Camera".
- Any device on the LAN can start the camera or receive the video.
- The pairing secret can be recovered by sniffing the pairing exchange.
- The daemon needs a restart after a phone reboot, WiFi blip, or laptop suspend.
- Plan 1's latency gets worse (control traffic must never sit in the video path).

## Facts from Plan 1 that shape this

- v4l2loopback `V4L2_EVENT_PRI_CLIENT_USAGE` (0x10E00001) = 1 while a consumer
  is **streaming**; opens/probes don't trigger it; no WirePlumber noise over 19 min.
  Subscribing without `V4L2_EVENT_SUB_FL_SEND_INITIAL` gives no initial state.
- Teams flaps 1/0/1/0/1 within ~23 s while joining → grace period required.
- First video needs an SPS-led IDR; encoder IDR interval is 1 s; the camera open +
  encoder start on the Redmi takes ~1 s (Plan 1 logs) → expected time-to-video
  ≈ 1–2 s.
- Host firewall (ufw) is active: inbound UDP 5004 allowed from 192.168.1.0/24;
  nothing else. mDNS responses (UDP 5353 multicast) may be blocked — see Risks.
- MIUI: no `adb install` / `pm grant` without a tap on the phone.
- Camera sensor timestamps on Android: source given by
  `SENSOR_INFO_TIMESTAMP_SOURCE` (REALTIME = `elapsedRealtimeNanos`, else
  monotonic `System.nanoTime` domain); the encoder's `presentationTimeUs` is that
  timestamp, and the RTP timestamp is `ptsUs * 90 / 1000` (Plan 1).

## Approaches considered

The transport choice was made in the parent spec (approach A: native app, RTP/UDP
video, TCP control, phone is the control **server**, PC the client). Within that,
alternatives for Plan 2's pieces:

**Control encoding.** (a) **Length-prefixed JSON over TCP (chosen)** — debuggable
with `nc`/logs, trivial in Kotlin (`org.json`) and Rust (`serde_json`), tiny
message rate. (b) Binary/protobuf — smaller, more tooling, no benefit at a few
messages per second. (c) WebSocket — adds an HTTP layer for nothing.

**Pairing.** (a) **X25519 key exchange + 6-digit confirmation code (chosen)** —
the code is derived from the exchange transcript; the PC shows it, the user
types it on the phone, which compares (see "Pairing" for why this direction);
a passive sniffer cannot derive the secret, an active MITM must guess the code
(1 in 10⁶, attempts rate-limited). (b) Phone shows a random
code, PC proves knowledge, phone sends the secret — simpler but a LAN sniffer
during pairing gets the secret (violates an anti-goal). (c) QR code scanned by…
the PC has no camera pointed at the phone — no.

**Who decides start/stop.** (a) **PC daemon (chosen)** — it sees consumer usage
directly; the phone stays dumb. (b) Phone polls — needs the same info from the PC
anyway.

The user approved the design outline (ready mode + mDNS + TCP/JSON + pairing code
+ usage-driven start/stop with 10 s grace + clock sync + `phonecam status`).

## Architecture

```
PHONE (app)                                          PC (phonecam daemon, systemd --user)
┌───────────────────────────────┐                    ┌──────────────────────────────────────┐
│ ReadyService (FGS, camera     │  mDNS _phonecam._tcp│ Discovery (mdns-sd)                  │
│  closed) ── NsdManager ───────┼───────────────────►│   + config override `phone = "ip"`   │
│ ControlServer TCP :5005       │◄──── TCP control ───┤ ControlClient (auth, ping, start/stop)│
│  auth / pair / start / stop / │  JSON, len-prefixed │ UsageWatcher (CLIENT_USAGE events,   │
│  ping / stats                 │                     │   SEND_INITIAL, 10 s grace)          │
│ CameraStreamer (Plan 1) ──────┼──── RTP/UDP 5004 ──►│ Pipeline (Plan 1) → /dev/video10     │
│  sends only to authenticated  │                     │ LatencyMeter (clock offset + RTP ts) │
│  controller's IP              │                     │ StatusServer: unix socket            │
└───────────────────────────────┘                     │   $XDG_RUNTIME_DIR/phonecam.sock     │
                                                      └──────────────────────────────────────┘
                                                        `phonecam pair` / `phonecam status`
```

### Binary layout (PC)

The receiver binary becomes **`phonecam`** with subcommands (Claude's call; one
binary keeps packaging simple):
- `phonecam daemon [--device /dev/video10] [--width 1280] [--height 720] [--port 5004] [--watch-usage]`
  — everything Plan 1's `phonecam-receiver` did, plus discovery/control/on-demand.
  `--watch-usage` logs every client-usage event at info level (Plan 1's flag name).
- `phonecam pair [--phone ID]` — interactive pairing (prints the code to type on the phone).
- `phonecam status [--json]` — query the running daemon.
- `phonecam forget` — delete the pairing.
- `phonecam start` — clear the "no auto-restart after an error stop" block (see
  Thermal). It never starts streaming without a consumer.

Config: `~/.config/phonecam/config.toml` (optional; output size, grace period,
`phone = "192.168.1.83"` discovery override, `control_port`). Pairing state:
`~/.config/phonecam/pairing.json`, mode 0600 — `{phone_id, phone_name, secret_b64}`.
Systemd unit `packaging/systemd/phonecam.service` (user unit, `Restart=on-failure`,
`RestartSec=5`, `StartLimitIntervalSec=60` / `StartLimitBurst=5`). The daemon
exits (so systemd restarts it) when its video or control thread ends.

### Phone app changes

- **ReadyService** replaces "stream to a typed IP". Foreground service type
  `camera` (needed so it may open the camera later while the app is in the
  background — the FGS must be started while the activity is visible; the user
  opens the app once). Notification text reflects state: "Ready", "Streaming to
  <PC name>", "Not paired".
- **ControlServer**: TCP server on port **5005**, one authenticated controller at
  a time (a newly authenticated PC replaces the old session; the old connection
  is closed *before* the new `auth_ok` is sent). Unauthenticated connections are
  closed 5 s after they open (the deadline is enforced on every socket read, so
  trickling bytes does not extend it), except a pairing connection once the
  phone has sent `pair_pub`: a human types the code, so only the 2-minute
  pairing window bounds it (not the 5 s unauthenticated or silence rules).
  Admission: at most **4** unauthenticated connections per source IP; at
  **16** connections the oldest unauthenticated, non-pairing one is evicted (a
  LAN flood cannot lock the real PC out). Sessions read the stored pairing when
  a PC authenticates (not when the connection opened), so a pairing saved or
  forgotten meanwhile applies at once.
- **Frame parser hardening**: besides the 64 KiB limit, a frame with more than
  **128** opening brackets (`{`/`[`, counted anywhere, strings included) is
  rejected before parsing — Android's `org.json` recurses and an unauthenticated
  deeply nested frame would otherwise crash the app. Legitimate v1 frames have
  ≤ 65.
- **NsdManager** advertises `_phonecam._tcp` on 5005 with TXT
  `{v=1, id=<phone_id>, name=<device model>}`; re-registers on network change.
- **MainActivity**: state line (Ready / Streaming / Not paired / error), paired PC
  name, buttons **Pair new PC** (enters pairing mode for 2 min; once a PC runs
  `phonecam pair`, shows "Code from <PC name>", a 6-digit field and a **Pair**
  button; a wrong code says how many of the 3 attempts are used) and
  **Forget PC**. The app disables Android Auto Backup (`allowBackup="false"`) so
  the pairing secret never leaves the device. The 720p/1080p toggle is removed: resolution is the PC's
  choice in `start` (Claude's call). Manual-IP streaming and its
  intent extras are removed; adb extras become `--ez ready true` (start
  ReadyService) and `--ez quit true` (stop it) for testing.
- `phone_id`: random 128-bit hex generated on first run, stored in app prefs.
  Pairing secret stored in app-private prefs (EncryptedSharedPreferences not
  required — app-private storage is enough on a dedicated phone; Claude's call).

### Control protocol v1

Framing: 4-byte big-endian length + UTF-8 JSON object; max 64 KiB; any framing or
JSON error closes the connection. Every message has `"t"` (type). Times are
integers in microseconds.

**Session start (phone → PC, immediately on connect):**
`{"t":"hello","v":1,"phone_id":…,"name":…,"paired":true|false,"nonce":<32 B hex>}`

**Authentication (paired):**
- PC → `{"t":"auth","pc_id":…,"pc_nonce":<32 B hex>,"mac":HMAC-SHA256(secret, "phonecam-v1 auth-pc" ‖ nonce ‖ pc_nonce)}`
- phone verifies; on success → `{"t":"auth_ok","mac":HMAC-SHA256(secret, "phonecam-v1 auth-phone" ‖ pc_nonce ‖ nonce)}`;
  PC verifies (defeats a fake phone). On failure → `{"t":"auth_fail"}` + close.
- Wrong `pc_id` for the stored pairing → `auth_fail`.

**Pairing (`phonecam pair`; phone must be in pairing mode — Pair new PC):**
Commit-then-reveal, so an active man-in-the-middle cannot grind keys offline to
match the code (each side fixes its key before seeing the other's). The **PC
shows** the code and the user **types it on the phone**, which compares:
1. PC → `{"t":"pair_start","pc_id":…,"pc_name":<hostname>,"pc_commit":SHA-256("phonecam-v1 commit" ‖ pc_pub)}`
2. phone → `{"t":"pair_pub","phone_pub":<X25519 pub hex>}`
3. PC → `{"t":"pair_reveal","pc_pub":<hex>}`; phone checks it against `pc_commit`
   (mismatch → `pair_abort` + close). Both compute
   `shared = X25519(…)` (all-zero shared secret — a low-order point — →
   `pair_abort` on either side), `K = HKDF-SHA256(shared, salt = nonce, info = "phonecam-v1 pair" ‖ pc_pub ‖ phone_pub)` → 64 bytes:
   first 32 = `secret`, rest = `confirm_key`.
   `code = (u32_be(HMAC-SHA256(confirm_key, "code")[0..4]) mod 1 000 000)`, zero-padded to 6 digits.
4. The daemon hands the code to `phonecam pair`, which prints
   "Enter this code on the phone: NNNNNN" and waits (no silence timeout; the
   phone's 2-minute window bounds it). The phone shows a code field labelled
   "Code from <pc_name>" (sanitised) with a **Pair** button.
5. The user types the code on the phone; the phone compares it with its own in
   constant time. Mismatch → counted as a failed confirmation; the user may
   retype without reconnecting; the 3rd failure → `{"t":"pair_abort"}`, close,
   and pairing mode ends. Match → phone →
   `{"t":"pair_confirm","mac":HMAC(confirm_key,"phone-confirm")}`.
6. PC verifies the MAC (constant time; bad → `pair_abort`, nothing saved),
   **saves** `pairing.json`, then → `{"t":"pair_ok","mac":HMAC(confirm_key,"pc-confirm")}`.
   Phone verifies (bad → `pair_abort`, counted as a failed confirmation, nothing
   saved), stores `{pc_id, pc_name, secret}`, hides the code field, and treats
   the connection as an ordinary unauthenticated one again (fresh 5 s). The CLI
   prints "Paired with <phone name>". A `pair_ok` before the code was typed, or
   a `pair_confirm` sent by the PC, is out of place → close.
7. Pairing mode lasts 2 minutes and ends early after 3 failed confirmations or a
   successful pairing. From `pair_pub` until `pair_ok`/`pair_abort` the pairing
   connection is exempt from the 5 s unauthenticated and silence timeouts; it is
   closed when the pairing window ends. Pairing replaces any previous pairing (one
   PC per phone): on success the phone drops every other connection (old secret),
   including the controller, and **stops the camera at once** (no 10 s orphan
   grace: the old controller is no longer trusted).
8. **One pairing connection per window**: the first `pair_start` locks the window
   to that connection until it ends; any other `pair_start` (or any `pair_start`
   outside pairing mode) → `{"t":"pair_refused"}` + close. Reopening pairing mode
   clears the lock. The pairing connection may run alongside an authenticated
   session. Only the lock holder's `pair_reveal`/code entry/`pair_ok` proceed.

*Why this direction.* The phone is the device that ends up trusting a PC, so the
phone must be the one checking the human-carried code. A rogue LAN client running
the protocol always holds its own `confirm_key`, so a phone that only verified
`pair_confirm`'s MAC (the first draft, where the phone showed the code and the PC
compared) could be paired without any human during the window. Now a phone sends
`pair_confirm` only after the user typed the code shown by *their own* PC; a rogue
PC's transcript yields a different code (1 in 10⁶ chance per attempt, 3 attempts),
and a MITM cannot make both legs' codes equal because commit-then-reveal stops it
grinding keys. The PC in turn only saves after a `pair_confirm` MAC it verified,
which a fake phone cannot produce without the same transcript.

**Who runs pairing (PC).** The daemon owns the phone connection. `phonecam pair`
is a thin client of the daemon's unix socket: it sends `pair` (the daemon lists
discovered phones if several and none was chosen with `--phone`; otherwise it runs
the exchange on a worker thread). The daemon answers `show_code{code}` (an interim
reply), then on the same connection the final `paired{phone_name}` or
`error{msg}`. The daemon saves `pairing.json` (on its control thread, before
`pair_ok` goes out) and switches to authenticating with it — no restart. One
pairing at a time; it is cancelled (→ `pair_abort`) if the CLI disconnects
(Ctrl-C), on `phonecam forget`, or after 125 s. An **unpaired daemon** still
browses mDNS and writes placeholders, but does not connect to any phone until
paired. `phonecam forget` → daemon drops the session and deletes
`pairing.json`. If the daemon isn't running, `phonecam pair` says so.

**After authentication:**

| Dir | Message | Meaning |
|---|---|---|
| PC→ | `{"t":"start","width":1280,"height":720,"fps":30,"bitrate":4000000,"udp_port":5004}` | open camera, stream RTP to this connection's peer IP |
| PC→ | `{"t":"stop"}` | close camera, back to ready |
| PC→ | `{"t":"ping","pc_us":…}` | every 1 s |
| →PC | `{"t":"pong","pc_us":…,"phone_us":…}` | `phone_us` in the clock domain of the encoder's timestamps (see *Clock domain* below) |
| →PC | `{"t":"started","ssrc":…,"clock":"realtime"\|"monotonic"}` | first frame encoded; also sent right after `auth_ok` if the camera is still running (≤ 10 s keep-alive window) |
| →PC | `{"t":"stopped","reason":"requested"\|"error"\|"thermal"}` | camera closed |
| →PC | `{"t":"error","msg":…}` | encoder/camera failure (also implies stopped) |
| →PC | `{"t":"stats","fps":…,"kbps":…,"dropped_aus":…,"battery_c":…}` | every 2 s while streaming |

**Thermal (reserved).** `stopped.reason = "thermal"` is reserved for Plan 5;
the Plan 2 phone never sends it. The PC rule is defined now: after any
`stopped` with reason ≠ `requested` (error or thermal), the PC does **not**
auto-restart; it waits for the next consumer 0→1 transition (or a manual
`phonecam start`, a status-socket command, which only clears this block — it
never starts streaming without a consumer) — prevents start/fail loops.

**Control connection lost while streaming.** The phone keeps the camera and the
RTP stream (to the same authenticated IP) running for up to **10 s**; if the same
PC re-authenticates within that window and sends `start` with the same
parameters, it is a no-op and video never stopped. After 10 s without an
authenticated controller the phone stops the camera. (Fast recovery from WiFi
blips; video still only goes to an IP that authenticated.) Video goes only to the
current controller: a PC that authenticates from a **different IP** stops a
running camera immediately (it sends `start` if it wants video), a `start` from a
connection that is no longer the controller is dropped, and a new pairing stops
the camera with no orphan grace.

**Started after auth.** After `auth_ok`, if the camera is still running, the
phone sends `started{ssrc,clock}` at once; the daemon treats every `started` as
"phone streaming" (new SSRC → RTP clock re-anchored). This closes the gap where
the phone streams but a reconnected daemon thinks it is idle.

**Clock domain (as implemented).** `SENSOR_INFO_TIMESTAMP_SOURCE` is not
trustworthy: on the test phone it says REALTIME while the encoder's
`presentationTimeUs` (→ RTP timestamps) is on monotonic (`System.nanoTime`),
and the two differ by the phone's accumulated deep sleep (status showed
≈ −2.2 h of "latency"). So the phone uses the sensor source only as the initial
guess (pongs before the first frame use it), and on the first encoded frame of
each stream compares its pts with `System.nanoTime()/1000` and
`elapsedRealtimeNanos()/1000` read at that moment: the clock the pts is closest
to wins, provided the pts is at most 300 ms ahead of it (otherwise the guess
stays). That clock answers every later pong and is named in `started.clock`,
which therefore goes out with the first encoded frame rather than when the
capture session starts. The PC starts its clock-offset estimate over at every
`started` (earlier pongs may be on the other clock), and as a last line of
defence drops any latency sample below 0 or above 10 s (warning "latency sample
out of range — clock domains disagree" at most once a minute), so `status`
shows `-` rather than an absurd number.

`start` while streaming with the same parameters is a no-op; with different
parameters → restart (new SSRC). Unknown `"t"` values are ignored (forward
compatibility for Plan 3's `keyframe`, `set_bitrate`). Keepalive: PC pings every
1 s; either side drops the connection after 5 s without traffic.

### On-demand logic (PC)

State: `consumer_active` (from usage events) × connection state.

- Subscribe to CLIENT_USAGE **with `V4L2_EVENT_SUB_FL_SEND_INITIAL`** so startup
  learns the current state.
- `count` 0→1: cancel any pending stop; if connected+authenticated and not
  streaming → send `start`.
- `count` 1→0: arm a **10 s** grace timer (config `grace_s`); on expiry → `stop`.
- On (re)connect + auth: if `consumer_active` → `start` immediately.
- While a consumer is active but the phone is not connected: placeholder
  frames continue and the daemon keeps trying to connect.
- **Placeholder (as implemented).** A procedurally drawn colour-bar test card
  (75% bars in SMPTE order over the top two thirds, an 11-step grey ramp, a thin
  row of the bars reversed; BT.601 limited range, bar edges on even x) with a
  black band across the middle (≈ 12% of the frame height) carrying a status
  line in white, from a built-in 5×7 bitmap font scaled so the capitals are
  ≈ 55% of the band (smaller if the line would not fit). The core picks the
  message from its state (pure, unit-tested) and sends it to the video thread
  over the existing control→video channel; each message's card is rendered the
  first time it is shown and then only written (no per-frame work):

  | state | message |
  |---|---|
  | unpaired | `Phone camera not paired - run: phonecam pair` |
  | rejected by the phone | `Phone rejected this PC - run: phonecam pair` |
  | searching / connecting, nothing streamed for the current consumer | `Connecting to phone...` |
  | session lost after streaming to the current consumer | `Phone connection lost - reconnecting...` |
  | connected, consumer active, `start` sent, no `started` yet | `Starting phone camera...` |
  | phone sent `error` or `stopped` (error/thermal), until the next `start`/`started` | `Phone camera error - see phonecam status` |
  | otherwise (idle, or a stream that stalled) | `NO SIGNAL` |
- The daemon always writes frames (placeholder when idle) so the device stays
  listed — unchanged from Plan 1.

### Discovery and reconnection (PC)

- `mdns-sd` browse `_phonecam._tcp`; accept only the instance whose TXT `id`
  equals the paired `phone_id` (unpaired: any, for `phonecam pair`; if several,
  `pair` lists them). Config `phone = "<ip>"` skips mDNS.
- Connect with backoff 1 s → 2 s → 5 s → 10 s (cap). Re-resolve via mDNS on every
  retry (phone IP can change by DHCP).
- Suspend/resume: connection dies by keepalive timeout → normal reconnect.

### Latency measurement (PC)

- Clock offset from ping/pong: keep the pong with the smallest RTT in a sliding
  60 s window; `offset = phone_us − (pc_send + rtt/2)`.
- Frame capture time on phone clock = RTP timestamp unwrapped × 1000/90 µs
  (same clock domain as `phone_us` — the phone must take `phone_us` from the clock
  named in `started.clock`).
- Per written frame: `latency = pc_write_time − (capture_phone_us − offset)`
  using a PC monotonic clock consistent with the ping send times.
- `phonecam status` shows p50/p95/max over the last 10 s; daemon logs it in the
  5 s stats line. Accuracy is ±(rtt/2) — fine on a LAN (a few ms).

### `phonecam status` (example)

```
phone:    Redmi Note 11 (192.168.1.83)  paired, connected, rtt 4 ms
consumer: active (Firefox) — streaming 1280x720@30
latency:  p50 78 ms  p95 104 ms  max 131 ms   (capture → /dev/video10)
network:  loss 0.0%  frames dropped 0  phone send-queue drops 0
phone:    30.0 fps  4012 kbps  battery 31 °C
```
(Consumer process name not shown.) If the daemon's usage watcher dies, the
consumer line reads "unknown (usage events unavailable; on-demand start/stop is
off — restart the daemon)" instead of a stale state.

Status IPC: unix socket, line-delimited JSON (`status`, `pair`, `forget`,
`start`; one reply per request except `pair`, see above), mode 0600, bound with
umask 077. Path: `$XDG_RUNTIME_DIR/phonecam.sock`; if unset,
`/run/user/$UID/phonecam.sock` only when that directory exists, is owned by us
and is mode 0700; otherwise the commands refuse with a clear error — never a
shared directory such as `/tmp`, where another user could plant the socket. The
daemon replaces an existing file only if it is our own socket and nothing
answers on it. Clients check the daemon's uid with `SO_PEERCRED` before sending
anything (a planted socket could otherwise hand the user a code of its own to
type into the phone).

## Risks

- **mDNS through ufw.** Replies to mDNS queries are multicast to
  224.0.0.251:5353; ufw's default deny may drop them. Mitigations, in order:
  (1) test first; (2) README rule `sudo ufw allow from 192.168.1.0/24 to any port 5353 proto udp`;
  (3) config `phone = "<ip>"` override always works. Check for a running avahi
  daemon owning 5353 (mdns-sd uses SO_REUSEPORT; verify coexistence).
- **Background camera access.** Opening the camera from an FGS (type camera)
  that was started while the activity was visible is allowed on Android 13; must
  be verified on the Redmi with the screen off/locked. If MIUI blocks it, that is
  a finding that pulls part of Plan 5 forward.
- **MIUI kills the idle ReadyService.** Ask the user to lock the app in recents /
  disable battery optimisation (README); real fix is Plan 5.
- **X25519 on Android 13.** `KeyPairGenerator("XDH")` / `KeyAgreement("XDH")`
  exist on API 31+ via Conscrypt; verify. Fallback: a small pure-Kotlin X25519
  (RFC 7748) with test vectors — builder's call if needed.

## Testing approach

- Rust: protocol framing and message (de)serialisation; auth/pair crypto against
  **cross-language test vectors** shared with Kotlin (same pattern as the Plan 1
  packetizer vector); on-demand state machine with injected time and fake
  usage/connection events; clock-offset estimator; an integration test with a
  **fake phone** (Rust test double speaking the protocol over localhost TCP).
- Kotlin JVM: framing, JSON messages, crypto vectors, pairing mode limits,
  ControlServer session state machine (auth, replace session, timeouts).
- On-device (user taps Install once per build): pair, discover, Meet join →
  video, leave → camera off after grace, phone app kill/restart → recovery,
  WiFi off/on → recovery, laptop suspend/resume → recovery, latency in status.

## Success criteria

- After pairing, with the daemon running and the app opened once: selecting
  "Phone Camera" in Meet shows live video within **≤ 2.5 s**, no phone touch, no IP.
- Leaving the call closes the phone camera **10–12 s** later; Teams' join flapping
  doesn't restart the camera.
- A second, unpaired client on the LAN cannot start the camera (auth_fail), and a
  tool sniffing the pairing exchange cannot compute the secret.
- `phonecam status` reports capture→loopback latency; record p50/p95 in a findings
  update (spec target p50 < 100 ms, p95 < 150 ms).
- Phone reboot (+ app reopen), app force-stop + reopen, WiFi blip, laptop
  suspend/resume: streaming resumes automatically if a call is still using the camera.

## Decided by the user

- Plan 2 scope and outline as presented on 2026-11-26 (approved: "continue").
- (From parent spec) phone is the control server; LAN only; pairing-code security;
  no video encryption in v1.
- Pairing direction (final review, 2026-11-26): the PC shows the code, the user
  types it on the phone, the phone compares — so the code authenticates the PC to
  the phone, not only the phone to the PC.

## Calls made by Claude (user can override)

- Single `phonecam` binary with subcommands; systemd user unit.
- Control port 5005; JSON length-prefixed framing; ping 1 s / timeout 5 s.
- X25519 + HKDF + 6-digit confirmation code; pairing mode 2 min / 3 attempts;
  one pairing connection per window.
- Pairing via commit-then-reveal (fixes an offline code-grinding MITM in the first draft); pairing run by the daemon, `phonecam pair` is a socket client; unpaired daemon doesn't connect.
- No auto-restart after an error/thermal stop until the next consumer 0→1; `thermal` reserved (Plan 5).
- Phone keeps streaming ≤10 s after losing the control connection (same IP only;
  a new controller from another IP or a new pairing stops it at once).
- Unauthenticated admission caps: 4 per IP, 16 total with eviction of the oldest
  unauthenticated non-pairing connection.
- Grace period 10 s; immediate start on usage 0→1; start on reconnect if active.
- Manual-IP mode and the resolution toggle removed from the phone UI; resolution
  comes from the PC's `start`.
- Pairing secret in app-private prefs and `~/.config/phonecam/pairing.json` (0600).
- Status over a unix socket (path rule and `SO_PEERCRED` check above).

## Left to the builder

- Module layout inside `receiver/` (suggested: `control/`, `discovery.rs`,
  `ondemand.rs`, `latency.rs`, `status.rs`, `pairing.rs`) and in the app.
- Async runtime choice on the PC (threads vs tokio) — keep the video path
  (UDP→decode→write) on its own thread, unaffected by control I/O.
- Placeholder appearance for "phone not connected" (decided: see *Placeholder
  (as implemented)* above).
- Exact backoff numbers, log wording.
