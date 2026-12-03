mod fake_phone;
mod testutil;

use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use fake_phone::FakePhone;
use phonecam::card::Banner;
use phonecam::config::LevelSettings;
use phonecam::control::client::SessionEvent;
use phonecam::control::crypto::Key32;
use phonecam::control::pairing::Pairing;
use phonecam::control::proto::{CameraInfo, CameraSettings, EdgeMode, Msg};
use phonecam::daemon::{self, Action, DaemonConfig, DaemonCore, DaemonInput, VideoReport};
use phonecam::desktop::Indicator;
use phonecam::discovery::PhoneEndpoint;
use phonecam::packetize::packetize;
use phonecam::pipeline::PipelineStats;
use phonecam::sink::FrameSink;
use phonecam::status::{StatusReply, StatusRequest, StatusSnapshot};

const PHONE_ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER_ID: &str = "fedcba9876543210fedcba9876543210";
const K: Key32 = [7u8; 32];
/// PC mono clock (µs) at the test's `t0`.
const BASE_US: i64 = 1_000_000_000;

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn cfg() -> DaemonConfig {
    DaemonConfig {
        width: 1280,
        height: 720,
        fps: 30,
        bitrate: 4_000_000,
        udp_port: 5004,
        grace: s(10),
        phone_override: None,
        pairing_path: PathBuf::from("/nonexistent/pairing.json"),
        bind: "0.0.0.0".parse().unwrap(),
        log_usage: false,
        settings_file: None,
        pinned: Vec::new(),
        camera: None,
        // Off: the other tests see today's plain start.
        level: LevelSettings {
            enabled: false,
            ..LevelSettings::default()
        },
    }
}

fn pairing() -> Pairing {
    use base64::Engine;
    Pairing {
        pc_id: "aa".repeat(16),
        phone_id: PHONE_ID.into(),
        phone_name: "Redmi Note 11".into(),
        secret_b64: base64::engine::general_purpose::STANDARD.encode(K),
    }
}

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn endpoint(id: &str, a: &str) -> PhoneEndpoint {
    PhoneEndpoint {
        phone_id: id.into(),
        name: "Redmi Note 11".into(),
        addr: addr(a),
    }
}

fn start_msg() -> Msg {
    Msg::Start {
        width: 1280,
        height: 720,
        fps: 30,
        bitrate: 4_000_000,
        udp_port: 5004,
        camera: None,
        orientation: None,
        capture_width: None,
        capture_height: None,
    }
}

fn core(pairing: Option<Pairing>) -> (DaemonCore, Instant) {
    let t0 = Instant::now();
    (DaemonCore::with_clock(cfg(), pairing, t0, BASE_US), t0)
}

fn session(ev: SessionEvent) -> DaemonInput {
    DaemonInput::Session(ev)
}

fn started(ssrc: u32) -> DaemonInput {
    session(SessionEvent::Started {
        ssrc,
        clock: "monotonic".into(),
        camera: None,
    })
}

fn connects(a: &[Action]) -> Vec<SocketAddr> {
    a.iter()
        .filter_map(|a| match a {
            Action::Connect(x) => Some(*x),
            _ => None,
        })
        .collect()
}

fn sends(a: &[Action]) -> Vec<Msg> {
    a.iter()
        .filter_map(|a| match a {
            Action::Send(m) => Some(m.clone()),
            _ => None,
        })
        .collect()
}

fn status(c: &DaemonCore) -> StatusSnapshot {
    match c.status() {
        StatusReply::Status(s) => s,
        other => panic!("not a status: {other:?}"),
    }
}

/// A paired core connected (authenticated) to the phone at `a`, at `t0`.
fn connected(a: &str) -> (DaemonCore, Instant) {
    let (mut c, t0) = core(Some(pairing()));
    let mut acts = c.handle(DaemonInput::Endpoint(endpoint(PHONE_ID, a)), t0);
    acts.extend(c.tick(t0));
    assert_eq!(connects(&acts), vec![addr(a)]);
    c.handle(session(SessionEvent::Authenticated), t0);
    (c, t0)
}

#[test]
fn usage_triggers_start_and_grace_stop() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    assert_eq!(status(&c).connection, "connected");
    assert!(
        sends(&c.tick(t0 + s(1))).is_empty(),
        "no consumer, no start"
    );

    let acts = c.handle(DaemonInput::Usage(1), t0 + s(2));
    assert_eq!(sends(&acts), vec![start_msg()]);
    let acts = c.handle(started(42), t0 + s(2));
    assert!(acts.contains(&Action::ResetRtpClock));
    assert!(status(&c).streaming);
    assert!(status(&c).consumer_active);

    assert!(sends(&c.handle(DaemonInput::Usage(0), t0 + s(5))).is_empty());
    assert!(sends(&c.tick(t0 + s(5) + ms(9_900))).is_empty());
    assert_eq!(sends(&c.tick(t0 + s(15))), vec![Msg::Stop]);
    assert!(sends(&c.tick(t0 + s(16))).is_empty());
    c.handle(
        session(SessionEvent::Stopped {
            reason: "requested".into(),
        }),
        t0 + s(16),
    );
    assert!(!status(&c).streaming);
}

#[test]
fn start_carries_camera_settings() {
    let cam = CameraSettings {
        edge: Some(EdgeMode::Hq),
        ..Default::default()
    };
    let t0 = Instant::now();
    let config = DaemonConfig {
        camera: Some(cam),
        ..cfg()
    };
    let mut c = DaemonCore::with_clock(config, Some(pairing()), t0, BASE_US);
    let a = "192.168.1.83:5005";
    let mut acts = c.handle(DaemonInput::Endpoint(endpoint(PHONE_ID, a)), t0);
    acts.extend(c.tick(t0));
    assert_eq!(connects(&acts), vec![addr(a)]);
    c.handle(session(SessionEvent::Authenticated), t0);

    let sent = sends(&c.handle(DaemonInput::Usage(1), t0 + s(1)));
    assert!(
        matches!(sent.as_slice(), [Msg::Start { camera: Some(got), .. }] if *got == cam),
        "{sent:?}"
    );
}

#[test]
fn start_at_startup_when_consumer_already_active() {
    // SEND_INITIAL delivers the current count before the phone is connected.
    let (mut c, t0) = core(Some(pairing()));
    let acts = c.handle(DaemonInput::Usage(1), t0);
    assert!(
        acts.iter().all(|a| matches!(a, Action::Banner(_))),
        "{acts:?}"
    );
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "10.0.0.2:5005")),
        t0,
    );
    let acts = c.handle(session(SessionEvent::Authenticated), t0);
    assert_eq!(sends(&acts), vec![start_msg()]);
}

#[test]
fn reconnect_resumes_streaming() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    c.handle(DaemonInput::Usage(1), t0);
    c.handle(started(1), t0);

    // WiFi blip / suspend: the keepalive ends the session.
    let acts = c.handle(session(SessionEvent::Closed("timeout".into())), t0 + s(5));
    assert!(connects(&acts).is_empty(), "backoff first");
    assert_eq!(status(&c).connection, "searching");
    assert!(!status(&c).streaming);
    assert!(connects(&c.tick(t0 + s(5) + ms(900))).is_empty());
    assert_eq!(
        connects(&c.tick(t0 + s(6))),
        vec![addr("192.168.1.83:5005")]
    );
    assert_eq!(status(&c).connection, "connecting");
    assert!(
        connects(&c.tick(t0 + s(7))).is_empty(),
        "one attempt at a time"
    );

    let acts = c.handle(session(SessionEvent::Authenticated), t0 + s(7));
    assert_eq!(sends(&acts), vec![start_msg()], "consumer still active");
    // The phone kept streaming through the blip and says so after auth; the
    // identical start is a no-op on its side.
    c.handle(started(1), t0 + s(7));
    assert!(status(&c).streaming);
    assert!(sends(&c.tick(t0 + s(30))).is_empty());
}

#[test]
fn phone_restart_restarts_stream() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    c.handle(DaemonInput::Usage(1), t0);
    c.handle(started(1), t0);
    // App killed: TCP reset.
    c.handle(session(SessionEvent::Closed("eof".into())), t0 + s(1));
    // The restarted app comes back with a new address.
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "192.168.1.90:5005")),
        t0 + s(1),
    );
    assert_eq!(
        connects(&c.tick(t0 + s(2))),
        vec![addr("192.168.1.90:5005")]
    );
    let acts = c.handle(session(SessionEvent::Authenticated), t0 + s(2));
    assert_eq!(sends(&acts), vec![start_msg()]);
    let acts = c.handle(started(2), t0 + s(2));
    assert!(acts.contains(&Action::ResetRtpClock), "new SSRC, new clock");
    assert!(status(&c).streaming);
}

#[test]
fn unpaired_daemon_does_not_connect() {
    let (mut c, t0) = core(None);
    let mut acts = c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "192.168.1.83:5005")),
        t0,
    );
    acts.extend(c.handle(DaemonInput::Usage(1), t0));
    for i in 0..60 {
        acts.extend(c.tick(t0 + s(i)));
    }
    assert!(connects(&acts).is_empty());
    assert!(sends(&acts).is_empty());
    let st = status(&c);
    assert_eq!(st.connection, "unpaired");
    assert!(!st.paired);
}

#[test]
fn only_the_paired_phone_is_contacted() {
    let (mut c, t0) = core(Some(pairing()));
    let mut acts = c.handle(
        DaemonInput::Endpoint(endpoint(OTHER_ID, "192.168.1.50:5005")),
        t0,
    );
    acts.extend(c.tick(t0 + s(1)));
    assert!(connects(&acts).is_empty());
    assert_eq!(status(&c).connection, "searching");
    let acts = c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "192.168.1.83:5005")),
        t0 + s(2),
    );
    assert_eq!(connects(&acts), vec![addr("192.168.1.83:5005")]);
}

#[test]
fn phone_override_skips_discovery() {
    let t0 = Instant::now();
    let mut cf = cfg();
    cf.phone_override = Some(addr("10.1.2.3:6000"));
    let mut c = DaemonCore::with_clock(cf, Some(pairing()), t0, BASE_US);
    assert_eq!(connects(&c.tick(t0)), vec![addr("10.1.2.3:6000")]);
    // mDNS results do not redirect an override.
    c.handle(DaemonInput::ConnectFailed("refused".into()), t0);
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "192.168.1.83:5005")),
        t0,
    );
    assert_eq!(connects(&c.tick(t0 + s(1))), vec![addr("10.1.2.3:6000")]);
}

#[test]
fn connect_failures_back_off() {
    let (mut c, t0) = core(Some(pairing()));
    let acts = c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "10.0.0.2:5005")),
        t0,
    );
    let mut t = t0;
    assert_eq!(
        connects(&acts).len(),
        1,
        "connects as soon as the phone is found"
    );
    assert!(connects(&c.tick(t)).is_empty());
    for wait in [1u64, 2, 5, 10, 10, 10] {
        c.handle(DaemonInput::ConnectFailed("no route".into()), t);
        assert_eq!(status(&c).connection, "searching");
        assert!(
            connects(&c.tick(t + Duration::from_millis(wait * 1000 - 100))).is_empty(),
            "too early for the {wait} s backoff"
        );
        t += s(wait);
        assert_eq!(connects(&c.tick(t)).len(), 1, "retry after {wait} s");
    }
    // Success resets the schedule.
    c.handle(session(SessionEvent::Authenticated), t);
    c.handle(session(SessionEvent::Closed("eof".into())), t);
    assert_eq!(connects(&c.tick(t + s(1))).len(), 1);
}

#[test]
fn rejected_backs_off_at_cap() {
    let (mut c, t0) = core(Some(pairing()));
    let acts = c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "10.0.0.2:5005")),
        t0,
    );
    let mut t = t0;
    assert_eq!(
        connects(&acts).len(),
        1,
        "connects as soon as the phone is found"
    );
    assert!(connects(&c.tick(t)).is_empty());
    for round in 0..3 {
        // connect_session reports AuthRejected; the shell may also report the
        // failed connect. Neither order shortens the wait.
        if round % 2 == 0 {
            c.handle(session(SessionEvent::AuthRejected), t);
            c.handle(DaemonInput::ConnectFailed("rejected".into()), t);
        } else {
            c.handle(DaemonInput::ConnectFailed("rejected".into()), t);
            c.handle(session(SessionEvent::AuthRejected), t);
        }
        assert_eq!(status(&c).connection, "rejected");
        for ms_ in [1_000, 2_000, 5_000, 9_900] {
            assert!(connects(&c.tick(t + ms(ms_))).is_empty(), "round {round}");
        }
        t += s(10);
        assert_eq!(connects(&c.tick(t)).len(), 1, "round {round}");
        // Still shown as rejected while retrying.
        assert_eq!(status(&c).connection, "rejected");
    }
    c.handle(session(SessionEvent::Authenticated), t);
    assert_eq!(status(&c).connection, "connected");
}

fn allows(a: &[Action]) -> Vec<Option<IpAddr>> {
    a.iter()
        .filter_map(|a| match a {
            Action::AllowSource(x) => Some(*x),
            _ => None,
        })
        .collect()
}

#[test]
fn source_filter_follows_session() {
    let (mut c, t0) = core(Some(pairing()));
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "192.168.1.83:5005")),
        t0,
    );
    let acts = c.tick(t0);
    assert!(allows(&acts).is_empty(), "nothing allowed before auth");
    let acts = c.handle(session(SessionEvent::Authenticated), t0);
    assert_eq!(allows(&acts), vec![Some(ip("192.168.1.83"))]);

    // Session lost: the phone may keep streaming to us for up to 10 s, so the
    // filter stays open that long, then closes.
    let mut acts = c.handle(session(SessionEvent::Closed("timeout".into())), t0 + s(1));
    acts.extend(c.handle(DaemonInput::ConnectFailed("timeout".into()), t0 + s(2)));
    acts.extend(c.tick(t0 + s(10)));
    assert!(allows(&acts).is_empty());
    assert_eq!(allows(&c.tick(t0 + s(11))), vec![None]);
    assert!(allows(&c.tick(t0 + s(12))).is_empty(), "reported once");

    // The phone moved; the filter follows the new session.
    c.handle(DaemonInput::ConnectFailed("timeout".into()), t0 + s(12));
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "192.168.1.90:5005")),
        t0 + s(12),
    );
    let mut t = t0 + s(12);
    while connects(&c.tick(t)).is_empty() {
        t += s(1);
        assert!(t < t0 + s(60));
    }
    let acts = c.handle(session(SessionEvent::Authenticated), t);
    assert_eq!(allows(&acts), vec![Some(ip("192.168.1.90"))]);

    // A phone that no longer knows us gets nothing through.
    c.handle(session(SessionEvent::Closed("eof".into())), t);
    let acts = c.handle(session(SessionEvent::AuthRejected), t + s(1));
    assert_eq!(allows(&acts), vec![None]);
}

#[test]
fn latency_reported_in_status() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    // Phone clock = PC clock + 5 s.
    const OFF: i64 = 5_000_000;
    c.handle(started(9), t0);
    c.handle(
        session(SessionEvent::Pong {
            pc_send_us: BASE_US + 10_000,
            pc_recv_us: BASE_US + 14_000,
            phone_us: BASE_US + 12_000 + OFF,
        }),
        t0,
    );
    // 30 frames, each written 80 ms after capture.
    for i in 0..30i64 {
        let pc_us = BASE_US + 100_000 + i * 33_333;
        let capture_phone = pc_us - 80_000 + OFF;
        let rtp_ts = (capture_phone * 90 / 1000) as u32;
        c.handle(DaemonInput::Frame { pc_us, rtp_ts }, t0 + ms(100));
    }
    c.tick(t0 + s(1));
    let st = status(&c);
    assert_eq!(st.rtt_ms, Some(4.0));
    let (p50, p95, max) = st.latency_ms.expect("latency");
    for v in [p50, p95, max] {
        assert!((v - 80.0).abs() < 0.1, "{p50} {p95} {max}");
    }
    // The window is 10 s.
    c.tick(t0 + s(12));
    assert_eq!(status(&c).latency_ms, None);
}

/// Pong (rtt 4 ms) putting the phone clock at PC + `off`.
fn pong(off: i64) -> DaemonInput {
    session(SessionEvent::Pong {
        pc_send_us: BASE_US + 10_000,
        pc_recv_us: BASE_US + 14_000,
        phone_us: BASE_US + 12_000 + off,
    })
}

/// 30 frames written `lat_us` after capture, on a phone clock at PC + `off`.
fn frames(c: &mut DaemonCore, t: Instant, off: i64, lat_us: i64) {
    for i in 0..30i64 {
        let pc_us = BASE_US + 100_000 + i * 33_333;
        let rtp_ts = ((pc_us - lat_us + off) * 90 / 1000) as u32;
        c.handle(DaemonInput::Frame { pc_us, rtp_ts }, t);
    }
}

#[test]
fn latency_out_of_range_is_dropped() {
    // The phone's pongs and RTP timestamps on different clocks (2.2 h of deep
    // sleep apart): the computed latency is absurd, so no samples are kept.
    const SLEEP: i64 = 7_978_485_000;
    for lat in [-SLEEP, -1_000, 10_000_001, SLEEP] {
        let (mut c, t0) = connected("192.168.1.83:5005");
        c.handle(started(9), t0);
        c.handle(pong(5_000_000), t0);
        frames(&mut c, t0 + ms(100), 5_000_000, lat);
        c.tick(t0 + s(1));
        assert_eq!(status(&c).latency_ms, None, "latency {lat} us");
        assert!(c.log_suffix().contains("latency_ms(p50/p95/max)=-"));
    }
    // The bounds themselves are kept.
    for lat in [0, 10_000_000] {
        let (mut c, t0) = connected("192.168.1.83:5005");
        c.handle(started(9), t0);
        c.handle(pong(0), t0);
        frames(&mut c, t0 + ms(100), 0, lat);
        assert!(status(&c).latency_ms.is_some(), "latency {lat} us");
    }
}

#[test]
fn pongs_before_started_are_not_used() {
    // The phone settles its clock domain at `started`: earlier pongs may be on
    // another clock, so the offset starts over.
    let (mut c, t0) = connected("192.168.1.83:5005");
    c.handle(pong(-7_978_485_000), t0);
    assert_eq!(status(&c).rtt_ms, Some(4.0));
    c.handle(started(9), t0);
    assert_eq!(status(&c).rtt_ms, None);
    frames(&mut c, t0 + ms(100), 5_000_000, 80_000);
    assert_eq!(status(&c).latency_ms, None, "no offset yet");
    c.handle(pong(5_000_000), t0 + ms(200));
    frames(&mut c, t0 + ms(300), 5_000_000, 80_000);
    let (p50, _, _) = status(&c).latency_ms.expect("latency");
    assert!((p50 - 80.0).abs() < 0.1, "{p50}");
}

#[test]
fn frames_before_clock_sync_are_not_measured() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    c.handle(started(9), t0);
    c.handle(
        DaemonInput::Frame {
            pc_us: BASE_US,
            rtp_ts: 123,
        },
        t0,
    );
    assert_eq!(status(&c).latency_ms, None);
}

#[test]
fn error_stop_is_not_restarted() {
    let (mut c, t0) = connected("10.0.0.2:5005");
    c.handle(DaemonInput::Usage(1), t0);
    c.handle(started(1), t0);
    let acts = c.handle(session(SessionEvent::PhoneError("camera gone".into())), t0);
    assert!(sends(&acts).is_empty());
    let acts = c.handle(
        session(SessionEvent::Stopped {
            reason: "thermal".into(),
        }),
        t0,
    );
    assert!(sends(&acts).is_empty());
    assert!(sends(&c.tick(t0 + s(30))).is_empty());
    // A manual start (status socket) unblocks.
    let (tx, rx) = mpsc::channel();
    let acts = c.handle(DaemonInput::Status(StatusRequest::Start, tx), t0 + s(31));
    assert_eq!(rx.recv().unwrap(), StatusReply::Ok);
    assert_eq!(sends(&acts), vec![start_msg()]);
}

#[test]
fn leftover_stream_without_consumer_is_stopped() {
    // The phone is still streaming from before a daemon restart; nobody watches.
    let (mut c, t0) = connected("10.0.0.2:5005");
    c.handle(DaemonInput::Usage(0), t0);
    c.handle(started(5), t0);
    assert!(sends(&c.tick(t0 + s(9))).is_empty());
    assert_eq!(sends(&c.tick(t0 + s(10))), vec![Msg::Stop]);
}

#[test]
fn status_requests() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    c.handle(
        session(SessionEvent::Stats {
            fps: 29.5,
            kbps: 4012,
            dropped_aus: 3,
            battery_c: 31.0,
        }),
        t0,
    );
    let (tx, rx) = mpsc::channel();
    c.handle(DaemonInput::Status(StatusRequest::Status, tx.clone()), t0);
    let StatusReply::Status(st) = rx.recv().unwrap() else {
        panic!("not a status")
    };
    assert_eq!(st.phone.as_deref(), Some("Redmi Note 11"));
    assert_eq!(st.phone_ip.as_deref(), Some("192.168.1.83"));
    assert!(st.paired);
    assert_eq!(st.connection, "connected");
    assert_eq!(st.resolution, "1280x720@30");
    assert_eq!(st.phone_fps, Some(29.5));
    assert_eq!(st.phone_kbps, Some(4012));
    assert_eq!(st.phone_dropped_aus, Some(3));
    assert_eq!(st.battery_c, Some(31.0));
    c.handle(DaemonInput::Status(StatusRequest::Start, tx), t0);
    assert_eq!(rx.recv().unwrap(), StatusReply::Ok);
}

#[test]
fn forget_drops_the_session_and_unpairs() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    c.handle(DaemonInput::Usage(1), t0);
    let (tx, rx) = mpsc::channel();
    let acts = c.handle(DaemonInput::Status(StatusRequest::Forget, tx), t0);
    assert_eq!(rx.recv().unwrap(), StatusReply::Ok);
    assert!(acts.contains(&Action::CloseSession), "{acts:?}");
    assert!(acts.contains(&Action::AllowSource(None)), "{acts:?}");
    assert!(c.pairing().is_none());
    let st = status(&c);
    assert_eq!(st.connection, "unpaired");
    assert!(!st.paired && !st.streaming);
    // Never reconnects while unpaired.
    assert!(connects(&c.tick(t0 + s(60))).is_empty());
}

#[test]
fn new_pairing_takes_effect_without_restart() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    let mut p = pairing();
    p.phone_name = "Pixel".into();
    p.phone_id = OTHER_ID.into();
    c.handle(
        DaemonInput::Endpoint(endpoint(OTHER_ID, "192.168.1.90:5005")),
        t0,
    );
    let acts = c.set_pairing(Some(p.clone()), t0);
    // The old session goes, and the new phone is contacted at once.
    assert!(acts.contains(&Action::CloseSession), "{acts:?}");
    assert_eq!(connects(&acts), vec![addr("192.168.1.90:5005")]);
    assert_eq!(c.pairing(), Some(&p));
    assert_eq!(status(&c).connection, "connecting");
    assert_eq!(status(&c).phone.as_deref(), Some("Pixel"));

    // From unpaired: no session to close.
    let (mut c, t0) = core(None);
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "192.168.1.83:5005")),
        t0,
    );
    let acts = c.set_pairing(Some(pairing()), t0);
    assert!(!acts.contains(&Action::CloseSession), "{acts:?}");
    assert_eq!(connects(&acts), vec![addr("192.168.1.83:5005")]);
}

#[allow(clippy::result_large_err)] // test helper: compare by value
fn target(c: &DaemonCore, id: Option<&str>) -> Result<SocketAddr, StatusReply> {
    c.pair_target(id).map_err(|e| *e)
}

#[test]
fn pair_target_choice() {
    let none = "no phone found on the network; open the app and tap Pair new PC";
    let (mut c, t0) = core(None);
    assert_eq!(
        target(&c, None),
        Err(StatusReply::Error { msg: none.into() })
    );
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "192.168.1.83:5005")),
        t0,
    );
    assert_eq!(target(&c, None), Ok(addr("192.168.1.83:5005")));
    let mut other = endpoint(OTHER_ID, "192.168.1.90:5005");
    other.name = "Pixel".into();
    c.handle(DaemonInput::Endpoint(other), t0);
    // Several: the caller must choose.
    match target(&c, None) {
        Err(StatusReply::Phones { mut phones }) => {
            phones.sort();
            assert_eq!(
                phones,
                vec![
                    (
                        PHONE_ID.into(),
                        "Redmi Note 11".into(),
                        "192.168.1.83".into()
                    ),
                    (OTHER_ID.into(), "Pixel".into(), "192.168.1.90".into()),
                ]
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(target(&c, Some(OTHER_ID)), Ok(addr("192.168.1.90:5005")));
    assert!(matches!(
        target(&c, Some("ab".repeat(16).as_str())),
        Err(StatusReply::Error { .. })
    ));

    // The config override wins (mDNS is off then).
    let o = addr("10.0.0.2:5005");
    let mut c = DaemonCore::with_clock(
        DaemonConfig {
            phone_override: Some(o),
            ..cfg()
        },
        None,
        t0,
        BASE_US,
    );
    assert_eq!(target(&c, None), Ok(o));
    assert_eq!(target(&c, Some(PHONE_ID)), Ok(o));
    c.handle(
        DaemonInput::Endpoint(endpoint(OTHER_ID, "192.168.1.90:5005")),
        t0,
    );
    assert_eq!(target(&c, None), Ok(o));
}

#[test]
fn connect_failure_after_auth_does_not_wedge() {
    // connect_session reported Authenticated, then failed (e.g. no thread for
    // the reader): no Closed will follow, only ConnectFailed.
    let (mut c, t0) = connected("192.168.1.83:5005");
    assert_eq!(status(&c).connection, "connected");
    c.handle(DaemonInput::ConnectFailed("cannot spawn".into()), t0);
    assert_eq!(status(&c).connection, "searching");
    assert_eq!(
        connects(&c.tick(t0 + s(1))),
        vec![addr("192.168.1.83:5005")]
    );
}

#[test]
fn unreadable_pairing_runs_unpaired() {
    let dir = std::env::temp_dir().join(format!("phonecam-d-{}-corrupt", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("pairing.json");
    assert!(daemon::load_pairing_or_unpaired(&p).is_none());
    std::fs::write(&p, "not json").unwrap();
    assert!(daemon::load_pairing_or_unpaired(&p).is_none());
    phonecam::control::pairing::save_pairing(&p, &pairing()).unwrap();
    assert_eq!(daemon::load_pairing_or_unpaired(&p), Some(pairing()));
}

// --- I/O: the real threads against a fake phone, with an in-memory sink. ---

/// Counts decoded frames: everything but the placeholder cards.
struct CountingSink {
    cards: Vec<Vec<u8>>,
    frames: Arc<AtomicUsize>,
    /// Messages shown on placeholders, in order (repeats collapsed).
    banners: Arc<std::sync::Mutex<Vec<Banner>>>,
}

impl CountingSink {
    fn new(w: usize, h: usize) -> Self {
        Self {
            cards: Banner::ALL
                .iter()
                .map(|b| phonecam::card::card_yuyv(w, h, b.text()))
                .collect(),
            frames: Arc::default(),
            banners: Arc::default(),
        }
    }
}

impl FrameSink for CountingSink {
    fn write_frame(&mut self, yuyv: &[u8]) -> io::Result<()> {
        match self.cards.iter().position(|c| c == yuyv) {
            Some(i) => {
                let mut b = self.banners.lock().unwrap();
                if b.last() != Some(&Banner::ALL[i]) {
                    b.push(Banner::ALL[i]);
                }
            }
            None => {
                self.frames.fetch_add(1, Ordering::SeqCst);
            }
        }
        Ok(())
    }
}

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(ms(20));
    }
    f()
}

fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn send_stream(from: &str, to: u16, frames: &[Vec<u8>], ssrc: u32) {
    let sock = UdpSocket::bind((from, 0)).unwrap();
    let mut seq = 1u16;
    for (i, au) in frames.iter().enumerate() {
        for d in packetize(au, &mut seq, i as u32 * 3000, ssrc) {
            sock.send_to(&d, ("127.0.0.1", to)).unwrap();
        }
        std::thread::sleep(ms(5));
    }
}

#[test]
fn daemon_threads_drive_a_fake_phone() {
    let phone = FakePhone::spawn(Some(K), false);
    let (w, h) = (320u32, 240u32);
    let port = free_udp_port();
    let cf = DaemonConfig {
        width: w,
        height: h,
        udp_port: port,
        grace: s(1),
        phone_override: Some(phone.addr()),
        bind: "127.0.0.1".parse().unwrap(),
        ..cfg()
    };
    let sink = CountingSink::new(w as usize, h as usize);
    let (frames, banners) = (sink.frames.clone(), sink.banners.clone());
    let d = daemon::spawn(cf, Some(pairing()), sink).unwrap();
    assert!(wait_until(s(5), || d.status().connection == "connected"));
    // Connected, nobody watching: the placeholder says no signal.
    assert!(wait_until(s(2), || banners.lock().unwrap().last()
        == Some(&Banner::NoSignal)));
    assert!(phone
        .received()
        .iter()
        .all(|m| !matches!(m, Msg::Start { .. })));

    d.send(DaemonInput::Usage(1));
    let want = Msg::Start {
        width: w,
        height: h,
        fps: 30,
        bitrate: 4_000_000,
        udp_port: port,
        camera: None,
        orientation: None,
        capture_width: None,
        capture_height: None,
    };
    assert!(phone.wait_received(s(3), |m| *m == want));
    assert!(wait_until(s(3), || d.status().streaming));

    let aus = testutil::encode_test_frames(w, h, 10);
    // From an address that is not the phone's: dropped before decoding.
    send_stream("127.0.0.2", port, &aus, 0x1111);
    std::thread::sleep(ms(200));
    assert_eq!(frames.load(Ordering::SeqCst), 0, "foreign source decoded");
    // From the phone's address: decoded and written.
    send_stream("127.0.0.1", port, &aus, 0x2222);
    assert!(wait_until(s(3), || frames.load(Ordering::SeqCst) >= 5));

    // Control connection drops mid-call: reconnect, re-auth, start again.
    phone.drop_connection();
    assert!(
        wait_until(s(3), || banners.lock().unwrap().contains(&Banner::Lost)),
        "{:?}",
        banners.lock().unwrap()
    );
    assert!(wait_until(s(6), || phone.connections() >= 2
        && d.status().connection == "connected"));
    assert!(wait_until(s(3), || phone
        .received()
        .iter()
        .filter(|m| **m == want)
        .count()
        >= 2));
    assert!(phone.streaming());

    // Consumer leaves: stop after the 1 s grace.
    d.send(DaemonInput::Usage(0));
    assert!(phone.wait_received(s(4), |m| *m == Msg::Stop));
    assert!(wait_until(s(3), || !phone.streaming()));
    d.shutdown();
}

struct FailingSink;

impl FrameSink for FailingSink {
    fn write_frame(&mut self, _: &[u8]) -> io::Result<()> {
        Err(io::Error::other("device gone"))
    }
}

#[test]
fn wait_returns_when_the_video_thread_fails() {
    let cf = DaemonConfig {
        udp_port: free_udp_port(),
        phone_override: Some(addr("127.0.0.1:9")),
        bind: "127.0.0.1".parse().unwrap(),
        ..cfg()
    };
    let d = daemon::spawn(cf, None, FailingSink).unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(d.wait()).unwrap());
    let r = rx.recv_timeout(s(5)).expect("wait() did not return");
    assert!(format!("{:#}", r.unwrap_err()).contains("device gone"));
}

#[test]
fn a_dead_usage_watcher_shows_in_status() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    assert!(!status(&c).usage_watch_lost);
    c.handle(DaemonInput::UsageWatchLost("ENODEV".into()), t0 + s(1));
    assert!(status(&c).usage_watch_lost);
}

fn banners(a: &[Action]) -> Vec<Banner> {
    a.iter()
        .filter_map(|a| match a {
            Action::Banner(b) => Some(*b),
            _ => None,
        })
        .collect()
}

#[test]
fn banner_unpaired_and_announced_once() {
    let (mut c, t0) = core(None);
    assert_eq!(c.banner(), Banner::Unpaired);
    assert_eq!(banners(&c.tick(t0)), vec![Banner::Unpaired]);
    assert!(banners(&c.tick(t0 + s(1))).is_empty(), "only on change");
    let acts = c.set_pairing(Some(pairing()), t0 + s(2));
    assert_eq!(banners(&acts), vec![Banner::Connecting], "searching");
}

#[test]
fn banner_follows_the_stream() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    assert_eq!(c.banner(), Banner::NoSignal, "connected, nobody watching");
    let acts = c.handle(DaemonInput::Usage(1), t0);
    assert_eq!(sends(&acts), vec![start_msg()]);
    assert_eq!(banners(&acts), vec![Banner::Starting]);
    // Frames cover the card from now on; if they stall it says no signal.
    assert_eq!(banners(&c.handle(started(1), t0)), vec![Banner::NoSignal]);

    let acts = c.handle(session(SessionEvent::Closed("timeout".into())), t0 + s(5));
    assert_eq!(banners(&acts), vec![Banner::Lost]);
    c.tick(t0 + s(6)); // reconnect attempt
    assert_eq!(c.banner(), Banner::Lost, "still reconnecting");
    let acts = c.handle(session(SessionEvent::Authenticated), t0 + s(7));
    assert_eq!(banners(&acts), vec![Banner::Starting]);
    c.handle(started(1), t0 + s(7));
    assert_eq!(c.banner(), Banner::NoSignal);

    // The consumer leaves; a lost session is now just "connecting".
    c.handle(DaemonInput::Usage(0), t0 + s(8));
    c.handle(session(SessionEvent::Closed("eof".into())), t0 + s(9));
    assert_eq!(c.banner(), Banner::Connecting);
}

#[test]
fn banner_connecting_before_any_stream() {
    let (mut c, t0) = core(Some(pairing()));
    c.handle(DaemonInput::Usage(1), t0);
    assert_eq!(c.banner(), Banner::Connecting, "searching");
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "10.0.0.2:5005")),
        t0,
    );
    assert_eq!(c.banner(), Banner::Connecting, "connecting");
    c.handle(DaemonInput::ConnectFailed("refused".into()), t0);
    assert_eq!(c.banner(), Banner::Connecting, "never streamed: not lost");
}

#[test]
fn banner_rejected() {
    let (mut c, t0) = core(Some(pairing()));
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "10.0.0.2:5005")),
        t0,
    );
    let acts = c.handle(session(SessionEvent::AuthRejected), t0);
    assert_eq!(banners(&acts), vec![Banner::Rejected]);
    c.tick(t0 + s(10)); // retries, still rejected
    assert_eq!(c.banner(), Banner::Rejected);
}

#[test]
fn camera_blocked_banner_until_started() {
    let (mut c, t0) = connected("10.0.0.2:5005");
    c.handle(DaemonInput::Usage(1), t0);
    let acts = c.handle(
        session(SessionEvent::PhoneError(
            "camera_blocked: CAMERA_DISABLED (1)".into(),
        )),
        t0,
    );
    assert_eq!(banners(&acts), vec![Banner::CameraBlocked]);
    assert!(status(&c).camera_blocked);
    // The user opens the app; a manual start asks again and the camera starts.
    let (tx, _rx) = mpsc::channel();
    c.handle(DaemonInput::Status(StatusRequest::Start, tx), t0 + s(1));
    c.handle(started(2), t0 + s(2));
    assert_ne!(c.banner(), Banner::CameraBlocked);
    assert!(!status(&c).camera_blocked);
}

#[test]
fn camera_blocked_retries_start_while_watched() {
    let (mut c, t0) = connected("10.0.0.2:5005");
    c.handle(DaemonInput::Usage(1), t0);
    c.handle(
        session(SessionEvent::PhoneError("camera_blocked: x".into())),
        t0,
    );
    // No retry storm: nothing before the retry interval.
    assert!(sends(&c.tick(t0 + s(5))).is_empty());
    // The user opened the app meanwhile: the retry asks again.
    assert_eq!(sends(&c.tick(t0 + s(10))), vec![start_msg()]);
    assert_eq!(c.banner(), Banner::Starting);
    // Blocked again: another retry later, not at once.
    c.handle(
        session(SessionEvent::PhoneError("camera_blocked: x".into())),
        t0 + s(11),
    );
    assert!(sends(&c.tick(t0 + s(12))).is_empty());
    assert_eq!(sends(&c.tick(t0 + s(21))), vec![start_msg()]);
}

#[test]
fn camera_blocked_does_not_retry_without_consumer() {
    let (mut c, t0) = connected("10.0.0.2:5005");
    c.handle(DaemonInput::Usage(1), t0);
    c.handle(
        session(SessionEvent::PhoneError("camera_blocked: x".into())),
        t0,
    );
    c.handle(DaemonInput::Usage(0), t0 + s(1));
    assert!(sends(&c.tick(t0 + s(10))).is_empty());
}

#[test]
fn other_phone_errors_keep_generic_banner() {
    let (mut c, t0) = connected("10.0.0.2:5005");
    c.handle(DaemonInput::Usage(1), t0);
    c.handle(started(1), t0);
    let acts = c.handle(
        session(SessionEvent::PhoneError("camera: error 4".into())),
        t0,
    );
    assert_eq!(banners(&acts), vec![Banner::PhoneError]);
    assert!(!status(&c).camera_blocked);
}

#[test]
fn banner_phone_error_until_started_again() {
    for stop in [
        SessionEvent::PhoneError("camera gone".into()),
        SessionEvent::Stopped {
            reason: "error".into(),
        },
        SessionEvent::Stopped {
            reason: "thermal".into(),
        },
    ] {
        let (mut c, t0) = connected("10.0.0.2:5005");
        c.handle(DaemonInput::Usage(1), t0);
        c.handle(started(1), t0);
        let acts = c.handle(session(stop), t0);
        assert_eq!(banners(&acts), vec![Banner::PhoneError]);
        assert_eq!(c.banner(), Banner::PhoneError);
        // A manual start asks again.
        let (tx, _rx) = mpsc::channel();
        let acts = c.handle(DaemonInput::Status(StatusRequest::Start, tx), t0 + s(1));
        assert_eq!(sends(&acts), vec![start_msg()]);
        assert_eq!(c.banner(), Banner::Starting);
    }
    // A requested stop is not an error.
    let (mut c, t0) = connected("10.0.0.2:5005");
    c.handle(started(1), t0);
    c.handle(
        session(SessionEvent::Stopped {
            reason: "requested".into(),
        }),
        t0,
    );
    assert_eq!(c.banner(), Banner::NoSignal);
}

fn level_cfg(enabled: bool) -> DaemonConfig {
    DaemonConfig {
        level: LevelSettings {
            enabled,
            ..LevelSettings::default()
        },
        ..cfg()
    }
}

fn camera_info(orientation: bool) -> CameraInfo {
    CameraInfo {
        hfov_deg: 66.5,
        sensor_orientation: 90,
        capture_width: 1440,
        capture_height: 1080,
        orientation,
    }
}

fn started_with(ssrc: u32, camera: Option<CameraInfo>) -> DaemonInput {
    session(SessionEvent::Started {
        ssrc,
        clock: "monotonic".into(),
        camera,
    })
}

fn core_with(config: DaemonConfig) -> (DaemonCore, Instant) {
    let t0 = Instant::now();
    let mut c = DaemonCore::with_clock(config, Some(pairing()), t0, BASE_US);
    let a = "192.168.1.83:5005";
    let mut acts = c.handle(DaemonInput::Endpoint(endpoint(PHONE_ID, a)), t0);
    acts.extend(c.tick(t0));
    assert_eq!(connects(&acts), vec![addr(a)]);
    c.handle(session(SessionEvent::Authenticated), t0);
    (c, t0)
}

#[test]
fn start_asks_for_orientation_when_enabled() {
    let (mut c, t0) = core_with(level_cfg(true));
    let sent = sends(&c.handle(DaemonInput::Usage(1), t0 + s(1)));
    match sent.as_slice() {
        [Msg::Start {
            orientation,
            capture_width,
            capture_height,
            ..
        }] => assert_eq!(
            (*orientation, *capture_width, *capture_height),
            (Some(true), Some(1440), Some(1080))
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn start_plain_when_level_disabled() {
    let (mut c, t0) = core_with(level_cfg(false));
    let sent = sends(&c.handle(DaemonInput::Usage(1), t0 + s(1)));
    assert_eq!(sent, vec![start_msg()]);
    assert!(matches!(
        sent.as_slice(),
        [Msg::Start {
            orientation: None,
            capture_width: None,
            capture_height: None,
            ..
        }]
    ));
}

#[test]
fn invalid_camera_info_is_no_orientation() {
    for bad in [
        CameraInfo {
            hfov_deg: 0.0,
            ..camera_info(true)
        },
        CameraInfo {
            hfov_deg: f32::NAN,
            ..camera_info(true)
        },
        CameraInfo {
            sensor_orientation: 45,
            ..camera_info(true)
        },
    ] {
        let (mut c, t0) = core_with(level_cfg(true));
        c.handle(DaemonInput::Usage(1), t0 + s(1));
        let acts = c.handle(started_with(1, Some(bad)), t0 + s(1));
        let levelling = acts
            .iter()
            .any(|a| matches!(a, Action::Level(Some(ci)) if ci.orientation));
        assert!(!levelling, "{acts:?}");
        assert_eq!(status(&c).level.unwrap().state, "no_orientation");
    }
}

#[test]
fn started_camera_emits_level_action() {
    let cam = camera_info(true);
    let (mut c, t0) = core_with(level_cfg(true));
    c.handle(DaemonInput::Usage(1), t0 + s(1));
    let acts = c.handle(started_with(1, Some(cam)), t0 + s(1));
    assert!(acts.contains(&Action::Level(Some(cam))), "{acts:?}");
    assert_eq!(status(&c).level.unwrap().state, "on");

    // No camera info (old phone): nothing to level with.
    let (mut c, t0) = core_with(level_cfg(true));
    c.handle(DaemonInput::Usage(1), t0 + s(1));
    let acts = c.handle(started_with(1, None), t0 + s(1));
    assert!(acts.contains(&Action::Level(None)), "{acts:?}");
    assert_eq!(status(&c).level.unwrap().state, "no_orientation");

    // Phone without the sensor.
    let (mut c, t0) = core_with(level_cfg(true));
    c.handle(DaemonInput::Usage(1), t0 + s(1));
    c.handle(started_with(1, Some(camera_info(false))), t0 + s(1));
    assert_eq!(status(&c).level.unwrap().state, "no_orientation");

    // Disabled: the camera info is ignored.
    let (mut c, t0) = core_with(level_cfg(false));
    c.handle(DaemonInput::Usage(1), t0 + s(1));
    let acts = c.handle(started_with(1, Some(cam)), t0 + s(1));
    assert!(acts.contains(&Action::Level(None)), "{acts:?}");
    assert_eq!(status(&c).level.unwrap().state, "off");
}

fn video_level(state: &'static str, roll_deg: f32, zoom: f32) -> DaemonInput {
    DaemonInput::Video(VideoReport {
        stats: PipelineStats {
            level_state: state,
            roll_deg,
            zoom,
            ..PipelineStats::default()
        },
        ..VideoReport::default()
    })
}

#[test]
fn level_status_shows_pipeline_roll_and_zoom() {
    let (mut c, t0) = core_with(level_cfg(true));
    c.handle(DaemonInput::Usage(1), t0 + s(1));
    c.handle(started_with(1, Some(camera_info(true))), t0 + s(1));
    c.handle(video_level("on", 12.0, 1.18), t0 + s(2));
    let l = status(&c).level.unwrap();
    assert_eq!((l.state.as_str(), l.roll_deg, l.zoom), ("on", 12.0, 1.18));

    // The phone announced orientation but its frames stopped carrying it.
    c.handle(video_level("no_orientation", 0.0, 1.0), t0 + s(3));
    let l = status(&c).level.unwrap();
    assert_eq!(
        (l.state.as_str(), l.roll_deg, l.zoom),
        ("no_orientation", 0.0, 1.0)
    );

    // A new stream: the previous one's report does not leak into it.
    c.handle(video_level("on", 12.0, 1.18), t0 + s(4));
    c.handle(started_with(2, Some(camera_info(true))), t0 + s(5));
    let l = status(&c).level.unwrap();
    assert_eq!((l.state.as_str(), l.roll_deg, l.zoom), ("on", 0.0, 1.0));
    c.handle(video_level("no_orientation", 0.0, 1.0), t0 + s(5));
    c.handle(started_with(3, Some(camera_info(true))), t0 + s(6));
    assert_eq!(status(&c).level.unwrap().state, "on");
}

#[test]
fn session_loss_clears_level() {
    let levels = |acts: &[Action]| {
        acts.iter()
            .filter(|a| matches!(a, Action::Level(_)))
            .cloned()
            .collect::<Vec<_>>()
    };
    let streaming = || {
        let (mut c, t0) = core_with(level_cfg(true));
        c.handle(DaemonInput::Usage(1), t0 + s(1));
        c.handle(started_with(1, Some(camera_info(true))), t0 + s(1));
        c.handle(video_level("on", 12.0, 1.18), t0 + s(2));
        (c, t0)
    };
    let ends = [
        session(SessionEvent::Closed("eof".into())),
        session(SessionEvent::Stopped {
            reason: "requested".into(),
        }),
        session(SessionEvent::PhoneError("boom".into())),
    ];
    for end in ends {
        let (mut c, t0) = streaming();
        let acts = c.handle(end, t0 + s(3));
        assert_eq!(levels(&acts), vec![Action::Level(None)], "{acts:?}");
        let l = status(&c).level.unwrap();
        assert_eq!((l.roll_deg, l.zoom), (0.0, 1.0));
        // Only once.
        assert!(levels(&c.tick(t0 + s(4))).is_empty());
    }
}

#[test]
fn surviving_stream_gets_current_start() {
    // The phone kept streaming from an earlier session: `started` arrives on
    // (re)connect before the daemon sent any start. Once someone watches it
    // must get the current start (the stream may carry older settings).
    let (mut c, t0) = core_with(level_cfg(true));
    let acts = c.handle(started_with(9, Some(camera_info(true))), t0);
    assert!(sends(&acts).is_empty(), "nobody watches yet: {acts:?}");
    let sent = sends(&c.handle(DaemonInput::Usage(1), t0 + s(1)));
    assert!(
        matches!(
            sent.as_slice(),
            [Msg::Start {
                orientation: Some(true),
                ..
            }]
        ),
        "{sent:?}"
    );
    // Only once per session.
    assert!(sends(&c.tick(t0 + s(2))).is_empty());

    // Same after a reconnect with the consumer still active: one start, and
    // the phone's `started` right behind it adds no second one.
    c.handle(session(SessionEvent::Closed("eof".into())), t0 + s(3));
    let acts = c.tick(t0 + s(5));
    assert_eq!(connects(&acts), vec![addr("192.168.1.83:5005")]);
    let acts = c.handle(session(SessionEvent::Authenticated), t0 + s(5));
    assert_eq!(sends(&acts).len(), 1, "{acts:?}");
    assert!(sends(&c.handle(started_with(9, None), t0 + s(5))).is_empty());

    // A normal start/started exchange adds no second start.
    let (mut c, t0) = core_with(level_cfg(true));
    assert_eq!(sends(&c.handle(DaemonInput::Usage(1), t0)).len(), 1);
    assert!(sends(&c.handle(started_with(1, None), t0)).is_empty());

    // Nobody watching: no start.
    let (mut c, t0) = core_with(level_cfg(true));
    assert!(sends(&c.handle(started_with(1, None), t0)).is_empty());
}

#[test]
fn set_smoothing_emits_action_clamped() {
    let (mut c, t0) = core(None);
    assert!(c
        .handle(DaemonInput::SetSmoothing(9.0), t0)
        .contains(&Action::Smoothing(5.0)));
    assert!(c
        .handle(DaemonInput::SetSmoothing(-1.0), t0)
        .contains(&Action::Smoothing(0.0)));
    assert!(c
        .handle(DaemonInput::SetSmoothing(2.5), t0)
        .contains(&Action::Smoothing(2.5)));
}

#[test]
fn snapshot_carries_indicator() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    assert_eq!(status(&c).indicator, Some(Indicator::Idle));
    c.handle(DaemonInput::Usage(1), t0 + s(1));
    c.handle(started(7), t0 + s(2));
    assert_eq!(status(&c).indicator, Some(Indicator::Live));
}

#[test]
fn searching_turns_problem_after_5_s() {
    let (mut c, t0) = core(Some(pairing()));
    c.handle(DaemonInput::Usage(1), t0);
    c.tick(t0 + s(4));
    assert_eq!(status(&c).indicator, Some(Indicator::Starting));
    c.tick(t0 + s(6));
    assert_eq!(status(&c).indicator, Some(Indicator::Problem));
}

#[test]
fn restart_now_when_idle() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    assert!(!c.restart_pending());
    let acts = c.handle(DaemonInput::RestartWhenIdle, t0 + s(1));
    assert!(acts.contains(&Action::Restart));
    // Once.
    assert!(!c.tick(t0 + s(2)).contains(&Action::Restart));
}

#[test]
fn restart_waits_for_grace_end() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    c.handle(DaemonInput::Usage(1), t0 + s(1));
    c.handle(started(7), t0 + s(2));
    assert!(!c
        .handle(DaemonInput::RestartWhenIdle, t0 + s(3))
        .contains(&Action::Restart));
    // Grace: the phone still streams.
    assert!(!c
        .handle(DaemonInput::Usage(0), t0 + s(4))
        .contains(&Action::Restart));
    assert!(!c.tick(t0 + s(10)).contains(&Action::Restart));
    c.tick(t0 + s(15)); // grace over → Stop sent
    let acts = c.handle(
        session(SessionEvent::Stopped {
            reason: "requested".into(),
        }),
        t0 + s(15),
    );
    assert!(acts.contains(&Action::Restart));
    assert!(c.restart_pending());
}

#[test]
fn missing_phone_without_an_app_stays_idle() {
    let (mut c, t0) = core(Some(pairing()));
    for i in 0..=60 {
        c.tick(t0 + s(i));
    }
    assert_eq!(c.connection(), "searching");
    assert_eq!(status(&c).indicator, Some(Indicator::Idle));
    c.handle(DaemonInput::Usage(1), t0 + s(61));
    assert_eq!(status(&c).indicator, Some(Indicator::Problem));
}

#[test]
fn unreachable_phone_stays_problem_across_retries() {
    let (mut c, t0) = core(Some(pairing()));
    c.handle(
        DaemonInput::Endpoint(endpoint(PHONE_ID, "192.168.1.83:5005")),
        t0,
    );
    c.handle(DaemonInput::Usage(1), t0);
    let mut seen = Vec::new();
    for ms_ in (0..40_000).step_by(250) {
        let t = t0 + ms(ms_);
        c.tick(t);
        if c.connection() == "connecting" {
            c.handle(DaemonInput::ConnectFailed("refused".into()), t);
        }
        if ms_ > 6_000 {
            seen.push(status(&c).indicator);
        }
    }
    assert!(
        seen.iter().all(|i| *i == Some(Indicator::Problem)),
        "{seen:?}"
    );
}
