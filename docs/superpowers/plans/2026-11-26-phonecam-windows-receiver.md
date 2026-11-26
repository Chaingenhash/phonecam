# Windows Receiver Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `phonecam-setup-1.0.0.exe`: a Windows 11 tray app plus a virtual camera "Phone Camera" that does what the Linux receiver does, installable by a non-developer.

**Architecture:** The existing `receiver` crate compiles for Windows (Linux-only code behind `cfg`). `phonecam.exe` (tray, user session) runs the unchanged daemon core and writes NV12 frames into a shared-memory section; `phonecam_vcam.dll`, a Media Foundation media source loaded by Windows' Frame Server and registered with `MFCreateVirtualCamera`, serves the newest frame to call apps and publishes the consumer count + a heartbeat back. Pure logic (shared-memory protocol, settings mapping, tray text) is unit-tested on Linux; Windows behaviour is verified in the Docker Windows 11 VM.

**Tech Stack:** Rust (Arch `rust` 1.99 on host; cross builds in a Debian `rust` Docker image with `x86_64-pc-windows-gnu`, mingw-w64, nasm, NSIS), `windows` crate (Win32, COM, Media Foundation), `socket2`, `embed-resource`, NSIS.

**Spec:** `docs/superpowers/specs/2026-11-26-phonecam-windows-receiver-design.md`

## Global Constraints

- Windows 11 build ≥ 22000 only; x86_64 only. Friends' PCs: personal, admin rights.
- Linux receiver behaviour unchanged: `cargo test`, `cargo clippy --all-targets` (no warnings), `PHONECAM_TEST_DEVICE=/dev/video10 cargo test --test loopback_hw -- --ignored` stay green after every task.
- Camera friendly name exactly `Phone Camera`. Media source CLSID `{11febcb2-31db-44ac-8740-bb7bb7a5f2c2}`. Frame rate 30. Media type NV12.
- Sizes offered in Settings: 1280×720 (default) and 1920×1080. Quality → bitrate: Lower 2 000 000, Normal 4 000 000 (default), High 8 000 000. Smoothing slider 0.0–5.0 s, step 0.1, default 1.0. Horizon lock default on.
- Settings apply rule: smoothing live; everything else immediately when the camera is not in use, else when it next becomes idle; window text `Applies at the next call`.
- Paths: config `%APPDATA%\phonecam\config.toml`, pairing `%APPDATA%\phonecam\pairing.json`, app log `%LOCALAPPDATA%\phonecam\phonecam.log` (rotated at 5 MB to `phonecam.old.log`), shared dir `%ProgramData%\phonecam\` (DLL log `vcam.log` capped 1 MB, `output-size.txt`), install dir `%ProgramFiles%\phonecam\`.
- Shared section name `Global\phonecam-frames`; created by the DLL with SDDL `D:(A;;GA;;;SY)(A;;GA;;;LS)(A;;GRGW;;;IU)`.
- Consumer heartbeat stale after 2000 ms ⇒ consumer count treated as 0.
- No crash watchdog; unsigned binaries; no live-update protocol message; no Android changes.
- Receiver version becomes `1.0.0` (`receiver/Cargo.toml`); installer file `phonecam-setup-1.0.0.exe`.
- Windows binaries link statically (no mingw runtime DLLs shipped).
- Commit style as `git log` (`feat(receiver): …`, `feat(windows): …`, `docs: …`).

## Review Focus

1. **Frame Server / DLL dies or is unloaded while the app thinks a call is on** — consumer count must fall to 0 within ~2 s (heartbeat), so the phone stops after grace. → Task 3 test `stale_heartbeat_means_no_consumers`.
2. **Writer overwrites the slot the DLL is copying (slow reader)** — the DLL never serves a torn frame. → Task 3 test `reader_discards_frame_overwritten_during_copy`.
3. **Friend types a bad phone address** (`abc`, `1.2.3`) — Settings refuses to save, says why, old config kept. → Task 8 test `invalid_phone_address_is_rejected`.
4. **Picture size changed mid-call** — deferred until idle, call never sees a format change. → Task 8 test `size_change_in_call_waits_for_idle` + VM step.
5. **Installer run over a running older version / second launch of phonecam.exe** — upgrade replaces locked files and keeps pairing; second launch opens Status instead of a second daemon. → Task 9 VM steps, Task 6 VM step.

---

### Task 1: VM access for the builder (no product code)

The user approved editing Omarchy's compose file. Needs sudo → the **user** runs the root commands; the builder writes them out exactly.

**Files:** none in repo. Host: `/var/lib/omarchy/windows/docker-compose.yml`.

- [ ] **Step 1:** Read the compose file. Write for the user the exact edit: under the `windows` service `ports:` add `- "127.0.0.1:2222:22"` and `- "5006:5006/udp"` (all interfaces: the phone must reach it; 5006 so the Linux daemon keeps 5004). Command to apply: `sudo docker compose -f /var/lib/omarchy/windows/docker-compose.yml up -d` (keeps the `/storage` disk).
- [ ] **Step 2:** Write for the user, to paste into an **admin PowerShell in the VM** (noVNC `http://127.0.0.1:8006/`):
  ```powershell
  Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0
  Set-Service sshd -StartupType Automatic; Start-Service sshd
  New-NetFirewallRule -Name sshd-in -DisplayName "OpenSSH in" -Protocol TCP -LocalPort 22 -Action Allow
  Set-Content -Path C:\ProgramData\ssh\administrators_authorized_keys -Value '<host ~/.ssh/id_ed25519.pub contents>'
  icacls C:\ProgramData\ssh\administrators_authorized_keys /inheritance:r /grant "Administrators:F" /grant "SYSTEM:F"
  ```
  (Builder fills in the public key; creates `~/.ssh/id_ed25519` only if missing, after asking.)
- [ ] **Step 3: Verify:** `ssh -p 2222 acer@127.0.0.1 cmd /c ver` → prints `Microsoft Windows [Version 10.0.2xxxx…]` with build ≥ 22000.
- [ ] **Step 4:** Interactive-session launcher (SSH runs in session 0; the tray app and virtual camera must run in the user's desktop session). Over SSH: `schtasks /create /tn phonecam-dev /tr "\"C:\Program Files\phonecam\phonecam.exe\"" /sc once /st 00:00 /it /ru acer /f`. Later tasks start the app with `schtasks /run /tn phonecam-dev` and stop it with `taskkill /im phonecam.exe /f`.
- [ ] **Step 5:** Copy a Windows ffmpeg build (gyan.dev "essentials" zip, downloaded on the host into the scratchpad) to `C:\tools\ffmpeg\` via `scp -P 2222`. Check: `ssh … C:\tools\ffmpeg\bin\ffmpeg.exe -hide_banner -list_devices true -f dshow -i dummy` runs (no Phone Camera yet).
- [ ] **Step 6:** Record in `docs/findings/2026-11-windows-receiver.md` (new): VM build number, SSH/ports set up, launcher task. Commit `docs: Windows VM test access`.

### Task 2: Receiver builds for Windows (portability, build container)

**Files:**
- Create: `packaging/windows/Dockerfile`, `packaging/windows/build.sh`, `receiver/.cargo/config.toml`
- Modify: `receiver/Cargo.toml` (version `1.0.0`; `libc` → `[target.'cfg(unix)'.dependencies]`; add `socket2`; `[target.'cfg(windows)'.dependencies] windows` with features as needed), `receiver/src/lib.rs`, `src/main.rs`, `src/latency.rs`, `src/control/pairing.rs`, `src/daemon.rs`, `src/config.rs`, `src/card.rs`, `src/cli.rs`, `.gitignore` (`/dist/`)
- Test: existing unit tests in `src/main.rs`, `src/config.rs`, `src/card.rs`, `src/latency.rs`

**Interfaces:**
- Produces: `config::Config.udp_port: Option<u16>`; `config::config_dir()` = `%APPDATA%\phonecam` on Windows, unchanged on Linux; `config::Config: Serialize` and `config::save_config(path: &Path, cfg: &Config) -> anyhow::Result<()>` (creates the dir, writes atomically via temp + rename); `latency::mono_us()` on both platforms; `pairing::hostname()` on both; Linux-only modules `sink` (v4l2 parts), `status`, socket client in `main.rs` behind `#[cfg(target_os = "linux")]`; `FrameSink` trait stays in `sink.rs` and is always compiled; `card::Banner::text()` per platform.
- Build entry: `packaging/windows/build.sh check|build|dist` (dist added in Task 9).

- [ ] **Step 1: Failing tests** (Linux):
  - `config.rs` `udp_port_parses_and_roundtrips`: `toml::from_str::<Config>("udp_port = 5006")?.udp_port == Some(5006)`; `save_config` then `load_config` of a Config with `width: Some(1920), height: Some(1080), bitrate: Some(8_000_000), phone: Some("192.168.1.83".into()), level: Some(LevelConfig{enabled: Some(false), smooth_s: Some(2.5), ..})` returns an equal Config, and the file contains no `None`-valued keys.
  - `main.rs` `port_precedence`: flag `--port 6000` > config `udp_port = 5006` > default `5004` (`daemon_config(..).udp_port`).
- [ ] **Step 2:** `cargo test` → the two new tests fail (no field / no fn).
- [ ] **Step 3: Implement:** `--port` becomes `Option<u16>`; precedence as tested. `Config` derives `Serialize` with `skip_serializing_if = "Option::is_none"` on every field (also `LevelConfig`; `CameraSettings` gets Serialize if missing). `rcvbuf`/`set_rcvbuf` use `socket2::SockRef` (both platforms). `mono_us` keeps `clock_gettime` on Linux; on Windows microseconds since a process-wide `OnceLock<Instant>`. `hostname()` on Windows: `GetComputerNameExW(ComputerNamePhysicalDnsHostname)`. Banner texts on Windows (glyph test must pass; keep ASCII):
  - Unpaired: `Not paired - tray icon menu: Pair phone`
  - Rejected: `Phone rejected this PC - tray icon menu: Pair phone`
  - PhoneError: `Phone camera error - tray icon menu: Status`
  `cli::format_status` unpaired line on Windows: `not paired  (tray icon menu: Pair phone)`. Gate the card test's exact-text asserts with `cfg(target_os = "linux")` and add a `cfg(windows)` twin with the texts above (it compiles on Linux only under `cfg(windows)`, so also add a Linux-run test `windows_banner_texts_have_glyphs` that checks the three Windows strings, kept as `pub const` in `card.rs`, have glyphs and fit the 1280×720 card the same way the Linux ones do).
- [ ] **Step 4: Build container.** `packaging/windows/Dockerfile`: `FROM rust:1.99-bookworm` (if that tag does not exist, the newest `1.9x-bookworm`; record which), `apt-get install gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 nasm nsis imagemagick`, select the posix-thread mingw variants (`update-alternatives --set x86_64-w64-mingw32-gcc /usr/bin/x86_64-w64-mingw32-gcc-posix`, same for `g++`), `rustup target add x86_64-pc-windows-gnu`. `build.sh` builds the image once (`phonecam-winbuild`), runs it with the repo mounted at `/src`, a named volume for `CARGO_HOME`, `CARGO_TARGET_DIR=/src/receiver/target`, as the host uid. `check` = `cargo check --release --target x86_64-pc-windows-gnu --workspace`; `build` = `cargo build --release --target x86_64-pc-windows-gnu --workspace`. `receiver/.cargo/config.toml`: for `x86_64-pc-windows-gnu`, `rustflags = ["-C", "target-feature=+crt-static", "-C", "link-args=-static -static-libgcc -static-libstdc++"]`, `linker = "x86_64-w64-mingw32-gcc"`.
- [ ] **Step 5: Verify:** `cargo test && cargo clippy --all-targets` → all pass, no warnings. `packaging/windows/build.sh check` → `Finished`. (A Windows `main` may for now just log "not implemented" and exit; Task 6 fills it.)
- [ ] **Step 6:** Commit `feat(receiver): build for Windows; udp_port config key`.

### Task 3: `frameshare` crate (shared-memory protocol)

**Files:**
- Create: `receiver/frameshare/Cargo.toml` (no dependencies), `receiver/frameshare/src/lib.rs`
- Modify: `receiver/Cargo.toml` (`[workspace] members = [".", "frameshare", "vcam"]` — `vcam` added in Task 4; add it then), dependency `frameshare = { path = "frameshare" }`

**Interfaces (Produces):**
- `pub const MAGIC: u32 = u32::from_le_bytes(*b"PCF1"); pub const VERSION: u32 = 1; pub const HEADER_BYTES: usize = 4096; pub const MAX_W: u32 = 1920; pub const MAX_H: u32 = 1080; pub const SLOT_BYTES: usize = 1920*1080*3/2; pub const SECTION_BYTES: usize = HEADER_BYTES + 2*SLOT_BYTES; pub const STALE_MS: u64 = 2000;`
- `#[repr(C)] pub struct Header { magic: AtomicU32, version: AtomicU32, width: AtomicU32, height: AtomicU32, latest: AtomicU32 /* slot 0|1 */, frame_seq: AtomicU64, consumers: AtomicU32, dll_heartbeat_ms: AtomicU64, writer_heartbeat_ms: AtomicU64 }` at offset 0; slot `i` at `HEADER_BYTES + i*SLOT_BYTES`.
- `pub struct Shared { base: *mut u8 }` — `unsafe fn from_raw(base: *mut u8) -> Shared` (caller guarantees `SECTION_BYTES` mapped, page-aligned) and `fn init(&self)` (DLL side: sets magic/version if magic absent; leaves an existing section's contents alone).
- Writer (app): `fn write_frame(&self, width: u32, height: u32, nv12: &[u8], now_ms: u64)` — writes slot `1 - latest`, then sets width/height, `latest` (Release), `frame_seq += 1`, `writer_heartbeat_ms = now_ms`. `fn consumers(&self, now_ms: u64) -> u32` — 0 if magic/version mismatch or `now_ms - dll_heartbeat_ms > STALE_MS`.
- Reader (DLL): `fn read_frame(&self, out: &mut Vec<u8>) -> Option<FrameInfo>` with `pub struct FrameInfo { pub width: u32, pub height: u32, pub seq: u64 }` — snapshot `frame_seq`/`latest` (Acquire), copy slot, re-read `frame_seq`; if it advanced by ≥ 2 the copy may be torn → retry once, then return `None`. `None` also before the first frame. `fn set_consumers(&self, n: u32, now_ms: u64)`, `fn heartbeat(&self, now_ms: u64)`.
- `pub fn yuyv_to_nv12(src: &[u8], width: usize, height: usize, dst: &mut [u8])` (chroma: average the two source rows).
- `pub fn read_output_size(text: &str) -> Option<(u32, u32)>` / `pub fn format_output_size(w: u32, h: u32) -> String` for `output-size.txt` (`"1280x720\n"`); `None` unless both even, ≥ 2, ≤ MAX_W/MAX_H.

- [ ] **Step 1: Failing tests** (heap buffer of `SECTION_BYTES`, aligned to 4096, as the "section"):
  - `write_then_read_roundtrip`: write a 1280×720 frame with a byte pattern → `read_frame` gives `FrameInfo{1280,720,seq:1}` and identical bytes; second write → `seq:2`, other slot.
  - `read_before_first_frame_is_none`.
  - `reader_discards_frame_overwritten_during_copy`: simulate by bumping `frame_seq` by 2 between copy and re-check (expose a `#[cfg(test)]` hook or a `read_frame_with(|| …)` test seam) → `None`.
  - `stale_heartbeat_means_no_consumers`: `set_consumers(2, 10_000)`; `consumers(11_999) == 2`; `consumers(12_001) == 0`.
  - `wrong_magic_means_no_consumers`.
  - `yuyv_to_nv12_known_values`: 4×2 YUYV with Y=16..23, U=100/110, V=200/210 rows → Y plane copied in order, UV plane = row averages `(100+110)/2`, `(200+210)/2` interleaved U,V.
  - `output_size_parse`: `"1920x1080\n"` → `Some((1920,1080))`; `"1921x1080"`, `"4096x2160"`, `"abc"` → `None`.
- [ ] **Step 2:** `cargo test -p frameshare` → fail (missing items).
- [ ] **Step 3:** Implement per Interfaces. All header access through the atomics; slot copy with `ptr::copy_nonoverlapping`.
- [ ] **Step 4:** `cargo test -p frameshare && cargo clippy -p frameshare --all-targets` → pass; `packaging/windows/build.sh check` → pass.
- [ ] **Step 5:** Commit `feat(windows): shared-memory frame protocol`.

### Task 4: Spike — `phonecam_vcam.dll` shows a test pattern as "Phone Camera"

Highest-risk task. **Stop and report to the user** if after a reasonable effort the camera does not appear or frames do not show in the VM, with `vcam.log` and what was tried.

**Files:**
- Create: `receiver/vcam/Cargo.toml` (`crate-type = ["cdylib"]`, name `phonecam_vcam`; deps `windows`, `frameshare`), `receiver/vcam/src/lib.rs` (whole crate `#![cfg(windows)]`), `receiver/vcam/src/{activate.rs, source.rs, stream.rs, register.rs, log.rs}`, `receiver/src/bin/vcam-register.rs` (dev tool, `cfg(windows)`)
- Modify: `receiver/Cargo.toml` workspace members

**Interfaces:**
- Produces: DLL exports `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`. Registration: `HKLM\SOFTWARE\Classes\CLSID\{11febcb2-31db-44ac-8740-bb7bb7a5f2c2}\InprocServer32` = DLL path, `ThreadingModel = Both`.
- `vcam::log(msg)` → appends to `%ProgramData%\phonecam\vcam.log` (truncate at load if > 1 MB); never panics.
- Dev tool `vcam-register.exe`: calls `MFStartup`, `MFCreateVirtualCamera(MFVirtualCameraType_SoftwareCameraSource, MFVirtualCameraLifetime_Session, MFVirtualCameraAccess_CurrentUser, "Phone Camera", "{11febcb2-…}", null, 0)`, `Start(None)`, waits for Enter / 10 min, `Remove`. The same calls become `win::vcam::VirtualCamera` in Task 6.

- [ ] **Step 1:** Port the media source from Microsoft's VCamSample (`github.com/smourier/VCamSample`, the sample referenced by Microsoft's virtual camera docs): `IMFActivate` factory, `IMFMediaSourceEx` + `IMFGetService` + `IKsControl` source, one `IMFMediaStream2` stream, presentation descriptor with **one NV12 media type** at the size from `%ProgramData%\phonecam\output-size.txt` (`frameshare::read_output_size`, default 1280×720), 30 fps, `MF_DEVICESTREAM_STREAM_CATEGORY = PINNAME_VIDEO_CAPTURE`. Samples: timer/`RequestSample`-driven at 30 fps from the source's sample allocator (as VCamSample). For this task frames are a generated moving pattern (e.g. moving bar); every Start/Stop/Shutdown logged. `catch_unwind` around every exported/COM entry point (a panic must not cross into Frame Server); return `E_FAIL`.
- [ ] **Step 2:** `build.sh build` → `target/x86_64-pc-windows-gnu/release/phonecam_vcam.dll` and `vcam-register.exe`. `x86_64-w64-mingw32-objdump -p <dll> | grep 'DLL Name'` lists only Windows system DLLs (no `libgcc*`, `libstdc++*`, `libwinpthread*`).
- [ ] **Step 3: VM:** scp both to `C:\Program Files\phonecam\` (create; dev only), `mkdir C:\ProgramData\phonecam` + `icacls C:\ProgramData\phonecam /grant *S-1-5-32-545:(OI)(CI)M /grant *S-1-5-19:(OI)(CI)M`, `regsvr32 /s "C:\Program Files\phonecam\phonecam_vcam.dll"`. Point the `phonecam-dev` task at `vcam-register.exe` temporarily and run it.
- [ ] **Step 4: Verify:** `ffmpeg -f dshow -list_devices true -i dummy` lists `"Phone Camera"`; `ffmpeg -f dshow -i video="Phone Camera" -frames:v 60 C:\tmp\vcam.mp4` succeeds; scp the mp4 back and confirm the moving pattern (`ffprobe` 60 frames, 1280×720; extract one frame to PNG and look). User (or the builder via the noVNC page) opens the Windows **Camera** app → pattern visible. `vcam.log` shows Start/Stop.
- [ ] **Step 5:** Note results (what worked, Frame Server quirks) in `docs/findings/2026-11-windows-receiver.md`. Commit `feat(windows): virtual camera media source (test pattern)`.

### Task 5: Spike — frames across sessions through `Global\phonecam-frames`

**Files:**
- Modify: `receiver/vcam/src/stream.rs`, new `receiver/vcam/src/shm.rs`
- Create: `receiver/src/bin/vcam-feed.rs` (dev tool, `cfg(windows)`)

**Interfaces:**
- DLL: on source creation, `CreateFileMappingW(INVALID_HANDLE_VALUE, &sa(SDDL from Global Constraints), PAGE_READWRITE, SECTION_BYTES, "Global\\phonecam-frames")` (an existing section is reused), `MapViewOfFile`, `Shared::init`. Each delivered sample: `read_frame` → copy NV12 into the sample if size matches the stream's media type; otherwise (no writer, wrong size, `None`) repeat the last delivered frame, or black NV12 before any. `heartbeat(GetTickCount64())` every sample; `set_consumers(n)` on stream Start/Stop/Shutdown (n = streams started and not stopped).
- App side opener (used by Task 6): `OpenFileMappingW(FILE_MAP_READ | FILE_MAP_WRITE, false, "Global\\phonecam-frames")`, retried every 500 ms while missing.
- Dev tool `vcam-feed.exe`: opens the section (waits for it), writes a 1280×720 NV12 pattern with a frame counter drawn in at 30 fps, prints `consumers` once a second.

- [ ] **Step 1:** Implement DLL side + `vcam-feed`.
- [ ] **Step 2:** `build.sh build`; deploy as in Task 4 (unregister/stop Frame Server consumers first: `taskkill /im phonecam.exe /f`, re-`regsvr32`); run `vcam-register` (interactive task) and `vcam-feed` (a second interactive task `phonecam-feed`, created like `phonecam-dev`, writing its stdout to `C:\tmp\feed.log`).
- [ ] **Step 3: Verify:** ffmpeg dshow capture shows `vcam-feed`'s counter frames (not the old pattern); `feed.log` shows `consumers 1` during the capture and `consumers 0` within ~2 s after it; killing Frame Server's svchost is not needed — instead stop the capture and confirm 0.
- [ ] **Step 4: If the app side cannot open the section** (access denied / not found from session 1): stop, report to the user, then implement the approved fallback: `receiver/src/bin/phonecam-broker.rs`, a Windows service (`windows-service` crate, LocalService) that creates `Global\phonecam-frames` with the same SDDL and holds it open; DLL and app both only *open* it. Installer (Task 9) then also installs/starts the service (`sc create phonecam-broker binPath= … obj= "NT AUTHORITY\LocalService" start= auto`). Same verification.
- [ ] **Step 5:** Findings note; commit `feat(windows): frames from the app to the virtual camera`.

### Task 6: Windows daemon in `phonecam.exe` (no tray UI yet)

**Files:**
- Create: `receiver/src/win/mod.rs`, `win/app.rs`, `win/vcam.rs`, `win/shm_sink.rs`, `win/logging.rs`, `win/instance.rs`
- Modify: `receiver/src/lib.rs` (`#[cfg(windows)] pub mod win;`), `receiver/src/main.rs` (`#![cfg_attr(windows, windows_subsystem = "windows")]`; Windows `main` → `win::app::run()`), `receiver/src/daemon.rs` (split `run` so Linux keeps its body; `spawn` reused)

**Interfaces:**
- Consumes: `frameshare::{Shared, yuyv_to_nv12, format_output_size}`, `daemon::{spawn, DaemonHandle, DaemonSender, DaemonInput::Usage, load_pairing_or_unpaired}`, `config::{load_config, config_path, pairing_path}`, `main.rs`'s `daemon_config` (move it to `config.rs` or a new `daemon_cfg.rs` so both mains share it — keep its tests).
- Produces:
  - `win::shm_sink::SharedMemSink::new(width: u32, height: u32) -> SharedMemSink` implementing `FrameSink` (converts YUYV→NV12 into a reused buffer; writes if the section is open, silently drops otherwise; opens lazily, retrying at most every 500 ms).
  - `win::shm_sink::watch_consumers(input: DaemonSender, stop: Arc<AtomicBool>)` — thread: every 100 ms `consumers(GetTickCount64())`, sends `DaemonInput::Usage(n)` on change.
  - `win::vcam::VirtualCamera::register() -> anyhow::Result<VirtualCamera>` (Drop = `Remove`); error text for the message box.
  - `win::logging::init()`; `win::instance::acquire() -> Option<InstanceGuard>` (named mutex `Local\phonecam-instance`; `None` if already running).
  - `win::app::Daemon` — owns `DaemonHandle` + consumer watcher; `Daemon::start(cfg: &Config) -> anyhow::Result<Daemon>` (also writes `%ProgramData%\phonecam\output-size.txt`), `Daemon::sender()`, `Daemon::stop(self)`.

- [ ] **Step 1:** Move `daemon_config` out of `main.rs`; `cargo test` still green (its tests move with it).
- [ ] **Step 2:** Implement the modules. `app::run()`: logging, single instance (if already running: for now exit 0), `MFStartup`, `VirtualCamera::register()` (on error: `MessageBoxW` "phonecam needs Windows 11 and a complete installation: <error>" and exit 1), `Daemon::start`, then a plain message loop (tray comes in Task 7).
- [ ] **Step 3:** `cargo test && cargo clippy --all-targets`; `build.sh build`.
- [ ] **Step 4: VM:** stop the Linux daemon not needed (port 5006). Deploy `phonecam.exe` + DLL; write `%APPDATA%\phonecam\config.toml` with `phone = "<phone LAN IP>"` and `udp_port = 5006`; run via `phonecam-dev`. **Verify:** ffmpeg capture shows the test card `Not paired - tray icon menu: Pair phone`; `phonecam.log` shows `client usage: count=1` then `count=0` (~2 s after capture ends, or immediately on Stop); second `schtasks /run` → `tasklist | findstr phonecam` shows one process. If no picture arrives and the status/log `foreign` datagram count climbs, Docker/QEMU NAT rewrote the phone's source address (the daemon only accepts RTP from the phone's IP): stop and report to the user with the log, do not loosen the source filter.
- [ ] **Step 5:** Commit `feat(windows): receiver daemon feeding the virtual camera`.

### Task 7: Tray, Pair, Status, Forget, Quit

**Files:**
- Create: `receiver/src/desktop.rs` (portable, tested on Linux), `receiver/src/win/tray.rs`, `win/pair_window.rs`, `win/status_window.rs`, `receiver/build.rs`, `packaging/windows/phonecam.rc`, `packaging/windows/phonecam.manifest`, `packaging/windows/phonecam.ico`
- Modify: `receiver/src/daemon.rs` (`DaemonSender::pair_with`), `receiver/src/win/app.rs`, `receiver/Cargo.toml` (`[target.'cfg(windows)'.build-dependencies] embed-resource`)
- Test: `receiver/src/desktop.rs` unit tests; `receiver/tests/pairing_e2e.rs` (new test)

**Interfaces:**
- `desktop::tray_line(s: &StatusSnapshot) -> String` (≤ 63 chars, `cli::sanitize`d phone name):
  - not paired → `Not paired`
  - `connection == "rejected"` → `Phone rejected this PC – pair again`
  - `camera_blocked` → `<phone> – camera blocked, open phonecam on the phone`
  - `connected` && `streaming` → `<phone> – streaming`
  - `connected` → `<phone> – ready`
  - `searching` → `Looking for <phone>…`; `connecting` → `Connecting to <phone>…`
- `DaemonSender::pair_with(&self, phone_id: Option<String>, mut on_code: impl FnMut(&str), cancelled: impl Fn() -> bool) -> StatusReply` — returns `Phones{..}` / `Error` / final `Paired`/`Error`; `cancelled()` polled every 200 ms aborts the pairing like a closed socket. Existing `DaemonSender::pair` is reimplemented on top of it (status socket tests unchanged).
- Tray menu (exact labels): state line (disabled) · `Status…` · `Pair phone…` · `Settings…` (Task 8; disabled until then) · `Forget phone` · `Quit`. Tooltip = `phonecam – ` + tray line. Left double-click = Status.
- Pair window copy: start `On the phone, open phonecam and tap Pair new PC.` → with code `Enter this code on the phone: 123 456` (space after 3 digits) → `Paired with <phone>` / `Pairing failed: <msg>`; several phones → list box + `Pair` button calls again with that `phone_id`. Close/`Cancel` cancels.
- Status window: `cli::format_status` text in a read-only monospace edit, refreshed every 1 s; buttons `Open log folder` (opens `%LOCALAPPDATA%\phonecam`) and `Close`.
- Forget: confirm `Forget <phone>? The phone must be paired again to use it.` → `StatusRequest::Forget`.
- Second launch: posts a registered window message to the first instance, which opens Status.

- [ ] **Step 1: Failing tests:** `desktop.rs` `tray_line_states` (one assert per row above, plus a 200-char control-character phone name → sanitized and ≤ 63 chars). `tests/pairing_e2e.rs` `pair_with_reports_code_then_paired` (fake phone as the existing pairing tests: `on_code` receives a 6-digit code, result `Paired{phone_name}`) and `pair_with_cancel_aborts` (`cancelled` returns true after the code → `Error`, fake phone receives `pair_abort`).
- [ ] **Step 2:** `cargo test` → those fail.
- [ ] **Step 3:** Implement `desktop.rs`, `pair_with`, then the Win32 UI (plain `CreateWindowExW` controls, `Shell_NotifyIconW`, `TrackPopupMenu`, comctl32 v6 via manifest, per-monitor DPI aware). UI thread never blocks: daemon requests run on worker threads and post results back with `PostMessageW`. Icon: render the Android launcher glyph (`android/app/src/main/res/drawable/ic_launcher_foreground.xml`) to 16/32/48/256 px `.ico` (ImageMagick in the build image), committed.
- [ ] **Step 4:** `cargo test && cargo clippy --all-targets`; `build.sh build`.
- [ ] **Step 5: VM (user or builder via noVNC):** tray icon present; Pair phone with the phone's release APK → `Paired with <phone>`; tray shows `<phone> – ready`; ffmpeg/Camera app → phone streams, tray `streaming`, picture levelled; close → phone stops after ~10 s; two consumers at once (Camera app + ffmpeg) → stops only after both; Status shows latency; Forget → card `Not paired…`; second launch opens Status. Record latency p50/p95 in findings (indicative: NAT + VM).
- [ ] **Step 6:** Commit `feat(windows): tray, pairing, status`.

### Task 8: Settings window and apply rule

**Files:**
- Modify: `receiver/src/desktop.rs`, `receiver/src/daemon.rs`, `receiver/src/pipeline.rs`, `receiver/src/win/app.rs`
- Create: `receiver/src/win/settings_window.rs`
- Test: `desktop.rs` unit tests; `daemon.rs` core unit test

**Interfaces:**
- `desktop::Quality { Lower, Normal, High }`, `Quality::bitrate(self) -> u32` (2/4/8 M), `Quality::from_bitrate(b: u32) -> Quality` (< 3 M Lower, < 6 M Normal, else High).
- `desktop::Settings { size: (u32, u32), level: bool, smooth_s: f32, quality: Quality, phone: String /* "" = auto */ }`; `Settings::from_config(c: &Config) -> Settings` (size other than the two → 1280×720); `Settings::apply_to(&self, c: &mut Config) -> anyhow::Result<()>` (sets `width`, `height`, `bitrate`, `level.enabled`, `level.smooth_s`, `phone` (`None` if empty); validates `phone` with `Config::phone_addr`; keeps every other key, e.g. `udp_port`, `[camera]`).
- `desktop::ApplyWhen { Never, Now, WhenIdle }`; `desktop::apply_plan(old: &Settings, new: &Settings, camera_in_use: bool) -> (Option<f32> /* live smoothing */, ApplyWhen)`.
- `DaemonInput::SetSmoothing(f32)` (clamped 0.0..=5.0) → core emits `Action::Smoothing(f32)` → shell → video thread → `Pipeline::set_smoothing(&mut self, smooth_s: f32)` (keeps the current camera info).
- `win::app::Daemon` restart: on `ApplyWhen::Now` → stop + start with the saved config; `WhenIdle` → pending flag, checked every 1 s, applied when `!consumer_active && !streaming`.

- [ ] **Step 1: Failing tests:**
  - `quality_mapping`: bitrate values from Global Constraints; `from_bitrate(4_000_000) == Normal`, `from_bitrate(1_000_000) == Lower`, `from_bitrate(50_000_000) == High`.
  - `settings_roundtrip_keeps_other_keys`: Config with `udp_port: Some(5006)` and a `[camera]` section → `from_config` → change all fields → `apply_to` → those keys unchanged, new values set.
  - `invalid_phone_address_is_rejected`: `phone = "abc"` and `"1.2.3"` → `apply_to` errors, Config unchanged.
  - `apply_plan_rules`: only smoothing changed → `(Some(s), Never)` in or out of a call; quality changed idle → `(None, Now)`; `size_change_in_call_waits_for_idle` → `(None, WhenIdle)`; smoothing + level changed in a call → `(Some(s), WhenIdle)`.
  - daemon core `set_smoothing_emits_action_clamped`: `SetSmoothing(9.0)` → `Action::Smoothing(5.0)`.
- [ ] **Step 2:** `cargo test` → fail.
- [ ] **Step 3:** Implement logic, then the window (mockup in the spec; trackbar 0–50 ×0.1 s with value label; `Advanced` expander showing the phone address edit with `(blank = auto)`). Save: `apply_to` error → message under the field, nothing written; else `save_config`, apply per plan; `WhenIdle` → label `Applies at the next call` and keep the window closable.
- [ ] **Step 4:** `cargo test && cargo clippy --all-targets`; `build.sh build`.
- [ ] **Step 5: VM:** idle: switch to 1920×1080 → next capture is 1920×1080; in a call: change size → picture size unchanged until the call ends and grace passes, next call 1920×1080; smoothing change in a call takes effect at once (status/log); horizon lock off → next call plain crop (status `level: off`); quality High → phone stats ~8000 kbps; bad address shows the error.
- [ ] **Step 6:** Commit `feat(windows): settings window`.

### Task 9: Installer

**Files:**
- Create: `packaging/windows/phonecam.nsi`
- Modify: `packaging/windows/build.sh` (`dist`: `build` + `makensis` → `dist/phonecam-setup-1.0.0.exe`, version read from `receiver/Cargo.toml`)

**Interfaces:** installer per spec "Installer" section with these pinned details:
- `RequestExecutionLevel admin`; Windows build check `< 22000` → message `phonecam needs Windows 11.` and abort.
- Before copying: `taskkill /im phonecam.exe /f` (ignore failure), `regsvr32 /s /u` old DLL if present (Frame Server may hold the DLL: install the new DLL under a versioned name `phonecam_vcam-<version>.dll` if the old file is locked, or schedule replace on reboot — builder picks after testing an upgrade with a call open, records which).
- `%ProgramData%\phonecam` with the `icacls` grants from Task 4; `regsvr32 /s` DLL; `netsh advfirewall firewall add rule name="phonecam" dir=in action=allow program="$INSTDIR\phonecam.exe" protocol=UDP profile=private`; HKLM `Software\Microsoft\Windows\CurrentVersion\Run` value `phonecam`; Start menu shortcut `phonecam`; finish page runs the app unelevated via `"$WINDIR\explorer.exe" "$INSTDIR\phonecam.exe"`.
- Uninstaller: kill app, `regsvr32 /s /u`, delete firewall rule, Run value, shortcut, `$INSTDIR`, `%ProgramData%\phonecam`; checkbox (unchecked) `Also remove settings and pairing` → `%APPDATA%\phonecam`.
- Broker service steps only if Task 5 needed the fallback.

- [ ] **Step 1:** Write the script; `build.sh dist` → `dist/phonecam-setup-1.0.0.exe`.
- [ ] **Step 2: VM, clean state** (uninstall dev copies: `regsvr32 /u`, delete `C:\Program Files\phonecam`, delete `phonecam-dev` task's target or repoint it later): run setup by double-click (noVNC) → SmartScreen + UAC only; tray appears; `ffmpeg -list_devices` shows `Phone Camera`; `netsh advfirewall firewall show rule name=phonecam` exists.
- [ ] **Step 3:** Reboot VM (`shutdown /r /t 0`): after login the tray is back, phone found (config with `phone` + `udp_port` still in `%APPDATA%`).
- [ ] **Step 4: Upgrade with a call open:** bump version locally to `1.0.1` (not committed), build, run setup while ffmpeg captures → setup finishes, pairing kept, camera works after.
- [ ] **Step 5:** Uninstall (box unchecked) → no tray, no `Phone Camera`, no firewall rule, `%APPDATA%\phonecam\pairing.json` still there; reinstall → still paired. Uninstall with box checked → `%APPDATA%\phonecam` gone.
- [ ] **Step 6:** Commit `feat(windows): installer`.

### Task 10: Guides, README, final checks

**Files:**
- Create: `docs/INSTALL-windows.md`
- Modify: `docs/INSTALL-phone.md` (step 4: link to the Windows guide, camera name **Phone Camera**, pairing via tray icon → **Pair phone…**; drop "comes separately" wording), `README.md` (Windows section: what it is, `packaging/windows/build.sh dist`, needs Docker; VM testing notes), `docs/findings/2026-11-windows-receiver.md`

- [ ] **Step 1:** `INSTALL-windows.md`, plain language like `INSTALL-phone.md`: Windows 11 needed; run `phonecam-setup-1.0.0.exe` (SmartScreen: **More info → Run anyway**; admin prompt **Yes**); set the WiFi network to **Private** (Settings → Network & internet → Wi-Fi → your network → Private network); tray icon (may be under the `^` arrow) → **Pair phone…**; in Meet/Teams choose **Phone Camera**; what the tray lines mean; Settings in a few lines; **Status… → Open log folder** to send logs; update by running a newer setup; uninstall via Settings → Apps.
- [ ] **Step 2: Real Windows 11 PC on the LAN (user, once):** install, no `phone` address set → mDNS finds the phone, pair, Meet in Chrome/Edge and Firefox show Phone Camera; Teams desktop if installed. Record in findings, plus the VM latency numbers and anything that behaved differently from the spec.
- [ ] **Step 3:** Linux regression: `cargo test && cargo clippy --all-targets`, `PHONECAM_TEST_DEVICE=/dev/video10 cargo test --test loopback_hw -- --ignored`, `cargo install --path receiver && systemctl --user restart phonecam` and a short call on the laptop.
- [ ] **Step 4:** Commit `docs: Windows install guide and results`.
