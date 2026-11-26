//! A Rust test double of the phone side of control protocol v1.
//!
//! Listens on `127.0.0.1:0` and serves each connection on its own thread:
//! `hello` on connect, `auth` → `auth_ok`/`auth_fail`, the full commit-then-reveal
//! pairing flow, `ping` → `pong`, `start` → `started`, `stop` → `stopped`.
//!
//! Pairing: after `pair_reveal` the phone asks for the code the PC shows; a
//! test types it with [`FakePhone::enter_code`]. A match sends `pair_confirm`
//! (`phone-confirm` MAC); the PC's `pair_ok` (`pc-confirm` MAC) then saves the
//! pairing. Three wrong codes (or bad `pair_ok` MACs) end pairing mode.
//! Unknown messages are ignored; any other message before authentication closes
//! the connection, as does 5 s without inbound traffic.
#![allow(dead_code)]

use std::io::BufReader;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use phonecam::control::crypto::{
    auth_mac_pc, auth_mac_phone, commit, confirm_mac, derive_pair_keys, pair_code, verify, Key32,
};
use phonecam::control::proto::{read_msg, write_msg, Msg};
use phonecam::latency::mono_us;
use x25519_dalek::{PublicKey, StaticSecret};

const SILENCE: Duration = Duration::from_secs(5);
const UNAUTH_LIMIT: Duration = Duration::from_secs(5);
const PAIRING_MODE: Duration = Duration::from_secs(120);
const ORPHAN_STOP: Duration = Duration::from_secs(10);
const MAX_FAILED_CONFIRMS: u32 = 3;

/// Deliberate misbehaviour, to test the PC's defences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tamper {
    #[default]
    None,
    /// `auth_ok` carries a MAC that does not verify (a phone without the secret).
    BadAuthOkMac,
    /// `pair_confirm` carries a MAC that does not verify.
    BadPairConfirmMac,
    /// `pair_pub` is the all-zero (low-order) point, so the X25519 shared
    /// secret is all zeros; the PC must abort.
    LowOrderPhonePub,
}

#[derive(Debug, Clone)]
pub struct FakePhoneConfig {
    pub phone_id: String,
    pub name: String,
    /// Secret from an earlier pairing; `None` = unpaired (`hello.paired = false`).
    pub paired_secret: Option<Key32>,
    /// `pc_id` of the stored pairing; `None` accepts any `pc_id` with the right secret.
    pub paired_pc_id: Option<String>,
    pub pairing_mode: bool,
    /// Start already streaming (as if a previous controller had sent `start`).
    pub streaming: bool,
    pub tamper: Tamper,
    /// How long pairing mode lasts (spec: 2 min).
    pub pairing_window: Duration,
    /// Camera stops after this long without an authenticated controller (spec: 10 s).
    pub orphan_stop: Duration,
}

impl Default for FakePhoneConfig {
    fn default() -> Self {
        Self {
            phone_id: "0123456789abcdef0123456789abcdef".into(),
            name: "FakePhone".into(),
            paired_secret: None,
            paired_pc_id: None,
            pairing_mode: false,
            streaming: false,
            tamper: Tamper::None,
            pairing_window: PAIRING_MODE,
            orphan_stop: ORPHAN_STOP,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamParams {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub udp_port: u16,
}

type Writer = Arc<Mutex<TcpStream>>;

/// What [`FakePhone::enter_code`] did with the typed code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeEntry {
    /// Matched: `pair_confirm` sent.
    Confirmed,
    /// Did not match; the user may type again.
    Wrong,
    /// Third wrong code: `pair_abort` sent, pairing mode over.
    Aborted,
    /// No pairing is waiting for a code.
    NotAsking,
}

/// A pairing whose code the phone is asking for (or has confirmed).
struct PendingPair {
    conn: u32,
    writer: Writer,
    stream: TcpStream,
    pc_name: String,
    code: String,
    confirm_key: Key32,
    /// `pair_confirm` sent; waiting for `pair_ok`.
    confirmed: bool,
}

struct State {
    cfg: FakePhoneConfig,
    received: Vec<Msg>,
    pairing_until: Option<Instant>,
    failed_confirms: u32,
    /// The connection holding the pairing lock (one pairing at a time).
    pairing_conn: Option<u32>,
    pending: Option<PendingPair>,
    /// `Some((params, ssrc))` while the camera runs. `streaming: true` in the
    /// config starts it with `params == None`.
    streaming: Option<(Option<StreamParams>, u32)>,
    silent: bool,
    conns: Vec<TcpStream>,
    controller: Option<Writer>,
    /// When the phone last lost (or never had) an authenticated controller.
    orphan_since: Option<Instant>,
    connections: u32,
}

pub struct FakePhone {
    addr: SocketAddr,
    state: Arc<Mutex<State>>,
}

impl FakePhone {
    /// The brief's constructor: a phone paired with `paired_secret` (any
    /// `pc_id`), optionally in pairing mode.
    pub fn spawn(paired_secret: Option<Key32>, pairing_mode: bool) -> FakePhone {
        Self::spawn_with(FakePhoneConfig {
            paired_secret,
            pairing_mode,
            ..Default::default()
        })
    }

    pub fn spawn_with(cfg: FakePhoneConfig) -> FakePhone {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake phone");
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(State {
            pairing_until: cfg
                .pairing_mode
                .then(|| Instant::now() + cfg.pairing_window),
            streaming: cfg.streaming.then(|| (None, rand::random())),
            cfg,
            received: Vec::new(),
            failed_confirms: 0,
            pairing_conn: None,
            pending: None,
            silent: false,
            conns: Vec::new(),
            controller: None,
            orphan_since: Some(Instant::now()),
            connections: 0,
        }));
        // Orphan timer: no authenticated controller for `orphan_stop` → camera off.
        let weak: Weak<Mutex<State>> = Arc::downgrade(&state);
        thread::spawn(move || {
            while let Some(st) = weak.upgrade() {
                {
                    let mut s = st.lock().unwrap();
                    if s.controller.is_some() {
                        s.orphan_since = None;
                    } else {
                        let since = *s.orphan_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= s.cfg.orphan_stop {
                            s.streaming = None;
                        }
                    }
                }
                drop(st);
                thread::sleep(Duration::from_millis(20));
            }
        });
        let st = state.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let st = st.clone();
                thread::spawn(move || serve(stream, st));
            }
        });
        FakePhone { addr, state }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Every message received, over all connections, in arrival order.
    pub fn received(&self) -> Vec<Msg> {
        self.state.lock().unwrap().received.clone()
    }

    /// Wait until some received message satisfies `pred`.
    pub fn wait_received(&self, timeout: Duration, pred: impl Fn(&Msg) -> bool) -> bool {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if self.received().iter().any(&pred) {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Shut down every open connection (as a WiFi drop would).
    pub fn drop_connection(&self) {
        let mut st = self.state.lock().unwrap();
        for c in st.conns.drain(..) {
            let _ = c.shutdown(Shutdown::Both);
        }
        st.controller = None;
    }

    /// Send `m` on the authenticated controller connection.
    pub fn send(&self, m: Msg) {
        let w = self
            .state
            .lock()
            .unwrap()
            .controller
            .clone()
            .expect("fake phone has no authenticated controller");
        write_msg(&mut *w.lock().unwrap(), &m).expect("fake phone send");
    }

    /// Stop sending anything (no pongs, no replies); inbound is still read.
    pub fn set_silent(&self, silent: bool) {
        self.state.lock().unwrap().silent = silent;
    }

    /// `Some(pc_name)` while the phone asks for the code (after a checked
    /// `pair_reveal`, before a matching code was typed).
    pub fn asking_code(&self) -> Option<String> {
        let s = self.state.lock().unwrap();
        s.pending
            .as_ref()
            .filter(|p| !p.confirmed)
            .map(|p| p.pc_name.clone())
    }

    /// Wait until the phone asks for the code.
    pub fn wait_asking_code(&self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if self.asking_code().is_some() {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// The user types `typed` into the phone's code field and taps Pair.
    pub fn enter_code(&self, typed: &str) -> CodeEntry {
        let mut s = self.state.lock().unwrap();
        let open = pairing_open(&s);
        let tamper = s.cfg.tamper;
        let Some(p) = s.pending.as_mut().filter(|p| !p.confirmed && open) else {
            return CodeEntry::NotAsking;
        };
        if typed.trim() == p.code {
            p.confirmed = true;
            let mut mac = confirm_mac(&p.confirm_key, "phone-confirm");
            if tamper == Tamper::BadPairConfirmMac {
                mac[0] ^= 1;
            }
            let w = p.writer.clone();
            drop(s);
            let _ = write_msg(
                &mut *w.lock().unwrap(),
                &Msg::PairConfirm {
                    mac: hex::encode(mac),
                },
            );
            return CodeEntry::Confirmed;
        }
        if record_failure(&mut s) {
            let p = s.pending.take().unwrap();
            s.pairing_conn = None;
            drop(s);
            let _ = write_msg(&mut *p.writer.lock().unwrap(), &Msg::PairAbort);
            let _ = p.stream.shutdown(Shutdown::Both);
            return CodeEntry::Aborted;
        }
        CodeEntry::Wrong
    }

    /// The secret stored by the last successful pairing (or the configured one).
    pub fn paired_secret(&self) -> Option<Key32> {
        self.state.lock().unwrap().cfg.paired_secret
    }

    pub fn paired_pc_id(&self) -> Option<String> {
        self.state.lock().unwrap().cfg.paired_pc_id.clone()
    }

    pub fn in_pairing_mode(&self) -> bool {
        pairing_open(&self.state.lock().unwrap())
    }

    pub fn streaming(&self) -> bool {
        self.state.lock().unwrap().streaming.is_some()
    }

    /// Current SSRC while streaming.
    pub fn ssrc(&self) -> Option<u32> {
        self.state.lock().unwrap().streaming.map(|(_, s)| s)
    }

    /// Toggle the camera without a controller (e.g. to simulate a restart: `false`).
    pub fn set_streaming(&self, on: bool) {
        self.state.lock().unwrap().streaming = on.then(|| (None, rand::random()));
    }

    /// Number of TCP connections accepted so far.
    pub fn connections(&self) -> u32 {
        self.state.lock().unwrap().connections
    }
}

impl Drop for FakePhone {
    fn drop(&mut self) {
        self.drop_connection();
    }
}

fn pairing_open(st: &State) -> bool {
    st.pairing_until.is_some_and(|t| Instant::now() < t)
}

/// Count a failed confirmation; true (and pairing mode over) at the third.
fn record_failure(st: &mut State) -> bool {
    st.failed_confirms += 1;
    if st.failed_confirms >= MAX_FAILED_CONFIRMS {
        st.pairing_until = None;
        true
    } else {
        false
    }
}

fn hex32(s: &str) -> Option<[u8; 32]> {
    let mut b = [0u8; 32];
    hex::decode_to_slice(s, &mut b).ok().map(|_| b)
}

/// Pairing progress on one connection.
enum Pair {
    Idle,
    /// `pair_start` seen, `pair_pub` sent.
    Committed {
        pc_id: String,
        pc_name: String,
        pc_commit: String,
        phone_priv: StaticSecret,
        phone_pub: [u8; 32],
    },
    /// `pair_reveal` checked; the phone asks for the code (`State::pending`).
    Revealed {
        pc_id: String,
        pc_name: String,
        secret: Key32,
        confirm_key: Key32,
    },
}

fn serve(stream: TcpStream, st: Arc<Mutex<State>>) {
    let _ = stream.set_nodelay(true);
    let writer: Writer = Arc::new(Mutex::new(stream.try_clone().unwrap()));
    let nonce: [u8; 32] = rand::random();
    let me = {
        let mut s = st.lock().unwrap();
        s.connections += 1;
        s.conns.push(stream.try_clone().unwrap());
        s.connections
    };
    let reply = |m: Msg| -> bool {
        if st.lock().unwrap().silent {
            return true;
        }
        write_msg(&mut *writer.lock().unwrap(), &m).is_ok()
    };
    let hello = {
        let s = st.lock().unwrap();
        Msg::Hello {
            v: 1,
            phone_id: s.cfg.phone_id.clone(),
            name: s.cfg.name.clone(),
            paired: s.cfg.paired_secret.is_some(),
            nonce: hex::encode(nonce),
        }
    };
    if !reply(hello) {
        return;
    }

    let mut opened = Instant::now();
    let mut authed = false;
    let mut pair = Pair::Idle;
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    loop {
        // A pairing in progress (after `pair_pub`) waits for a human to read and
        // type the code: only the pairing window bounds it, not the 5 s rules.
        let limit = if matches!(pair, Pair::Idle) {
            let left = if authed {
                SILENCE
            } else {
                UNAUTH_LIMIT.saturating_sub(opened.elapsed())
            };
            left.min(SILENCE)
        } else {
            let until = st.lock().unwrap().pairing_until;
            until.map_or(Duration::ZERO, |t| {
                t.saturating_duration_since(Instant::now())
            })
        };
        if limit.is_zero() || stream.set_read_timeout(Some(limit)).is_err() {
            break;
        }
        let Ok(msg) = read_msg(&mut reader) else {
            break;
        };
        st.lock().unwrap().received.push(msg.clone());
        let keep = match msg {
            Msg::Unknown => true,
            Msg::Auth {
                pc_id,
                pc_nonce,
                mac,
            } if !authed => {
                let (secret, want_pc, tamper) = {
                    let s = st.lock().unwrap();
                    (
                        s.cfg.paired_secret,
                        s.cfg.paired_pc_id.clone(),
                        s.cfg.tamper,
                    )
                };
                let ok = match (secret, hex32(&pc_nonce)) {
                    (Some(k), Some(pcn)) => {
                        want_pc.as_ref().is_none_or(|w| *w == pc_id)
                            && verify(&auth_mac_pc(&k, &nonce, &pcn), &mac)
                    }
                    _ => false,
                };
                if ok {
                    let k = secret.unwrap();
                    let pcn = hex32(&pc_nonce).unwrap();
                    let mut mac = auth_mac_phone(&k, &nonce, &pcn);
                    if tamper == Tamper::BadAuthOkMac {
                        mac[0] ^= 1;
                    }
                    authed = true;
                    // Register before replying so `send()` works as soon as
                    // the PC sees `auth_ok`.
                    let (streaming, old) = {
                        let mut s = st.lock().unwrap();
                        let old = s.controller.replace(writer.clone());
                        (s.streaming, old)
                    };
                    // One controller at a time: the new PC replaces the old session.
                    if let Some(old) = old {
                        let _ = old.lock().unwrap().shutdown(Shutdown::Both);
                    }
                    reply(Msg::AuthOk {
                        mac: hex::encode(mac),
                    }) && streaming.is_none_or(|(_, ssrc)| reply(started(ssrc)))
                } else {
                    reply(Msg::AuthFail);
                    false
                }
            }
            Msg::PairStart {
                pc_id,
                pc_name,
                pc_commit,
            } if !authed && matches!(pair, Pair::Idle) => {
                let (open, tamper) = {
                    let mut s = st.lock().unwrap();
                    // Closed window, or another connection is pairing: refuse.
                    let open = pairing_open(&s) && s.pairing_conn.is_none_or(|c| c == me);
                    if open {
                        s.pairing_conn = Some(me);
                    }
                    (open, s.cfg.tamper)
                };
                if !open {
                    reply(Msg::PairRefused);
                    false
                } else {
                    let phone_priv = StaticSecret::from(rand::random::<[u8; 32]>());
                    let phone_pub = if tamper == Tamper::LowOrderPhonePub {
                        [0u8; 32]
                    } else {
                        PublicKey::from(&phone_priv).to_bytes()
                    };
                    let ok = reply(Msg::PairPub {
                        phone_pub: hex::encode(phone_pub),
                    });
                    pair = Pair::Committed {
                        pc_id,
                        pc_name,
                        pc_commit,
                        phone_priv,
                        phone_pub,
                    };
                    ok
                }
            }
            Msg::PairReveal { pc_pub } if matches!(pair, Pair::Committed { .. }) => {
                let Pair::Committed {
                    pc_id,
                    pc_name,
                    pc_commit,
                    phone_priv,
                    phone_pub,
                } = std::mem::replace(&mut pair, Pair::Idle)
                else {
                    unreachable!()
                };
                let checked = hex32(&pc_pub).filter(|p| verify(&commit(p), &pc_commit));
                let Some(pc_pub) = checked else {
                    reply(Msg::PairAbort);
                    break;
                };
                let shared = phone_priv.diffie_hellman(&PublicKey::from(pc_pub));
                if !shared.was_contributory() {
                    reply(Msg::PairAbort);
                    break;
                }
                let keys = derive_pair_keys(shared.as_bytes(), &nonce, &pc_pub, &phone_pub);
                st.lock().unwrap().pending = Some(PendingPair {
                    conn: me,
                    writer: writer.clone(),
                    stream: stream.try_clone().unwrap(),
                    pc_name: pc_name.clone(),
                    code: pair_code(&keys.confirm_key),
                    confirm_key: keys.confirm_key,
                    confirmed: false,
                });
                pair = Pair::Revealed {
                    pc_id,
                    pc_name,
                    secret: keys.secret,
                    confirm_key: keys.confirm_key,
                };
                true
            }
            // The PC's answer to our pair_confirm (sent by `enter_code`).
            Msg::PairOk { mac } if matches!(pair, Pair::Revealed { .. }) => {
                let Pair::Revealed {
                    pc_id,
                    pc_name: _,
                    secret,
                    confirm_key,
                } = std::mem::replace(&mut pair, Pair::Idle)
                else {
                    unreachable!()
                };
                let mut s = st.lock().unwrap();
                let confirmed = s
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.conn == me && p.confirmed);
                s.pending = None;
                s.pairing_conn = None;
                if confirmed && verify(&confirm_mac(&confirm_key, "pc-confirm"), &mac) {
                    s.cfg.paired_secret = Some(secret);
                    s.cfg.paired_pc_id = Some(pc_id);
                    s.pairing_until = None;
                    let old = s.controller.take();
                    drop(s);
                    // One PC per phone: pairing drops the existing controller.
                    if let Some(old) = old {
                        let _ = old.lock().unwrap().shutdown(Shutdown::Both);
                    }
                    // Back to an ordinary unauthenticated connection: a fresh 5 s.
                    opened = Instant::now();
                    true
                } else {
                    if confirmed {
                        record_failure(&mut s);
                    }
                    drop(s);
                    reply(Msg::PairAbort);
                    false
                }
            }
            Msg::PairAbort => false,
            Msg::Ping { pc_us } if authed => reply(Msg::Pong {
                pc_us,
                phone_us: mono_us(),
            }),
            Msg::Start {
                width,
                height,
                fps,
                bitrate,
                udp_port,
                ..
            } if authed => {
                let p = StreamParams {
                    width,
                    height,
                    fps,
                    bitrate,
                    udp_port,
                };
                let ssrc = {
                    let mut s = st.lock().unwrap();
                    match s.streaming {
                        // Same parameters while streaming: no-op.
                        Some((Some(cur), _)) if cur == p => None,
                        _ => {
                            let ssrc = rand::random();
                            s.streaming = Some((Some(p), ssrc));
                            Some(ssrc)
                        }
                    }
                };
                ssrc.is_none_or(|ssrc| reply(started(ssrc)))
            }
            Msg::Stop if authed => {
                st.lock().unwrap().streaming = None;
                reply(Msg::Stopped {
                    reason: "requested".into(),
                })
            }
            // Anything else before authentication closes the connection.
            _ if !authed => false,
            _ => true,
        };
        if !keep {
            break;
        }
    }

    let _ = stream.shutdown(Shutdown::Both);
    let mut s = st.lock().unwrap();
    if s.pending.as_ref().is_some_and(|p| p.conn == me) {
        s.pending = None;
    }
    if s.pairing_conn == Some(me) {
        s.pairing_conn = None;
    }
    if s.controller
        .as_ref()
        .is_some_and(|c| Arc::ptr_eq(c, &writer))
    {
        s.controller = None;
    }
}

fn started(ssrc: u32) -> Msg {
    Msg::Started {
        ssrc,
        clock: "monotonic".into(),
        camera: None,
    }
}
