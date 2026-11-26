//! The status socket (`$XDG_RUNTIME_DIR/phonecam.sock`, mode 0600): the wire
//! types, the server ([`serve`]) and the client ([`StatusClient`]).
//!
//! Line-delimited JSON: each request line gets one reply line. A connection
//! may carry several requests (`phonecam pair` sends `pair`, then
//! `pair_code` on the same connection).

use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{bail, Context};
use log::{debug, warn};
use serde::{Deserialize, Serialize};

/// Printed by every client command when nothing answers on the socket.
pub const NOT_RUNNING: &str = "phonecam daemon is not running (systemctl --user start phonecam)";
/// A human may take this long to read the code and type it.
pub const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(130);
/// How long the client waits for a reply (pairing: phone round trips + 5 s deadlines).
const CLIENT_REPLY_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_LINE: u64 = 64 * 1024;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum StatusRequest {
    Status,
    Pair { phone_id: Option<String> },
    PairCode { code: String },
    Forget,
    Start,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "r", rename_all = "snake_case")]
pub enum StatusReply {
    Status(StatusSnapshot),
    /// `(phone_id, name, ip)` of each discovered phone.
    Phones {
        phones: Vec<(String, String, String)>,
    },
    AwaitingCode,
    Paired {
        phone_name: String,
    },
    Error {
        msg: String,
    },
    Ok,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct StatusSnapshot {
    pub phone: Option<String>,
    pub phone_ip: Option<String>,
    pub paired: bool,
    /// `"unpaired"`, `"searching"`, `"connecting"`, `"connected"` or `"rejected"`.
    pub connection: String,
    pub rtt_ms: Option<f64>,
    pub consumer_active: bool,
    pub streaming: bool,
    pub resolution: String,
    /// Capture → device write, `(p50, p95, max)` over the last 10 s.
    pub latency_ms: Option<(f64, f64, f64)>,
    pub loss_pct: f64,
    pub frames_dropped: u64,
    pub phone_fps: Option<f32>,
    pub phone_kbps: Option<u32>,
    pub phone_dropped_aus: Option<u64>,
    pub battery_c: Option<f32>,
}

/// `$XDG_RUNTIME_DIR/phonecam.sock`, else `/tmp/phonecam-$UID.sock`.
pub fn socket_path() -> PathBuf {
    // SAFETY: getuid cannot fail and has no preconditions.
    let uid = unsafe { libc::getuid() };
    socket_path_for(std::env::var_os("XDG_RUNTIME_DIR").as_deref(), uid)
}

/// [`socket_path`] for a given `XDG_RUNTIME_DIR` value and uid.
pub fn socket_path_for(xdg_runtime_dir: Option<&OsStr>, uid: u32) -> PathBuf {
    match xdg_runtime_dir {
        Some(d) if !d.is_empty() => Path::new(d).join("phonecam.sock"),
        _ => PathBuf::from(format!("/tmp/phonecam-{uid}.sock")),
    }
}

/// One client connection, as seen by a request handler.
pub struct ClientConn {
    alive: Mutex<Vec<mpsc::Sender<()>>>,
}

impl ClientConn {
    /// A receiver that reports `Disconnected` once this client has gone
    /// (closed the connection, timed out or sent garbage past the limit).
    pub fn closed_signal(&self) -> mpsc::Receiver<()> {
        let (tx, rx) = mpsc::channel();
        self.alive
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tx);
        rx
    }
}

/// The running socket server. Dropping it stops accepting and removes the
/// socket file; connections in progress finish on their own threads.
pub struct StatusServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl StatusServer {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StatusServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop.
        let _ = UnixStream::connect(&self.path);
        if let Some(t) = self.accept.take() {
            let _ = t.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

/// Bind `path`, replacing a stale socket file only when nothing answers on it.
fn bind(path: &Path) -> anyhow::Result<UnixListener> {
    match UnixListener::bind(path) {
        Ok(l) => return Ok(l),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {}
        Err(e) => return Err(e).with_context(|| format!("binding {}", path.display())),
    }
    if UnixStream::connect(path).is_ok() {
        bail!(
            "a phonecam daemon is already running (it answers on {})",
            path.display()
        );
    }
    debug!("removing stale socket {}", path.display());
    fs::remove_file(path).with_context(|| format!("removing stale {}", path.display()))?;
    UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))
}

/// Serve the status socket at `path` (mode 0600). `handler` runs on the
/// connection's own thread, once per request line.
pub fn serve<F>(path: &Path, handler: F) -> anyhow::Result<StatusServer>
where
    F: Fn(StatusRequest, &ClientConn) -> StatusReply + Send + Sync + 'static,
{
    let listener = bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("chmod 0600 {}", path.display()))?;
    let stop = Arc::new(AtomicBool::new(false));
    let handler = Arc::new(handler);
    let accept = {
        let stop = stop.clone();
        thread::Builder::new()
            .name("status-accept".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let conn = match conn {
                        Ok(c) => c,
                        Err(e) => {
                            warn!("status socket accept failed: {e}");
                            thread::sleep(Duration::from_millis(100));
                            continue;
                        }
                    };
                    let handler = handler.clone();
                    let r = thread::Builder::new()
                        .name("status-client".into())
                        .spawn(move || {
                            if let Err(e) = serve_client(conn, &*handler) {
                                debug!("status client: {e}");
                            }
                        });
                    if let Err(e) = r {
                        warn!("cannot spawn a status client thread: {e}");
                    }
                }
            })?
    };
    Ok(StatusServer {
        path: path.to_path_buf(),
        stop,
        accept: Some(accept),
    })
}

fn serve_client<F>(conn: UnixStream, handler: &F) -> io::Result<()>
where
    F: Fn(StatusRequest, &ClientConn) -> StatusReply,
{
    conn.set_read_timeout(Some(CLIENT_READ_TIMEOUT))?;
    conn.set_write_timeout(Some(Duration::from_secs(5)))?;
    let client = ClientConn {
        alive: Mutex::new(Vec::new()),
    };
    let mut writer = conn.try_clone()?;
    let mut reader = BufReader::new(conn);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.by_ref().take(MAX_LINE).read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        if !line.ends_with('\n') && n as u64 >= MAX_LINE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
        }
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<StatusRequest>(line.trim()) {
            Ok(req) => handler(req, &client),
            Err(e) => StatusReply::Error {
                msg: format!("bad request: {e}"),
            },
        };
        let mut out = serde_json::to_vec(&reply).map_err(io::Error::other)?;
        out.push(b'\n');
        writer.write_all(&out)?;
    }
}

/// A connection to the daemon's status socket.
pub struct StatusClient {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl StatusClient {
    /// Connect; the error is [`NOT_RUNNING`] when nothing listens there.
    pub fn connect(path: &Path) -> anyhow::Result<Self> {
        let s = match UnixStream::connect(path) {
            Ok(s) => s,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                bail!(NOT_RUNNING)
            }
            Err(e) => return Err(e).with_context(|| format!("connecting to {}", path.display())),
        };
        s.set_read_timeout(Some(CLIENT_REPLY_TIMEOUT))?;
        Ok(Self {
            reader: BufReader::new(s.try_clone()?),
            writer: s,
        })
    }

    pub fn request(&mut self, req: &StatusRequest) -> anyhow::Result<StatusReply> {
        let mut out = serde_json::to_vec(req)?;
        out.push(b'\n');
        self.writer
            .write_all(&out)
            .context("sending to the daemon")?;
        let mut line = String::new();
        let n = self
            .reader
            .by_ref()
            .take(MAX_LINE)
            .read_line(&mut line)
            .context("reading the daemon's reply")?;
        if n == 0 {
            bail!("the daemon closed the connection");
        }
        serde_json::from_str(line.trim()).context("parsing the daemon's reply")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_tagged_by_cmd() {
        assert_eq!(
            serde_json::to_string(&StatusRequest::Status).unwrap(),
            r#"{"cmd":"status"}"#
        );
        let r: StatusRequest =
            serde_json::from_str(r#"{"cmd":"pair_code","code":"012345"}"#).unwrap();
        assert_eq!(
            r,
            StatusRequest::PairCode {
                code: "012345".into()
            }
        );
    }

    #[test]
    fn status_reply_roundtrips() {
        let snap = StatusSnapshot {
            phone: Some("Redmi".into()),
            connection: "connected".into(),
            latency_ms: Some((78.0, 104.0, 131.0)),
            ..Default::default()
        };
        let all = [
            StatusReply::Status(snap),
            StatusReply::Phones {
                phones: vec![("id".into(), "name".into(), "1.2.3.4".into())],
            },
            StatusReply::AwaitingCode,
            StatusReply::Paired {
                phone_name: "p".into(),
            },
            StatusReply::Error { msg: "e".into() },
            StatusReply::Ok,
        ];
        for r in all {
            let s = serde_json::to_string(&r).unwrap();
            assert_eq!(serde_json::from_str::<StatusReply>(&s).unwrap(), r, "{s}");
        }
        let s = serde_json::to_string(&StatusReply::Ok).unwrap();
        assert_eq!(s, r#"{"r":"ok"}"#);
    }
}
