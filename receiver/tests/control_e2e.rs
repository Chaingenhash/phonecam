mod fake_phone;

use std::io;
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use fake_phone::{CodeEntry, FakePhone, FakePhoneConfig, Tamper};
use phonecam::control::client::{connect_session, SessionEvent, SessionHandle};
use phonecam::control::crypto::{commit, confirm_mac, derive_pair_keys, pair_code, verify, Key32};
use phonecam::control::proto::{read_msg, write_msg, Msg};
use x25519_dalek::{PublicKey, StaticSecret};

const K: Key32 = [7u8; 32];

/// Next event that is not a Pong (pongs arrive every second in the background).
fn next_non_pong(rx: &Receiver<SessionEvent>, timeout: Duration) -> SessionEvent {
    let end = Instant::now() + timeout;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left).expect("event") {
            SessionEvent::Pong { .. } => continue,
            ev => return ev,
        }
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

#[test]
fn authenticates_and_pongs() {
    let phone = FakePhone::spawn(Some(K), false);
    let (tx, rx) = mpsc::channel();
    let h = connect_session(phone.addr(), "pc-1", &K, tx).expect("connect");
    assert_eq!(h.peer_ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        SessionEvent::Authenticated
    ));
    match rx.recv_timeout(Duration::from_millis(2500)).unwrap() {
        SessionEvent::Pong {
            pc_send_us,
            pc_recv_us,
            phone_us,
        } => {
            assert!(pc_send_us > 0 && pc_send_us <= pc_recv_us);
            assert!(pc_recv_us - pc_send_us < 1_000_000, "loopback RTT");
            assert!(phone_us > 0);
        }
        ev => panic!("expected Pong, got {ev:?}"),
    }
    assert!(phone
        .received()
        .iter()
        .any(|m| matches!(m, Msg::Ping { .. })));
    h.close();
}

#[test]
fn auth_fail_is_reported_and_backed_off() {
    let phone = FakePhone::spawn(Some(K), false);
    let (tx, rx) = mpsc::channel();
    let err = connect_session(phone.addr(), "pc-1", &[8u8; 32], tx)
        .err()
        .expect("rejected");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        SessionEvent::AuthRejected
    ));
    assert!(matches!(phone.received()[0], Msg::Auth { .. }));
}

#[test]
fn unpaired_phone_rejects_auth() {
    let phone = FakePhone::spawn(None, false);
    let (tx, rx) = mpsc::channel();
    let err = connect_session(phone.addr(), "pc-1", &K, tx)
        .err()
        .expect("rejected");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(matches!(rx.try_recv().unwrap(), SessionEvent::AuthRejected));
}

#[test]
fn wrong_pc_id_is_rejected() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        paired_secret: Some(K),
        paired_pc_id: Some("pc-1".into()),
        ..Default::default()
    });
    let (tx, _rx) = mpsc::channel();
    let err = connect_session(phone.addr(), "pc-2", &K, tx)
        .err()
        .expect("rejected");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
}

/// A phone that does not hold the secret cannot forge `auth_ok`.
#[test]
fn fake_phone_rejects_bad_mac() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        paired_secret: Some(K),
        tamper: Tamper::BadAuthOkMac,
        ..Default::default()
    });
    let (tx, rx) = mpsc::channel();
    let err = connect_session(phone.addr(), "pc-1", &K, tx)
        .err()
        .expect("rejected");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        SessionEvent::AuthRejected
    ));
    assert!(rx.try_recv().is_err(), "no Authenticated after a bad MAC");
}

#[test]
fn silence_closes_session() {
    let phone = FakePhone::spawn(Some(K), false);
    let (tx, rx) = mpsc::channel();
    let _h = connect_session(phone.addr(), "pc-1", &K, tx).expect("connect");
    phone.set_silent(true);
    let t0 = Instant::now();
    let ev = next_non_pong(&rx, Duration::from_secs(1));
    assert!(matches!(ev, SessionEvent::Authenticated));
    let ev = next_non_pong(&rx, Duration::from_secs(7));
    let dt = t0.elapsed();
    assert!(
        matches!(&ev, SessionEvent::Closed(r) if r == "timeout"),
        "{ev:?}"
    );
    assert!(
        dt >= Duration::from_secs(4) && dt <= Duration::from_secs(7),
        "closed after {dt:?}"
    );
}

#[test]
fn start_stop_roundtrip() {
    let phone = FakePhone::spawn(Some(K), false);
    let (tx, rx) = mpsc::channel();
    let h = connect_session(phone.addr(), "pc-1", &K, tx).expect("connect");
    assert!(matches!(
        next_non_pong(&rx, Duration::from_secs(1)),
        SessionEvent::Authenticated
    ));
    h.send(start_msg()).unwrap();
    match next_non_pong(&rx, Duration::from_secs(2)) {
        SessionEvent::Started { ssrc, clock, .. } => {
            assert_eq!(Some(ssrc), phone.ssrc());
            assert_eq!(clock, "monotonic");
        }
        ev => panic!("expected Started, got {ev:?}"),
    }
    assert!(phone.streaming());
    h.send(Msg::Stop).unwrap();
    match next_non_pong(&rx, Duration::from_secs(2)) {
        SessionEvent::Stopped { reason } => assert_eq!(reason, "requested"),
        ev => panic!("expected Stopped, got {ev:?}"),
    }
    assert!(!phone.streaming());
}

#[test]
fn streaming_phone_announces_started_after_auth() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        paired_secret: Some(K),
        streaming: true,
        ..Default::default()
    });
    let (tx, rx) = mpsc::channel();
    let _h = connect_session(phone.addr(), "pc-1", &K, tx).expect("connect");
    assert!(matches!(
        next_non_pong(&rx, Duration::from_secs(1)),
        SessionEvent::Authenticated
    ));
    match next_non_pong(&rx, Duration::from_secs(2)) {
        SessionEvent::Started { ssrc, .. } => assert_eq!(Some(ssrc), phone.ssrc()),
        ev => panic!("expected Started, got {ev:?}"),
    }
}

#[test]
fn phone_messages_become_events_and_unknown_is_ignored() {
    let phone = FakePhone::spawn(Some(K), false);
    let (tx, rx) = mpsc::channel();
    let _h = connect_session(phone.addr(), "pc-1", &K, tx).expect("connect");
    assert!(matches!(
        next_non_pong(&rx, Duration::from_secs(1)),
        SessionEvent::Authenticated
    ));
    phone.send(Msg::Unknown);
    phone.send(Msg::Stats {
        fps: 29.5,
        kbps: 4000,
        dropped_aus: 3,
        battery_c: 31.5,
    });
    phone.send(Msg::Error { msg: "boom".into() });
    match next_non_pong(&rx, Duration::from_secs(2)) {
        SessionEvent::Stats {
            fps,
            kbps,
            dropped_aus,
            battery_c,
        } => {
            assert_eq!((fps, kbps, dropped_aus, battery_c), (29.5, 4000, 3, 31.5));
        }
        ev => panic!("expected Stats, got {ev:?}"),
    }
    match next_non_pong(&rx, Duration::from_secs(2)) {
        SessionEvent::PhoneError(m) => assert_eq!(m, "boom"),
        ev => panic!("expected PhoneError, got {ev:?}"),
    }
}

#[test]
fn phone_drop_reports_closed() {
    let phone = FakePhone::spawn(Some(K), false);
    let (tx, rx) = mpsc::channel();
    let h = connect_session(phone.addr(), "pc-1", &K, tx).expect("connect");
    assert!(matches!(
        next_non_pong(&rx, Duration::from_secs(1)),
        SessionEvent::Authenticated
    ));
    phone.drop_connection();
    assert!(matches!(
        next_non_pong(&rx, Duration::from_secs(2)),
        SessionEvent::Closed(_)
    ));
    assert!(h.send(Msg::Stop).is_err());
}

#[test]
fn close_ends_session() {
    let phone = FakePhone::spawn(Some(K), false);
    let (tx, rx) = mpsc::channel();
    let h = connect_session(phone.addr(), "pc-1", &K, tx).expect("connect");
    assert!(matches!(
        next_non_pong(&rx, Duration::from_secs(1)),
        SessionEvent::Authenticated
    ));
    h.close();
    match next_non_pong(&rx, Duration::from_secs(2)) {
        SessionEvent::Closed(r) => assert_eq!(r, "closed"),
        ev => panic!("expected Closed, got {ev:?}"),
    }
    // Both threads are gone: the sender side of the channel is dropped.
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(e) => panic!("session threads still alive: {e:?}"),
        }
    }
    assert!(h.send(Msg::Stop).is_err());
}

#[test]
fn connect_refused_is_an_error() {
    // Bind then drop to get a port nobody listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let (tx, _rx) = mpsc::channel();
    assert!(connect_session(port, "pc-1", &K, tx).is_err());
}

// --- The fake phone's pairing flow, driven by a raw PC (Task 6 relies on it) ---

struct RawPc {
    s: TcpStream,
    nonce: [u8; 32],
}

impl RawPc {
    fn connect(phone: &FakePhone) -> RawPc {
        let mut s = TcpStream::connect(phone.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let Msg::Hello { nonce, .. } = read_msg(&mut s).unwrap() else {
            panic!("expected hello")
        };
        let nonce = hex::decode(nonce).unwrap().try_into().unwrap();
        RawPc { s, nonce }
    }
    fn send(&mut self, m: Msg) {
        write_msg(&mut self.s, &m).unwrap();
    }
    fn recv(&mut self) -> io::Result<Msg> {
        read_msg(&mut self.s)
    }
}

fn pc_keys() -> (StaticSecret, [u8; 32]) {
    let sk = StaticSecret::from([0x11u8; 32]);
    let pk = PublicKey::from(&sk).to_bytes();
    (sk, pk)
}

/// pair_start → pair_pub → pair_reveal; returns (pc, secret, confirm_key).
fn pair_until_code(phone: &FakePhone, reveal: [u8; 32]) -> (RawPc, Option<(Key32, Key32)>) {
    let (sk, pk) = pc_keys();
    let mut pc = RawPc::connect(phone);
    pc.send(Msg::PairStart {
        pc_id: "pc-1".into(),
        pc_name: "host".into(),
        pc_commit: hex::encode(commit(&pk)),
    });
    let Msg::PairPub { phone_pub } = pc.recv().unwrap() else {
        panic!("expected pair_pub")
    };
    let phone_pub: [u8; 32] = hex::decode(phone_pub).unwrap().try_into().unwrap();
    pc.send(Msg::PairReveal {
        pc_pub: hex::encode(reveal),
    });
    if reveal != pk {
        return (pc, None);
    }
    let shared = sk.diffie_hellman(&PublicKey::from(phone_pub));
    let keys = derive_pair_keys(shared.as_bytes(), &pc.nonce, &pk, &phone_pub);
    (pc, Some((keys.secret, keys.confirm_key)))
}

#[test]
fn fake_phone_pairs_and_then_authenticates() {
    let phone = FakePhone::spawn(None, true);
    let (_, pk) = pc_keys();
    let (mut pc, keys) = pair_until_code(&phone, pk);
    let (secret, ck) = keys.unwrap();
    // The phone asks for the code once it has checked the reveal.
    assert!(phone.wait_asking_code(Duration::from_secs(2)));
    assert_eq!(phone.asking_code().as_deref(), Some("host"));
    // The user types the code the PC shows; the phone confirms first.
    assert_eq!(phone.enter_code(&pair_code(&ck)), CodeEntry::Confirmed);
    let Msg::PairConfirm { mac } = pc.recv().unwrap() else {
        panic!("expected pair_confirm")
    };
    assert!(verify(&confirm_mac(&ck, "phone-confirm"), &mac));
    assert_eq!(phone.paired_secret(), None, "not saved before pair_ok");
    pc.send(Msg::PairOk {
        mac: hex::encode(confirm_mac(&ck, "pc-confirm")),
    });
    let end = Instant::now() + Duration::from_secs(2);
    while phone.paired_secret().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(phone.paired_secret(), Some(secret));
    assert!(!phone.in_pairing_mode());

    let (tx, rx) = mpsc::channel();
    let _h = connect_session(phone.addr(), "pc-1", &secret, tx).expect("auth with new secret");
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        SessionEvent::Authenticated
    ));
}

#[test]
fn fake_phone_aborts_on_tampered_reveal() {
    let phone = FakePhone::spawn(None, true);
    let (mut pc, _) = pair_until_code(&phone, [0x22u8; 32]);
    assert_eq!(pc.recv().unwrap(), Msg::PairAbort);
    assert!(phone.asking_code().is_none());
}

#[test]
fn fake_phone_rejects_a_pc_confirm_sent_by_the_pc() {
    // The old direction: the PC may not confirm; the phone must.
    let phone = FakePhone::spawn(None, true);
    let (_, pk) = pc_keys();
    let (mut pc, keys) = pair_until_code(&phone, pk);
    let (_, ck) = keys.unwrap();
    assert!(phone.wait_asking_code(Duration::from_secs(2)));
    pc.send(Msg::PairConfirm {
        mac: hex::encode(confirm_mac(&ck, "pc-confirm")),
    });
    assert!(pc.recv().is_err(), "connection closed");
    assert_eq!(phone.paired_secret(), None);
}

#[test]
fn fake_phone_aborts_on_bad_pair_ok_and_refuses_outside_pairing_mode() {
    let phone = FakePhone::spawn(None, true);
    let (_, pk) = pc_keys();
    for _ in 0..3 {
        let (mut pc, keys) = pair_until_code(&phone, pk);
        let (_, ck) = keys.unwrap();
        assert!(phone.wait_asking_code(Duration::from_secs(2)));
        assert_eq!(phone.enter_code(&pair_code(&ck)), CodeEntry::Confirmed);
        assert!(matches!(pc.recv().unwrap(), Msg::PairConfirm { .. }));
        pc.send(Msg::PairOk {
            mac: hex::encode([0u8; 32]),
        });
        assert_eq!(pc.recv().unwrap(), Msg::PairAbort);
        assert_eq!(phone.paired_secret(), None);
    }
    // Three failed confirmations end pairing mode.
    assert!(!phone.in_pairing_mode());
    let mut pc = RawPc::connect(&phone);
    pc.send(Msg::PairStart {
        pc_id: "pc-1".into(),
        pc_name: "host".into(),
        pc_commit: hex::encode(commit(&pk)),
    });
    assert_eq!(pc.recv().unwrap(), Msg::PairRefused);
}

#[test]
fn fake_phone_aborts_on_low_order_pc_key() {
    let phone = FakePhone::spawn(None, true);
    let zero = [0u8; 32];
    let mut pc = RawPc::connect(&phone);
    pc.send(Msg::PairStart {
        pc_id: "pc-1".into(),
        pc_name: "host".into(),
        pc_commit: hex::encode(commit(&zero)),
    });
    assert!(matches!(pc.recv().unwrap(), Msg::PairPub { .. }));
    pc.send(Msg::PairReveal {
        pc_pub: hex::encode(zero),
    });
    assert_eq!(pc.recv().unwrap(), Msg::PairAbort);
}

#[test]
fn fake_phone_closes_unauthenticated_start() {
    let phone = FakePhone::spawn(Some(K), false);
    let mut pc = RawPc::connect(&phone);
    pc.send(start_msg());
    assert!(pc.recv().is_err(), "connection closed without a reply");
    assert!(!phone.streaming());
}

// --- Handshake deadline: an untrusted peer cannot hold connect_session ---

/// Run `serve` on a raw listener and time how long `connect_session` takes to fail.
fn handshake_against(serve: impl FnOnce(TcpStream) + Send + 'static) -> (io::Error, Duration) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        serve(s);
    });
    let (tx, _rx) = mpsc::channel();
    let t0 = Instant::now();
    let err = connect_session(addr, "pc-1", &K, tx)
        .err()
        .expect("must fail");
    (err, t0.elapsed())
}

#[test]
fn handshake_deadline_bounds_trickled_hello() {
    let (err, dt) = handshake_against(|mut s| {
        use std::io::Write;
        // A frame header promising 100 bytes, then one byte per second.
        let _ = s.write_all(&100u32.to_be_bytes());
        for _ in 0..20 {
            if s.write_all(b" ").is_err() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
    assert!(dt < Duration::from_millis(6500), "took {dt:?}");
}

#[test]
fn handshake_deadline_bounds_unknown_flood() {
    let (err, dt) = handshake_against(|mut s| {
        let _ = write_msg(
            &mut s,
            &Msg::Hello {
                v: 1,
                phone_id: "x".into(),
                name: "x".into(),
                paired: true,
                nonce: hex::encode([1u8; 32]),
            },
        );
        let _ = read_msg(&mut s); // the auth
        let frame = br#"{"t":"x"}"#;
        let mut buf = (frame.len() as u32).to_be_bytes().to_vec();
        buf.extend_from_slice(frame);
        for _ in 0..200 {
            if std::io::Write::write_all(&mut s, &buf).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
    assert!(dt < Duration::from_millis(6500), "took {dt:?}");
}

// --- Fake phone: pairing window, session replacement, orphan stop ---

#[test]
fn fake_phone_defaults_match_spec() {
    let cfg = FakePhoneConfig::default();
    assert_eq!(cfg.pairing_window, Duration::from_secs(120));
    assert_eq!(cfg.orphan_stop, Duration::from_secs(10));
}

#[test]
fn pairing_connection_outlives_unauth_limit() {
    let phone = FakePhone::spawn(None, true);
    let (_, pk) = pc_keys();
    let (mut pc, keys) = pair_until_code(&phone, pk);
    let (_, ck) = keys.unwrap();
    // A human reads the code on the PC and types it into the phone: longer
    // than the 5 s unauth limit.
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(phone.enter_code(&pair_code(&ck)), CodeEntry::Confirmed);
    assert!(matches!(pc.recv().unwrap(), Msg::PairConfirm { .. }));
}

#[test]
fn pairing_connection_bounded_by_pairing_window() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        pairing_mode: true,
        pairing_window: Duration::from_millis(800),
        ..Default::default()
    });
    let (_, pk) = pc_keys();
    let (mut pc, _) = pair_until_code(&phone, pk);
    let t0 = Instant::now();
    assert!(pc.recv().is_err(), "closed when the pairing window ends");
    assert!(t0.elapsed() < Duration::from_millis(1500));
    assert!(!phone.in_pairing_mode());
}

#[test]
fn new_auth_replaces_old_session() {
    let phone = FakePhone::spawn(Some(K), false);
    let (tx1, rx1) = mpsc::channel();
    let _h1 = connect_session(phone.addr(), "pc-1", &K, tx1).expect("first");
    let (tx2, rx2) = mpsc::channel();
    let h2 = connect_session(phone.addr(), "pc-1", &K, tx2).expect("second");
    assert!(matches!(
        next_non_pong(&rx1, Duration::from_secs(1)),
        SessionEvent::Authenticated
    ));
    assert!(matches!(
        next_non_pong(&rx1, Duration::from_secs(2)),
        SessionEvent::Closed(r) if r == "eof"
    ));
    assert!(matches!(
        next_non_pong(&rx2, Duration::from_secs(1)),
        SessionEvent::Authenticated
    ));
    h2.send(start_msg()).unwrap();
    assert!(matches!(
        next_non_pong(&rx2, Duration::from_secs(2)),
        SessionEvent::Started { .. }
    ));
}

type Session = (SessionHandle, Receiver<SessionEvent>);

/// An authenticated session that has started the camera; returns its SSRC.
fn streaming_session(phone: &FakePhone) -> (Session, u32) {
    let (tx, rx) = mpsc::channel();
    let h = connect_session(phone.addr(), "pc-1", &K, tx).expect("connect");
    h.send(start_msg()).unwrap();
    loop {
        if let SessionEvent::Started { ssrc, .. } = next_non_pong(&rx, Duration::from_secs(2)) {
            return ((h, rx), ssrc);
        }
    }
}

#[test]
fn orphaned_camera_stops() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        paired_secret: Some(K),
        orphan_stop: Duration::from_millis(300),
        ..Default::default()
    });
    let ((h, _rx), _) = streaming_session(&phone);
    assert!(phone.streaming());
    h.close();
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        phone.streaming(),
        "keeps streaming during the orphan window"
    );
    std::thread::sleep(Duration::from_millis(600));
    assert!(!phone.streaming(), "camera stopped after the orphan window");
}

#[test]
fn reauth_within_orphan_window_keeps_streaming() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        paired_secret: Some(K),
        orphan_stop: Duration::from_millis(800),
        ..Default::default()
    });
    let ((h, _rx), ssrc) = streaming_session(&phone);
    h.close();
    std::thread::sleep(Duration::from_millis(200));
    let (tx, rx) = mpsc::channel();
    let _h2 = connect_session(phone.addr(), "pc-1", &K, tx).expect("reconnect");
    assert!(matches!(
        next_non_pong(&rx, Duration::from_secs(1)),
        SessionEvent::Authenticated
    ));
    match next_non_pong(&rx, Duration::from_secs(1)) {
        SessionEvent::Started { ssrc: s, .. } => assert_eq!(s, ssrc, "same stream"),
        ev => panic!("expected Started, got {ev:?}"),
    }
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(phone.ssrc(), Some(ssrc), "still streaming past the window");
}
