# phonecam

Use an Android phone as a PC webcam. The Android app streams H.264 over RTP/UDP; the Rust receiver (`receiver/`) decodes it and writes YUYV frames to a v4l2loopback device that browsers see as a camera called "Phone Camera".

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

Run the receiver:

```bash
cd receiver && cargo run --release -- --device /dev/video10 --port 5004
```

Flags: `--device`, `--port`, `--width`, `--height`, `--bind`. Set `RUST_LOG=debug` for more logging.
Until a phone connects, the device shows a placeholder image.
