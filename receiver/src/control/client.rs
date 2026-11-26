//! PC side of a control session: connect, authenticate, keep alive, report.
//!
//! [`connect_session`] does the `hello`/`auth` exchange synchronously, then
//! spawns two threads:
//! - the **reader** turns phone messages into [`SessionEvent`]s and emits exactly
//!   one [`SessionEvent::Closed`] when the session ends (5 s without inbound
//!   traffic → `Closed("timeout")`);
//! - the **pinger** sends `ping` every second.
//!
//! All writes (pings and [`SessionHandle::send`]) go through one mutex-guarded
//! writer, so frames never interleave.

use std::io::{self, BufReader};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::crypto::{auth_mac_pc, auth_mac_phone, verify, Key32};
use super::proto::{read_msg, write_msg, CameraInfo, Msg};
use crate::latency::mono_us;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
pub const PING_INTERVAL: Duration = Duration::from_secs(1);
/// No inbound traffic for this long ends the session.
pub const SILENCE_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    Authenticated,
    AuthRejected,
    Started {
        ssrc: u32,
        clock: String,
        camera: Option<CameraInfo>,
    },
    Stopped {
        reason: String,
    },
    PhoneError(String),
    Pong {
        pc_send_us: i64,
        pc_recv_us: i64,
        phone_us: i64,
    },
    Stats {
        fps: f32,
        kbps: u32,
        dropped_aus: u64,
        battery_c: f32,
    },
    /// The session ended: `"timeout"` (5 s silence), `"eof"` (phone closed),
    /// `"closed"` ([`SessionHandle::close`]), or an I/O / protocol error text.
    Closed(String),
}

struct Shared {
    writer: Mutex<TcpStream>,
    /// Clone used only for `shutdown`, so closing never waits on the writer lock.
    sock: TcpStream,
    closing: AtomicBool,
}

impl Shared {
    fn send(&self, m: &Msg) -> io::Result<()> {
        write_msg(&mut *self.writer.lock().unwrap(), m)
    }

    /// Shut the socket down; both threads then exit.
    fn shutdown(&self) {
        let _ = self.sock.shutdown(Shutdown::Both);
    }
}

/// An authenticated control session. Dropping it closes the session.
pub struct SessionHandle {
    shared: Arc<Shared>,
    peer: IpAddr,
}

impl SessionHandle {
    /// Send one message to the phone (serialized with pings).
    pub fn send(&self, m: Msg) -> io::Result<()> {
        self.shared.send(&m)
    }

    /// End the session: the reader emits `Closed("closed")` and both threads exit.
    pub fn close(&self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        self.shared.shutdown();
    }

    /// The phone's IP (the source the RTP stream must come from).
    pub fn peer_ip(&self) -> IpAddr {
        self.peer
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.close();
    }
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

pub(crate) fn hex32(s: &str) -> Option<[u8; 32]> {
    let mut b = [0u8; 32];
    hex::decode_to_slice(s, &mut b).ok().map(|_| b)
}

/// Read one message, mapping a read timeout to `TimedOut`.
pub(crate) fn read_timed(r: &mut impl io::Read) -> io::Result<Msg> {
    read_msg(r).map_err(|e| match e.kind() {
        io::ErrorKind::WouldBlock => io::Error::new(io::ErrorKind::TimedOut, "read timed out"),
        _ => e,
    })
}

/// Reads from a buffered socket, failing with `TimedOut` once `deadline` has
/// passed. Before each underlying read the socket's read timeout is set to the
/// time left, so a peer trickling bytes (or flooding ignorable frames) cannot
/// stretch the handshake beyond the deadline.
pub(crate) struct DeadlineReader<'a> {
    pub(crate) inner: &'a mut BufReader<TcpStream>,
    pub(crate) deadline: Instant,
}

impl io::Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "handshake deadline passed",
            ));
        }
        self.inner.get_ref().set_read_timeout(Some(left))?;
        io::Read::read(self.inner, buf)
    }
}

/// Connect to the phone at `addr`, authenticate as `pc_id` with `secret`, and
/// start the reader and pinger threads.
///
/// On success `Authenticated` has been sent on `events` before this returns.
/// If the phone answers `auth_fail`, or its `auth_ok` MAC does not verify (a
/// phone without the secret), `AuthRejected` is sent and the result is an
/// error of kind `PermissionDenied`. Connection and handshake failures are
/// plain errors with no event. The whole hello/auth exchange is bounded by one
/// [`SILENCE_TIMEOUT`] deadline (the peer is untrusted until it authenticates).
pub fn connect_session(
    addr: SocketAddr,
    pc_id: &str,
    secret: &Key32,
    events: mpsc::Sender<SessionEvent>,
) -> io::Result<SessionHandle> {
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let peer = stream.peer_addr()?.ip();
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream.try_clone()?;

    let mut timed = DeadlineReader {
        inner: &mut reader,
        deadline: Instant::now() + SILENCE_TIMEOUT,
    };
    let result = handshake(&mut timed, &mut writer, pc_id, secret)
        // From here on the reader's own silence rule applies.
        .and_then(|()| stream.set_read_timeout(Some(SILENCE_TIMEOUT)));
    if let Err(e) = &result {
        let _ = stream.shutdown(Shutdown::Both);
        if e.kind() == io::ErrorKind::PermissionDenied {
            let _ = events.send(SessionEvent::AuthRejected);
        }
    }
    result?;
    let _ = events.send(SessionEvent::Authenticated);

    let shared = Arc::new(Shared {
        writer: Mutex::new(writer),
        sock: stream,
        closing: AtomicBool::new(false),
    });
    // The reader holds `stop_tx`; when it exits the pinger wakes and exits too.
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    {
        let shared = shared.clone();
        thread::Builder::new()
            .name("control-reader".into())
            .spawn(move || {
                let reason = read_loop(&mut reader, &events);
                let reason = if shared.closing.load(Ordering::SeqCst) {
                    "closed".to_string()
                } else {
                    reason
                };
                shared.shutdown();
                drop(stop_tx);
                let _ = events.send(SessionEvent::Closed(reason));
            })?;
    }
    let pinger = {
        let shared = shared.clone();
        thread::Builder::new()
            .name("control-pinger".into())
            .spawn(move || loop {
                match stop_rx.recv_timeout(PING_INTERVAL) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if shared.send(&Msg::Ping { pc_us: mono_us() }).is_err() {
                            // The reader sees the shutdown and reports Closed.
                            shared.shutdown();
                            return;
                        }
                    }
                    _ => return,
                }
            })
    };
    let handle = SessionHandle { shared, peer };
    // Without a pinger the phone would time us out; dropping `handle` closes
    // the session so the reader does not linger.
    pinger?;
    Ok(handle)
}

fn handshake(
    reader: &mut impl io::Read,
    writer: &mut impl io::Write,
    pc_id: &str,
    secret: &Key32,
) -> io::Result<()> {
    let nonce = match read_timed(reader)? {
        Msg::Hello { v: 1, nonce, .. } => {
            hex32(&nonce).ok_or_else(|| invalid("bad hello nonce"))?
        }
        Msg::Hello { v, .. } => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unsupported protocol version {v}"),
            ))
        }
        other => return Err(invalid(format!("expected hello, got {other:?}"))),
    };
    let pc_nonce: [u8; 32] = rand::random();
    write_msg(
        writer,
        &Msg::Auth {
            pc_id: pc_id.to_string(),
            pc_nonce: hex::encode(pc_nonce),
            mac: hex::encode(auth_mac_pc(secret, &nonce, &pc_nonce)),
        },
    )?;
    loop {
        match read_timed(reader)? {
            Msg::AuthOk { mac } if verify(&auth_mac_phone(secret, &nonce, &pc_nonce), &mac) => {
                return Ok(())
            }
            Msg::AuthOk { .. } => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "phone's auth_ok MAC does not verify",
                ))
            }
            Msg::AuthFail => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "phone rejected authentication",
                ))
            }
            Msg::Unknown => continue,
            other => return Err(invalid(format!("expected auth reply, got {other:?}"))),
        }
    }
}

/// Run until the session ends; returns the `Closed` reason.
fn read_loop(reader: &mut impl io::Read, events: &mpsc::Sender<SessionEvent>) -> String {
    loop {
        let msg = match read_timed(reader) {
            Ok(m) => m,
            Err(e) => {
                return match e.kind() {
                    io::ErrorKind::TimedOut => "timeout".into(),
                    io::ErrorKind::UnexpectedEof => "eof".into(),
                    _ => e.to_string(),
                }
            }
        };
        let ev = match msg {
            Msg::Pong { pc_us, phone_us } => SessionEvent::Pong {
                pc_send_us: pc_us,
                pc_recv_us: mono_us(),
                phone_us,
            },
            Msg::Started {
                ssrc,
                clock,
                camera,
            } => SessionEvent::Started {
                ssrc,
                clock,
                camera,
            },
            Msg::Stopped { reason } => SessionEvent::Stopped { reason },
            Msg::Error { msg } => SessionEvent::PhoneError(msg),
            Msg::Stats {
                fps,
                kbps,
                dropped_aus,
                battery_c,
            } => SessionEvent::Stats {
                fps,
                kbps,
                dropped_aus,
                battery_c,
            },
            // Unknown types, and messages that make no sense here, are ignored.
            _ => continue,
        };
        if events.send(ev).is_err() {
            return "event receiver dropped".into();
        }
    }
}
