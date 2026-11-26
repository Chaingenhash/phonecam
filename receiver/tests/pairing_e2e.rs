//! PC side of the pairing exchange against the fake phone.
//!
//! The PC shows the code; the user types it on the phone; the phone compares
//! and sends `pair_confirm`; the PC verifies it, saves, and answers `pair_ok`.
mod fake_phone;

use std::io::Write;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use fake_phone::{CodeEntry, FakePhone, FakePhoneConfig, Tamper};
use phonecam::control::client::{connect_session, SessionEvent};
use phonecam::control::pairing::{self, new_pc_id, pair_begin, Pairing, PairingInProgress};
use phonecam::control::proto::Msg;

const ASK: Duration = Duration::from_secs(2);

fn other_code(code: &str) -> String {
    let n: u32 = code.parse().unwrap();
    format!("{:06}", (n + 1) % 1_000_000)
}

fn begin(phone: &FakePhone) -> PairingInProgress {
    pair_begin(phone.addr(), &new_pc_id(), "test-pc").expect("pair_begin")
}

/// `wait_confirm` that never cancels and saves nothing.
fn wait(pip: PairingInProgress) -> anyhow::Result<Pairing> {
    pip.wait_confirm(|| true, |_| Ok(()))
}

/// Run `wait` on the PC while `user` acts on the phone (on its own thread).
fn with_user<T: Send>(
    phone: &FakePhone,
    pip: PairingInProgress,
    user: impl FnOnce(&FakePhone) -> T + Send,
) -> (anyhow::Result<Pairing>, T) {
    std::thread::scope(|sc| {
        let u = sc.spawn(|| user(phone));
        let r = wait(pip);
        (r, u.join().unwrap())
    })
}

fn wait_paired(phone: &FakePhone) {
    let end = Instant::now() + ASK;
    while phone.paired_secret().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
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
    assert!(code.chars().all(|c| c.is_ascii_digit()));

    let (r, entry) = with_user(&phone, pip, |ph| {
        // The phone asks for the code of the PC that is pairing.
        assert!(ph.wait_asking_code(ASK));
        assert_eq!(ph.asking_code().as_deref(), Some("test-pc"));
        ph.enter_code(&code)
    });
    assert_eq!(entry, CodeEntry::Confirmed);
    let p = r.expect("pairing");
    assert_eq!(p.pc_id, pc_id);
    assert_eq!(p.phone_id, "0123456789abcdef0123456789abcdef");
    assert_eq!(p.phone_name, "FakePhone");
    let secret = p.secret().expect("secret decodes");
    wait_paired(&phone);
    assert_eq!(phone.paired_secret(), Some(secret));
    assert_eq!(phone.paired_pc_id(), Some(pc_id.clone()));
    assert!(!phone.in_pairing_mode());
    // The PC never sends a pair_confirm of its own: the phone confirms.
    assert!(!phone
        .received()
        .iter()
        .any(|m| matches!(m, Msg::PairConfirm { .. })));

    let (tx, rx) = mpsc::channel();
    let _h = connect_session(phone.addr(), &p.pc_id, &secret, tx).expect("auth with new secret");
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        SessionEvent::Authenticated
    );
}

#[test]
fn wrong_code_on_the_phone_can_be_retyped() {
    let phone = FakePhone::spawn(None, true);
    let pip = begin(&phone);
    let code = pip.code().to_string();
    let (r, entries) = with_user(&phone, pip, |ph| {
        assert!(ph.wait_asking_code(ASK));
        let first = ph.enter_code(&other_code(&code));
        // Nothing went to the PC for a wrong code; the phone still asks.
        std::thread::sleep(Duration::from_millis(100));
        let asking = ph.asking_code().is_some();
        let second = ph.enter_code(&format!(" {code}\n"));
        (first, asking, second)
    });
    assert_eq!(entries, (CodeEntry::Wrong, true, CodeEntry::Confirmed));
    let p = r.expect("pairing after a retype");
    wait_paired(&phone);
    assert_eq!(phone.paired_secret(), Some(p.secret().unwrap()));
}

#[test]
fn three_wrong_codes_end_the_pairing() {
    let phone = FakePhone::spawn(None, true);
    let pip = begin(&phone);
    let wrong = other_code(pip.code());
    let (r, entries) = with_user(&phone, pip, |ph| {
        assert!(ph.wait_asking_code(ASK));
        [(); 3].map(|()| ph.enter_code(&wrong))
    });
    assert_eq!(
        entries,
        [CodeEntry::Wrong, CodeEntry::Wrong, CodeEntry::Aborted]
    );
    let err = r.unwrap_err();
    assert!(format!("{err:#}").contains("aborted"), "{err:#}");
    assert!(!phone.in_pairing_mode());
    assert_eq!(phone.paired_secret(), None);
    // Pairing mode is over: a new attempt is refused.
    let err = pair_begin(phone.addr(), &new_pc_id(), "test-pc")
        .err()
        .expect("refused after three failures");
    assert!(
        format!("{err:#}").contains("not in pairing mode"),
        "{err:#}"
    );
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
fn only_one_pairing_connection_at_a_time() {
    let phone = FakePhone::spawn(None, true);
    let first = begin(&phone);
    let err = pair_begin(phone.addr(), &new_pc_id(), "other-pc")
        .err()
        .expect("second pairing connection refused");
    assert!(
        format!("{err:#}").contains("not in pairing mode"),
        "{err:#}"
    );
    // The first one is unaffected.
    let code = first.code().to_string();
    let (r, _) = with_user(&phone, first, |ph| {
        assert!(ph.wait_asking_code(ASK));
        ph.enter_code(&code)
    });
    r.expect("first pairing completes");
}

#[test]
fn reveal_must_match_commit() {
    // The PC reveals a key other than the one it committed to: the phone
    // must abort and never ask for a code, and the PC must not save anything.
    let phone = FakePhone::spawn(None, true);
    let pip = pairing::testing::pair_begin_tampered_reveal(phone.addr(), &new_pc_id(), "test-pc")
        .expect("pre-code phase completes on the PC side");
    assert!(phone.wait_received(ASK, |m| matches!(m, Msg::PairReveal { .. })));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(phone.asking_code(), None);
    let saved = AtomicBool::new(false);
    let err = pip
        .wait_confirm(
            || true,
            |_| {
                saved.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .unwrap_err();
    assert!(format!("{err:#}").contains("aborted"), "{err:#}");
    assert!(!saved.load(Ordering::SeqCst));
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
    assert!(phone.wait_received(ASK, |m| *m == Msg::PairAbort));
    assert!(!phone
        .received()
        .iter()
        .any(|m| matches!(m, Msg::PairReveal { .. })));
}

#[test]
fn bad_pair_confirm_mac_is_rejected_and_nothing_saved() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        pairing_mode: true,
        tamper: Tamper::BadPairConfirmMac,
        ..Default::default()
    });
    let pip = begin(&phone);
    let code = pip.code().to_string();
    let saved = AtomicBool::new(false);
    let err = std::thread::scope(|sc| {
        sc.spawn(|| {
            assert!(phone.wait_asking_code(ASK));
            phone.enter_code(&code)
        });
        pip.wait_confirm(
            || true,
            |_| {
                saved.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .unwrap_err()
    });
    assert!(format!("{err:#}").contains("pair_confirm"), "{err:#}");
    assert!(!saved.load(Ordering::SeqCst), "nothing saved on the PC");
    assert!(phone.wait_received(ASK, |m| *m == Msg::PairAbort));
    assert!(!phone
        .received()
        .iter()
        .any(|m| matches!(m, Msg::PairOk { .. })));
    assert_eq!(phone.paired_secret(), None);
}

#[test]
fn bad_pair_ok_mac_is_rejected_by_the_phone() {
    let phone = FakePhone::spawn(None, true);
    let mut pip = begin(&phone);
    pairing::testing::tamper_pair_ok(&mut pip);
    let code = pip.code().to_string();
    let (_, entry) = with_user(&phone, pip, |ph| {
        assert!(ph.wait_asking_code(ASK));
        ph.enter_code(&code)
    });
    assert_eq!(entry, CodeEntry::Confirmed);
    assert!(phone.wait_received(ASK, |m| matches!(m, Msg::PairOk { .. })));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(phone.paired_secret(), None, "phone saved nothing");
}

#[test]
fn pc_saves_before_sending_pair_ok() {
    let phone = FakePhone::spawn(None, true);
    let pip = begin(&phone);
    let code = pip.code().to_string();
    let p = std::thread::scope(|sc| {
        sc.spawn(|| {
            assert!(phone.wait_asking_code(ASK));
            phone.enter_code(&code)
        });
        pip.wait_confirm(
            || true,
            |p| {
                // Called once the phone's MAC verified, before pair_ok goes out.
                assert!(p.secret().is_ok());
                assert!(!phone
                    .received()
                    .iter()
                    .any(|m| matches!(m, Msg::PairOk { .. })));
                Ok(())
            },
        )
    })
    .expect("pairing");
    wait_paired(&phone);
    assert_eq!(phone.paired_secret(), Some(p.secret().unwrap()));
}

#[test]
fn failed_save_aborts_instead_of_pair_ok() {
    let phone = FakePhone::spawn(None, true);
    let pip = begin(&phone);
    let code = pip.code().to_string();
    let err = std::thread::scope(|sc| {
        sc.spawn(|| {
            assert!(phone.wait_asking_code(ASK));
            phone.enter_code(&code)
        });
        pip.wait_confirm(|| true, |_| anyhow::bail!("disk full"))
            .unwrap_err()
    });
    assert!(format!("{err:#}").contains("disk full"), "{err:#}");
    assert!(phone.wait_received(ASK, |m| *m == Msg::PairAbort));
    assert!(!phone
        .received()
        .iter()
        .any(|m| matches!(m, Msg::PairOk { .. })));
    assert_eq!(phone.paired_secret(), None);
}

#[test]
fn waiting_for_the_human_has_no_silence_timeout() {
    let phone = FakePhone::spawn(None, true);
    let pip = begin(&phone);
    let code = pip.code().to_string();
    let (r, _) = with_user(&phone, pip, |ph| {
        std::thread::sleep(Duration::from_secs(6));
        ph.enter_code(&code)
    });
    r.expect("pairing survives a slow human");
}

#[test]
fn pairing_window_end_is_reported() {
    let phone = FakePhone::spawn_with(FakePhoneConfig {
        pairing_mode: true,
        pairing_window: Duration::from_millis(500),
        ..Default::default()
    });
    let pip = begin(&phone);
    let t0 = Instant::now();
    assert!(wait(pip).is_err());
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert_eq!(phone.paired_secret(), None);
}

#[test]
fn cancelling_the_wait_aborts() {
    let phone = FakePhone::spawn(None, true);
    let pip = begin(&phone);
    let t0 = Instant::now();
    let err = pip
        .wait_confirm(|| t0.elapsed() < Duration::from_millis(300), |_| Ok(()))
        .unwrap_err();
    assert!(format!("{err:#}").contains("cancelled"), "{err:#}");
    assert!(phone.wait_received(ASK, |m| *m == Msg::PairAbort));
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
    assert!(phone.wait_received(ASK, |m| *m == Msg::PairAbort));
}
