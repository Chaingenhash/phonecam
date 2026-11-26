//! Dev tool (Windows): write a 1280x720 NV12 test pattern with a frame
//! counter into `Global\phonecam-frames` at 30 fps and print the consumer
//! count once a second. `vcam-feed.exe`

#[cfg(not(windows))]
fn main() {
    eprintln!("vcam-feed only runs on Windows");
}

#[cfg(windows)]
fn main() {
    use std::time::{Duration, Instant};

    use phonecam::win::shm::{now_ms, SharedMap};

    const W: usize = 1280;
    const H: usize = 720;
    let map = loop {
        match SharedMap::open() {
            Ok(m) => break m,
            Err(e) => {
                println!("waiting for the section: {e}");
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    };
    println!("section open");
    let mut buf = vec![0u8; W * H * 3 / 2];
    let start = Instant::now();
    let mut last_print = Instant::now();
    for n in 0u64.. {
        let (y, uv) = buf.split_at_mut(W * H);
        y.fill(60);
        uv.fill(128);
        // 16 bits of the counter as white/black blocks along the top.
        for bit in 0..16 {
            let on = (n >> bit) & 1 == 1;
            for row in y.chunks_exact_mut(W).take(80) {
                let x0 = bit * 80;
                row[x0 + 4..x0 + 76].fill(if on { 235 } else { 16 });
            }
        }
        map.shared().write_frame(W as u32, H as u32, &buf, now_ms());
        if last_print.elapsed() >= Duration::from_secs(1) {
            println!("frame {n} consumers {}", map.shared().consumers(now_ms()));
            last_print = Instant::now();
        }
        let next = start + Duration::from_micros((n + 1) * 33_333);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}
