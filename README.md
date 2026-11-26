# phonecam

Use an Android phone as a PC webcam. The Android app streams H.264 over RTP/UDP; the Rust receiver (`receiver/`) decodes it and writes YUYV frames to a v4l2loopback device that browsers see as a camera called "Phone Camera".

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

Only needed if ufw is enabled (`sudo ufw status` says `active`): allow the stream in from your LAN, adjusting the subnet to yours.

```bash
sudo ufw allow from 192.168.1.0/24 to any port 5004 proto udp comment phonecam
```

## Running the receiver

```bash
cd receiver && cargo run --release -- daemon --device /dev/video10 --port 5004
```

Flags:

| Flag | Default | Meaning |
|---|---|---|
| `--device` | `/dev/video10` | v4l2loopback output device |
| `--port` | `5004` | UDP port to listen on |
| `--bind` | `0.0.0.0` | address to bind |
| `--width` | `1280` | frame width (even, up to 4096) |
| `--height` | `720` | frame height (even, up to 4096) |

**The phone's resolution and the receiver's must match.** The app sends 720p (1280x720) or 1080p (1920x1080); for 1080p run the receiver with `daemon --width 1920 --height 1080`. Frames of a different size are not shown (the device keeps the placeholder).

Set `RUST_LOG=debug` for more logging; stats are logged every 5 s. Until a phone connects, the device shows a placeholder image. During brief packet loss the last good frame stays on screen until the next keyframe (at most about a second); the placeholder returns when the stream stops for 0.5 s or nothing has decoded for 3 s.

## Android app

Build and install with the phone connected over USB (USB debugging enabled):

```bash
cd android && ./gradlew installDebug
```

On MIUI/HyperOS phones an "Install via USB" prompt appears on the phone: tap **Install**.

Open **phonecam** on the phone, grant **Camera** and **Notifications** when asked, enter the PC's LAN IP address (e.g. from `ip -4 addr`), keep port 5004, pick 720p or 1080p and tap **Start**. Streaming runs as a foreground service; a notification shows while it is active.

Headless start/stop over adb:

```bash
adb shell am start -n io.github.chaingenhash.phonecam/.MainActivity \
    --es host <PC-IP> --ei port 5004 --ez autostart true   # add --ei height 1080 for 1080p
adb shell am start -n io.github.chaingenhash.phonecam/.MainActivity --ez stop true
```

## Debugging the stream without the receiver

`docs/debug/phonecam.sdp` describes the stream (H.264, payload type 96, port 5004), so ffplay can show it directly. Stop the receiver first (only one program can bind the port):

```bash
ffplay -protocol_whitelist file,udp,rtp -fflags nobuffer -flags low_delay docs/debug/phonecam.sdp
```

## Tests

```bash
cd receiver && cargo test && cargo clippy --all-targets
# needs /dev/video10, v4l2-ctl (v4l-utils), and no receiver running:
PHONECAM_TEST_DEVICE=/dev/video10 cargo test --test loopback_hw -- --ignored
cd ../android && ./gradlew testDebugUnitTest
```
