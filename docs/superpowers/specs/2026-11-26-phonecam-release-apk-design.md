# Release APK for friends (Plan 7a)

Date: 2026-11-26. Short design (small change). Approved by the user.

## Intent

The user hands a signed APK file directly to friends (no store, no public
download; the repo stays private). Friends use Windows PCs, so the Windows
receiver (Plan 6) follows as a separate project; this plan makes the phone side
ready and testable with the existing Linux receiver.

## Decisions (user)

- Distribution: user passes the APK file; no GitHub release page needed.
- Android 13+ (minSdk 33 stays).
- APK first, Windows receiver after, as its own design.

## Design

1. **Release signing:** keystore `~/.config/phonecam/release.jks`; properties
   `phonecamReleaseStoreFile`, `phonecamReleaseStorePassword`,
   `phonecamReleaseKeyAlias`, `phonecamReleaseKeyPassword` in
   `~/.gradle/gradle.properties` (never in git). `./gradlew assembleRelease`
   produces `phonecam-<versionName>.apk`; without the properties the release task
   fails with a message naming them. README: how to create the key (`keytool`)
   and that losing it means friends cannot update without uninstalling.
2. **Debug/release side by side:** debug `applicationIdSuffix = ".debug"` and
   label "phonecam (debug)". Release keeps `io.github.chaingenhash.phonecam`.
3. **Version and look:** versionCode 2, versionName "1.0.0"; an adaptive vector
   launcher icon (camera glyph); the main screen shows the version.
4. **Hardening for other phones:**
   - PC (Rust): validate `started.camera` — hfov in (1°, 170°), sensor_orientation
     in {0, 90, 180, 270}, capture size even and ≤ 4096; otherwise treat as no
     orientation (plain crop, status "no orientation from phone") and log why.
   - Phone: when there is no `TYPE_GAME_ROTATION_VECTOR` sensor or no usable 4:3
     capture size, the main screen says "Horizon lock not available on this phone".
5. **Install guide for friends:** `docs/INSTALL-phone.md` — allow installing the
   APK, grant camera/notifications, work through the start-after-reboot checklist,
   pair with the PC. (PC part arrives with the Windows receiver.)
6. **Hardware checks:** release APK installs and pairs on the Nothing; 180° roll
   (open from horizon lock); debug and release coexist.

## Non-goals

Play Store, CI builds, R8/minification, Android < 13, the Windows receiver.

## Calls made by the designer

Key location and property names, simple vector icon (no mockup), version 1.0.0,
R8 off.
