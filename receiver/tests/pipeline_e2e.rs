mod testutil;

use std::io;
use std::time::{Duration, Instant};

use phonecam::card::{card_yuyv, Banner};
use phonecam::packetize::packetize;
use phonecam::pipeline::{Pipeline, PipelineConfig};
use phonecam::sink::FrameSink;
use phonecam::yuv::placeholder_yuyv;
use testutil::encode_test_frames;

#[derive(Default)]
struct VecSink(Vec<Vec<u8>>);

impl FrameSink for VecSink {
    fn write_frame(&mut self, yuyv: &[u8]) -> io::Result<()> {
        self.0.push(yuyv.to_vec());
        Ok(())
    }
}

struct FailSink;

impl FrameSink for FailSink {
    fn write_frame(&mut self, _: &[u8]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "gone"))
    }
}

fn cfg(w: usize, h: usize) -> PipelineConfig {
    PipelineConfig {
        width: w,
        height: h,
        idle_after: Duration::from_millis(500),
        stale_after: Duration::from_secs(3),
        placeholder_every: Duration::from_millis(200),
    }
}

fn datagrams(w: u32, h: u32, n: usize) -> Vec<Vec<Vec<u8>>> {
    let mut seq = 100u16;
    encode_test_frames(w, h, n)
        .iter()
        .enumerate()
        .map(|(i, au)| packetize(au, &mut seq, i as u32 * 3000, 0xABCD))
        .collect()
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

#[test]
fn stream_frames_reach_sink() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(320, 240), VecSink::default()).unwrap();
    for (i, frame) in datagrams(320, 240, 10).iter().enumerate() {
        for d in frame {
            p.on_datagram(d, ms(t0, i as u64 * 33)).unwrap();
        }
    }
    assert_eq!(p.sink().0.len(), 10);
    assert!(p.sink().0.iter().all(|f| f.len() == 320 * 240 * 2));
    assert_eq!(p.stats().frames_written, 10);
    assert_eq!(p.stats().placeholders_written, 0);
}

#[test]
fn idle_writes_placeholder() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(64, 48), VecSink::default()).unwrap();
    for t in [0, 250, 500, 700] {
        p.on_tick(ms(t0, t)).unwrap();
    }
    let ph = placeholder_yuyv(64, 48);
    assert_eq!(p.sink().0.len(), 4);
    assert!(p.sink().0.iter().all(|f| *f == ph));
    // Not more often than every 200 ms.
    p.on_tick(ms(t0, 750)).unwrap();
    assert_eq!(p.sink().0.len(), 4);
}

#[test]
fn no_placeholder_while_streaming() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(320, 240), VecSink::default()).unwrap();
    let ph = placeholder_yuyv(320, 240);
    for (i, frame) in datagrams(320, 240, 10).iter().enumerate() {
        let now = ms(t0, i as u64 * 33);
        for d in frame {
            p.on_datagram(d, now).unwrap();
        }
        p.on_tick(now + Duration::from_millis(10)).unwrap();
        p.on_tick(now + Duration::from_millis(20)).unwrap();
    }
    assert_eq!(p.sink().0.len(), 10);
    assert!(p.sink().0.iter().all(|f| *f != ph));
    assert_eq!(p.stats().placeholders_written, 0);
}

#[test]
fn placeholder_resumes_after_stream_stops() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(320, 240), VecSink::default()).unwrap();
    for d in &datagrams(320, 240, 1)[0] {
        p.on_datagram(d, t0).unwrap();
    }
    p.on_tick(ms(t0, 400)).unwrap();
    assert_eq!(p.stats().placeholders_written, 0);
    p.on_tick(ms(t0, 600)).unwrap();
    assert_eq!(p.stats().placeholders_written, 1);
}

/// Streams 5 good frames, loses one packet of frame 5, then keeps sending the
/// remaining frames at 30 fps, ticking after each. Returns the pipeline and
/// the time of the last datagram.
fn stream_with_loss(n: usize) -> (Pipeline<VecSink>, Instant) {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(320, 240), VecSink::default()).unwrap();
    let mut last = t0;
    for (i, frame) in datagrams(320, 240, n).iter().enumerate() {
        let now = ms(t0, i as u64 * 33);
        for (j, d) in frame.iter().enumerate() {
            if i == 5 && j == 0 {
                continue;
            }
            p.on_datagram(d, now).unwrap();
        }
        p.on_tick(now + Duration::from_millis(10)).unwrap();
        p.on_tick(now + Duration::from_millis(20)).unwrap();
        last = now;
    }
    (p, last)
}

#[test]
fn loss_holds_last_frame() {
    // 5 good frames, then ~830 ms of P-frames that can't be decoded.
    let (p, _) = stream_with_loss(30);
    assert_eq!(p.stats().frames_written, 5, "loss should stall decoding");
    assert_eq!(p.stats().placeholders_written, 0);
    assert_eq!(p.sink().0.len(), 5);
}

#[test]
fn stale_stream_writes_placeholder() {
    // RTP keeps arriving but nothing decodes for over stale_after (3 s).
    let (p, _) = stream_with_loss(110);
    assert_eq!(p.stats().frames_written, 5, "loss should stall decoding");
    assert!(p.stats().placeholders_written > 0);
    let ph = placeholder_yuyv(320, 240);
    assert_eq!(*p.sink().0.last().unwrap(), ph);
}

#[test]
fn placeholder_after_rtp_stops_following_loss() {
    let (mut p, last) = stream_with_loss(10);
    assert_eq!(p.stats().placeholders_written, 0);
    p.on_tick(last + Duration::from_millis(400)).unwrap();
    assert_eq!(p.stats().placeholders_written, 0);
    p.on_tick(last + Duration::from_millis(600)).unwrap();
    assert_eq!(p.stats().placeholders_written, 1);
}

#[test]
fn size_mismatch_is_dropped() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(640, 480), VecSink::default()).unwrap();
    for (i, frame) in datagrams(320, 240, 5).iter().enumerate() {
        for d in frame {
            p.on_datagram(d, ms(t0, i as u64 * 33)).unwrap();
        }
    }
    p.on_tick(ms(t0, 200)).unwrap();
    let ph = placeholder_yuyv(640, 480);
    assert_eq!(p.sink().0.len(), 1);
    assert_eq!(p.sink().0[0], ph);
    assert_eq!(p.stats().frames_written, 0);
}

#[test]
fn garbage_ignored() {
    let mut p = Pipeline::new(cfg(64, 48), VecSink::default()).unwrap();
    p.on_datagram(&[1, 2, 3], Instant::now()).unwrap();
    assert_eq!(p.stats().garbage, 1);
    assert_eq!(p.stats().datagrams, 1);
    assert!(p.sink().0.is_empty());
}

#[test]
fn sink_error_propagates() {
    let mut p = Pipeline::new(cfg(64, 48), FailSink).unwrap();
    assert!(p.on_tick(Instant::now()).is_err());
}

#[test]
fn pipeline_reports_rtp_ts() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(320, 240), VecSink::default()).unwrap();
    assert_eq!(p.last_written_rtp_ts(), None);
    for (i, frame) in datagrams(320, 240, 3).iter().enumerate() {
        for d in frame {
            p.on_datagram(d, ms(t0, i as u64 * 33)).unwrap();
        }
        assert_eq!(p.last_written_rtp_ts(), Some(i as u32 * 3000));
    }
}

#[test]
fn banner_change_reaches_sink_at_once() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(320, 240), VecSink::default()).unwrap();
    p.on_tick(t0).unwrap();
    assert_eq!(p.sink().0[0], card_yuyv(320, 240, "NO SIGNAL"));
    // A new message is written on the next tick, not after the cadence.
    p.set_banner(Banner::Connecting);
    p.on_tick(ms(t0, 10)).unwrap();
    assert_eq!(p.sink().0.len(), 2);
    assert_eq!(p.sink().0[1], card_yuyv(320, 240, "Connecting to phone..."));
    // The same message again changes nothing; the cadence resumes.
    p.set_banner(Banner::Connecting);
    p.on_tick(ms(t0, 20)).unwrap();
    assert_eq!(p.sink().0.len(), 2);
    p.on_tick(ms(t0, 210)).unwrap();
    assert_eq!(p.sink().0[2], p.sink().0[1]);
    // Back to a message seen before (cached).
    p.set_banner(Banner::NoSignal);
    p.on_tick(ms(t0, 220)).unwrap();
    assert_eq!(p.sink().0[3], p.sink().0[0]);
    assert_eq!(p.banner(), Banner::NoSignal);
}

#[test]
fn banner_change_while_streaming_is_not_written() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(320, 240), VecSink::default()).unwrap();
    for (i, frame) in datagrams(320, 240, 3).iter().enumerate() {
        for d in frame {
            p.on_datagram(d, ms(t0, i as u64 * 33)).unwrap();
        }
    }
    p.set_banner(Banner::Lost);
    p.on_tick(ms(t0, 100)).unwrap();
    assert_eq!(p.stats().placeholders_written, 0);
    // Once the stream goes idle the new message shows.
    p.on_tick(ms(t0, 700)).unwrap();
    assert_eq!(
        *p.sink().0.last().unwrap(),
        card_yuyv(320, 240, Banner::Lost.text())
    );
}
