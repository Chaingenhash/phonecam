# Windows receiver (Plan 6)

Date: 2026-11-26. Full design.

## Intent

The user hands friends the release APK (Plan 7a). Friends use **Windows 11**
PCs, not Linux, and are not developers. They need a Windows program that turns
their paired phone into a webcam their call apps see (Meet / Teams in the
browser, Teams desktop, Zoom), with the same zero-touch behaviour the Linux
receiver has: starts with Windows, finds the phone, the phone's camera runs only
while a call uses it. No terminal, no config file editing.

## Decisions made with the user

- **Windows 11 only.** Windows 10 not supported. Friends' PCs are **personal
  machines with admin rights** (work laptops are a non-goal). Testing happens in
  the Windows 11 VM on the user's Arch machine (see Test environment).
- **Virtual camera through the Windows 11 virtual camera API**
  (`MFCreateVirtualCamera`), not a DirectShow filter.
- **Approach A:** a Rust tray app does all receiver work; a small Rust camera
  DLL, loaded by Windows' camera service, only hands frames to call apps and
  reports whether a call is using the camera. Same Rust codebase as the Linux
  receiver.
- **Friend UX:** installer (`phonecam-setup-<version>.exe`, admin once), app
  starts at login, tray icon with status, **Pair phone…**, **Settings…**,
  **Forget phone**, **Quit**. Pairing in a small window that shows the 6-digit
  code. No auto-update: the user hands out a new installer like a new APK.
- **Settings window** (approved mockup):

  ```
  ┌ phonecam settings ─────────────────────────────┐
  │ Picture size    (•) 1280×720  ( ) 1920×1080     │
  │ Horizon lock    [x] keep picture level          │
  │   Smoothing     [====|-----] 1.0 s              │
  │ Quality         ( ) Lower  (•) Normal ( ) High  │
  │                                                 │
  │ ▸ Advanced                                      │
  │   Phone address [            ] (blank = auto)   │
  │                                                 │
  │                [Cancel]  [Save]                 │
  └─────────────────────────────────────────────────┘
  ```

  Quality = bitrate 2 / 4 / 8 Mbps (Normal = Linux default 4 Mbps). Camera
  tuning (`[camera]`: sharpening, noise reduction) is not exposed. Saved in the
  Linux `config.toml` format.

## Goals

1. A Windows 11 call app lists a camera named **"Phone Camera"** and shows the
   phone's picture; Firefox, Chrome/Edge (Meet, Teams web) and Teams desktop at
   least. Same output as Linux: test card with status text when no stream,
   levelled picture when streaming.
2. **On-demand:** phone camera starts when a call app starts using "Phone
   Camera", stops `grace_s` (10 s) after the last one stops — same state machine
   (`ondemand.rs`) as Linux.
3. Pairing, status, forget, settings entirely from the tray, no terminal.
4. Starts by itself at login; one tray icon; a second launch does not start a
   second receiver.
5. Latency comparable to Linux on the same network (Linux today: p50 ~80 ms
   capture → device). Measured, not guessed: status shows the same latency
   numbers as `phonecam status`.
6. Install and uninstall by a non-developer in a few clicks, with a plain
   install guide (`docs/INSTALL-windows.md`), matching `docs/INSTALL-phone.md`.
7. Linux receiver behaviour unchanged (CLI, systemd, v4l2loopback, tests).

## Non-goals

- Windows 10, macOS, ARM64 Windows.
- Code signing (no certificate): SmartScreen will warn; the guide says how to
  continue, like Play Protect in the phone guide.
- Auto-update, store distribution.
- A GUI on Linux; settings UI anywhere but Windows.
- Audio, multiple phones, multiple cameras (as on Linux).
- USB transport (parked, Plan 4).
- Managed/work PCs without admin rights or with IT-controlled firewalls.
- Changing settings mid-stream (no live-update control message; no Android
  change in this plan).
- A crash watchdog: if `phonecam.exe` crashes, the friend relaunches it from the
  Start menu (designer's call).

## Anti-goals

- The camera's format changing while a call uses it (same as Linux): picture
  size changes wait until no app uses the camera.
- Latency creep over a long call: frame handoff to the camera DLL never queues
  more than the newest frame.
- A crash in our camera DLL taking down Windows' camera service for every app.
  The DLL stays small: no networking, no decoding, no phone protocol.
- Anyone on the LAN viewing the camera: pairing and authentication unchanged.
- A friend having to open a terminal, edit a file or read a log to use it.

## Constraints

- Windows 11 build 22000 or newer (`MFCreateVirtualCamera` exists from there).
- `MFCreateVirtualCamera` takes the CLSID of a COM **media source**; Windows'
  Frame Server service loads that DLL in its own process, running as a system
  account (LocalService) in session 0, not as the logged-in user. Consequences:
  - The DLL's COM registration must be machine-wide (HKLM) → installer needs
    admin once.
  - App ↔ DLL communication crosses session and account boundaries. Named
    kernel objects (shared memory, events) must live in the `Global\`
    namespace with a security descriptor that lets the other side open them.
    A normal user process usually lacks `SeCreateGlobalPrivilege`, so the
    **DLL side (LocalService, which has it) creates** the shared objects with a
    DACL granting the interactive user access, and the app opens them. The
    builder verifies this in the VM early (spike 2).
  - **Fallback if spike 2 fails (user's decision):** a small Windows service
    (`phonecam-broker`, installed and started by the installer, LocalService)
    whose only job is to create the shared objects with a DACL both sides can
    open, and keep them alive. No networking, decoding or phone protocol in it.
    The app↔DLL contract stays the same; only who creates the objects changes.
  - The app cannot assume the DLL is loaded: the Frame Server loads it only
    when an app opens the camera (and may keep or unload it).
- Media type: Frame Server and most apps prefer **NV12**. The pipeline today
  writes YUYV. The DLL offers NV12 (and may also offer YUY2 / RGB32 if a test
  app needs it); conversion happens in the app, not the DLL.
- Cross-compiled from Arch: target `x86_64-pc-windows-gnu` with
  `mingw-w64-gcc` (or `cargo-xwin` + MSVC target if mingw blocks; builder's
  call). The `openh264` crate compiles C++ from source and must build for the
  target. Rust crate `windows` (windows-rs) for Win32 / COM / Media Foundation;
  `#[implement]` for the COM interfaces.
- Microsoft's **VCamSample** (C++, github.com/smourier/VCamSample, the sample
  linked from Microsoft's virtual camera docs) is the reference for which
  interfaces the media source must implement (`IMFMediaSourceEx`,
  `IMFMediaStream2`, `IKsControl`, `IMFGetService`, attributes, sample
  allocator handling) and how registration works. Port, don't link.
- Windows Defender Firewall blocks inbound UDP 5004 (RTP) and mDNS replies for
  an unknown program; the installer adds an inbound allow rule for
  `phonecam.exe` (private networks). A network marked **Public** in Windows
  still blocks it: the guide says to set the WiFi network to Private, and the
  test card / status says when nothing arrives (existing banners).
- Pairing secret file: `%APPDATA%` is per-user by default; same plain JSON as
  Linux is acceptable (Linux relies on mode 0600 the same way).

## Approaches considered

**A. Rust tray app + small Rust camera DLL, frames via shared memory (CHOSEN).**
`phonecam.exe` runs as the user: everything the Linux daemon does, plus tray
and windows. `phonecam_vcam.dll` is the media source Frame Server loads: reads
the newest frame from shared memory, reports stream start/stop. One language,
one toolchain, cross-compiled from Arch, shares the receiver core. Cost: COM
plumbing in Rust is fiddly and bugs show up inside Windows' camera service.

**B. Same split, DLL in C++ from VCamSample.** Proven starting point; but a
second language and build, and the shared-memory format defined twice.
Rejected by the user in favour of one codebase.

**C. Everything inside the DLL.** Rejected: runs as a system account (no tray,
no per-user pairing), and a crash in networking/decoding kills the camera
service for all apps — against the anti-goals.

## Design

### Components

```
 phonecam.exe  (user session, tray app, autostart)        Frame Server (svchost, LocalService)
 ┌───────────────────────────────────────────────┐        ┌────────────────────────────────┐
 │ existing core: mDNS, control session, pairing, │        │ phonecam_vcam.dll              │
 │ RTP → decode → level/warp → card (pipeline.rs) │        │  media source "Phone Camera"   │
 │   │ FrameSink                                  │ shared │  creates Global\ shm + events  │
 │ SharedMemSink ── NV12 newest frame ───────────►│ memory ├─► serves samples to call apps  │
 │ usage watcher ◄── "streaming: yes/no" ─────────┤◄───────┤  Start/Stop → consumer flag    │
 │ tray + Pair / Settings / Status windows        │        └────────────────────────────────┘
 │ MFCreateVirtualCamera (keeps camera registered)│                ▲ call app opens camera
 └───────────────────────────────────────────────┘                │
```

### Shared memory contract (app ↔ DLL)

One versioned header + one frame slot (or two, double-buffered: builder's
call) in a `Global\phonecam-<something>` section created by the DLL. Header
carries: magic/version, width, height, format (NV12), a frame sequence counter,
and a **consumer count** written by the DLL (number of streams started and not
stopped). Events: "new frame" (app → DLL) and "consumer changed" (DLL → app).
The app polls/opens the section when it appears (the DLL creates it when
loaded); while it does not exist, consumer count = 0. The DLL always serves the
newest complete frame; if no new frame arrived it repeats the last one at the
negotiated frame rate (call apps expect a steady rate), and before any frame a
black/"starting" NV12 frame. No queue beyond the newest frame.

Exact layout, names and synchronisation (seqlock vs double buffer) are the
builder's, but they live in **one Rust module** compiled into both binaries,
with unit tests for writer/reader on the Linux host.

### Receiver core on Windows

- `pipeline.rs`, `daemon.rs` core, control, discovery, level, warp, card,
  config: compiled unchanged where possible. Linux-only code moves behind
  `cfg(target_os = "linux")` / `cfg(windows)`:
  - `sink.rs` (v4l2loopback + usage events) → Linux; new `SharedMemSink`
    (+ YUYV→NV12 or a pipeline that produces NV12 directly; builder's call,
    measured) and a usage watcher fed by the DLL's consumer count → Windows.
    Both feed the existing `DaemonInput::Usage(n)`.
  - `latency.rs` `clock_gettime(CLOCK_MONOTONIC)` → portable monotonic clock.
  - `pairing.rs` `gethostname` → `GetComputerNameExW` on Windows (PC name the
    phone shows).
  - `daemon.rs` `SO_RCVBUF` via `libc` → `socket2` or Windows equivalent.
  - `status.rs` Unix socket + peer uid: Linux only. On Windows the GUI is in
    the same process and talks to the daemon through the existing
    `DaemonSender` / `StatusRequest` / `StatusReply` types; no socket.
  - Config and pairing paths: `%APPDATA%\phonecam\config.toml` and
    `pairing.json` on Windows (`config_dir()` per platform).
- Status text reused: `cli::format_status` output shown in a **Status…**
  window (designer's call, see below).

### Virtual camera registration

At startup the app calls `MFCreateVirtualCamera` (type software camera source,
friendly name "Phone Camera", source = the DLL's CLSID) and `Start`s it, keeping
the `IMFVirtualCamera` for the app's lifetime. Lifetime/access (`Session` +
`CurrentUser` vs `System` + `AllUsers`) is the builder's call after testing in
the VM; preference: the camera exists only while phonecam runs (Session), since
the app autostarts at login. If `MFCreateVirtualCamera` fails (Windows 10, DLL
not registered) the app shows a message box with the reason and exits.

### Tray app

- Single instance (named mutex); second launch brings up the Status window.
- Windows GUI subsystem (no console window). Native Win32 controls via the
  `windows` crate (works in a VM without GPU drivers).
- Tray icon tooltip / first menu line: one-line state, e.g.
  `Redmi Note 11 – ready`, `– streaming`, `Not paired`, `Phone not found`,
  `Phone camera blocked – open phonecam on the phone`.
- Menu: state line · **Status…** · **Pair phone…** · **Settings…** ·
  **Forget phone** (confirm dialog) · **Quit**.
- **Pair phone…**: window says "On the phone, tap **Pair new PC**". Starts the
  same pairing flow as `phonecam pair` (`StatusRequest::Pair`); shows
  `Enter this code on the phone: 123 456`, then `Paired with <phone> ✓` or the
  error. If several phones are found, lists them to pick one (Linux
  `--phone ID`). Cancel aborts pairing.
- **Settings…**: the mockup above. Save writes `config.toml`.
- Test-card texts that say `run: phonecam pair` get Windows wording
  (`right-click the phonecam icon → Pair phone`); the banner text is chosen per
  platform.

### When settings apply

The control protocol sends bitrate, capture size and level request only in
`start`; there is no live update message. So:

- **Smoothing**: applies at once (PC-side only).
- **Picture size, horizon lock, quality, phone address**: apply immediately if
  no app is using the camera; otherwise at the next call start (the window says
  "Applies at the next call"). Phone address change reconnects.

(Confirmed by the user: the phone only takes these in `start`, and restarting the
stream mid-call would blank the picture. No protocol change.)

Picture size change means the DLL's advertised media type changes; it only
changes while the consumer count is 0.

### Logging

`env_logger` replaced/extended on Windows by a log file
`%LOCALAPPDATA%\phonecam\phonecam.log` (size-capped, one old copy kept). The
DLL logs to its own file in a location LocalService can write
(`%ProgramData%\phonecam\vcam.log`, created by the installer with write access
for LocalService). Status window has **Open log folder** for support.

### Installer

NSIS script (`packaging/windows/phonecam.nsi`), built on Linux with `makensis`.
Output `phonecam-setup-<version>.exe`. Installs to `%ProgramFiles%\phonecam`:

- `phonecam.exe`, `phonecam_vcam.dll`; registers the DLL (HKLM COM
  registration, e.g. via its `DllRegisterServer`).
- Firewall inbound allow rule for `phonecam.exe` (UDP, private profile).
- Autostart: HKCU `...\Run` entry (or all-users Run; builder's call), Start
  menu shortcut, launches the app at the end of setup.
- Uninstaller: quits the app, unregisters the DLL, removes firewall rule,
  autostart and files; leaves `%APPDATA%\phonecam` (pairing survives a
  reinstall) unless the user ticks "also remove settings and pairing".
- Upgrade = run a newer setup over the old one (stops the running app first).

### Build

- `cargo build --release --target x86_64-pc-windows-gnu` builds both
  binaries from the `receiver` workspace (the DLL as a `cdylib` crate or
  workspace member; builder's call). A script/Makefile target builds both and
  runs `makensis`. README gets a "Windows build" section with the Arch packages
  (`mingw-w64-gcc`, `nsis`, rust target).
- Linux `cargo test` / `cargo clippy` stay green; Windows-only modules get
  unit tests where logic is portable (shared-memory layout, NV12 conversion,
  settings ↔ config mapping, tray state text), run on Linux.

### Install guide

`docs/INSTALL-windows.md`, plain language, same style as
`docs/INSTALL-phone.md`: Windows 11 needed; run setup (SmartScreen: **More info
→ Run anyway**; admin prompt: Yes); set the WiFi network to **Private**; tray
icon → Pair phone; in the call app choose **Phone Camera**; what the tray states
mean. `INSTALL-phone.md` step 4 links to it and names the camera.

## Test environment

Windows 11 runs in Docker (`dockurr/windows`, container `omarchy-windows`,
compose file `/var/lib/omarchy/windows/docker-compose.yml`, managed by Omarchy).
Screen at `http://127.0.0.1:8006/` (noVNC) and RDP on `127.0.0.1:3389`.

- **Getting builds in:** host folder
  `/var/lib/omarchy/windows/mounts/users/1000/shared` is the VM's shared folder
  (`\\host.lan\Data` inside Windows); writable from the host.
- **Running commands in the VM:** none today. Plan task 0 (needs the user's OK,
  it edits the Omarchy compose file and recreates the container, VM disk kept):
  enable OpenSSH Server in Windows and forward `127.0.0.1:2222 → 22`, so the
  builder can install, run, read logs and check registry/firewall from the
  host. GUI checks (tray, windows, call apps) stay manual through the noVNC
  page, with written steps for the user.
- **Network:** the container is NAT'd (docker bridge `windows_default`), not on
  the LAN. Consequences for testing:
  - mDNS from the phone never reaches the VM: tests use **Settings → Advanced →
    Phone address**. mDNS discovery on Windows is verified on a real friend
    PC (or the user's) at the end, not in the VM.
  - The app connects out to the phone (TCP 5005, works through NAT). RTP comes
    back to the **host's** LAN IP on UDP 5004: task 0 also forwards host UDP
    5004 → VM. The Linux phonecam daemon must be stopped while testing the VM
    (same port).
  - Latency measured in the VM includes the extra NAT hop and software
    rendering; it is indicative only.

## Verification (in the Windows 11 VM, phone on the same LAN)

1. Install on clean VM: SmartScreen + UAC only; tray icon appears; camera
   "Phone Camera" listed in Windows Camera app, Firefox, Edge/Chrome
   (meet.google.com test), Teams desktop if installable.
2. Pair from tray with the release APK (phone address set); reboot VM: app
   starts, phone found.
3. On-demand: open camera in a browser → phone streams; close → phone stops
   after ~10 s. Two apps at once (Camera app + browser) → stops only after both
   close.
4. Settings: horizon lock off/on, quality, size (while idle and during a call:
   deferred), phone address with mDNS blocked.
5. Status window latency vs Linux on the same phone/network; note in
   `docs/findings/2026-11-windows-receiver.md`.
6. Kill `phonecam.exe` during a call: call app shows a frozen/black frame, does
   not crash; restart app → picture returns (re-open of camera acceptable if
   needed; record behaviour).
7. Uninstall leaves no camera, no tray, no firewall rule; reinstall keeps
   pairing.
8. On a real Windows 11 PC on the LAN (friend's or user's), once: install,
   mDNS finds the phone without a phone address, pair, call.
9. Linux: `cargo test`, `cargo clippy --all-targets`, hardware loopback test,
   daemon on the laptop unchanged.

## Left to the builder

- Shared-memory layout, naming, sync scheme; DLL lifetime handling.
- Virtual camera lifetime/access flags; which extra media types to offer.
- NV12 conversion placement (sink vs pipeline), measured on latency.
- mingw vs `cargo-xwin`; crate/workspace layout for the DLL; Win32 GUI code
  structure; icon art (reuse the Android camera glyph).
- Exact tray state wording beyond the examples; log rotation details.
- Early spike order: (0) VM SSH + UDP forward, (1) DLL +
  `MFCreateVirtualCamera` showing a static frame in the VM, (2) cross-session
  shared memory (fallback: broker service), (3) everything else.

## Calls made by the designer (not discussed with the user)

- No crash watchdog.
- VM test setup: SSH + UDP 5004 forward via the Omarchy compose file; phone
  address instead of mDNS in the VM; one real-PC check at the end.
- A **Status…** window (the `phonecam status` text) and **Open log folder**,
  for supporting friends remotely.
- Installer: NSIS, firewall rule, uninstaller keeps pairing by default.
- Guide tells friends to set their WiFi network to Private.
- Unsigned binaries (SmartScreen warning accepted, like the APK).
- `%APPDATA%\phonecam\` for config/pairing, plain JSON pairing file.
