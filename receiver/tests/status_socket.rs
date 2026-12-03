//! The status socket, the CLI's client side, and pairing driven through the
//! daemon.
mod fake_phone;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use fake_phone::{CodeEntry, FakePhone};
use phonecam::cli;
use phonecam::config::LevelSettings;
use phonecam::control::pairing::load_pairing;
use phonecam::daemon::{self, DaemonConfig, DaemonHandle, DaemonInput, Exit};
use phonecam::desktop::{Applied, Quality, Settings, SettingsChange};
use phonecam::sink::FrameSink;
use phonecam::status::{
    self, socket_path_for, LevelStatus, StatusClient, StatusReply, StatusRequest, StatusSnapshot,
    NOT_RUNNING,
};

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("phonecam-sock-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn snapshot() -> StatusSnapshot {
    StatusSnapshot {
        phone: Some("Redmi Note 11".into()),
        phone_ip: Some("192.168.1.83".into()),
        paired: true,
        connection: "connected".into(),
        rtt_ms: Some(4.2),
        consumer_active: true,
        streaming: true,
        resolution: "1280x720@30".into(),
        latency_ms: Some((78.4, 104.0, 131.0)),
        loss_pct: 0.0,
        frames_dropped: 0,
        phone_fps: Some(30.0),
        phone_kbps: Some(4012),
        phone_dropped_aus: Some(0),
        battery_c: Some(31.0),
        usage_watch_lost: false,
        camera_blocked: false,
        level: None,
        indicator: Some(phonecam::desktop::Indicator::Live),
    }
}

#[test]
fn status_shows_level_line() {
    let line = |level| {
        let s = StatusSnapshot {
            level,
            ..snapshot()
        };
        cli::format_status(&s)
    };
    let on = line(Some(LevelStatus {
        state: "on".into(),
        roll_deg: 12.4,
        zoom: 1.18,
    }));
    assert!(
        on.contains("\nlevel:    on (roll 12°, zoom 1.18x)\n"),
        "{on}"
    );
    let off = line(Some(LevelStatus {
        state: "off".into(),
        roll_deg: 0.0,
        zoom: 1.0,
    }));
    assert!(off.contains("\nlevel:    off\n"), "{off}");
    let none = line(Some(LevelStatus {
        state: "no_orientation".into(),
        roll_deg: 0.0,
        zoom: 1.0,
    }));
    assert!(
        none.contains("\nlevel:    no orientation from phone\n"),
        "{none}"
    );
    // Old daemon without the field: no line at all.
    assert!(!line(None).contains("level:"));
}

#[test]
fn status_shows_camera_blocked_hint() {
    assert!(!cli::format_status(&snapshot()).contains("blocked"));
    let s = StatusSnapshot {
        camera_blocked: true,
        ..snapshot()
    };
    let text = cli::format_status(&s);
    assert!(text.contains("open phonecam on the phone once"), "{text}");
}

#[test]
fn status_roundtrip_over_socket() {
    let path = tmpdir("roundtrip").join("phonecam.sock");
    let srv = status::serve(&path, |req, _conn| match req {
        StatusRequest::Status => StatusReply::Status(snapshot()),
        _ => StatusReply::Ok,
    })
    .unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let mut c = StatusClient::connect(&path).unwrap();
    assert_eq!(
        c.request(&StatusRequest::Status).unwrap(),
        StatusReply::Status(snapshot())
    );
    // Several requests on one connection.
    assert_eq!(c.request(&StatusRequest::Start).unwrap(), StatusReply::Ok);
    assert_eq!(
        c.request(&StatusRequest::Status).unwrap(),
        StatusReply::Status(snapshot())
    );

    // A garbage line gets an error reply, and the connection stays usable.
    let mut raw = UnixStream::connect(&path).unwrap();
    raw.write_all(b"not json\n{\"cmd\":\"start\"}\n").unwrap();
    let mut lines = BufReader::new(raw).lines();
    let first: StatusReply = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert!(matches!(first, StatusReply::Error { .. }), "{first:?}");
    let second: StatusReply = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(second, StatusReply::Ok);

    drop(srv);
    assert!(!path.exists(), "socket file left behind");
}

#[test]
fn stale_socket_is_replaced_but_a_live_one_is_not() {
    let dir = tmpdir("stale");
    let path = dir.join("phonecam.sock");
    // A socket file nobody listens on (a crashed daemon's).
    drop(UnixListener::bind(&path).unwrap());
    assert!(path.exists());
    let srv = status::serve(&path, |_, _| StatusReply::Ok).unwrap();
    let mut c = StatusClient::connect(&path).unwrap();
    assert_eq!(c.request(&StatusRequest::Start).unwrap(), StatusReply::Ok);

    // A second daemon must not steal a live socket.
    let err = status::serve(&path, |_, _| StatusReply::Ok)
        .err()
        .expect("second serve on a live socket");
    assert!(format!("{err:#}").contains("already running"), "{err:#}");
    let mut c = StatusClient::connect(&path).unwrap();
    assert_eq!(c.request(&StatusRequest::Start).unwrap(), StatusReply::Ok);
    drop(srv);
}

#[test]
fn interim_reply_then_peer_closed_when_the_client_leaves() {
    let path = tmpdir("closed").join("phonecam.sock");
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _srv = status::serve(&path, move |_, conn| {
        conn.send(&StatusReply::ShowCode {
            code: "012345".into(),
        })
        .unwrap();
        let open_at_first = !conn.peer_closed();
        let end = Instant::now() + Duration::from_secs(3);
        while !conn.peer_closed() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        tx.lock()
            .unwrap()
            .send((open_at_first, conn.peer_closed()))
            .unwrap();
        StatusReply::Error { msg: "gone".into() }
    })
    .unwrap();
    let mut c = StatusClient::connect(&path).unwrap();
    assert_eq!(
        c.request(&StatusRequest::Pair { phone_id: None }).unwrap(),
        StatusReply::ShowCode {
            code: "012345".into()
        }
    );
    std::thread::sleep(Duration::from_millis(100));
    drop(c);
    let (open_at_first, closed) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        open_at_first,
        "client still connected after the interim reply"
    );
    assert!(closed, "peer_closed never reported the client leaving");
}

#[test]
fn cli_pair_prints_the_code_and_waits_for_the_phone() {
    let path = tmpdir("clipair").join("phonecam.sock");
    let _srv = status::serve(&path, |req, conn| match req {
        StatusRequest::Pair { phone_id: None } => {
            conn.send(&StatusReply::ShowCode {
                code: "042\x1b137".into(),
            })
            .unwrap();
            std::thread::sleep(Duration::from_millis(300));
            StatusReply::Paired {
                phone_name: "Pixel\x1b".into(),
            }
        }
        _ => StatusReply::Error { msg: "x".into() },
    })
    .unwrap();
    let mut c = StatusClient::connect(&path).unwrap();
    let mut out = Vec::new();
    cli::pair(&mut c, None, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("Enter this code on the phone: 042137"),
        "{out}"
    );
    assert!(out.contains("Paired with Pixel."), "{out}");
    assert!(!out.contains('\x1b'), "{out:?}");
}

#[test]
fn cli_pair_reports_the_final_error() {
    let path = tmpdir("clipairerr").join("phonecam.sock");
    let _srv = status::serve(&path, |_, conn| {
        conn.send(&StatusReply::ShowCode {
            code: "000001".into(),
        })
        .unwrap();
        StatusReply::Error {
            msg: "phone aborted pairing".into(),
        }
    })
    .unwrap();
    let mut c = StatusClient::connect(&path).unwrap();
    let mut out = Vec::new();
    let err = cli::pair(&mut c, None, &mut out).unwrap_err();
    assert!(format!("{err:#}").contains("phone aborted"), "{err:#}");
}

fn my_uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

#[test]
fn socket_path_rules() {
    let uid = my_uid();
    let base = tmpdir("rundir");
    // XDG_RUNTIME_DIR set: used as is.
    assert_eq!(
        socket_path_for(Some("/run/user/1000".as_ref()), uid, &base).unwrap(),
        Path::new("/run/user/1000/phonecam.sock")
    );
    // Unset (or empty), no <base>/<uid>: a clear error, never /tmp.
    for xdg in [None, Some("".as_ref())] {
        let e = socket_path_for(xdg, uid, &base).unwrap_err();
        assert!(
            format!("{e:#}").contains("no user runtime directory"),
            "{e:#}"
        );
    }
    // Unset, <base>/<uid> ours and 0700: used.
    let dir = base.join(uid.to_string());
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        socket_path_for(None, uid, &base).unwrap(),
        dir.join("phonecam.sock")
    );
    // Too open: refused.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(socket_path_for(None, uid, &base).is_err());
    // Not ours (another uid's directory name): refused.
    let other = base.join((uid + 1).to_string());
    std::fs::create_dir(&other).unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(socket_path_for(None, uid + 1, &base).is_err());
}

#[test]
fn peer_uid_is_checked() {
    assert!(status::check_peer_uid(1000, 1000).is_ok());
    let e = status::check_peer_uid(0, 1000).unwrap_err();
    assert!(format!("{e:#}").contains("uid 0"), "{e:#}");
    // Our own daemon passes the real SO_PEERCRED check.
    let path = tmpdir("peercred").join("phonecam.sock");
    let _srv = status::serve(&path, |_, _| StatusReply::Ok).unwrap();
    let mut c = StatusClient::connect(&path).unwrap();
    assert_eq!(c.request(&StatusRequest::Start).unwrap(), StatusReply::Ok);
    let s = UnixStream::connect(&path).unwrap();
    assert_eq!(status::peer_uid(&s).unwrap(), my_uid());
}

#[test]
fn a_non_socket_at_the_path_is_not_removed() {
    let path = tmpdir("notsock").join("phonecam.sock");
    std::fs::write(&path, "precious").unwrap();
    let e = status::serve(&path, |_, _| StatusReply::Ok)
        .err()
        .expect("must refuse");
    assert!(format!("{e:#}").contains("not a socket"), "{e:#}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "precious");
}

#[test]
fn cli_formats_status() {
    let text = cli::format_status(&snapshot());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "{text}");
    assert!(
        lines[0].starts_with("phone:    Redmi Note 11 (192.168.1.83)"),
        "{text}"
    );
    assert!(lines[0].contains("paired, connected, rtt 4 ms"), "{text}");
    assert!(lines[1].starts_with("consumer: active"), "{text}");
    assert!(lines[1].contains("streaming 1280x720@30"), "{text}");
    assert!(
        text.contains("latency:  p50 78 ms  p95 104 ms  max 131 ms"),
        "{text}"
    );
    assert!(
        lines[3].starts_with("network:  loss 0.0%  frames dropped 0  phone send-queue drops 0"),
        "{text}"
    );
    assert!(
        lines[4].starts_with("phone:    30.0 fps  4012 kbps  battery 31 °C"),
        "{text}"
    );

    // Unpaired, idle, no measurements.
    let idle = StatusSnapshot {
        connection: "unpaired".into(),
        resolution: "1280x720@30".into(),
        ..Default::default()
    };
    let text = cli::format_status(&idle);
    assert_eq!(text.lines().count(), 5, "{text}");
    assert!(text.contains("not paired"), "{text}");
    assert!(text.contains("phonecam pair"), "{text}");
}

#[test]
fn cli_sanitizes_the_phone_name() {
    let s = StatusSnapshot {
        phone: Some(format!("Evil\x1b[2J\nPhone{}", "x".repeat(100))),
        paired: true,
        connection: "connected".into(),
        ..Default::default()
    };
    let text = cli::format_status(&s);
    assert_eq!(text.lines().count(), 5, "{text}");
    assert!(!text.contains('\x1b'), "{text:?}");
    let first = text.lines().next().unwrap();
    assert!(first.contains("Evil[2JPhone"), "{first}");
    assert_eq!(cli::sanitize("a\u{7}b\tc"), "abc");
    assert_eq!(cli::sanitize(&"é".repeat(100)).chars().count(), 64);
}

#[test]
fn cli_daemon_not_running_message() {
    let path = tmpdir("notrunning").join("phonecam.sock");
    let err = StatusClient::connect(&path).err().expect("no daemon");
    assert_eq!(format!("{err:#}"), NOT_RUNNING);
    assert_eq!(
        NOT_RUNNING,
        "phonecam daemon is not running (systemctl --user start phonecam)"
    );
    // A stale socket file (nobody listening) is "not running" too.
    drop(UnixListener::bind(&path).unwrap());
    let err = StatusClient::connect(&path).err().expect("no daemon");
    assert_eq!(format!("{err:#}"), NOT_RUNNING);
}

#[test]
fn cli_pair_lists_phones_and_asks_for_one() {
    let path = tmpdir("phones").join("phonecam.sock");
    let _srv = status::serve(&path, |req, _| match req {
        StatusRequest::Pair { phone_id: None } => StatusReply::Phones {
            phones: vec![
                ("a".repeat(32), "Pixel\x1b".into(), "10.0.0.2".into()),
                ("b".repeat(32), "Redmi".into(), "10.0.0.3".into()),
            ],
        },
        _ => StatusReply::Error { msg: "x".into() },
    })
    .unwrap();
    let mut c = StatusClient::connect(&path).unwrap();
    let mut out = Vec::new();
    let err = cli::pair(&mut c, None, &mut out).unwrap_err();
    let out = String::from_utf8(out).unwrap();
    assert!(format!("{err:#}").contains("--phone"), "{err:#}");
    assert!(
        out.contains(&"a".repeat(32)) && out.contains("Redmi"),
        "{out}"
    );
    assert!(out.contains("10.0.0.3"), "{out}");
    assert!(!out.contains('\x1b'), "{out:?}");
}

// --- pairing through a running daemon ---

struct NullSink;

impl FrameSink for NullSink {
    fn write_frame(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
}

fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn daemon_cfg(phone: &FakePhone, pairing_path: PathBuf) -> DaemonConfig {
    DaemonConfig {
        width: 320,
        height: 240,
        fps: 30,
        bitrate: 4_000_000,
        udp_port: free_udp_port(),
        grace: Duration::from_secs(1),
        phone_override: Some(phone.addr()),
        pairing_path,
        bind: "127.0.0.1".parse().unwrap(),
        log_usage: false,
        camera: None,
        level: LevelSettings {
            enabled: false,
            ..LevelSettings::default()
        },
        settings_file: None,
        pinned: Vec::new(),
    }
}

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

/// `pair` over the socket; returns the code the daemon shows.
fn start_pair(c: &mut StatusClient) -> String {
    match c.request(&StatusRequest::Pair { phone_id: None }).unwrap() {
        StatusReply::ShowCode { code } => code,
        other => panic!("expected show_code, got {other:?}"),
    }
}

fn other_code(code: &str) -> String {
    format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000)
}

fn status_of(c: &mut StatusClient) -> StatusSnapshot {
    match c.request(&StatusRequest::Status).unwrap() {
        StatusReply::Status(s) => s,
        other => panic!("{other:?}"),
    }
}

#[test]
fn pair_flow_over_socket() {
    let phone = FakePhone::spawn(None, true);
    let dir = tmpdir("pairflow");
    let pairing_path = dir.join("cfg").join("pairing.json");
    let sock = dir.join("phonecam.sock");
    let d = daemon::spawn(daemon_cfg(&phone, pairing_path.clone()), None, NullSink).unwrap();
    let _srv = daemon::serve_status(&sock, d.sender()).unwrap();

    let mut c = StatusClient::connect(&sock).unwrap();
    assert_eq!(status_of(&mut c).connection, "unpaired");
    let code = start_pair(&mut c);
    assert_eq!(code.len(), 6);
    // Only one pairing at a time.
    let mut other = StatusClient::connect(&sock).unwrap();
    assert!(matches!(
        other
            .request(&StatusRequest::Pair { phone_id: None })
            .unwrap(),
        StatusReply::Error { .. }
    ));
    // The user types the code shown on the PC into the phone.
    assert!(phone.wait_asking_code(Duration::from_secs(3)));
    assert_eq!(phone.enter_code(&code), CodeEntry::Confirmed);
    assert_eq!(
        c.read_reply(Duration::from_secs(10)).unwrap(),
        StatusReply::Paired {
            phone_name: "FakePhone".into()
        }
    );
    let saved = load_pairing(&pairing_path).unwrap().expect("pairing.json");
    assert_eq!(saved.phone_name, "FakePhone");
    assert!(wait_until(Duration::from_secs(2), || phone.paired_secret()
        == Some(saved.secret().unwrap())));
    let mode = std::fs::metadata(&pairing_path)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    // No restart: the daemon authenticates with the new secret.
    assert!(wait_until(Duration::from_secs(5), || status_of(&mut c)
        .connection
        == "connected"));
    let st = status_of(&mut c);
    assert!(st.paired);
    assert_eq!(st.phone.as_deref(), Some("FakePhone"));

    // Forget: session dropped, file deleted, unpaired.
    assert_eq!(c.request(&StatusRequest::Forget).unwrap(), StatusReply::Ok);
    assert!(!pairing_path.exists());
    assert_eq!(status_of(&mut c).connection, "unpaired");
    d.shutdown();
}

#[test]
fn three_wrong_codes_on_the_phone_over_socket() {
    let phone = FakePhone::spawn(None, true);
    let dir = tmpdir("paircode");
    let pairing_path = dir.join("pairing.json");
    let sock = dir.join("phonecam.sock");
    let d = daemon::spawn(daemon_cfg(&phone, pairing_path.clone()), None, NullSink).unwrap();
    let _srv = daemon::serve_status(&sock, d.sender()).unwrap();
    let mut c = StatusClient::connect(&sock).unwrap();

    let code = start_pair(&mut c);
    assert!(phone.wait_asking_code(Duration::from_secs(3)));
    let wrong = other_code(&code);
    assert_eq!(phone.enter_code(&wrong), CodeEntry::Wrong);
    assert_eq!(phone.enter_code(&wrong), CodeEntry::Wrong);
    assert_eq!(phone.enter_code(&wrong), CodeEntry::Aborted);
    match c.read_reply(Duration::from_secs(10)).unwrap() {
        StatusReply::Error { msg } => assert!(msg.contains("aborted"), "{msg}"),
        other => panic!("{other:?}"),
    }
    assert!(!pairing_path.exists());
    assert_eq!(phone.paired_secret(), None);
    assert_eq!(status_of(&mut c).connection, "unpaired");
    // The pairing slot is free again (the phone itself now refuses).
    match c.request(&StatusRequest::Pair { phone_id: None }).unwrap() {
        StatusReply::Error { msg } => assert!(msg.contains("not in pairing mode"), "{msg}"),
        other => panic!("{other:?}"),
    }
    d.shutdown();
}

#[test]
fn forget_cancels_a_pairing_in_progress() {
    let phone = FakePhone::spawn(None, true);
    let dir = tmpdir("forgetpair");
    let pairing_path = dir.join("pairing.json");
    let sock = dir.join("phonecam.sock");
    let d = daemon::spawn(daemon_cfg(&phone, pairing_path.clone()), None, NullSink).unwrap();
    let _srv = daemon::serve_status(&sock, d.sender()).unwrap();
    let mut c = StatusClient::connect(&sock).unwrap();
    start_pair(&mut c);
    assert!(phone.wait_asking_code(Duration::from_secs(3)));
    let mut other = StatusClient::connect(&sock).unwrap();
    assert_eq!(
        other.request(&StatusRequest::Forget).unwrap(),
        StatusReply::Ok
    );
    assert!(phone.wait_received(Duration::from_secs(3), |m| {
        *m == phonecam::control::proto::Msg::PairAbort
    }));
    assert!(matches!(
        c.read_reply(Duration::from_secs(5)).unwrap(),
        StatusReply::Error { .. }
    ));
    assert!(!pairing_path.exists());
    assert_eq!(phone.paired_secret(), None);
    assert_eq!(status_of(&mut c).connection, "unpaired");
    d.shutdown();
}

#[test]
fn client_leaving_mid_pairing_aborts_it() {
    let phone = FakePhone::spawn(None, true);
    let dir = tmpdir("pairleave");
    let sock = dir.join("phonecam.sock");
    let d = daemon::spawn(daemon_cfg(&phone, dir.join("pairing.json")), None, NullSink).unwrap();
    let _srv = daemon::serve_status(&sock, d.sender()).unwrap();
    let mut c = StatusClient::connect(&sock).unwrap();
    start_pair(&mut c);
    assert!(phone.wait_asking_code(Duration::from_secs(3)));
    drop(c); // Ctrl-C while the code is shown.
    assert!(phone.wait_received(Duration::from_secs(3), |m| {
        *m == phonecam::control::proto::Msg::PairAbort
    }));
    assert_eq!(phone.asking_code(), None);
    // And a new pairing can start.
    let mut c = StatusClient::connect(&sock).unwrap();
    assert!(wait_until(Duration::from_secs(3), || {
        matches!(
            c.request(&StatusRequest::Pair { phone_id: None }).unwrap(),
            StatusReply::ShowCode { .. }
        )
    }));
    d.shutdown();
}

#[test]
fn cli_status_says_when_consumers_are_unknown() {
    let s = StatusSnapshot {
        usage_watch_lost: true,
        ..snapshot()
    };
    let text = cli::format_status(&s);
    assert_eq!(text.lines().count(), 5, "{text}");
    let consumer = text.lines().nth(1).unwrap();
    assert!(
        consumer.contains("unknown (usage events unavailable"),
        "{consumer}"
    );
}

#[test]
fn pair_with_reports_code_then_paired() {
    let phone = FakePhone::spawn(None, true);
    let dir = tmpdir("pairwith");
    let d = daemon::spawn(daemon_cfg(&phone, dir.join("pairing.json")), None, NullSink).unwrap();
    let sender = d.sender();
    let codes = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = codes.clone();
    let t = std::thread::spawn(move || {
        sender.pair_with(None, |c| seen.lock().unwrap().push(c.to_string()), || false)
    });
    assert!(phone.wait_asking_code(Duration::from_secs(3)));
    assert!(wait_until(Duration::from_secs(3), || !codes
        .lock()
        .unwrap()
        .is_empty()));
    let code = codes.lock().unwrap()[0].clone();
    assert!(
        code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()),
        "{code}"
    );
    assert_eq!(phone.enter_code(&code), CodeEntry::Confirmed);
    assert_eq!(
        t.join().unwrap(),
        StatusReply::Paired {
            phone_name: "FakePhone".into()
        }
    );
    d.shutdown();
}

#[test]
fn pair_with_cancel_aborts() {
    let phone = FakePhone::spawn(None, true);
    let dir = tmpdir("pairwithcancel");
    let d = daemon::spawn(daemon_cfg(&phone, dir.join("pairing.json")), None, NullSink).unwrap();
    let sender = d.sender();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = cancel.clone();
    let t = std::thread::spawn(move || {
        sender.pair_with(
            None,
            |_| {},
            || flag.load(std::sync::atomic::Ordering::SeqCst),
        )
    });
    assert!(phone.wait_asking_code(Duration::from_secs(3)));
    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(phone.wait_received(Duration::from_secs(3), |m| {
        *m == phonecam::control::proto::Msg::PairAbort
    }));
    assert!(matches!(t.join().unwrap(), StatusReply::Error { .. }));
    d.shutdown();
}

// --- settings over the socket ---

const CONFIG: &str = "phone = \"127.0.0.1\"\n\n[camera]\nsharpness = 4\n";

/// A daemon (unpaired, fake phone) whose settings live in `dir/config.toml`
/// (written with `config`), and the config path.
fn settings_daemon(
    name: &str,
    config: &str,
    pinned: &[&str],
) -> (DaemonHandle, PathBuf, FakePhone) {
    let phone = FakePhone::spawn(None, true);
    let dir = tmpdir(name);
    let file = dir.join("config.toml");
    std::fs::write(&file, config).unwrap();
    let mut cfg = daemon_cfg(&phone, dir.join("pairing.json"));
    cfg.settings_file = Some(file.clone());
    cfg.pinned = pinned.iter().map(|s| s.to_string()).collect();
    (daemon::spawn(cfg, None, NullSink).unwrap(), file, phone)
}

fn set(d: &DaemonHandle, change: SettingsChange) -> StatusReply {
    d.request(StatusRequest::SetSettings { change })
}

fn size_1080() -> SettingsChange {
    SettingsChange {
        size: Some((1920, 1080)),
        ..Default::default()
    }
}

/// `wait()` on another thread: its result, if it returns within `t`.
fn waiter(d: DaemonHandle) -> mpsc::Receiver<anyhow::Result<Exit>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(d.wait());
    });
    rx
}

#[test]
fn get_settings_reads_file() {
    let (d, _file, _phone) = settings_daemon("getset", CONFIG, &[]);
    let dir = tmpdir("getset-sock");
    let sock = dir.join("phonecam.sock");
    let _srv = daemon::serve_status(&sock, d.sender()).unwrap();
    let mut c = StatusClient::connect(&sock).unwrap();
    assert_eq!(
        c.request(&StatusRequest::GetSettings).unwrap(),
        StatusReply::Settings {
            settings: Settings {
                size: (1280, 720),
                level: true,
                smooth_s: 1.0,
                quality: Quality::Normal,
                phone: "127.0.0.1".into(),
            },
            pending: false,
            pinned: vec![],
        }
    );
}

#[test]
fn set_settings_idle_restarts_now() {
    let (d, file, _phone) = settings_daemon("setidle", CONFIG, &[]);
    assert_eq!(
        set(&d, size_1080()),
        StatusReply::Applied { when: Applied::Now }
    );
    let text = std::fs::read_to_string(&file).unwrap();
    for want in [
        "width = 1920",
        "height = 1080",
        "sharpness = 4",
        "phone = \"127.0.0.1\"",
    ] {
        assert!(text.contains(want), "{want} in {text}");
    }
    let exit = waiter(d).recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(exit, Ok(Exit::Restart)), "{exit:?}");
}

#[test]
fn set_settings_in_use_waits() {
    let (d, _file, _phone) = settings_daemon("setbusy", CONFIG, &[]);
    d.send(DaemonInput::Usage(1));
    assert_eq!(
        set(&d, size_1080()),
        StatusReply::Applied {
            when: Applied::NextCall
        }
    );
    assert!(matches!(
        d.request(StatusRequest::GetSettings),
        StatusReply::Settings { pending: true, .. }
    ));
    let input = d.sender();
    let exited = waiter(d);
    assert!(exited.recv_timeout(Duration::from_secs(1)).is_err());
    // The app leaves; after the 1 s grace the daemon restarts.
    input.send(DaemonInput::Usage(0));
    let exit = exited.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(exit, Ok(Exit::Restart)), "{exit:?}");
}

#[test]
fn set_smoothing_is_live() {
    let (d, file, _phone) = settings_daemon("setsmooth", CONFIG, &[]);
    let change = SettingsChange {
        smooth_s: Some(2.5),
        ..Default::default()
    };
    assert_eq!(
        set(&d, change),
        StatusReply::Applied {
            when: Applied::Live
        }
    );
    assert!(std::fs::read_to_string(&file)
        .unwrap()
        .contains("smooth_s = 2.5"));
    assert!(matches!(
        d.request(StatusRequest::GetSettings),
        StatusReply::Settings { pending: false, .. }
    ));
    let exited = waiter(d);
    assert!(exited.recv_timeout(Duration::from_secs(1)).is_err());
}

#[test]
fn set_settings_bad_config_untouched() {
    let bad = "width = \"x\"\n";
    let (d, file, _phone) = settings_daemon("setbad", bad, &[]);
    let StatusReply::Error { msg } = set(&d, size_1080()) else {
        panic!("expected an error");
    };
    assert!(msg.contains("config.toml"), "{msg}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), bad);
}

#[test]
fn set_settings_pinned_size() {
    let (d, file, _phone) = settings_daemon("setpinned", CONFIG, &["size"]);
    assert_eq!(
        set(&d, size_1080()),
        StatusReply::Applied {
            when: Applied::None
        }
    );
    assert!(std::fs::read_to_string(&file)
        .unwrap()
        .contains("width = 1920"));
    assert!(matches!(
        d.request(StatusRequest::GetSettings),
        StatusReply::Settings { pending: false, ref pinned, .. } if pinned == &["size"]
    ));
    let exited = waiter(d);
    assert!(exited.recv_timeout(Duration::from_secs(1)).is_err());
}

#[test]
fn settings_unavailable_without_file() {
    let phone = FakePhone::spawn(None, true);
    let dir = tmpdir("nosettings");
    let d = daemon::spawn(daemon_cfg(&phone, dir.join("pairing.json")), None, NullSink).unwrap();
    for req in [
        StatusRequest::GetSettings,
        StatusRequest::SetSettings {
            change: size_1080(),
        },
    ] {
        assert_eq!(
            d.request(req),
            StatusReply::Error {
                msg: "settings are not available in this daemon".into()
            }
        );
    }
}

#[test]
fn set_settings_refuses_a_config_the_daemon_cannot_start_with() {
    let cfg = "[level]\ncapture_width = 1440\ncapture_height = 1080\n";
    let (d, file, _phone) = settings_daemon("setinvalid", cfg, &[]);
    let StatusReply::Error { msg } = set(&d, size_1080()) else {
        panic!("expected an error");
    };
    assert!(msg.contains("capture_width"), "{msg}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), cfg);
}

#[test]
fn set_settings_writes_only_the_changed_keys() {
    let cfg = "width = 1600\nheight = 900\nbitrate = 5000000\n";
    let (d, file, _phone) = settings_daemon("setonly", cfg, &[]);
    let change = SettingsChange {
        smooth_s: Some(2.0),
        ..Default::default()
    };
    assert_eq!(
        set(&d, change),
        StatusReply::Applied {
            when: Applied::Live
        }
    );
    let text = std::fs::read_to_string(&file).unwrap();
    for want in [
        "width = 1600",
        "height = 900",
        "bitrate = 5000000",
        "smooth_s = 2.0",
    ] {
        assert!(text.contains(want), "{want} in {text}");
    }
    assert!(!text.contains("enabled"), "{text}");
}
