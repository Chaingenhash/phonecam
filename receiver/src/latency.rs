//! Clock offset estimation (phone vs PC) and capture-to-write latency stats.
//! Pure logic: all times are passed in, in integer microseconds.
use std::collections::VecDeque;

const SYNC_WINDOW_US: i64 = 60_000_000;
const STATS_WINDOW_US: i64 = 10_000_000;

/// PC monotonic clock (`CLOCK_MONOTONIC`) in microseconds.
#[cfg(unix)]
pub fn mono_us() -> i64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec * 1_000_000 + ts.tv_nsec / 1000
}

/// PC monotonic clock in microseconds since the first call in this process.
#[cfg(not(unix))]
pub fn mono_us() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_micros() as i64
}

#[derive(Default)]
pub struct ClockSync {
    /// (pc_recv_us, rtt_us, offset_us)
    samples: VecDeque<(i64, i64, i64)>,
}

impl ClockSync {
    pub fn new() -> Self {
        Self::default()
    }

    /// `offset = phone_us - (pc_send + rtt/2)`, `rtt = pc_recv - pc_send`.
    pub fn on_pong(&mut self, pc_send_us: i64, pc_recv_us: i64, phone_us: i64) {
        let rtt = pc_recv_us - pc_send_us;
        if rtt < 0 {
            return;
        }
        let offset = phone_us - (pc_send_us + rtt / 2);
        self.samples.push_back((pc_recv_us, rtt, offset));
        while self
            .samples
            .front()
            .is_some_and(|s| pc_recv_us - s.0 > SYNC_WINDOW_US)
        {
            self.samples.pop_front();
        }
    }

    fn best(&self) -> Option<&(i64, i64, i64)> {
        self.samples.iter().min_by_key(|s| s.1)
    }

    /// phone - pc, from the minimum-RTT sample in the last 60 s.
    pub fn offset_us(&self) -> Option<i64> {
        self.best().map(|s| s.2)
    }

    pub fn rtt_us(&self) -> Option<i64> {
        self.best().map(|s| s.1)
    }
}

/// Unwraps 32-bit 90 kHz RTP timestamps into phone-clock microseconds.
#[derive(Default)]
pub struct RtpClock {
    /// Unwrapped timestamp in 90 kHz ticks.
    ext: Option<i64>,
    last: u32,
    anchor_ticks: Option<i64>,
}

impl RtpClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Anchors the next timestamp to the full-width phone clock: the first
    /// `capture_us` afterwards resolves the 32-bit wrap to the value closest
    /// to `phone_now_us` (the PC's mono clock plus the clock offset).
    pub fn anchor(&mut self, phone_now_us: i64) {
        self.anchor_ticks = Some(phone_now_us * 90 / 1000);
        self.ext = None;
    }

    pub fn capture_us(&mut self, rtp_ts: u32) -> i64 {
        let ext = match self.ext {
            Some(e) => e + i64::from(rtp_ts.wrapping_sub(self.last) as i32),
            None => match self.anchor_ticks {
                Some(a) => a + i64::from(rtp_ts.wrapping_sub(a as u32) as i32),
                None => i64::from(rtp_ts),
            },
        };
        self.ext = Some(ext);
        self.last = rtp_ts;
        ext * 1000 / 90
    }
}

#[derive(Default)]
pub struct LatencyStats {
    /// (pc_us, latency_us)
    samples: VecDeque<(i64, i64)>,
}

impl LatencyStats {
    pub fn record(&mut self, pc_us: i64, latency_us: i64) {
        self.samples.push_back((pc_us, latency_us));
        while self
            .samples
            .front()
            .is_some_and(|s| pc_us - s.0 > STATS_WINDOW_US)
        {
            self.samples.pop_front();
        }
    }

    /// (p50, p95, max) over samples in the last 10 s, nearest-rank.
    pub fn summary(&self, now_us: i64) -> Option<(i64, i64, i64)> {
        let mut v: Vec<i64> = self
            .samples
            .iter()
            .filter(|s| now_us - s.0 <= STATS_WINDOW_US)
            .map(|s| s.1)
            .collect();
        if v.is_empty() {
            return None;
        }
        v.sort_unstable();
        let n = v.len();
        let rank = |p: usize| v[(p * n).div_ceil(100).max(1) - 1];
        Some((rank(50), rank(95), v[n - 1]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_from_min_rtt() {
        let mut c = ClockSync::new();
        // rtt 10 ms, 2 ms, 8 ms; phone clock = pc + 5_000_000 at the midpoint.
        c.on_pong(0, 10_000, 5_005_000);
        c.on_pong(100_000, 102_000, 5_101_000 + 7); // offset 5_000_007
        c.on_pong(200_000, 208_000, 5_204_000);
        assert_eq!(c.rtt_us(), Some(2_000));
        assert_eq!(c.offset_us(), Some(5_000_007));
    }

    #[test]
    fn old_samples_expire() {
        let mut c = ClockSync::new();
        assert_eq!(c.offset_us(), None);
        c.on_pong(0, 1_000, 1_500); // rtt 1 ms, offset 1000
        c.on_pong(61_000_000, 61_005_000, 61_002_500 + 42); // rtt 5 ms, offset 42
        assert_eq!(c.rtt_us(), Some(5_000));
        assert_eq!(c.offset_us(), Some(42));
    }

    #[test]
    fn rtp_unwrap() {
        let mut c = RtpClock::new();
        let a = c.capture_us(0xFFFF_FF00);
        let b = c.capture_us(0x0000_0100);
        assert!(b > a);
        assert!((b - a - 5_689).abs() <= 1);
    }

    #[test]
    fn rtp_anchor_reconstructs_high_bits() {
        let phone_now: i64 = 3 * 24 * 3600 * 1_000_000; // 3 days
        let mut c = RtpClock::new();
        c.anchor(phone_now);
        let pts = phone_now - 40_000; // captured 40 ms ago
        let ts = (pts * 90 / 1000) as u32;
        let cap = c.capture_us(ts);
        assert!((cap - pts).abs() <= 12, "cap {cap} pts {pts}");
        // Next frame crossing a 32-bit wrap keeps increasing.
        let pts2 = pts + 33_333;
        let cap2 = c.capture_us((pts2 * 90 / 1000) as u32);
        assert!((cap2 - cap - 33_333).abs() <= 24);
        c.reset();
        assert_eq!(c.capture_us(90), 1_000);
    }

    #[test]
    fn rtp_anchor_across_wrap() {
        // Anchor just after a wrap while the frame was captured just before.
        let wrap_us = (1i64 << 32) * 1000 / 90;
        let phone_now = 5 * wrap_us + 10_000;
        let mut c = RtpClock::new();
        c.anchor(phone_now);
        let pts = phone_now - 30_000;
        let cap = c.capture_us((pts * 90 / 1000) as u32);
        assert!((cap - pts).abs() <= 12);
    }

    #[test]
    fn percentiles() {
        let mut s = LatencyStats::default();
        assert_eq!(s.summary(0), None);
        for i in 1..=100 {
            s.record(1_000_000 + i, i * 1000);
        }
        assert_eq!(s.summary(2_000_000), Some((50_000, 95_000, 100_000)));
        assert_eq!(s.summary(1_000_000 + 10_000_200), None);
    }

    #[test]
    fn mono_advances() {
        let a = mono_us();
        assert!(mono_us() >= a && a > 0);
    }
}
