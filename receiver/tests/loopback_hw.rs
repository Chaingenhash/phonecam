//! Hardware test: needs a configured v4l2loopback device.
//! Run: PHONECAM_TEST_DEVICE=/dev/video10 cargo test --test loopback_hw -- --ignored
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use phonecam_receiver::sink::{FrameSink, LoopbackSink};

#[test]
#[ignore = "needs a v4l2loopback device (PHONECAM_TEST_DEVICE)"]
fn writes_frame_readable_by_ffmpeg() {
    let dev = std::env::var("PHONECAM_TEST_DEVICE").expect("set PHONECAM_TEST_DEVICE");
    let (w, h) = (320u32, 240u32);
    let mut sink = LoopbackSink::open(Path::new(&dev), w, h).expect("open sink");

    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let writer = std::thread::spawn(move || {
        // Y=200, U=V=128 in YUYV order.
        let frame: Vec<u8> = [200u8, 128].repeat((w * h) as usize);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline && !stop2.load(Ordering::Relaxed) {
            sink.write_frame(&frame).expect("write frame");
            std::thread::sleep(Duration::from_millis(33));
        }
    });

    // Let the writer produce at least one frame before a reader attaches.
    std::thread::sleep(Duration::from_millis(300));
    let out = Command::new("ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-f",
            "v4l2",
            "-video_size",
            "320x240",
            "-i",
        ])
        .arg(&dev)
        .args([
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuyv422",
            "-",
        ])
        .output()
        .expect("run ffmpeg");
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();

    assert!(
        out.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout.len(), (w * h * 2) as usize);
    assert!(
        (out.stdout[0] as i32 - 200).abs() <= 4,
        "Y = {}",
        out.stdout[0]
    );
}
