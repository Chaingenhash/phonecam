# phonecam Plan 2 — Control, Discovery, Pairing, On-demand — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The PC daemon finds the paired phone on the LAN, authenticates over a TCP/JSON control channel, opens the phone camera only while a consumer streams from `/dev/video10` (10 s grace), and reports capture→loopback latency.

**Architecture:** Rust `phonecam` binary (renamed from `phonecam-receiver`) with subcommands; the daemon keeps Plan 1's UDP→decode→write loop on its own thread and adds threads for discovery, the control session, the usage watcher and a unix status socket, coordinated through `std::sync::mpsc` (no async runtime). Pure, unit-tested cores (`proto`, `crypto`, `ondemand`, `latency`) are wired by thin I/O shells. The Android app gains a ReadyService (camera closed until `start`) with a TCP control server, NSD advertising and a pure `ControlSession` state machine.

**Tech Stack:** Rust 1.98 (+ `serde`/`serde_json`, `mdns-sd` 0.22, `x25519-dalek` 3, `hkdf` 0.13, `hmac` 0.13, `sha2` 0.11, `rand`, `hex`, `toml`); Kotlin/Android (AGP 9.2.1, minSdk 33), `org.json` (+ `testImplementation("org.json:json:20240303")` because android.jar stubs it on the JVM), `javax.crypto.Mac`/`MessageDigest`, pure-Kotlin X25519.

**Spec:** `docs/superpowers/specs/2026-11-26-phonecam-plan2-control-design.md` (parent: `docs/superpowers/specs/2026-11-25-phonecam-design.md`; Plan 1 results: `docs/findings/2026-11-pipewire-and-latency.md`).

## Global Constraints

- Control: TCP port **5005** on the phone; framing = 4-byte big-endian length + UTF-8 JSON object, **max 65536 bytes**; framing/JSON error closes the connection; every message has `"t"`; times are integer microseconds; unknown `"t"` ignored.
- mDNS service type `_phonecam._tcp.local.`, TXT keys `v=1`, `id=<phone_id 32 hex>`, `name=<model>`.
- Ping every **1 s**; either side drops the connection after **5 s** without traffic. Unauthenticated phone-side connections closed after **5 s**.
- Grace period **10 s** (config `grace_s`); start immediately on usage 0→1; start on (re)auth if a consumer is active; after `stopped`/`error` with reason ≠ `requested`, no auto-restart until the next usage 0→1 or a `start` socket command.
- Phone keeps streaming ≤ **10 s** after losing its authenticated controller, to the same IP; `start` with identical parameters while streaming = no-op.
- Pairing: commit-then-reveal X25519; `K = HKDF-SHA256(ikm=shared, salt=nonce_bytes, info="phonecam-v1 pair" ‖ pc_pub ‖ phone_pub)` → 64 B (`secret`=0..32, `confirm_key`=32..64); `code = u32_be(HMAC-SHA256(confirm_key,"code")[0..4]) mod 1_000_000`, 6 digits zero-padded; commit = `SHA-256("phonecam-v1 commit" ‖ pc_pub)`; pairing mode **2 min**, **3** failed confirms.
- Auth: `mac_pc = HMAC-SHA256(secret, "phonecam-v1 auth-pc" ‖ nonce ‖ pc_nonce)`; `mac_phone = HMAC-SHA256(secret, "phonecam-v1 auth-phone" ‖ pc_nonce ‖ nonce)`. Nonces are 32 random bytes, sent as lowercase hex; MACs/keys/commits lowercase hex. HMAC/HKDF inputs use the raw bytes (decoded hex), labels as ASCII.
- Paths: config `~/.config/phonecam/config.toml`; pairing `~/.config/phonecam/pairing.json` mode **0600**; status socket `$XDG_RUNTIME_DIR/phonecam.sock`.
- Video path (UDP→decode→write) stays on its own thread; control I/O must never block it. Plan 1 defaults unchanged (5004, 1280×720@30, 4 Mbps, `/dev/video10`).
- Binary name **`phonecam`**; subcommands `daemon`, `pair`, `status [--json]`, `forget`, `start`.
- Android: applicationId `io.github.chaingenhash.phonecam`, log tag `phonecam`; MIUI requires the user to tap Install for every `installDebug`.

## Review Focus

1. **Control connection drops mid-call (WiFi blip, laptop suspend)** → daemon reconnects with backoff, re-auths and, if a consumer is still active, video resumes without restarting the daemon. (Task 7 test `reconnect_resumes_streaming`.)
2. **Phone app restarted while a call is active** (new session, new SSRC) → daemon re-auths and sends `start`; frames resume. (Task 7 test `phone_restart_restarts_stream`.)
3. **Phone forgot the PC / wrong secret** → `auth_fail`; daemon status shows `rejected`, retries no faster than the backoff cap, never crashes. (Task 5 test `auth_fail_is_reported_and_backed_off`.)
4. **Teams join flapping** (1/0/1/0/1 within seconds) → exactly one `start`, no `stop`. (Task 3 test `flapping_sends_single_start`.)
5. **Unauthenticated LAN client sends `start`** → camera never opens; connection closed. (Task 9 test `start_before_auth_is_rejected`.)

---

## File Structure

```
receiver/
  Cargo.toml                    rename package/bin to phonecam; new deps
  src/lib.rs                    + pub mod control; ondemand; latency; discovery; config; status
  src/control/mod.rs            pub mod proto; crypto; client; pairing
  src/control/proto.rs          Msg enum, read_msg/write_msg framing
  src/control/crypto.rs         auth MACs, pairing KDF/code/commit/confirm
  src/control/client.rs         Session: connect, auth, ping, send, events
  src/control/pairing.rs        PC side of the pairing exchange
  src/ondemand.rs               OnDemand state machine (pure)
  src/latency.rs                ClockSync, RtpClock, LatencyStats (pure)
  src/discovery.rs              mdns-sd browse → PhoneEndpoint
  src/config.rs                 Config + PairingStore (load/save 0600)
  src/status.rs                 unix-socket server/client, request/response types
  src/daemon.rs                 wiring: threads + channels
  src/main.rs                   clap subcommands
  src/sink.rs                   watch_client_usage → SEND_INITIAL + callback
  tests/fake_phone/mod.rs       Rust test double of the phone protocol
  tests/control_e2e.rs, tests/daemon_e2e.rs
docs/test-vectors/pairing-v1.json   shared Rust/Kotlin crypto vectors
packaging/systemd/phonecam.service
android/app/src/main/java/io/github/chaingenhash/phonecam/
  control/Proto.kt, control/X25519.kt, control/Crypto.kt,
  control/ControlSession.kt, control/ControlServer.kt, control/Advertiser.kt
  ReadyService.kt (replaces StreamService.kt), MainActivity.kt, Prefs.kt
android/app/src/test/.../control/{ProtoTest,X25519Test,CryptoTest,ControlSessionTest}.kt
```

---

### Task 1: Rust control protocol framing and messages

**Files:** Create `receiver/src/control/mod.rs`, `receiver/src/control/proto.rs`; modify `receiver/Cargo.toml` (package + bin name `phonecam`; add `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`), `receiver/src/lib.rs`, `README.md`/packaging references to `phonecam-receiver` → `phonecam daemon` (main.rs gets a `daemon` subcommand carrying Plan 1's flags unchanged; other subcommands land in Task 8).

**Interfaces — Produces:**
```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
  Hello { v: u32, phone_id: String, name: String, paired: bool, nonce: String },
  Auth { pc_id: String, pc_nonce: String, mac: String }, AuthOk { mac: String }, AuthFail,
  PairStart { pc_id: String, pc_name: String, pc_commit: String },
  PairPub { phone_pub: String }, PairReveal { pc_pub: String },
  PairConfirm { mac: String }, PairOk { mac: String }, PairAbort, PairRefused,
  Start { width: u32, height: u32, fps: u32, bitrate: u32, udp_port: u16 }, Stop,
  Ping { pc_us: i64 }, Pong { pc_us: i64, phone_us: i64 },
  Started { ssrc: u32, clock: String }, Stopped { reason: String }, Error { msg: String },
  Stats { fps: f32, kbps: u32, dropped_aus: u64, battery_c: f32 },
  #[serde(other)] Unknown,
}
pub const MAX_FRAME: usize = 65536;
pub fn write_msg(w: &mut impl Write, m: &Msg) -> io::Result<()>;
pub fn read_msg(r: &mut impl Read) -> io::Result<Msg>;   // InvalidData on oversize/bad JSON/missing "t"
```
- [ ] **Step 1: Failing tests** (`proto.rs`): `roundtrip_all_variants` (every variant write→read equal); `frame_is_be_length_prefixed` (`Ping{pc_us:1}` bytes start with `00 00 00 11` and body `{"t":"ping","pc_us":1}`); `oversize_rejected` (length 65537 → InvalidData, body not read); `unknown_type_is_unknown` (`{"t":"keyframe"}` → `Msg::Unknown`); `missing_t_is_error`; `bad_json_is_error`.
- [ ] **Step 2:** `cargo test proto` → FAIL. **Step 3:** implement. **Step 4:** PASS; `cargo test` all green (renamed binary). **Step 5:** Commit `feat(receiver): control protocol framing; rename binary to phonecam`.

### Task 2: Crypto + shared test vectors

**Files:** Create `receiver/src/control/crypto.rs`, `docs/test-vectors/pairing-v1.json`; deps `x25519-dalek = { version = "3", features = ["static_secrets"] }`, `hkdf`, `hmac`, `sha2`, `hex`, `rand`.

**Interfaces — Produces:**
```rust
pub type Key32 = [u8; 32];
pub fn auth_mac_pc(secret: &Key32, nonce: &[u8;32], pc_nonce: &[u8;32]) -> [u8;32];
pub fn auth_mac_phone(secret: &Key32, nonce: &[u8;32], pc_nonce: &[u8;32]) -> [u8;32];
pub fn verify(expected: &[u8;32], got_hex: &str) -> bool;            // constant-time
pub fn commit(pc_pub: &[u8;32]) -> [u8;32];
pub struct PairKeys { pub secret: Key32, pub confirm_key: Key32 }
pub fn derive_pair_keys(shared: &[u8;32], nonce: &[u8;32], pc_pub: &[u8;32], phone_pub: &[u8;32]) -> PairKeys;
pub fn pair_code(confirm_key: &Key32) -> String;                     // "004213"
pub fn confirm_mac(confirm_key: &Key32, label: &str) -> [u8;32];    // labels "pc-confirm" / "phone-confirm"
```
- [ ] **Step 1: Failing tests:** `x25519_rfc7748_vector` (RFC 7748 §6.1 Alice/Bob keys → shared `4a5d9d5b…`); `vectors_file_matches` — load `docs/test-vectors/pairing-v1.json` and assert every field. The vector file uses fixed inputs: `pc_priv = 0x01×32`, `phone_priv = 0x02×32`, `nonce = 0x03×32`, `pc_nonce = 0x04×32`, `secret` = derived; it records `pc_pub, phone_pub, shared, commit, secret, confirm_key, code, pc_confirm, phone_confirm, mac_pc, mac_phone` (hex). Generate expected values once with this implementation, then hard-code them in the file (Kotlin asserts the same file in Task 9 — copy it to `android/app/src/test/resources/pairing-v1.json` or read via relative path; implementer's choice).
- [ ] **Step 2:** FAIL. **Step 3:** implement. **Step 4:** PASS. **Step 5:** Commit `feat(receiver): pairing and auth crypto with shared vectors`.

### Task 3: On-demand state machine

**Files:** Create `receiver/src/ondemand.rs`.

**Interfaces — Produces:**
```rust
#[derive(Debug, Clone, Copy, PartialEq)] pub enum Command { Start, Stop }
pub struct OnDemand { /* grace, consumer_active, session_ready, streaming, blocked, stop_at */ }
impl OnDemand {
  pub fn new(grace: Duration) -> Self;
  pub fn on_usage(&mut self, count: u32, now: Instant);
  pub fn on_session(&mut self, ready: bool);                 // authenticated + connected
  pub fn on_phone_started(&mut self);
  pub fn on_phone_stopped(&mut self, requested: bool);       // false → blocked until next usage 0→1
  pub fn on_manual_start(&mut self);                         // clears blocked
  pub fn poll(&mut self, now: Instant) -> Option<Command>;   // at most one command per call
  pub fn consumer_active(&self) -> bool;
}
```
Semantics: `Start` when consumer active ∧ session ready ∧ ¬streaming ∧ ¬start already sent ∧ ¬blocked; `Stop` when ¬consumer for ≥ grace ∧ streaming/start sent. Session loss resets "start sent"/streaming (phone keeps its own 10 s window; a new `start` after re-auth is a no-op on the phone).
- [ ] **Step 1: Failing tests:** `usage_starts_immediately`; `stop_after_grace` (0 at t, no Stop at t+9.9 s, Stop at t+10 s); `flapping_sends_single_start` (1,0,1,0,1 within 23 s → exactly one Start, no Stop); `reconnect_with_active_consumer_starts`; `no_start_without_session`; `error_stop_blocks_until_next_usage` (stopped(false) → no Start despite active; usage 0→1 → Start); `manual_start_unblocks`; `session_loss_then_ready_resends_start`.
- [ ] **Steps 2–5:** FAIL → implement → PASS → commit `feat(receiver): on-demand start/stop state machine`.

### Task 4: Clock sync and latency

**Files:** Create `receiver/src/latency.rs`.

**Interfaces — Produces:**
```rust
pub struct ClockSync { /* window 60 s of (rtt, offset_us) */ }
impl ClockSync { pub fn new() -> Self;
  pub fn on_pong(&mut self, pc_send_us: i64, pc_recv_us: i64, phone_us: i64);
  pub fn offset_us(&self) -> Option<i64>;          // phone − pc, from min-RTT sample in last 60 s
  pub fn rtt_us(&self) -> Option<i64>; }
pub struct RtpClock { /* last ts, wraps */ }
impl RtpClock { pub fn new() -> Self; pub fn reset(&mut self);
  pub fn capture_us(&mut self, rtp_ts: u32) -> i64; }   // unwrapped ts × 1000 / 90
pub struct LatencyStats { /* ring of (pc_us, latency_us) last 10 s */ }
impl LatencyStats { pub fn record(&mut self, pc_us: i64, latency_us: i64);
  pub fn summary(&self, now_us: i64) -> Option<(i64,i64,i64)>; } // p50,p95,max over last 10 s
pub fn mono_us() -> i64;   // PC monotonic clock (CLOCK_MONOTONIC) in µs — used for ping send/recv and frame write times
```
Note `pc_us` in `Ping` is `mono_us()`. The pipeline must expose the RTP timestamp of each written frame: add `pub fn last_written_rtp_ts(&self) -> Option<u32>` to `Pipeline` (set when a decoded frame is written).
- [ ] **Step 1: Failing tests:** `offset_from_min_rtt` (samples rtt 10/2/8 ms → offset from the 2 ms one); `old_samples_expire` (sample older than 60 s ignored); `rtp_unwrap` (0xFFFF_FF00 then 0x0000_0100 → monotonic increasing µs); `percentiles` (100 samples 1..100 ms → p50 50 ms, p95 95 ms, max 100 ms); `pipeline_reports_rtp_ts` (pipeline_e2e: after a frame written, `last_written_rtp_ts()` == that AU's ts).
- [ ] **Steps 2–5:** → commit `feat(receiver): clock sync and latency stats`.

### Task 5: Control session client + fake phone

**Files:** Create `receiver/src/control/client.rs`, `receiver/tests/fake_phone/mod.rs`, `receiver/tests/control_e2e.rs`.

**Interfaces:**
- Consumes: `Msg`, `read_msg/write_msg` (T1); crypto (T2).
- Produces:
```rust
pub enum SessionEvent { Authenticated, AuthRejected, Started { ssrc: u32, clock: String },
  Stopped { reason: String }, PhoneError(String), Pong { pc_send_us: i64, pc_recv_us: i64, phone_us: i64 },
  Stats { fps: f32, kbps: u32, dropped_aus: u64, battery_c: f32 }, Closed(String) }
pub struct SessionHandle { /* sender to writer thread */ }
impl SessionHandle { pub fn send(&self, m: Msg) -> io::Result<()>; pub fn close(&self); pub fn peer_ip(&self) -> IpAddr; }
pub fn connect_session(addr: SocketAddr, pc_id: &str, secret: &Key32,
    events: mpsc::Sender<SessionEvent>) -> io::Result<SessionHandle>;
// spawns reader + pinger threads; reader emits events; pinger sends Ping every 1 s; 5 s silence → Closed
```
Fake phone (tests): `FakePhone::spawn(paired_secret: Option<Key32>, pairing_mode: bool) -> FakePhone` listening on 127.0.0.1:0 with `addr()`, `received() -> Vec<Msg>`, `drop_connection()`, `send(Msg)`; implements hello/auth/pair/pong/start→started/stop→stopped per spec.
- [ ] **Step 1: Failing tests** (`control_e2e.rs`): `authenticates_and_pongs` (Authenticated then Pong events); `auth_fail_is_reported_and_backed_off` (wrong secret → AuthRejected; daemon-side backoff is Task 7 — here assert event only); `fake_phone_rejects_bad_mac`; `silence_closes_session` (fake phone stops responding → Closed within 5–6 s); `start_stop_roundtrip` (send Start → Started event; Stop → Stopped{reason:"requested"}).
- [ ] **Steps 2–5:** → commit `feat(receiver): control session client with fake-phone tests`.

### Task 6: Discovery, config, pairing store, PC pairing exchange

**Files:** Create `receiver/src/discovery.rs`, `receiver/src/config.rs`, `receiver/src/control/pairing.rs`; deps `mdns-sd = "0.22"`, `toml = "0.9"` (or current), `hostname` via `libc::gethostname`.

**Interfaces — Produces:**
```rust
pub struct PhoneEndpoint { pub phone_id: String, pub name: String, pub addr: SocketAddr }
pub fn parse_txt(props: &HashMap<String,String>) -> Option<(String /*id*/, String /*name*/)>; // requires v=1
pub fn browse(tx: mpsc::Sender<PhoneEndpoint>) -> anyhow::Result<mdns_sd::ServiceDaemon>;
#[derive(Deserialize, Default)] pub struct Config { pub width: Option<u32>, pub height: Option<u32>,
  pub grace_s: Option<u64>, pub phone: Option<String>, pub control_port: Option<u16> }
pub fn load_config(path: &Path) -> anyhow::Result<Config>;      // missing file → Default
#[derive(Serialize, Deserialize, Clone)] pub struct Pairing { pub pc_id: String, pub phone_id: String, pub phone_name: String, pub secret_b64: String }
pub fn load_pairing(path: &Path) -> anyhow::Result<Option<Pairing>>;
pub fn save_pairing(path: &Path, p: &Pairing) -> anyhow::Result<()>;   // creates dir, writes 0600 atomically
pub struct PairingInProgress { /* stream, keys, code */ }
pub fn pair_begin(addr: SocketAddr, pc_id: &str, pc_name: &str) -> anyhow::Result<PairingInProgress>; // hello→pair_start→pair_pub→pair_reveal
impl PairingInProgress { pub fn code(&self) -> &str;
  pub fn confirm(self, typed: &str) -> anyhow::Result<Pairing>; } // mismatch → sends pair_abort, Err("code mismatch")
```
`pc_id`: random 16-byte hex, generated once and kept in `pairing.json` (reused on re-pair). Config `phone = "ip"` → endpoint with `control_port` (default 5005), phone_id from `hello`.
- [ ] **Step 1: Failing tests:** `parse_txt_requires_v1`; `config_missing_is_default`; `pairing_saved_0600` (mode bits == 0o600, roundtrip); `pair_with_fake_phone` (fake phone in pairing mode: `pair_begin` code == fake phone's displayed code; `confirm(code)` → Pairing whose secret authenticates via `connect_session`); `pair_wrong_code_aborts` (fake phone saw `PairAbort`); `pair_refused_outside_pairing_mode`; `reveal_must_match_commit` (fake phone variant that checks — a tampered reveal → `PairAbort` from phone).
- [ ] **Steps 2–5:** → commit `feat(receiver): discovery, config and pairing`.

### Task 7: Daemon wiring (on-demand, reconnect, latency, UDP source filter)

**Files:** Create `receiver/src/daemon.rs`, `receiver/tests/daemon_e2e.rs`; modify `receiver/src/sink.rs` (`watch_client_usage(dev: &File, on_count: impl FnMut(u32))` subscribing with `V4L2_EVENT_SUB_FL_SEND_INITIAL` = 1), `receiver/src/main.rs` (daemon subcommand → `daemon::run`).

**Interfaces:**
- Consumes: T1–T6, Plan 1 `Pipeline`, `LoopbackSink`, `watch_client_usage`.
- Produces:
```rust
pub enum DaemonInput { Usage(u32), Endpoint(PhoneEndpoint), Session(SessionEvent), Status(StatusRequest, mpsc::Sender<StatusReply>) }
pub struct DaemonConfig { pub width: u32, pub height: u32, pub fps: u32, pub bitrate: u32, pub udp_port: u16,
  pub grace: Duration, pub phone_override: Option<SocketAddr>, pub pairing_path: PathBuf }
pub struct DaemonCore { /* OnDemand, ClockSync, LatencyStats, session state, backoff */ }
impl DaemonCore { pub fn new(cfg: DaemonConfig, pairing: Option<Pairing>) -> Self;
  pub fn handle(&mut self, input: DaemonInput, now: Instant) -> Vec<Action>;
  pub fn tick(&mut self, now: Instant) -> Vec<Action>;
  pub fn status(&self) -> StatusReply; }
pub enum Action { Connect(SocketAddr), Send(Msg), CloseSession, AllowSource(Option<IpAddr>), ResetRtpClock }
pub fn run(cfg: DaemonConfig, device: &Path) -> anyhow::Result<()>; // threads: video loop, usage watcher, discovery, session, status socket; one control thread owns DaemonCore
```
Backoff: 1, 2, 5, 10 s cap; after `AuthRejected` the state is `rejected` and retries use the cap. The video thread drops datagrams whose source IP ≠ the allowed phone IP (`AllowSource`). Latency: on each written frame, video thread sends `(mono_us(), last_written_rtp_ts)` to the control thread (bounded channel, `try_send`, drop on full — never block video).
- [ ] **Step 1: Failing tests** (`daemon_e2e.rs`, `DaemonCore` driven with injected time + `FakePhone` for the I/O variant where needed): `usage_triggers_start_and_grace_stop`; `reconnect_resumes_streaming` (active consumer, session Closed → Connect after backoff → Authenticated → Send(Start)); `phone_restart_restarts_stream` (Closed + new hello/new SSRC → Start, ResetRtpClock); `unpaired_daemon_does_not_connect` (Endpoint arrives, pairing None → no Connect); `rejected_backs_off_at_cap`; `source_filter_follows_session`; `latency_reported_in_status` (pongs + frame times → status p50 set).
- [ ] **Step 2:** FAIL. **Step 3:** implement. **Step 4:** PASS; `cargo clippy --all-targets` clean.
- [ ] **Step 5:** Commit `feat(receiver): daemon with on-demand streaming and reconnection`.

### Task 8: Status socket, CLI subcommands, systemd unit

**Files:** Create `receiver/src/status.rs`, `packaging/systemd/phonecam.service`; modify `receiver/src/main.rs`, `receiver/src/daemon.rs` (status + pair + forget + start requests), `README.md`.

**Interfaces — Produces:** line-delimited JSON over `$XDG_RUNTIME_DIR/phonecam.sock` (mode 0600):
```rust
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum StatusRequest { Status, Pair { phone_id: Option<String> }, PairCode { code: String }, Forget, Start }
#[serde(tag = "r", rename_all = "snake_case")]
pub enum StatusReply { Status(StatusSnapshot), Phones { phones: Vec<(String,String,String)> /* id,name,ip */ },
  AwaitingCode, Paired { phone_name: String }, Error { msg: String }, Ok }
pub struct StatusSnapshot { pub phone: Option<String>, pub phone_ip: Option<String>, pub paired: bool,
  pub connection: String /* "unpaired"|"searching"|"connecting"|"connected"|"rejected" */, pub rtt_ms: Option<f64>,
  pub consumer_active: bool, pub streaming: bool, pub resolution: String,
  pub latency_ms: Option<(f64,f64,f64)>, pub loss_pct: f64, pub frames_dropped: u64,
  pub phone_fps: Option<f32>, pub phone_kbps: Option<u32>, pub phone_dropped_aus: Option<u64>, pub battery_c: Option<f32> }
```
CLI: `phonecam status [--json]` prints the spec's text layout (or JSON); `phonecam pair [--phone ID]` → if `Phones` reply, list and exit asking for `--phone`; on `AwaitingCode` prompt "Enter the 6-digit code shown on the phone:" and send `PairCode`; `phonecam forget`; `phonecam start`. Daemon not running → "phonecam daemon is not running (systemctl --user start phonecam)" exit 1. Unit: `ExecStart=%h/.cargo/bin/phonecam daemon`, `Restart=on-failure`, `RestartSec=2`, `WantedBy=default.target`. README: install (`cargo install --path receiver`), `systemctl --user enable --now phonecam`, pairing steps, mDNS ufw rule `sudo ufw allow from 192.168.1.0/24 to any port 5353 proto udp`, config override.
- [ ] **Step 1: Failing tests:** `status_roundtrip_over_socket` (temp socket path, fake core replying a snapshot); `cli_formats_status` (snapshot → text contains `latency:  p50 78 ms`); `cli_daemon_not_running_message`; `pair_flow_over_socket` (daemon core + FakePhone pairing mode: Pair → AwaitingCode → PairCode(correct) → Paired, pairing.json written).
- [ ] **Steps 2–5:** → commit `feat(receiver): status socket, pair/status/forget CLI, systemd unit`.

### Task 9: Android protocol, X25519, crypto, ControlSession

**Files:** Create `control/Proto.kt`, `control/X25519.kt`, `control/Crypto.kt`, `control/ControlSession.kt` + tests; `android/app/build.gradle.kts` add `testImplementation("org.json:json:20240303")`.

**Interfaces — Produces:**
```kotlin
object Proto { const val MAX_FRAME = 65536
  fun write(out: OutputStream, msg: JSONObject); fun read(inp: InputStream): JSONObject }  // IOException on violations
object X25519 { fun publicKey(priv: ByteArray): ByteArray; fun shared(priv: ByteArray, peerPub: ByteArray): ByteArray }  // RFC 7748, clamping
object Crypto { fun authMacPc(secret, nonce, pcNonce): ByteArray; fun authMacPhone(...): ByteArray
  fun commit(pcPub): ByteArray; fun derivePairKeys(shared, nonce, pcPub, phonePub): Pair<ByteArray,ByteArray>
  fun pairCode(confirmKey): String; fun confirmMac(confirmKey, label: String): ByteArray; fun eq(a,b): Boolean }
sealed interface SessionAction { data class Reply(val msg: JSONObject); object Close
  data class StartCamera(val width:Int,val height:Int,val fps:Int,val bitrate:Int,val udpPort:Int,val peerIp:String)
  object StopCamera; data class ShowCode(val code:String); data class SavePairing(val pcId:String,val pcName:String,val secret:ByteArray) }
class ControlSession(phoneId: String, name: String, pairing: StoredPairing?, pairingModeUntilMs: Long?, rng: SecureRandom, peerIp: String) {
  fun hello(): JSONObject
  fun onMessage(msg: JSONObject, nowMs: Long): List<SessionAction>
  val authenticated: Boolean }
```
- [ ] **Step 1: Failing tests:** `X25519Test.rfc7748` (same RFC vector as Task 2); `CryptoTest.matchesSharedVectors` (reads `pairing-v1.json`, asserts every field); `ProtoTest` (roundtrip, BE length, oversize rejected); `ControlSessionTest`: `authOkWithRightMac`, `authFailWithWrongMac`, `start_before_auth_is_rejected` (→ Close, no StartCamera), `startAfterAuthStartsCamera`, `pairStartRefusedOutsidePairingMode`, `pairRevealMismatchAborts`, `pairHappyPathShowsCodeAndSaves` (ShowCode == vector code; SavePairing secret == vector secret), `threeBadConfirmsEndPairingMode`, `unknownTypeIgnored`.
- [ ] **Steps 2–5:** `./gradlew testDebugUnitTest` → commit `feat(android): control protocol, X25519 pairing and session state machine`.

### Task 10: Android ReadyService, control server, NSD, UI

**Files:** Create `control/ControlServer.kt`, `control/Advertiser.kt`, `ReadyService.kt`, `Prefs.kt`; delete `StreamService.kt`; modify `MainActivity.kt`, `AndroidManifest.xml` (`ACCESS_NETWORK_STATE`, `CHANGE_WIFI_MULTICAST_STATE`), `CameraStreamer.kt` (stats callback; `phone_us` clock helper).

**Interfaces:**
- Consumes: Task 9; Plan 1 `CameraStreamer(ctx, StreamConfig)`.
- Produces: `ReadyService` (FGS type camera; notification "Ready" / "Streaming to <pc>" / "Not paired"); `ControlServer(port=5005, sessionFactory, onAction)` — accept loop thread; one authenticated session; new authenticated session replaces old; pairing connection allowed alongside; 5 s unauthenticated timeout; on authenticated-controller loss keep camera ≤10 s then StopCamera; `Advertiser` (NsdManager `_phonecam._tcp`, TXT v/id/name, re-register on network change); `Prefs` (`phoneId` random 16-byte hex on first run; pairing `{pcId, pcName, secretB64}`).
- `pong.phone_us`: `SystemClock.elapsedRealtimeNanos()/1000` if `SENSOR_INFO_TIMESTAMP_SOURCE == REALTIME` else `System.nanoTime()/1000`; `started.clock` = `"realtime"`/`"monotonic"`.
- Stats every 2 s while streaming: fps, kbps, `dropped_aus` (SendQueue), `battery_c` (`BatteryManager` EXTRA_TEMPERATURE/10).
- MainActivity: status line, paired PC name, **Pair new PC** (2 min pairing mode, code shown large), **Forget PC**; adb extras `--ez ready true` / `--ez quit true`. Manual-IP UI and resolution toggle removed.
- [ ] **Step 1:** `./gradlew testDebugUnitTest assembleDebug` pass (new pure helpers get JVM tests, e.g. `ReplaceSessionPolicyTest`, `KeepAliveWindowTest` if extracted).
- [ ] **Step 2: On-device (controller coordinates install — user taps Install; implementer must NOT run installDebug/pm grant):** start ready mode; from the PC `nc` won't do the binary framing — use `phonecam` (after Task 8) or a small `cargo run --example` client. Verify: mDNS visible (`avahi-browse -rt _phonecam._tcp` if available, else the daemon's discovery log), `pair` succeeds with the code on screen, `start` opens the camera **with the screen off** (Risk: background camera), `stop` closes it.
- [ ] **Step 3:** Commit `feat(android): ready mode with control server, NSD advertising and pairing UI`.

### Task 11: End-to-end on hardware, findings

**Files:** Modify `docs/findings/2026-11-pipewire-and-latency.md` (new section "Plan 2 results") or create `docs/findings/2026-11-plan2-control.md`; README touch-ups.

Controller + user (human-in-the-loop), daemon via `systemctl --user`:
- [ ] Pair via `phonecam pair`. Meet in Firefox: time-to-video after selecting "Phone Camera" (target ≤ 2.5 s); leave → phone camera closed after 10–12 s (`adb shell dumpsys media.camera`); Teams join flapping → single start (daemon log).
- [ ] Unpaired second client (`phonecam` with another `XDG_CONFIG_HOME`) → `auth_fail`, camera stays closed.
- [ ] Recovery: phone app force-stop + reopen; WiFi off/on on phone; laptop suspend/resume — streaming resumes during an active call without touching the daemon.
- [ ] `phonecam status` latency p50/p95/max over a 2-minute call; compare with target (p50 < 100 ms, p95 < 150 ms).
- [ ] mDNS through ufw: works as-is or needs the 5353 rule (record which).
- [ ] Commit `docs: Plan 2 results`.
