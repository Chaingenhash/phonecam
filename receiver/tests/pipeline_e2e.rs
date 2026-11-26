mod testutil;

use std::io;
use std::time::{Duration, Instant};

use phonecam::card::{card_yuyv, Banner};
use phonecam::control::proto::CameraInfo;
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
        level_enabled: false,
    }
}

fn level_cfg(w: usize, h: usize) -> PipelineConfig {
    PipelineConfig {
        level_enabled: true,
        ..cfg(w, h)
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

// ------------------------------------------------------------ horizon lock

/// RTP clock ticks per frame at 30 fps.
const TICK: u32 = 3000;

/// Rewrites a plain RTP packet to carry the orientation header extension
/// (one-byte form, profile 0xBEDE, element ID 1, 8 bytes).
fn with_orientation(pkt: &[u8], o: [i16; 4]) -> Vec<u8> {
    let mut out = pkt[..12].to_vec();
    out[0] |= 0x10;
    out.extend_from_slice(&[0xBE, 0xDE, 0x00, 0x03, 0x17]);
    for v in o {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&pkt[12..]);
    out
}

/// Phone upright, back camera facing the horizon, rolled 10° about the
/// screen normal: rotation 90° about x then 10° about z, as wire i16s.
fn rolled_orientation() -> [i16; 4] {
    let (s1, c1) = 45f32.to_radians().sin_cos();
    let (s2, c2) = 5f32.to_radians().sin_cos();
    let q = [c1 * c2, s1 * c2, -s1 * s2, c1 * s2];
    q.map(|v| (v * 32767.0).round() as i16)
}

fn camera() -> CameraInfo {
    CameraInfo {
        hfov_deg: 66.5,
        sensor_orientation: 90,
        capture_width: 1440,
        capture_height: 1080,
        orientation: true,
    }
}

/// `n` encoded `w`x`h` frames; frame `i` gets RTP timestamp `ts(i)` and the
/// orientation extension on every packet when `orient(i)`.
fn level_datagrams(
    w: u32,
    h: u32,
    n: usize,
    ts: impl Fn(usize) -> u32,
    orient: impl Fn(usize) -> bool,
) -> Vec<Vec<Vec<u8>>> {
    let mut seq = 100u16;
    let o = rolled_orientation();
    encode_test_frames(w, h, n)
        .iter()
        .enumerate()
        .map(|(i, au)| {
            let pkts = packetize(au, &mut seq, ts(i), 0xABCD);
            if orient(i) {
                pkts.iter().map(|p| with_orientation(p, o)).collect()
            } else {
                pkts
            }
        })
        .collect()
}

fn feed(p: &mut Pipeline<VecSink>, frame: &[Vec<u8>], now: Instant) {
    for d in frame {
        p.on_datagram(d, now).unwrap();
    }
}

#[test]
fn levelled_frames_written_at_output_size() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(level_cfg(1280, 720), VecSink::default()).unwrap();
    p.set_level(Some(camera()), 0.25);
    let frames = level_datagrams(1440, 1080, 5, |i| i as u32 * TICK, |_| true);
    for (i, f) in frames.iter().enumerate() {
        feed(&mut p, f, ms(t0, i as u64 * 33));
    }
    let st = p.stats();
    assert_eq!(st.decode_errors, 0);
    assert_eq!(st.frames_written, 5);
    assert_eq!(p.sink().0.len(), 5);
    assert!(p.sink().0.iter().all(|f| f.len() == 1280 * 720 * 2));
    assert_eq!(st.level_state, "on");
    // A rolled phone needs a turn and a zoom to hide the corners.
    assert!(st.roll_deg.abs() > 1.0, "roll {}", st.roll_deg);
    assert!(st.zoom > 1.0, "zoom {}", st.zoom);
    assert!(st.mean_warp_ms > 0.0);
}

#[test]
fn capture_smaller_than_output_is_upscaled_by_the_warp() {
    // The default capture (1440x1080) is below a 1920x1080 output.
    let t0 = Instant::now();
    let mut p = Pipeline::new(level_cfg(1920, 1080), VecSink::default()).unwrap();
    p.set_level(Some(camera()), 0.25);
    let frames = level_datagrams(1440, 1080, 4, |i| i as u32 * TICK, |_| true);
    for (i, f) in frames.iter().enumerate() {
        feed(&mut p, f, ms(t0, i as u64 * 33));
    }
    let st = p.stats();
    assert_eq!(st.decode_errors, 0);
    assert_eq!(st.frames_written, 4);
    assert!(p.sink().0.iter().all(|f| f.len() == 1920 * 1080 * 2));
    assert_eq!(st.level_state, "on");
}

#[test]
fn no_orientation_falls_back_to_centre_crop() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(level_cfg(1280, 720), VecSink::default()).unwrap();
    p.set_level(None, 0.25);
    let frames = level_datagrams(1280, 720, 3, |i| i as u32 * TICK, |_| false);
    for (i, f) in frames.iter().enumerate() {
        feed(&mut p, f, ms(t0, i as u64 * 33));
    }
    let st = p.stats();
    assert_eq!(st.frames_written, 3);
    assert_eq!(st.decode_errors, 0);
    assert_eq!(st.level_state, "no_orientation");
    assert_eq!((st.roll_deg, st.zoom), (0.0, 1.0));
}

#[test]
fn mismatched_size_without_camera_is_centre_cropped() {
    // An old phone (no camera info) sending another size: crop, not drop.
    let t0 = Instant::now();
    let mut p = Pipeline::new(level_cfg(320, 240), VecSink::default()).unwrap();
    p.set_level(None, 0.25);
    let frames = level_datagrams(640, 360, 3, |i| i as u32 * TICK, |_| false);
    for (i, f) in frames.iter().enumerate() {
        feed(&mut p, f, ms(t0, i as u64 * 33));
    }
    assert_eq!(p.stats().frames_written, 3);
    assert!(p.sink().0.iter().all(|f| f.len() == 320 * 240 * 2));
    assert_eq!(p.stats().level_state, "no_orientation");
}

#[test]
fn level_disabled_reports_off() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(cfg(320, 240), VecSink::default()).unwrap();
    p.set_level(None, 0.25);
    for (i, f) in datagrams(320, 240, 2).iter().enumerate() {
        feed(&mut p, f, ms(t0, i as u64 * 33));
    }
    assert_eq!(p.stats().frames_written, 2);
    assert_eq!(p.stats().level_state, "off");
}

#[test]
fn short_gap_reuses_last_view() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(level_cfg(1280, 720), VecSink::default()).unwrap();
    p.set_level(Some(camera()), 0.25);
    // Frame 3 has no orientation, 33 ms after frame 2.
    let frames = level_datagrams(1440, 1080, 5, |i| i as u32 * TICK, |i| i != 3);
    for (i, f) in frames.iter().take(3).enumerate() {
        feed(&mut p, f, ms(t0, i as u64 * 33));
    }
    let before = p.stats();
    assert_eq!(before.level_state, "on");
    feed(&mut p, &frames[3], ms(t0, 99));
    let gap = p.stats();
    assert_eq!(gap.frames_written, 4);
    assert_eq!(gap.level_state, "on");
    assert_eq!(gap.zoom, before.zoom);
    assert_eq!(gap.roll_deg, before.roll_deg);
    feed(&mut p, &frames[4], ms(t0, 132));
    assert_eq!(p.stats().level_state, "on");
    assert_eq!(p.stats().frames_written, 5);
}

#[test]
fn long_gap_resets_after_500ms() {
    let t0 = Instant::now();
    let mut p = Pipeline::new(level_cfg(1280, 720), VecSink::default()).unwrap();
    p.set_level(Some(camera()), 0.25);
    // Frame 3 has no orientation and comes 600 ms (RTP) after frame 2.
    let ts = |i: usize| match i {
        0..=2 => i as u32 * TICK,
        _ => 2 * TICK + 54_000 + (i as u32 - 3) * TICK,
    };
    let frames = level_datagrams(1440, 1080, 5, ts, |i| i != 3);
    for (i, f) in frames.iter().take(3).enumerate() {
        feed(&mut p, f, ms(t0, i as u64 * 33));
    }
    assert_eq!(p.stats().level_state, "on");
    feed(&mut p, &frames[3], ms(t0, 666));
    let st = p.stats();
    assert_eq!(st.frames_written, 4);
    assert_eq!(st.level_state, "no_orientation");
    assert_eq!((st.roll_deg, st.zoom), (0.0, 1.0));
    // Orientation again: levelling resumes.
    feed(&mut p, &frames[4], ms(t0, 700));
    assert_eq!(p.stats().level_state, "on");
}
