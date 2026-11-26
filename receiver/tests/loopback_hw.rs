//! Hardware test: needs a configured v4l2loopback device and `v4l2-ctl`
//! (v4l-utils). Make sure no phonecam-receiver is using the device.
//! Run: PHONECAM_TEST_DEVICE=/dev/video10 cargo test --test loopback_hw -- --ignored
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use phonecam_receiver::sink::{FrameSink, LoopbackSink};

/// The reader is killed if it hasn't finished by then, so the test can't hang.
const READER_DEADLINE: Duration = Duration::from_secs(10);

#[test]
#[ignore = "needs a v4l2loopback device (PHONECAM_TEST_DEVICE)"]
fn writes_frame_readable_by_v4l2_ctl() {
    let dev = std::env::var("PHONECAM_TEST_DEVICE").expect("set PHONECAM_TEST_DEVICE");
    let (w, h) = (320u32, 240u32);
    let mut sink = LoopbackSink::open(Path::new(&dev), w, h).expect("open sink");

    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let writer = std::thread::spawn(move || {
        // Y=200, U=V=128 in YUYV order.
        let frame: Vec<u8> = [200u8, 128].repeat((w * h) as usize);
        // Outlives the reader's deadline; stopped early once the reader exits.
        let deadline = Instant::now() + READER_DEADLINE + Duration::from_secs(1);
        while Instant::now() < deadline && !stop2.load(Ordering::Relaxed) {
            sink.write_frame(&frame).expect("write frame");
            std::thread::sleep(Duration::from_millis(33));
        }
    });

    // Let the writer produce at least one frame before a reader attaches.
    std::thread::sleep(Duration::from_millis(300));
    let out_path: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("loopback_hw-{}.yuyv", std::process::id()));
    let _ = std::fs::remove_file(&out_path);
    let mut child = Command::new("v4l2-ctl")
        .arg("-d")
        .arg(&dev)
        .args(["--stream-mmap", "--stream-count=1"])
        .arg(format!("--stream-to={}", out_path.display()))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run v4l2-ctl (is v4l-utils installed?)");
    let started = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().expect("wait for v4l2-ctl") {
            break Some(s);
        }
        if started.elapsed() >= READER_DEADLINE {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();

    let mut stderr = String::new();
    if let Some(mut e) = child.stderr.take() {
        use std::io::Read;
        let _ = e.read_to_string(&mut stderr);
    }
    let status = status
        .unwrap_or_else(|| panic!("v4l2-ctl did not finish within {READER_DEADLINE:?}: {stderr}"));
    assert!(status.success(), "v4l2-ctl failed ({status}): {stderr}");
    let frame = std::fs::read(&out_path).expect("read captured frame");
    let _ = std::fs::remove_file(&out_path);
    assert_eq!(frame.len(), (w * h * 2) as usize);
    assert!((frame[0] as i32 - 200).abs() <= 4, "Y = {}", frame[0]);
    assert!((frame[1] as i32 - 128).abs() <= 4, "U = {}", frame[1]);
}
