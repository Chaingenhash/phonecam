# phonecam Plan 1 — End-to-end MVP slice — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Phone streams its back camera as H.264/RTP over WiFi to a Rust receiver that writes it into a v4l2loopback device, and Google Meet in Firefox shows it as "Phone Camera".

**Architecture:** Kotlin app (Camera2 → hardware MediaCodec H.264 → RFC 6184 RTP → UDP) sends to a fixed `host:port` typed into the app. Rust daemon (`phonecam-receiver`) receives UDP, depacketizes, decodes with OpenH264, converts I420→YUYV and writes to `/dev/video10`, writing a placeholder frame whenever no stream is arriving. No control channel, discovery, pairing, adaptation or USB yet — those are Plans 2–5.

**Tech Stack:** Rust 1.98 (`openh264` 0.9, `libc`, `clap`, `anyhow`, `log`/`env_logger`); Kotlin, Android Gradle Plugin with Gradle 9.4.1 (cached at `~/.gradle/wrapper/dists/gradle-9.4.1-bin`), JDK 17, Camera2, MediaCodec; v4l2loopback 0.15.4.

**Spec:** `docs/superpowers/specs/2026-11-25-phonecam-design.md`

**Follow-up plans (not in this plan):** 2 = TCP control channel + mDNS + pairing + on-demand start/stop via client-usage events; 3 = loss feedback, keyframe requests, AIMD bitrate/resolution adaptation + scaling; 4 = USB transport via adb; 5 = Device Owner provisioning, boot start, MIUI hardening, thermal.

## Global Constraints

- Phone: Redmi Note 11, Android 13 (SDK 33). `minSdk = 33`; `compileSdk = 36`; `targetSdk = 35`.
- Hardware H.264 encoder only (`MediaCodecInfo.isHardwareAccelerated == true`); fail loudly if none.
- Encoder: `KEY_LOW_LATENCY = 1`, `KEY_PRIORITY = 0`, **no B-frames**, profile **Constrained Baseline** (decision: OpenH264's decoder handles Baseline/Constrained Baseline; this narrows the spec's "Baseline/Constrained High"), CBR, SPS/PPS repeated before every IDR (`KEY_PREPEND_HEADER_TO_SYNC_FRAMES = 1`), `KEY_I_FRAME_INTERVAL = 1` s for this plan (no keyframe requests until Plan 3; bounds freeze after loss to ≤1 s).
- RTP: RFC 6184, payload type 96, 90 kHz clock, single-NAL + FU-A packets, payload ≤ 1200 bytes, marker bit on last packet of each access unit. Default UDP port **5004**.
- Default stream & loopback format: **1280×720 @ 30 fps, 4 Mbps**; `--width/--height` and app settings allow 1920×1080. Loopback format is fixed for the daemon's lifetime and never changes at runtime.
- Loopback device: `/dev/video10`, `card_label="Phone Camera"`, `exclusive_caps=1`, pixel format **YUYV**.
- Receiver adds **no jitter buffer**: reorder tolerance is within the current frame only; packets of an already-emitted frame are dropped.
- No audio. LAN only.
- Rust package/binary name `phonecam-receiver`; Android applicationId `io.github.chaingenhash.phonecam`.

## Review Focus

1. **Packet loss mid-frame** → that frame is not decoded; nothing corrupt is written; subsequent P-frames are dropped until the next IDR; last good frame stays on the device. (Task 2 test `loss_drops_until_idr`.)
2. **Phone restarts its stream** (new SSRC, seq and timestamp reset) → receiver resyncs at the next IDR without a restart. (Task 2 test `ssrc_change_resyncs`.)
3. **RTP sequence wraparound** 65535→0 → not treated as loss. (Task 2 test `seq_wraparound_is_not_loss`.)
4. **No stream / stream stops** → placeholder frames keep being written so Firefox keeps listing the device. (Task 5 test `idle_writes_placeholder`.)
5. **Stream resolution ≠ loopback size** (phone set to 1080p, daemon to 720p) → frame dropped with a rate-limited warning, never a panic or garbage write. (Task 5 test `size_mismatch_is_dropped`.)

---

## File Structure

```
receiver/
  Cargo.toml
  src/lib.rs            module declarations
  src/rtp.rs            RTP header parse
  src/depacketize.rs    RFC 6184 → Annex-B access units, loss/IDR gating
  src/packetize.rs      RFC 6184 packetizer (used by tests; mirrors the Kotlin one)
  src/yuv.rs            I420 → YUYV, placeholder frame
  src/decode.rs         OpenH264 decoder wrapper
  src/sink.rs           FrameSink trait + LoopbackSink (V4L2 ioctls)
  src/pipeline.rs       datagram → sink orchestration, idle placeholder
  src/main.rs           CLI, UDP loop
  tests/testutil/mod.rs test-only OpenH264 encoder helper
  tests/pipeline_e2e.rs
  tests/loopback_hw.rs  #[ignore] hardware test
android/
  settings.gradle.kts, build.gradle.kts, gradle/wrapper/*, gradlew
  app/build.gradle.kts
  app/src/main/AndroidManifest.xml
  app/src/main/java/io/github/chaingenhash/phonecam/
    rtp/AnnexB.kt        split Annex-B into NAL units
    rtp/RtpPacketizer.kt
    stream/StreamConfig.kt
    stream/H264Encoder.kt
    stream/CameraStreamer.kt
    stream/UdpSender.kt
    StreamService.kt
    MainActivity.kt
  app/src/test/java/io/github/chaingenhash/phonecam/rtp/{AnnexBTest,RtpPacketizerTest}.kt
packaging/
  modprobe.d/phonecam.conf
  modules-load.d/phonecam.conf
  udev/70-phonecam.rules
docs/debug/phonecam.sdp
docs/findings/2026-11-pipewire-and-latency.md   (written in Task 9)
```

---

### Task 1: Receiver scaffold + RTP header parsing

**Files:**
- Create: `receiver/Cargo.toml`, `receiver/src/lib.rs`, `receiver/src/rtp.rs`, `.gitignore` (`/receiver/target`, `/android/.gradle`, `/android/build`, `/android/app/build`, `/android/local.properties`)

**Interfaces:**
- Produces:
  ```rust
  pub struct RtpPacket<'a> { pub marker: bool, pub payload_type: u8, pub seq: u16,
                             pub timestamp: u32, pub ssrc: u32, pub payload: &'a [u8] }
  #[derive(Debug, PartialEq)] pub enum RtpError { TooShort, BadVersion, BadPadding }
  impl<'a> RtpPacket<'a> { pub fn parse(buf: &'a [u8]) -> Result<Self, RtpError> }
  ```

- [ ] **Step 1: Write failing tests in `src/rtp.rs` (`#[cfg(test)]`)**
  - `parses_basic_header`: bytes `80 E0 00 2A 00 00 03 E8 DE AD BE EF 65 01` → marker=true, pt=96, seq=42, ts=1000, ssrc=0xDEADBEEF, payload=`[0x65,0x01]`.
  - `skips_csrc_and_extension`: CC=2 and X=1 with a 1-word extension → payload starts after them.
  - `strips_padding`: P=1, last byte 3 → payload excludes 3 bytes.
  - `rejects_short` (<12 bytes) → `TooShort`; `rejects_version_1` → `BadVersion`; padding count > payload → `BadPadding`.
- [ ] **Step 2:** `cd receiver && cargo test rtp` → FAIL (not defined).
- [ ] **Step 3:** Implement `RtpPacket::parse` per RFC 3550 §5.1.
- [ ] **Step 4:** `cargo test rtp` → PASS.
- [ ] **Step 5:** Commit `feat(receiver): RTP header parsing`.

### Task 2: H.264 depacketizer with loss gating

**Files:**
- Create: `receiver/src/depacketize.rs`, `receiver/src/packetize.rs`

**Interfaces:**
- Consumes: `RtpPacket` (Task 1).
- Produces:
  ```rust
  pub struct AccessUnit { pub data: Vec<u8> /* Annex-B, 00 00 00 01 before each NAL */,
                          pub timestamp: u32, pub is_idr: bool }
  pub struct Depacketizer { /* … */ }
  impl Depacketizer {
      pub fn new() -> Self;
      pub fn push(&mut self, pkt: &RtpPacket) -> Option<AccessUnit>;
      pub fn stats(&self) -> DepacketizerStats; // { packets, lost, frames_emitted, frames_dropped }
  }
  ```
  In `src/packetize.rs` (public, so integration tests can use it): `pub fn packetize(au_annexb: &[u8], seq: &mut u16, ts: u32, ssrc: u32) -> Vec<Vec<u8>>` — mirror of the Kotlin packetizer (single NAL ≤1200 B payload, else FU-A; marker on last).

**Algorithm (not determined by the signature):**
- Buffer packets of the *current* timestamp keyed by seq (handles reorder within a frame).
- Frame completes when a packet with marker=1 is held **and** the seq range from the frame's first to marker packet is contiguous; then reassemble (single NAL types 1–23 as-is; FU-A type 28: rebuild header from FU indicator NRI/F + FU header type, concatenate fragments S…E; STAP-A type 24: split) and emit.
- A packet with a newer timestamp while the current frame is incomplete → current frame is **lost**: drop it, set `need_idr = true`, start the new frame.
- Packets with a timestamp older than the last emitted/dropped frame → discard (late).
- Seq comparison uses wrapping arithmetic (`seq.wrapping_sub(prev) as i16`).
- Lost packets between frames (gap in seq across a frame boundary) → `need_idr = true`.
- While `need_idr`, frames are dropped unless `is_idr` (contains NAL type 5); emitting an IDR clears it. The very first frame after `new()` also requires IDR.
- SSRC change → reset all state (including `need_idr = true`).

- [ ] **Step 1: Write failing tests in `src/depacketize.rs` (hand-built NALs, packets from `packetize`)**
  - `single_nal_frame_roundtrip`: SPS+PPS+IDR small NALs, one AU → emitted AU equals input Annex-B, `is_idr = true`.
  - `fu_a_reassembly`: 5000-byte IDR NAL → ≥5 FU-A packets → reassembled bytes identical.
  - `reorder_within_frame`: FU-A packets delivered shuffled → identical output.
  - `loss_drops_until_idr`: IDR, P, P(with one fragment missing), P, IDR → emitted = [IDR, P, IDR]; `stats().frames_dropped == 2`.
  - `first_frame_must_be_idr`: start with P frames → nothing emitted until IDR.
  - `seq_wraparound_is_not_loss`: start seq 65530, 3 frames crossing 65535→0 → all emitted, `lost == 0`.
  - `ssrc_change_resyncs`: frames under SSRC A, then SSRC B starting with seq=0, ts=0, P then IDR → P dropped, IDR emitted.
  - `late_packet_discarded`: packet of an already-emitted ts arrives → no output, no panic.
- [ ] **Step 2:** `cargo test depacketize` → FAIL.
- [ ] **Step 3:** Implement per algorithm above.
- [ ] **Step 4:** `cargo test depacketize` → PASS.
- [ ] **Step 5:** Commit `feat(receiver): RFC 6184 depacketizer with IDR gating`.

### Task 3: YUV conversion and placeholder

**Files:** Create `receiver/src/yuv.rs`

**Interfaces:**
- Produces:
  ```rust
  pub struct I420<'a> { pub width: usize, pub height: usize,
      pub y: &'a [u8], pub u: &'a [u8], pub v: &'a [u8],
      pub y_stride: usize, pub uv_stride: usize }
  pub fn i420_to_yuyv(src: &I420, dst: &mut [u8]); // dst.len() == w*h*2; panics otherwise (caller checks)
  pub fn placeholder_yuyv(width: usize, height: usize) -> Vec<u8>;
  ```
- [ ] **Step 1: Failing tests**
  - `converts_2x2`: Y=[10,20,30,40], U=[100], V=[200] → dst `[10,100,20,200, 30,100,40,200]`.
  - `honours_stride`: y_stride larger than width with junk padding → padding not copied.
  - `placeholder_size_and_not_black`: len == w*h*2, contains Y > 16 (not pure black; content is builder's choice — e.g. dark grey with a lighter centred bar).
- [ ] **Step 2:** `cargo test yuv` → FAIL. **Step 3:** implement (Y0 U Y1 V per pixel pair; chroma row = y/2). **Step 4:** PASS. **Step 5:** Commit `feat(receiver): I420→YUYV and placeholder`.

### Task 4: OpenH264 decoder wrapper

**Files:** Create `receiver/src/decode.rs`; modify `Cargo.toml` (add `openh264 = "0.9"`); create `tests/testutil/mod.rs` with an encoder helper.

**Interfaces:**
- Consumes: `AccessUnit` (Task 2), `I420`/`i420_to_yuyv` (Task 3).
- Produces:
  ```rust
  pub struct Decoder { /* openh264::decoder::Decoder */ }
  impl Decoder {
      pub fn new() -> anyhow::Result<Self>;
      /// Decodes one AU and writes YUYV into `out` if a picture of exactly
      /// (width,height) results. Ok(true)=frame written, Ok(false)=no picture
      /// or size mismatch (logged, rate-limited), Err = decoder error.
      pub fn decode_into(&mut self, au: &AccessUnit, width: usize, height: usize,
                         out: &mut [u8]) -> anyhow::Result<bool>;
  }
  ```
  Test helper: `pub fn encode_test_frames(w: u32, h: u32, n: usize) -> Vec<Vec<u8>>` — OpenH264 encoder, first frame IDR, returns Annex-B AUs.
- [ ] **Step 1: Failing tests (`tests/decode.rs` or in-module)**
  - `decodes_encoded_frames`: encode 5 frames 320×240 of a flat colour (Y=81,U=90,V=240) → each `decode_into(..,320,240,..)` returns `Ok(true)`; centre pixel Y within ±8 of 81.
  - `size_mismatch_returns_false`: encode 320×240, decode with 640×480 target → `Ok(false)`, `out` untouched.
- [ ] **Step 2:** FAIL. **Step 3:** implement; decoder must output immediately (no frame-delay; OpenH264 decodes per call). **Step 4:** PASS. **Step 5:** Commit `feat(receiver): OpenH264 decoder wrapper`.

### Task 5: Pipeline orchestration with idle placeholder

**Files:** Create `receiver/src/sink.rs` (trait only in this task), `receiver/src/pipeline.rs`, `receiver/tests/pipeline_e2e.rs`

**Interfaces:**
- Consumes: Tasks 1–4.
- Produces:
  ```rust
  pub trait FrameSink { fn write_frame(&mut self, yuyv: &[u8]) -> std::io::Result<()>; }
  pub struct PipelineConfig { pub width: usize, pub height: usize,
      pub idle_after: Duration /* 500 ms */, pub placeholder_every: Duration /* 200 ms */ }
  pub struct Pipeline<S: FrameSink> { … }
  impl<S: FrameSink> Pipeline<S> {
      pub fn new(cfg: PipelineConfig, sink: S) -> anyhow::Result<Self>;
      pub fn on_datagram(&mut self, buf: &[u8], now: Instant) -> anyhow::Result<()>;
      pub fn on_tick(&mut self, now: Instant) -> anyhow::Result<()>; // placeholder logic
      pub fn sink(&self) -> &S;
  }
  ```
  Non-RTP/garbage datagrams are counted and ignored (debug log), never an error.
- [ ] **Step 1: Failing tests in `tests/pipeline_e2e.rs`** with `struct VecSink(Vec<Vec<u8>>)`:
  - `stream_frames_reach_sink`: 10 encoded 320×240 frames packetized → `on_datagram` each → sink has 10 frames of len 320*240*2.
  - `idle_writes_placeholder`: no datagrams; `on_tick` at t=0, 250 ms, 500 ms, 700 ms → placeholder written at start (device must have a frame immediately) and then every ≥200 ms; frames equal `placeholder_yuyv`.
  - `no_placeholder_while_streaming`: frames arriving every 33 ms, ticks interleaved → no placeholder written.
  - `size_mismatch_is_dropped`: 320×240 stream into 640×480 pipeline → sink receives only placeholders, no panic.
  - `garbage_ignored`: `on_datagram(&[1,2,3])` → `Ok(())`.
- [ ] **Step 2:** `cargo test --test pipeline_e2e` → FAIL. **Step 3:** implement. **Step 4:** PASS. **Step 5:** Commit `feat(receiver): pipeline with idle placeholder`.

### Task 6: LoopbackSink, CLI binary, packaging

**Files:** Modify `receiver/src/sink.rs` (add `LoopbackSink`); create `receiver/src/main.rs`, `receiver/tests/loopback_hw.rs`, `packaging/modprobe.d/phonecam.conf`, `packaging/modules-load.d/phonecam.conf`, `packaging/udev/70-phonecam.rules`, `README.md` (setup section).

**Interfaces:**
- Produces:
  ```rust
  pub struct LoopbackSink { /* File */ }
  impl LoopbackSink { pub fn open(path: &Path, width: u32, height: u32) -> anyhow::Result<Self>; }
  impl FrameSink for LoopbackSink { /* write(2) whole frame */ }
  ```
  `open` does `VIDIOC_S_FMT` with `type = V4L2_BUF_TYPE_VIDEO_OUTPUT`, `pixelformat = YUYV`, `field = NONE`, `bytesperline = w*2`, `sizeimage = w*h*2`, `colorspace = SRGB`; and `VIDIOC_S_PARM` output timeperframe 1/30. Use `libc::ioctl` with `#[repr(C)]` structs matching `linux/videodev2.h` (verify struct sizes with `const _: () = assert!(size_of::<V4l2Format>() == 208);`).
- CLI: `phonecam-receiver [--device /dev/video10] [--port 5004] [--width 1280] [--height 720] [--bind 0.0.0.0]`. Main loop: UDP socket with 50 ms read timeout, 4 MiB `SO_RCVBUF`; each datagram → `on_datagram`; every loop iteration → `on_tick`. Every 5 s log at info: packets, lost, frames emitted/dropped, mean decode+write ms.
- Packaging contents:
  - `modprobe.d/phonecam.conf`: `options v4l2loopback devices=1 video_nr=10 card_label="Phone Camera" exclusive_caps=1`
  - `modules-load.d/phonecam.conf`: `v4l2loopback`
  - `udev/70-phonecam.rules`: `SUBSYSTEM=="video4linux", ATTR{name}=="Phone Camera", TAG+="uaccess"` (user is not in `video` group)
- [ ] **Step 1: Write ignored hardware test `loopback_hw.rs::writes_frame_readable_by_ffmpeg`** (`#[ignore]`, uses `PHONECAM_TEST_DEVICE`): open sink 320×240, write a frame of Y=200 in a thread repeatedly for 2 s; meanwhile run `ffmpeg -f v4l2 -video_size 320x240 -i $DEV -frames:v 1 -f rawvideo -pix_fmt yuyv422 -` and assert byte 0 ≈ 200 (±4).
- [ ] **Step 2: Install packaging (user runs, needs sudo):**
  ```bash
  sudo cp packaging/modprobe.d/phonecam.conf /etc/modprobe.d/
  sudo cp packaging/modules-load.d/phonecam.conf /etc/modules-load.d/
  sudo cp packaging/udev/70-phonecam.rules /etc/udev/rules.d/
  sudo udevadm control --reload && sudo modprobe -r v4l2loopback; sudo modprobe v4l2loopback
  ```
  Expected: `ls -l /dev/video10` exists; `getfacl /dev/video10` shows user access; `cat /sys/class/video4linux/video10/name` = `Phone Camera`.
- [ ] **Step 3:** `PHONECAM_TEST_DEVICE=/dev/video10 cargo test --test loopback_hw -- --ignored` → FAIL (no LoopbackSink).
- [ ] **Step 4:** Implement `LoopbackSink` and `main.rs`.
- [ ] **Step 5:** Hardware test → PASS. Then `cargo run --release` and in Firefox open `about:` → any WebRTC test page (e.g. `https://webrtc.github.io/samples/src/content/getusermedia/gum/`): "Phone Camera" is listed and shows the placeholder.
- [ ] **Step 6:** Commit `feat(receiver): v4l2loopback sink, CLI, packaging`.

### Task 7: Android scaffold + RTP packetizer

**Files:** Create everything under `android/` except `stream/*`, `StreamService.kt`, `MainActivity.kt` bodies (empty activity OK); tests `AnnexBTest.kt`, `RtpPacketizerTest.kt`.

**Interfaces:**
- Produces:
  ```kotlin
  object AnnexB { fun splitNals(au: ByteArray): List<ByteArray> } // strips 3- and 4-byte start codes
  class RtpPacketizer(private val ssrc: Int, private val payloadType: Int = 96,
                      private val maxPayload: Int = 1200, initialSeq: Int = Random.nextInt(0, 65536)) {
      fun packetize(accessUnitAnnexB: ByteArray, timestamp90k: Long): List<ByteArray>
  }
  ```
- Gradle wrapper: generate with the cached distribution, `~/.gradle/wrapper/dists/gradle-9.4.1-bin/*/gradle-9.4.1/bin/gradle wrapper --gradle-version 9.4.1` inside `android/`. AGP: latest stable compatible with Gradle 9.4.1 (9.2.1 is cached locally). `local.properties` → `sdk.dir=/home/guilherme/Android/Sdk` (gitignored).
- [ ] **Step 1: Failing JVM unit tests**
  - `AnnexBTest.splitsMixedStartCodes`: `00 00 00 01 67 AA 00 00 01 68 BB 00 00 00 01 65 CC` → `[67 AA],[68 BB],[65 CC]`.
  - `RtpPacketizerTest.smallNalsAreSinglePackets`: SPS/PPS/IDR each < 1200 → 3 packets, header `0x80`, PT 96, consecutive seq, only last has marker (`byte1 == 0xE0`), timestamp field == ts.
  - `largeNalIsFuA`: 3000-byte NAL with header `0x65` → 3 packets; payload[0] = `0x7C` (F=0,NRI=3,type 28); first FU header `0x85` (S=1,type 5), last `0x45` (E=1); middle `0x05`; concatenated fragments == NAL minus its header byte; marker only on last.
  - `seqWrapsAt65536`: initialSeq 65535 → seqs 65535, 0.
  - **Cross-check:** test vector — the Rust test helper and Kotlin packetizer must produce byte-identical packets for the same input/seq/ts/ssrc. Add one fixed vector (hex) asserted in both `RtpPacketizerTest.matchesRustVector` and a Rust test `packetizer_matches_kotlin_vector` in `depacketize.rs` tests.
- [ ] **Step 2:** `cd android && ./gradlew testDebugUnitTest` → FAIL. **Step 3:** implement. **Step 4:** PASS and `./gradlew assembleDebug` succeeds. **Step 5:** Commit `feat(android): scaffold and RTP packetizer`.

### Task 8: Camera → encoder → UDP streaming on the phone

**Files:** Create `stream/StreamConfig.kt`, `stream/H264Encoder.kt`, `stream/CameraStreamer.kt`, `stream/UdpSender.kt`, `StreamService.kt`, `MainActivity.kt`; modify `AndroidManifest.xml`; create `docs/debug/phonecam.sdp`.

**Interfaces:**
- Consumes: `RtpPacketizer` (Task 7).
- Produces:
  ```kotlin
  data class StreamConfig(val host: String, val port: Int = 5004, val width: Int = 1280,
                          val height: Int = 720, val fps: Int = 30, val bitrate: Int = 4_000_000)
  class H264Encoder(cfg: StreamConfig, onAccessUnit: (ByteArray, Long /*ptsUs*/, Boolean /*isKey*/) -> Unit) {
      val inputSurface: Surface; fun start(); fun stop()
  }
  class UdpSender(host: String, port: Int) { fun send(packets: List<ByteArray>); fun close() }
  class CameraStreamer(ctx: Context, cfg: StreamConfig) { fun start(); fun stop() } // wires camera→encoder→packetizer→sender
  ```
- Encoder: pick codec via `MediaCodecList(REGULAR_CODECS)` where `isEncoder && isHardwareAccelerated && supports "video/avc"`; throw `IllegalStateException("no hardware H.264 encoder")` otherwise. Format keys per Global Constraints; `KEY_COLOR_FORMAT = COLOR_FormatSurface`; `KEY_BITRATE_MODE = BITRATE_MODE_CBR`; `KEY_PROFILE = AVCProfileConstrainedBaseline`; `KEY_MAX_B_FRAMES = 0`. Drain output on a dedicated `HandlerThread` via async callback; skip `BUFFER_FLAG_CODEC_CONFIG` buffers only if `KEY_PREPEND_HEADER_TO_SYNC_FRAMES` is honoured (verify first keyframe begins with SPS NAL 0x67; otherwise cache config and prepend manually). RTP timestamp = `ptsUs * 90 / 1000`.
- Camera: back camera with `LENS_FACING_BACK` and the largest sensor (the main one); `TEMPLATE_RECORD`; `CONTROL_AE_TARGET_FPS_RANGE = [fps,fps]`; single output target = encoder input surface (no preview).
- Service: foreground service `foregroundServiceType="camera"`, permissions `CAMERA`, `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_CAMERA`, `INTERNET`, `POST_NOTIFICATIONS`. Started from MainActivity (app in foreground → camera allowed). `UdpSender` runs on its own thread; never block the encoder callback.
- MainActivity: fields host (default empty, persisted in SharedPreferences), port, resolution toggle 720p/1080p; Start/Stop button; status line (fps sent, kbps).
- `phonecam.sdp`: `m=video 5004 RTP/AVP 96`, `a=rtpmap:96 H264/90000`, `a=fmtp:96 packetization-mode=1`, `c=IN IP4 0.0.0.0`.
- [ ] **Step 1 (verification-first, hardware):** Build + install: `./gradlew installDebug` (adb at `~/Android/Sdk/platform-tools/adb`). Before implementing, run `ffplay -protocol_whitelist file,udp,rtp -fflags nobuffer -flags low_delay -i docs/debug/phonecam.sdp` → expected: waits with no video (FAIL state).
- [ ] **Step 2:** Implement the files above.
- [ ] **Step 3:** Install, enter PC IP `192.168.1.71`, Start. Expected: ffplay shows live camera; `adb logcat -s phonecam` shows the chosen codec name starting with `OMX.qcom` or `c2.qti` and ~30 fps.
- [ ] **Step 4:** Stop → ffplay freezes, phone camera indicator off. Start again → ffplay resumes (new SSRC).
- [ ] **Step 5:** Commit `feat(android): camera→hardware H.264→RTP streaming service`.

### Task 9: End-to-end verification, PipeWire check, latency measurement

**Files:** Create `docs/findings/2026-11-pipewire-and-latency.md`; modify `receiver/src/main.rs` (add `--watch-usage` flag).

**Interfaces:**
- Produces: `fn watch_client_usage(dev: &File) -> anyhow::Result<()>` (in `sink.rs`), used by `--watch-usage`: `VIDIOC_SUBSCRIBE_EVENT` with type `0x10E00001` (`V4L2_EVENT_PRIVATE_START 0x08000000 + 0x08E00000 + 1`, from v4l2loopback 0.15.4 source), `poll` for `POLLPRI`, `VIDIOC_DQEVENT`, log `count` (first `u32` of `u.data`). Per source, count = 1 when a consumer holds the capture token (streaming), 0 otherwise.
- [ ] **Step 1:** Run receiver with `--watch-usage` and phone streaming. Open Meet in Firefox (`about:config` untouched first), join a test call with "Phone Camera". Expected: live video; usage log shows `1` when the camera starts in Meet, `0` within seconds of leaving / switching camera.
- [ ] **Step 2:** Leave Firefox closed for 2 minutes with WirePlumber running → expected: no usage events (WirePlumber probing doesn't take the capture token). If events appear, record which client (`fuser -v /dev/video10`) and try `media.webrtc.camera.allow-pipewire=false`; record outcome.
- [ ] **Step 3:** Repeat Step 1 with Teams (web) in Firefox.
- [ ] **Step 4:** Latency: phone filming the laptop screen showing a ms clock (e.g. `https://www.timeanddate.com/worldclock/timer.html` or a local page with `performance.now()`), Firefox showing the camera next to it; screenshot ×10; record p50/max of the difference for (a) Meet self-view and (b) the gum sample page. Also log per-frame decode+write time from the receiver stats; true capture→loopback latency with clock sync arrives in Plan 2. Record RSSI at the test spot (`adb shell dumpsys wifi | grep RSSI`).
- [ ] **Step 5:** Write findings doc: PipeWire behaviour + chosen config, latency numbers vs. spec target (<100 ms p50, <150 ms p95 at loopback; in-call informational), any surprises affecting Plans 2–5.
- [ ] **Step 6:** Commit `docs: MVP findings on PipeWire usage events and latency`.
