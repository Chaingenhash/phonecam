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
