//! The Unix status socket: server and client (Linux).
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{bail, Context};
use log::{debug, warn};

use super::*;

/// How long the client waits for a reply (pairing: phone round trips + 5 s deadlines).
const CLIENT_REPLY_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_LINE: u64 = 64 * 1024;

fn my_uid() -> u32 {
    // SAFETY: getuid cannot fail and has no preconditions.
    unsafe { libc::getuid() }
}

/// `$XDG_RUNTIME_DIR/phonecam.sock`, else `/run/user/$UID/phonecam.sock` if
/// that directory is ours and private. Never a shared directory such as
/// `/tmp`, where another user could plant the socket.
pub fn socket_path() -> anyhow::Result<PathBuf> {
    socket_path_for(
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        my_uid(),
        Path::new("/run/user"),
    )
}

/// [`socket_path`] for a given `XDG_RUNTIME_DIR` value, uid and `/run/user`.
pub fn socket_path_for(
    xdg_runtime_dir: Option<&OsStr>,
    uid: u32,
    run_user: &Path,
) -> anyhow::Result<PathBuf> {
    if let Some(d) = xdg_runtime_dir.filter(|d| !d.is_empty()) {
        return Ok(Path::new(d).join("phonecam.sock"));
    }
    let dir = run_user.join(uid.to_string());
    let ok = fs::symlink_metadata(&dir).is_ok_and(|m| {
        m.is_dir() && m.uid() == uid && m.uid() == my_uid() && m.mode() & 0o777 == 0o700
    });
    if !ok {
        bail!("no user runtime directory (XDG_RUNTIME_DIR); log in through a systemd session");
    }
    Ok(dir.join("phonecam.sock"))
}

/// The uid of the process at the other end of `s` (`SO_PEERCRED`).
pub fn peer_uid(s: &UnixStream) -> io::Result<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the fd is valid for the lifetime of `s`; `cred` and `len` are
    // live and `len` holds the size of `cred`.
    let rc = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(cred.uid)
    }
}

/// The daemon must run as us: anything else could be a planted socket
/// handing us a code of its own to type into the phone.
pub fn check_peer_uid(peer: u32, me: u32) -> anyhow::Result<()> {
    if peer != me {
        bail!("refusing to talk to the status socket: it is served by uid {peer}, not by you (uid {me})");
    }
    Ok(())
}

/// One client connection, as seen by a request handler.
pub struct ClientConn {
    stream: UnixStream,
}

impl ClientConn {
    /// Send an interim reply (before the handler returns the final one).
    pub fn send(&self, reply: &StatusReply) -> io::Result<()> {
        let mut out = serde_json::to_vec(reply).map_err(io::Error::other)?;
        out.push(b'\n');
        (&self.stream).write_all(&out)
    }

    /// True once the client has closed its end (or the socket failed).
    /// Never blocks and consumes nothing.
    pub fn peer_closed(&self) -> bool {
        let mut b = 0u8;
        // SAFETY: the fd is valid for the lifetime of `self.stream`; `b` is a
        // live 1-byte buffer.
        let n = unsafe {
            libc::recv(
                self.stream.as_raw_fd(),
                (&mut b as *mut u8).cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        match n {
            0 => true,
            n if n > 0 => false,
            _ => !matches!(
                io::Error::last_os_error().kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ),
        }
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
/// `bind(2)` with umask 077, so the socket is never reachable by others,
/// not even before the chmod.
fn bind_private(path: &Path) -> io::Result<UnixListener> {
    // SAFETY: umask has no preconditions. It is process-wide; files created
    // meanwhile by other threads only get stricter modes, and are restored.
    let old = unsafe { libc::umask(0o077) };
    let r = UnixListener::bind(path);
    // SAFETY: as above.
    unsafe { libc::umask(old) };
    r
}

/// Bind `path`, replacing a stale socket file only when it is our own socket
/// and nothing answers on it.
fn bind(path: &Path) -> anyhow::Result<UnixListener> {
    if let Ok(m) = fs::symlink_metadata(path) {
        if !m.file_type().is_socket() {
            bail!(
                "{} exists and is not a socket; remove it and restart",
                path.display()
            );
        }
        if m.uid() != my_uid() {
            bail!(
                "{} belongs to uid {}, not to us; refusing to use it",
                path.display(),
                m.uid()
            );
        }
    }
    match bind_private(path) {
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
    bind_private(path).with_context(|| format!("binding {}", path.display()))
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
        stream: conn.try_clone()?,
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
        // Before sending anything (the pairing code above all).
        check_peer_uid(
            peer_uid(&s).context("reading the daemon's credentials")?,
            my_uid(),
        )?;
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
        self.read_reply(CLIENT_REPLY_TIMEOUT)
    }

    /// Read the next reply line (e.g. the final reply after `show_code`).
    pub fn read_reply(&mut self, timeout: Duration) -> anyhow::Result<StatusReply> {
        self.writer.set_read_timeout(Some(timeout))?;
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
