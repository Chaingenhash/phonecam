# phonecam

Use an Android phone as a PC webcam. The Android app streams H.264 over RTP/UDP; the Rust receiver (`receiver/`) decodes it and writes YUYV frames to a v4l2loopback device that browsers see as a camera called "Phone Camera". On Windows 11 the same receiver runs as a tray app behind a virtual camera (see [Windows receiver](#windows-receiver)).

## Build dependencies

- **Receiver (PC):** a Rust toolchain (1.88 or newer, via rustup) and a C/C++ toolchain (`gcc`/`g++` or `clang`) — the `openh264` crate compiles the decoder from source. `nasm` is optional; with it installed the decoder is built with its assembly paths and decodes faster.
- **Android app:** JDK 17 and the Android SDK (platform 36), e.g. from Android Studio; set `ANDROID_HOME` or `android/local.properties` (`sdk.dir=...`). `adb` to install.

## Setup (PC)

Requires the `v4l2loopback` kernel module. Install the config (needs sudo):

```bash
sudo cp packaging/modprobe.d/phonecam.conf /etc/modprobe.d/
sudo cp packaging/modules-load.d/phonecam.conf /etc/modules-load.d/
sudo cp packaging/udev/70-phonecam.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo modprobe -r v4l2loopback; sudo modprobe v4l2loopback
```

Expected:

- `ls -l /dev/video10` exists
- `getfacl /dev/video10` shows access for your user (udev `uaccess` tag)
- `cat /sys/class/video4linux/video10/name` prints `Phone Camera`

### Firewall

Only needed if ufw is enabled (`sudo ufw status` says `active`): allow the stream in from your LAN, and mDNS replies so the daemon can find the phone. Adjust the subnet to yours.

```bash
sudo ufw allow from 192.168.1.0/24 to any port 5004 proto udp comment phonecam
sudo ufw allow from 192.168.1.0/24 to any port 5353 proto udp comment phonecam-mdns
```

## Installing the receiver

```bash
cargo install --path receiver          # installs ~/.cargo/bin/phonecam
mkdir -p ~/.config/systemd/user
cp packaging/systemd/phonecam.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now phonecam
```

The daemon runs in the background: it finds the paired phone on the network (mDNS), and the phone's camera runs only while an application uses the "Phone Camera" device (it stops 10 s after the last one leaves). Logs: `journalctl --user -u phonecam -f`. After `cargo install` of a new version, `systemctl --user restart phonecam`.

### Pairing

Once per phone/PC pair:

1. Open **phonecam** on the phone and tap **Pair new PC** (pairing mode lasts 2 minutes).
2. On the PC run `phonecam pair`. The daemon contacts the phone and prints a code:
   ```
   Enter this code on the phone: 123456
   Waiting for the phone… (Ctrl-C cancels)
   ```
   If more than one phone is found on the network, `phonecam pair` lists them all; run it again with `--phone <ID>`.
3. The phone now shows **Code from <your PC>** with a 6-digit field: type the code from the terminal and tap **Pair**. The terminal prints `Paired with Redmi Note 11.`
4. Done: the daemon switches to the new pairing at once (no restart).

The phone checks the code, so only the PC whose code you typed gets paired. A wrong code can be retyped; the third wrong code ends pairing mode (start again from step 1). `phonecam forget` deletes the pairing (`~/.config/phonecam/pairing.json`).

### Commands

| Command | Does |
|---|---|
| `phonecam daemon` | the receiver (run by the systemd unit) |
| `phonecam pair [--phone ID]` | pair with a phone |
| `phonecam status [--json]` | phone, connection, consumer, latency, loss, phone stats |
| `phonecam forget` | forget the paired phone |
| `phonecam start` | allow streaming again after the phone stopped on an error (it streams as soon as an application uses the camera) |
| `phonecam settings [--json]` | picture size, horizon lock, smoothing, quality |
| `phonecam set KEY=VALUE…` | change them: `size=720p\|1080p`, `level=on\|off`, `smoothing=0..5` (seconds), `quality=lower\|normal\|high` (2 / 4 / 8 Mbps) |
| `phonecam tray` | tray icon with the same settings, for desktops other than Omarchy |

The client commands talk to the daemon over `$XDG_RUNTIME_DIR/phonecam.sock` (or `/run/user/$UID/phonecam.sock` when `XDG_RUNTIME_DIR` is unset; there is no `/tmp` fallback) and only to a daemon running as your own user; if the daemon is not running they say so (`systemctl --user start phonecam`).

```
$ phonecam status
phone:    Redmi Note 11 (192.168.1.83)  paired, connected, rtt 4 ms
consumer: active — streaming 1280x720@30
latency:  p50 78 ms  p95 104 ms  max 131 ms   (capture → device)
network:  loss 0.0%  frames dropped 0  phone send-queue drops 0
phone:    30.0 fps  4012 kbps  battery 31 °C
```

### Configuration

Optional, `~/.config/phonecam/config.toml`:

```toml
width = 1280            # output size (the phone is asked for the same)
height = 720
grace_s = 10            # keep streaming this long after the last consumer
phone = "192.168.1.83"  # skip mDNS and connect here ("ip" or "ip:port")
control_port = 5005     # port used with a bare `phone = "ip"`
bitrate = 4000000       # bps asked of the phone's encoder (100000..50000000)
udp_port = 5004         # UDP port the stream arrives on (`--port` overrides)

[camera]                # image quality; every key optional (phone default in brackets)
edge = "hq"             # sharpening: off | fast | hq            [hq]
noise_reduction = "minimal"  # off | fast | hq | minimal        [minimal]
sharpness = 4           # 0..6, Qualcomm phones only (ignored elsewhere) [4]

[level]                 # horizon lock: keeps the picture level when the phone tilts
enabled = true          # false = today's plain stream, no orientation asked of the phone
smooth_s = 1.0          # roll smoothing in seconds, 0..5
capture_width = 1440    # the phone captures this size; the daemon crops/upscales it to
capture_height = 1080   # `width` x `height`. Unset = 1440x1080. Set explicitly: even, >= output, <= 4096
```

The horizon lock needs a phone that reports its orientation; `phonecam status` shows `level:` as `on`, `off` or `no orientation from phone`. Levelling works from a 1440x1080 capture (the largest 4:3 an H.264 level 4 encoder takes; a bigger output is upscaled), which costs a little latency. If that matters, set `capture_width = 1280` and `capture_height = 960`: a smaller capture, lower latency, less room to rotate before the picture zooms in.

The phone skips any camera setting its camera does not support. Unknown keys or sections anywhere in the file stop the daemon with an error, so typos don't go unnoticed.

If the phone is never found (mDNS blocked by the network or the firewall), set `phone` to its IP address. Restart the daemon after editing.

### Running by hand

```bash
cd receiver && cargo run --release -- daemon --device /dev/video10 --port 5004
```

Flags (they override the config file):

| Flag | Default | Meaning |
|---|---|---|
| `--device` | `/dev/video10` | v4l2loopback output device |
| `--port` | `5004` | UDP port to listen on |
| `--bind` | `0.0.0.0` | address to bind |
| `--width` | `1280` | frame width (even, up to 4096) |
| `--height` | `720` | frame height (even, up to 4096) |
| `--watch-usage` | off | log every consumer start/stop at info level |

Set `RUST_LOG=debug` for more logging; stats are logged every 5 s. Until a phone streams, the device shows a colour-bar test card whose middle band says what the daemon is doing: `Connecting to phone...`, `Starting phone camera...`, `Phone connection lost - reconnecting...`, `Phone camera not paired - run: phonecam pair`, `Phone rejected this PC - run: phonecam pair`, `Phone camera error - see phonecam status`, or `NO SIGNAL` when idle (`cargo run --example card -- <dir>` writes them all as PPM images). During brief packet loss the last good frame stays on screen until the next keyframe (at most about a second); the placeholder returns when the stream stops for 0.5 s or nothing has decoded for 3 s.

### Settings from the desktop

`phonecam set`, the Omarchy bar widget and the tray all change `~/.config/phonecam/config.toml` through the daemon, which checks the new values first (a change the daemon could not start with is refused and the file is left alone) and writes only the keys you changed. Saving through them drops comments from the file.

- **Smoothing** applies at once.
- **Size, horizon lock and quality** need the daemon to restart, which it does by itself: at once when no app uses the camera, otherwise after the call ends (and the 10 s grace). Until then the widget and tray say "changes waiting for the next call".
- A size given with `--width`/`--height` on the daemon's command line wins over the file; the widget then says the size is set by a command-line flag.

### Bar widget (Omarchy)

```bash
packaging/omarchy/install.sh     # copies to ~/.config/omarchy/plugins/phonecam.camera and enables it
```

A camera icon on the right of the bar:

| Icon | Means |
|---|---|
| camera, plain | idle: no app uses the camera |
| camera, amber | an app wants the camera, the phone is starting |
| camera, red | live: an app is showing the phone's picture |
| warning sign | needs you: not paired, phone rejected this PC, camera blocked on the phone, an app is waiting and the phone has not answered for 5 s, or the camera-use watch failed |
| camera crossed out | the daemon is not running |

Click it for the panel: state, latency/fps/bitrate/temperature, the four settings, and **Pair…** (shows the code to type on the phone). The widget runs `phonecam` from `~/.cargo/bin` even when that is not on the PATH. Uninstall: `omarchy plugin disable phonecam.camera` and delete the folder.

### Tray icon (other desktops)

`phonecam tray` puts the same icon in any StatusNotifierItem tray (KDE, XFCE, Waybar's `tray` module, GNOME with the AppIndicator extension). Its menu shows the state and the settings, and has **Pair…** (the code comes up as a notification), **Status** and **Quit**. To start it with the session:

```bash
mkdir -p ~/.config/autostart
sed "s|^Exec=phonecam|Exec=$HOME/.cargo/bin/phonecam|" packaging/linux/phonecam-tray.desktop > ~/.config/autostart/phonecam-tray.desktop
```

(the absolute path, because `~/.cargo/bin` is usually not on the session's PATH). On Omarchy use the bar widget instead.

## Android app

Build and install with the phone connected over USB (USB debugging enabled):

```bash
cd android && ./gradlew installDebug
```

On MIUI/HyperOS phones an "Install via USB" prompt appears on the phone: tap **Install**.

### Release build (APK to hand to others)

A release APK is signed with your own key. Create it once (keep the passwords somewhere safe):

```bash
mkdir -p ~/.config/phonecam
keytool -genkeypair -keystore ~/.config/phonecam/release.jks -alias phonecam \
  -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=phonecam"
```

Then add to `~/.gradle/gradle.properties` (not to the repo):

```properties
phonecamReleaseStoreFile=/home/<you>/.config/phonecam/release.jks
phonecamReleaseStorePassword=...
phonecamReleaseKeyAlias=phonecam
phonecamReleaseKeyPassword=...
```

Build: `cd android && ./gradlew assembleRelease` → `android/app/build/outputs/apk/release/phonecam-<version>.apk`. Without the properties the release build stops with a message naming them; debug builds never need them.

**Back up `release.jks` and its passwords** (e.g. in a password manager). Android only installs an update signed with the same key: without it, anyone who has your APK must uninstall it (and pair again) before installing a newer one.

Give friends the APK together with [docs/INSTALL-phone.md](docs/INSTALL-phone.md) (phone setup in plain language).

The debug build installs as a separate app, "phonecam (debug)", so both can be on the same phone; each is paired on its own.

Open **phonecam** on the phone and grant **Camera** and **Notifications** when asked. The app enters ready mode: a foreground service listens for the PC on TCP port 5005 and advertises itself over mDNS (`_phonecam._tcp`); the camera stays closed until the paired PC asks for video. A notification shows the state: "Not paired", "Ready" or "Streaming to <PC>". Open the app once after every phone reboot (Android only lets a camera service start while the app is visible).

To pair, tap **Pair new PC** (pairing mode lasts 2 minutes), run `phonecam pair` on the PC and type the 6-digit code it prints into the phone, then tap **Pair**. **Forget PC** removes the pairing.

### Starting by itself after a reboot

The app starts itself when the phone boots, once a PC is paired. Android only lets a camera service use the camera if it was started while the app was on screen, so at boot the app opens an invisible screen for a moment (this needs **Display over other apps**).

Open phonecam once and work through **Start after reboot - one-time settings** on its main screen: each row has an **Open** button to the right settings page.

- **Display over other apps**: on (checked by the app).
- **Battery: no restrictions** (checked by the app).
- On MIUI / HyperOS also (the app cannot read these, shown as `?`): **Autostart** on, **Display pop-up windows while running in the background** allowed, **Show on Lock screen** allowed. Locking phonecam in the recent-apps view (long-press its card → lock icon) also keeps MIUI from killing it.

Then reboot the phone to test: without touching it, join a call on the PC. The main screen shows `Last boot: started automatically at HH:MM`. If the camera is still refused, the PC's test card says `Phone camera blocked - open phonecam on the phone once`; opening the app fixes it until the next reboot.

With a PIN, pattern or password lock, Android starts apps only after the first unlock following a reboot; with a plain swipe lock (or none) no touch is needed. Tested on Android 13 only: Android 14+ restricts background camera services further.

Device Owner mode would make this sturdier but needs a factory reset; it is not supported yet.

Headless ready mode over adb:

```bash
adb shell am start -n io.github.chaingenhash.phonecam/.MainActivity --ez ready true
adb shell am start -n io.github.chaingenhash.phonecam/.MainActivity --ez quit true
```

## Windows receiver

Windows 11 only (x64). `phonecam.exe` is a tray app running the same receiver core; `phonecam_vcam.dll` is a Media Foundation media source that Windows' Frame Server loads for the virtual camera **"Phone Camera (Windows Virtual Camera)"** (registered with `MFCreateVirtualCamera` while the app runs). Frames go from the app to the DLL through the shared section `Global\phonecam-frames` (`receiver/frameshare`); the DLL reports back how many apps use the camera, which drives on-demand start/stop like v4l2loopback's usage events on Linux. Pairing, status, settings and forget are in the tray menu. Friends' guide: [docs/INSTALL-windows.md](docs/INSTALL-windows.md).

Settings live in `%APPDATA%\phonecam\config.toml` (same format as Linux; the Settings window writes `width`, `height`, `bitrate`, `[level]` and `phone`), the pairing in `%APPDATA%\phonecam\pairing.json`, the log in `%LOCALAPPDATA%\phonecam\phonecam.log`, the picture size the DLL advertises in `C:\ProgramData\phonecam\output-size.txt` and the DLL's log in `C:\ProgramData\phonecam\vcam\vcam.log` (writable only by SYSTEM, LocalService and Administrators).

Security note: the shared section is readable and writable by every interactive user on the PC (the camera DLL runs as LocalService and cannot tell which Windows account registered the camera). On a PC with several signed-in accounts another account could read the frames, feed its own into the camera, or keep the phone streaming. phonecam targets personal one-account PCs; separating accounts would need a broker service.

### Building

Cross-built on Linux in Docker (mingw-w64, `x86_64-pc-windows-gnu`, NSIS); nothing to install on the host besides Docker:

```bash
packaging/windows/build.sh check   # cargo check for Windows
packaging/windows/build.sh build   # receiver/target/x86_64-pc-windows-gnu/release/{phonecam.exe,phonecam_vcam.dll}
packaging/windows/build.sh dist    # dist/phonecam-setup-<version>.exe
```

The installer registers the DLL (HKLM), adds a firewall rule for `phonecam.exe` (inbound UDP, private networks), starts phonecam at sign-in (HKLM Run) and stops Windows' camera service while it replaces the DLL. The binaries are unsigned (SmartScreen warns once).

### Testing in a VM

Notes from testing in Omarchy's Windows 11 container are in [docs/findings/2026-11-windows-receiver.md](docs/findings/2026-11-windows-receiver.md). Behind NAT the VM cannot find the phone by mDNS: set `phone = "<phone ip>"` and forward a UDP port (`udp_port = 5006`, not the Linux daemon's 5004). `cargo run --bin vcam-register` / `vcam-feed` are dev tools that register the camera and feed it a test pattern without the receiver.

## Debugging the stream without the receiver

`docs/debug/phonecam.sdp` describes the stream (H.264, payload type 96, port 5004), so ffplay can show it directly. Stop the receiver first (only one program can bind the port):

```bash
ffplay -protocol_whitelist file,udp,rtp -fflags nobuffer -flags low_delay docs/debug/phonecam.sdp
```

## Tests

```bash
cd receiver && cargo test --workspace && cargo clippy --workspace --all-targets
# needs /dev/video10, v4l2-ctl (v4l-utils), and no receiver running:
PHONECAM_TEST_DEVICE=/dev/video10 cargo test --test loopback_hw -- --ignored
cd ../android && ./gradlew testDebugUnitTest
```
