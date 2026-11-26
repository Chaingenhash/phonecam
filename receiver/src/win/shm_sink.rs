//! Frames to the virtual camera, consumers back from it.
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use log::{debug, info};

use super::shm::{now_ms, SharedMap};
use crate::daemon::{DaemonInput, DaemonSender};
use crate::sink::FrameSink;

/// How often a missing section is looked for again.
const RETRY: Duration = Duration::from_millis(500);

/// Opens the section lazily, at most every [`RETRY`].
struct Lazy {
    map: Option<SharedMap>,
    last_try: Option<Instant>,
}

impl Lazy {
    fn new() -> Lazy {
        Lazy {
            map: None,
            last_try: None,
        }
    }

    fn get(&mut self) -> Option<&SharedMap> {
        if self.map.is_none() && self.last_try.is_none_or(|t| t.elapsed() >= RETRY) {
            self.last_try = Some(Instant::now());
            match SharedMap::open() {
                Ok(m) => {
                    info!("virtual camera shared memory open");
                    self.map = Some(m);
                }
                Err(e) => debug!("virtual camera shared memory not there yet: {e}"),
            }
        }
        self.map.as_ref()
    }
}

/// Writes each finished frame (YUYV in, NV12 out) to the shared section;
/// drops frames while the section does not exist (no app opened the camera
/// since boot).
pub struct SharedMemSink {
    width: u32,
    height: u32,
    nv12: Vec<u8>,
    lazy: Lazy,
}

impl SharedMemSink {
    pub fn new(width: u32, height: u32) -> SharedMemSink {
        SharedMemSink {
            width,
            height,
            nv12: vec![0; (width * height * 3 / 2) as usize],
            lazy: Lazy::new(),
        }
    }
}

impl FrameSink for SharedMemSink {
    fn write_frame(&mut self, yuyv: &[u8]) -> io::Result<()> {
        let (w, h) = (self.width, self.height);
        let Some(map) = self.lazy.get() else {
            return Ok(());
        };
        frameshare::yuyv_to_nv12(yuyv, w as usize, h as usize, &mut self.nv12);
        map.shared().write_frame(w, h, &self.nv12, now_ms());
        Ok(())
    }
}

/// Polls the DLL's consumer count every 100 ms and reports changes as
/// [`DaemonInput::Usage`] until `stop` is set.
pub fn watch_consumers(input: DaemonSender, stop: Arc<AtomicBool>) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("consumers".into())
        .spawn(move || {
            let mut lazy = Lazy::new();
            let mut last = 0;
            while !stop.load(Ordering::SeqCst) {
                let n = lazy.get().map_or(0, |m| m.shared().consumers(now_ms()));
                if n != last {
                    info!("client usage: count={n}");
                    if !input.send(DaemonInput::Usage(n)) {
                        return;
                    }
                    last = n;
                }
                thread::sleep(Duration::from_millis(100));
            }
        })
}
