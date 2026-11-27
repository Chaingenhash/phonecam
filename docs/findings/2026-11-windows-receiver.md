# Windows receiver — findings (Plan 6)

## Test VM (2026-11-26)

- Windows 11 build 26200 in Omarchy's `dockurr/windows` container
  (`/var/lib/omarchy/windows/docker-compose.yml`), NAT'd on docker bridge.
- Added ports: `127.0.0.1:2222:22` (OpenSSH Server in the VM, key auth for the
  `acer` admin account; SSH sessions run elevated, session 0) and
  `5006:5006/udp` (RTP from the phone; the Linux daemon keeps 5004).
- Host→VM clipboard does not work in noVNC; the Samba share `\\host.lan\Data`
  (host `/var/lib/omarchy/windows/mounts/users/1000/shared`) does, but Windows
  caches the directory listing: files written on the host after Explorer
  opened the share stay invisible (directory lease not broken by host-side
  writes). `\\20.20.20.1\Data` or opening a file by name works.
- GUI programs must run in the user's desktop session: a scheduled task with
  `/it /ru acer`, started with `schtasks /run`.
- ffmpeg (gyan.dev essentials 9.1) at `C:\tools\ffmpeg\bin` for DirectShow
  captures.

## Virtual camera spike (Task 4)

- `phonecam_vcam.dll` (Rust, windows-rs 0.62, mingw cross build) registers
  with `regsvr32` (HKLM CLSID) and links only Windows system DLLs.
- `MFCreateVirtualCamera` (Session lifetime, CurrentUser access) from a
  process in the desktop session: the camera appears to DirectShow as
  **"Phone Camera (Windows Virtual Camera)"** — Windows appends the suffix.
  The install guide must use that name.
- Frame Server loads the DLL twice at registration (one probe that shuts down
  at once, one that stays); a capture logs stream start/stop.
- `ffmpeg -f dshow` captured 60 NV12 frames 1280x720 at 30 fps (sample
  duration 333333) showing the moving test bar. ffmpeg warned its real-time
  buffer was full: samples are produced as fast as Frame Server requests them
  (no pacing in the DLL, same as VCamSample); watch for this with real apps.

## Frames across sessions (Task 5)

- The DLL creates `Global\phonecam-frames` with SDDL
  `D:(A;;GA;;;SY)(A;;GA;;;LS)(A;;GRGW;;;IU)`; a process in the user's desktop
  session (`vcam-feed.exe`, scheduled task, non-elevated) opens it and writes
  frames; ffmpeg captures them. The broker-service fallback is not needed.
- `MFCreateVirtualCamera` loads the DLL into the calling process too (a probe
  source that shuts down at once), so the section may first be created there.
- Consumer count seen by the app: 0 idle, 1 within a second of a capture
  starting, back to 0 when it stops.
- Without pacing Frame Server requests samples back to back (ffmpeg's dshow
  buffer overflowed). The DLL now holds each sample to its 1/30 s slot:
  ffmpeg reports exactly 30 fps, 150 frames in 5 s.
- openh264 is C++: the cross build links libstdc++ statically
  (`CXXSTDLIB=static=stdc++`, `-L /opt/mingw-gcc`); without it the exe needed
  `libstdc++-6.dll` (STATUS_DLL_NOT_FOUND from the scheduled task).

## Tray app with the phone (Task 7, Nothing A059, release APK)

- Tray icon, menu, Pair window and Status window work in the VM (user).
  Pairing from the tray: code shown, typed on the phone, "Paired with A059".
- Windows **Camera** app (Media Foundation) shows the phone's levelled
  picture; the phone starts within ~1 s of the app opening the camera and
  stops 10 s (grace) after it closes.
- RTP reaches the VM through Docker/QEMU NAT with the phone's source address
  intact: `foreign=0`, loss 0 %.
- Latency in the VM (2 vCPUs, software rendering, NAT): p50 95–122 ms,
  p95 125–200 ms, stable over minutes; decode+write ~15 ms, warp ~10 ms.
  Linux on the laptop: p50 ~80 ms. Indicative only.
- Two DirectShow captures at once: the second ffmpeg fails with "I/O error"
  (the first keeps running; the phone stops only after it ends). Known
  limitation for now; two call apps at once are rare.
- A second phonecam.exe logs "already running" and makes the first open
  its Status window. (Note: a scheduled task does not start a second copy of
  itself; test with a second task.)

## Settings (Task 8)

- Settings window renders and saves; a bad phone address (`abc`) is refused
  with the error under the field (user).
- Smoothing changed during a call applies at once (`horizon lock smoothing
  2.0 s` in the log).
- Picture size: Frame Server keeps the camera's media source (and its single
  media type) alive across calls, so restarting the receiver at a new size
  left apps on the old size (`frame 1920x1080 does not match stream
  1280x720`, frozen picture). Fix: when the size changes the app removes and
  registers the virtual camera again, and Windows builds a new source; the
  DLL also scales a mismatched frame (nearest neighbour) instead of dropping
  it. Verified: idle switch to 1080p → Camera app at 1080p; switch during a
  call → "Applies at the next call", applied after the camera was free and
  the 10 s grace ended → next call at 1080p.
- `phonecam.exe` must write `output-size.txt` before registering the camera
  (the DLL reads it when the source is built); fixed.
- Camera registration right after Frame Server restarts can fail; the app
  retries for ~10 s before the error box (also covers late Frame Server
  start at login).
- Once the Camera app showed a "Phone Camera" loading screen after being
  closed and reopened within the grace period at 1080p; not reproduced with
  sample diagnostics in the DLL (it delivered samples normally in later
  runs). The Camera app keeps the camera open in the background and
  reconnects by itself after Frame Server restarts — a second app on the
  camera then fails ("I/O error").
- 1080p in the VM: decode+level+upscale is heavy on 2 vCPUs — latency p50
  ~130–175 ms, p95 up to ~550 ms. Re-measure on a real PC.

## Installer (Task 9)

- `phonecam-setup-1.0.0.exe` (NSIS, 2.9 MB). Silent install over SSH and a
  normal double-click install by the user both work: files in
  `C:\Program Files\phonecam`, DLL registered (HKLM CLSID), HKLM Run entry,
  Start-menu shortcut, firewall rule (inbound UDP, private, phonecam.exe),
  `C:\ProgramData\phonecam` writable by Users and LocalService, Apps entry.
- After a VM reboot phonecam starts by itself, still paired, phone connected.
- Upgrade (1.0.1 over 1.0.0) during a capture: setup stops phonecam and the
  Frame Server service to replace the DLL — the running capture ends; the new
  version starts, keeps the pairing, and captures at 30 fps.
- Uninstall (default) removes files, CLSID, Run entry, firewall rule and the
  camera, keeps `%APPDATA%\phonecam`; reinstall is still paired. With "Also
  remove settings and pairing" ticked the user must pair again (and in the VM
  re-enter the phone address: NAT, no mDNS).
- The Pair window was too short for an error plus the instructions; enlarged.

## Real Windows 11 PC (2026-11-27)

- Install, pairing, phone found automatically, calls, 1080p: all fine.
- Quit from the tray menu works.
- Two apps on the camera at once works (Google Meet and Teams together); the
  "I/O error" seen in the VM was specific to the VM / Windows Camera app.
- Uninstall with "Also remove settings and pairing (all Windows accounts)"
  works.
- A Windows "let Claude access your camera?" prompt appeared at startup: that
  is the Claude desktop app reacting to the new camera, not phonecam
  (phonecam provides a camera and never asks to use one).
