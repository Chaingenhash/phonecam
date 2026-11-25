mod testutil;

use std::io;
use std::time::{Duration, Instant};

use phonecam_receiver::packetize::packetize;
use phonecam_receiver::pipeline::{Pipeline, PipelineConfig};
use phonecam_receiver::sink::FrameSink;
use phonecam_receiver::yuv::placeholder_yuyv;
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
