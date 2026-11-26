//! The placeholder hot path does not allocate: cards are rendered when a
//! message is first shown, and only written afterwards. Its own test binary
//! (one test) so the counting allocator sees no other test's work.
use std::alloc::{GlobalAlloc, Layout, System};
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use phonecam::card::Banner;
use phonecam::pipeline::{Pipeline, PipelineConfig};
use phonecam::sink::FrameSink;

struct Counting;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::SeqCst);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::SeqCst);
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static A: Counting = Counting;

/// Checks what it is given without keeping it.
struct SumSink(u64);

impl FrameSink for SumSink {
    fn write_frame(&mut self, yuyv: &[u8]) -> io::Result<()> {
        self.0 += u64::from(yuyv[yuyv.len() / 2]);
        Ok(())
    }
}

#[test]
fn placeholder_ticks_do_not_allocate() {
    let cfg = PipelineConfig {
        width: 640,
        height: 480,
        idle_after: Duration::from_millis(500),
        stale_after: Duration::from_secs(3),
        placeholder_every: Duration::from_millis(200),
        level_enabled: false,
    };
    let mut p = Pipeline::new(cfg, SumSink(0)).unwrap();
    let t0 = Instant::now();
    // Show every message once (each is rendered now, the first time).
    for (i, b) in Banner::ALL.iter().enumerate() {
        p.set_banner(*b);
        p.on_tick(t0 + Duration::from_millis(i as u64)).unwrap();
    }
    let before = ALLOCS.load(Ordering::SeqCst);
    for i in 0..1000u64 {
        if i % 50 == 0 {
            p.set_banner(Banner::ALL[(i / 50) as usize % Banner::ALL.len()]);
        }
        p.on_tick(t0 + Duration::from_millis(100 + i * 7)).unwrap();
    }
    assert_eq!(
        ALLOCS.load(Ordering::SeqCst),
        before,
        "allocations in the hot path"
    );
    assert!(p.stats().placeholders_written > 30);
    assert!(p.sink().0 > 0);
}
