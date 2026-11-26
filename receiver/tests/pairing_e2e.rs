//! PC side of the pairing exchange against the fake phone.
mod fake_phone;

use std::io::Write;
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use fake_phone::{FakePhone, FakePhoneConfig, Tamper};
use phonecam::control::client::{connect_session, SessionEvent};
use phonecam::control::pairing::{self, new_pc_id, pair_begin, PairingInProgress};
use phonecam::control::proto::Msg;

fn wait_code(phone: &FakePhone) -> Option<String> {
    let end = Instant::now() + Duration::from_secs(2);
    while phone.displayed_code().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    phone.displayed_code()
}

fn other_code(code: &str) -> String {
    let n: u32 = code.parse().unwrap();
    format!("{:06}", (n + 1) % 1_000_000)
}

fn begin(phone: &FakePhone) -> PairingInProgress {
    pair_begin(phone.addr(), &new_pc_id(), "test-pc").expect("pair_begin")
}

#[test]
fn pair_with_fake_phone() {
    let phone = FakePhone::spawn(None, true);
    let pc_id = new_pc_id();
    let pip = pair_begin(phone.addr(), &pc_id, "test-pc").expect("pair_begin");
    assert_eq!(pip.phone_id(), "0123456789abcdef0123456789abcdef");
    assert_eq!(pip.phone_name(), "FakePhone");
    let code = pip.code().to_string();
    assert_eq!(code.len(), 6);
    assert_eq!(wait_code(&phone).as_deref(), Some(code.as_str()));

    let p = pip.confirm(&code).expect("confirm");
    assert_eq!(p.pc_id, pc_id);
    assert_eq!(p.phone_id, "0123456789abcdef0123456789abcdef");
    assert_eq!(p.phone_name, "FakePhone");
    let secret = p.secret().expect("secret decodes");
    assert_eq!(phone.paired_secret(), Some(secret));
    assert_eq!(phone.paired_pc_id(), Some(pc_id.clone()));
    assert!(phone
        .received()
        .iter()
        .any(|m| matches!(m, Msg::PairStart { pc_name, .. } if pc_name == "test-pc")));

    let (tx, rx) = mpsc::channel();
    let _h = connect_session(phone.addr(), &p.pc_id, &secret, tx).expect("auth with new secret");
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        SessionEvent::Authenticated
    );
}

#[test]
fn pair_accepts_code_with_surrounding_whitespace() {
    let phone = FakePhone::spawn(None, true);
    let pip = begin(&phone);
    let typed = format!(" {}\n", pip.code());
    assert!(pip.confirm(&typed).is_ok());
}

#[test]
fn pair_wrong_code_aborts() {
    let phone = FakePhone::spawn(None, true);
    let pip = begin(&phone);
    let wrong = other_code(pip.code());
    let err = pip.confirm(&wrong).unwrap_err();
    assert!(format!("{err:#}").contains("code mismatch"), "{err:#}");
    assert!(phone.wait_received(Duration::from_secs(2), |m| *m == Msg::PairAbort));
    // The code is compared locally: nothing that could confirm went out.
    assert!(!phone
        .received()
        .iter()
        .any(|m| matches!(m, Msg::PairConfirm { .. })));
    assert_eq!(phone.paired_secret(), None);
}

#[test]
fn pair_refused_outside_pairing_mode() {
    let phone = FakePhone::spawn(None, false);
    let err = pair_begin(phone.addr(), &new_pc_id(), "test-pc")
        .err()
        .expect("must be refused");
    assert!(
        format!("{err:#}").contains("not in pairing mode"),
        "{err:#}"
    );
}

#[test]
fn reveal_must_match_commit() {
    // The PC reveals a key other than the one it committed to: the phone
    // must abort and never show a code, and the PC must not save anything.
    let phone = FakePhone::spawn(None, true);
    let pip = pairing::testing::pair_begin_tampered_reveal(phone.addr(), &new_pc_id(), "test-pc")
        .expect("pre-code phase completes on the PC side");
    assert!(phone.wait_received(Duration::from_secs(2), |m| matches!(
        m,
        Msg::PairReveal { .. }
    )));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(phone.displayed_code(), None);
    let code = pip.code().to_string();
    let err = pip.confirm(&code).unwrap_err();
    assert!(format!("{err:#}").contains("aborted"), "{err:#}");
    assert_eq!(phone.paired_secret(), None);
}

#[test]
fn low_order_phone_key_aborts() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        pairing_mode: true,
        tamper: Tamper::LowOrderPhonePub,
        ..Default::default()
    });
    let err = pair_begin(phone.addr(), &new_pc_id(), "test-pc")
        .err()
        .expect("all-zero shared secret must be rejected");
    assert!(format!("{err:#}").contains("contributory"), "{err:#}");
    assert!(phone.wait_received(Duration::from_secs(2), |m| *m == Msg::PairAbort));
    assert!(!phone
        .received()
        .iter()
        .any(|m| matches!(m, Msg::PairReveal { .. })));
}

#[test]
fn bad_pair_ok_mac_is_rejected() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        pairing_mode: true,
        tamper: Tamper::BadPairOkMac,
        ..Default::default()
    });
    let pip = begin(&phone);
    let code = pip.code().to_string();
    let err = pip.confirm(&code).unwrap_err();
    assert!(format!("{err:#}").contains("pair_ok"), "{err:#}");
}

#[test]
fn waiting_for_the_human_has_no_silence_timeout() {
    let phone = FakePhone::spawn(None, true);
    let pip = begin(&phone);
    std::thread::sleep(Duration::from_secs(6));
    let code = pip.code().to_string();
    pip.confirm(&code).expect("pairing survives a slow human");
}

#[test]
fn pairing_window_end_is_reported() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        pairing_mode: true,
        pairing_window: Duration::from_millis(500),
        ..Default::default()
    });
    let pip = begin(&phone);
    std::thread::sleep(Duration::from_millis(900));
    let code = pip.code().to_string();
    assert!(pip.confirm(&code).is_err());
    assert_eq!(phone.paired_secret(), None);
}

#[test]
fn pre_code_phase_has_a_deadline() {
    // A peer that sends a frame header and then trickles a byte a second.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let _ = s.write_all(&[0, 0, 0, 200]);
        for _ in 0..20 {
            std::thread::sleep(Duration::from_secs(1));
            if s.write_all(b" ").is_err() {
                return;
            }
        }
    });
    let t0 = Instant::now();
    assert!(pair_begin(addr, &new_pc_id(), "test-pc").is_err());
    let took = t0.elapsed();
    assert!(took < Duration::from_millis(6500), "took {took:?}");
}

#[test]
fn dropping_an_unfinished_pairing_aborts() {
    let phone = FakePhone::spawn(None, true);
    drop(begin(&phone));
    assert!(phone.wait_received(Duration::from_secs(2), |m| *m == Msg::PairAbort));
}
