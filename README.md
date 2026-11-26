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

1. Open **phonecam** on the phone and tap **Pair new PC**. The phone shows a 6-digit code (pairing mode lasts 2 minutes).
2. On the PC run `phonecam pair`. The daemon contacts the phone and asks for the code:
   ```
   Enter the 6-digit code shown on the phone: 123456
   Paired with Redmi Note 11.
   ```
   If several phones are in pairing mode, `phonecam pair` lists them; run it again with `--phone <ID>`.
3. Done: the daemon switches to the new pairing at once (no restart).

A wrong code aborts the pairing; start again from step 1. `phonecam forget` deletes the pairing (`~/.config/phonecam/pairing.json`).

### Commands

| Command | Does |
|---|---|
| `phonecam daemon` | the receiver (run by the systemd unit) |
| `phonecam pair [--phone ID]` | pair with a phone |
| `phonecam status [--json]` | phone, connection, consumer, latency, loss, phone stats |
| `phonecam forget` | forget the paired phone |
| `phonecam start` | ask the phone to stream now (after it stopped on an error) |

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
```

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

Set `RUST_LOG=debug` for more logging; stats are logged every 5 s. Until a phone streams, the device shows a placeholder image. During brief packet loss the last good frame stays on screen until the next keyframe (at most about a second); the placeholder returns when the stream stops for 0.5 s or nothing has decoded for 3 s.

## Android app

Build and install with the phone connected over USB (USB debugging enabled):

```bash
cd android && ./gradlew installDebug
```

On MIUI/HyperOS phones an "Install via USB" prompt appears on the phone: tap **Install**.

Open **phonecam** on the phone and grant **Camera** and **Notifications** when asked. The app enters ready mode: a foreground service listens for the PC on TCP port 5005 and advertises itself over mDNS (`_phonecam._tcp`); the camera stays closed until the paired PC asks for video. A notification shows the state: "Not paired", "Ready" or "Streaming to <PC>". Open the app once after every phone reboot (Android only lets a camera service start while the app is visible).

To pair, tap **Pair new PC** (pairing mode lasts 2 minutes), run `phonecam pair` on the PC and type the 6-digit code the phone shows. **Forget PC** removes the pairing.

Headless ready mode over adb:

```bash
adb shell am start -n io.github.chaingenhash.phonecam/.MainActivity --ez ready true
adb shell am start -n io.github.chaingenhash.phonecam/.MainActivity --ez quit true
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
