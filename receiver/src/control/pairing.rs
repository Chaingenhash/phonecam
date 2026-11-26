//! Pairing: the stored pairing (`pairing.json`) and the PC side of the
//! commit-then-reveal exchange.
//!
//! [`pair_begin`] runs `hello → pair_start → pair_pub → pair_reveal` under one
//! 5 s deadline (the phone is untrusted until the code matches) and computes
//! the code. It then waits for the human with no timeout of its own: the
//! phone's 2-minute pairing window bounds it. [`PairingInProgress::confirm`]
//! compares the typed code locally, sends `pair_confirm` and waits ≤ 5 s for a
//! `pair_ok` whose MAC verifies. Dropping an unfinished pairing sends
//! `pair_abort`.

use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use base64::Engine;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};

use super::client::{hex32, read_timed, DeadlineReader, CONNECT_TIMEOUT};
use super::crypto::{commit, confirm_mac, derive_pair_keys, pair_code, verify, Key32, PairKeys};
use super::proto::{write_msg, Msg};

/// Bound on everything before the code is shown (hello … pair_reveal).
pub const PAIR_DEADLINE: Duration = Duration::from_secs(5);
/// How long `confirm` waits for `pair_ok`.
pub const CONFIRM_DEADLINE: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// The stored pairing, `~/.config/phonecam/pairing.json` (mode 0600).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pairing {
    pub pc_id: String,
    pub phone_id: String,
    pub phone_name: String,
    /// The 32-byte session secret, base64 (standard alphabet, padded).
    pub secret_b64: String,
}

impl Pairing {
    /// The decoded 32-byte secret.
    pub fn secret(&self) -> anyhow::Result<Key32> {
        let bytes = B64
            .decode(self.secret_b64.trim())
            .context("pairing secret is not valid base64")?;
        bytes
            .try_into()
            .map_err(|b: Vec<u8>| anyhow::anyhow!("pairing secret is {} bytes, not 32", b.len()))
    }
}

/// Never prints the secret.
impl fmt::Debug for Pairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pairing")
            .field("pc_id", &self.pc_id)
            .field("phone_id", &self.phone_id)
            .field("phone_name", &self.phone_name)
            .field("secret_b64", &"<redacted>")
            .finish()
    }
}

/// A fresh PC identity: 16 random bytes, lowercase hex. Generate it once and
/// keep it in `pairing.json` (re-pairing reuses it).
pub fn new_pc_id() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

/// This machine's hostname (sent as `pc_name`); `"pc"` if it cannot be read.
pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for `len` bytes; gethostname writes at most that.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return "pc".into();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
    if name.is_empty() {
        "pc".into()
    } else {
        name
    }
}

/// Load the pairing; a missing file is `None`.
pub fn load_pairing(path: &Path) -> anyhow::Result<Option<Pairing>> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let p = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(Some(p))
}

/// Save the pairing atomically with mode 0600: write a temp file in the same
/// directory, fsync, rename over `path`, fsync the directory. A missing
/// directory is created with mode 0700.
pub fn save_pairing(path: &Path, p: &Pairing) -> anyhow::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let file_name = path
        .file_name()
        .with_context(|| format!("{} has no file name", path.display()))?
        .to_string_lossy()
        .into_owned();
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    let tmp = dir.join(format!(
        ".{file_name}.tmp-{}-{:08x}",
        std::process::id(),
        rand::random::<u32>()
    ));
    let write = || -> io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        // The umask can only clear bits; make it exactly 0600 regardless.
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        let mut body = serde_json::to_vec_pretty(p).map_err(io::Error::other)?;
        body.push(b'\n');
        f.write_all(&body)?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        fs::File::open(&dir)?.sync_all()
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        anyhow::Error::new(e).context(format!("saving {}", path.display()))
    })
}

/// A pairing whose code is known, waiting for the human to type it.
pub struct PairingInProgress {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    keys: PairKeys,
    code: String,
    pc_id: String,
    phone_id: String,
    phone_name: String,
    /// `pair_confirm` or `pair_abort` already sent; Drop must not abort.
    finished: bool,
}

/// Connect to the phone and run the pairing exchange up to the code.
///
/// Fails if the phone is not in pairing mode (`pair_refused`), aborts, offers
/// a key with an all-zero shared secret (we send `pair_abort`), or the whole
/// pre-code phase takes longer than [`PAIR_DEADLINE`].
pub fn pair_begin(
    addr: SocketAddr,
    pc_id: &str,
    pc_name: &str,
) -> anyhow::Result<PairingInProgress> {
    begin(addr, pc_id, pc_name, false)
}

fn begin(
    addr: SocketAddr,
    pc_id: &str,
    pc_name: &str,
    tamper_reveal: bool,
) -> anyhow::Result<PairingInProgress> {
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
        .with_context(|| format!("connecting to {addr}"))?;
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    let mut timed = DeadlineReader {
        inner: &mut reader,
        deadline: Instant::now() + PAIR_DEADLINE,
    };
    let result = pre_code(&mut timed, &mut writer, pc_id, pc_name, tamper_reveal)
        // Now a human reads the code: no timeout of ours applies.
        .and_then(|r| {
            writer
                .set_read_timeout(None)
                .map(|()| r)
                .map_err(Into::into)
        });
    let (phone_id, phone_name, keys) = match result {
        Ok(r) => r,
        Err(e) => {
            let _ = writer.shutdown(Shutdown::Both);
            return Err(e.context(format!("pairing with {addr}")));
        }
    };
    Ok(PairingInProgress {
        reader,
        writer,
        code: pair_code(&keys.confirm_key),
        keys,
        pc_id: pc_id.to_string(),
        phone_id,
        phone_name,
        finished: false,
    })
}

/// `hello → pair_start → pair_pub → pair_reveal`; returns `(phone_id, name, keys)`.
fn pre_code(
    reader: &mut impl io::Read,
    writer: &mut TcpStream,
    pc_id: &str,
    pc_name: &str,
    tamper_reveal: bool,
) -> anyhow::Result<(String, String, PairKeys)> {
    let (phone_id, phone_name, nonce) = loop {
        match read_timed(reader).context("waiting for hello")? {
            Msg::Hello {
                v: 1,
                phone_id,
                name,
                nonce,
                ..
            } => {
                let nonce = hex32(&nonce).context("bad hello nonce")?;
                break (phone_id, name, nonce);
            }
            Msg::Hello { v, .. } => bail!("unsupported protocol version {v}"),
            Msg::Unknown => continue,
            other => bail!("expected hello, got {other:?}"),
        }
    };

    let pc_priv = StaticSecret::from(rand::random::<[u8; 32]>());
    let pc_pub = PublicKey::from(&pc_priv).to_bytes();
    write_msg(
        writer,
        &Msg::PairStart {
            pc_id: pc_id.to_string(),
            pc_name: pc_name.to_string(),
            pc_commit: hex::encode(commit(&pc_pub)),
        },
    )?;
    let phone_pub = loop {
        match read_timed(reader).context("waiting for pair_pub")? {
            Msg::PairPub { phone_pub } => break phone_pub,
            Msg::PairRefused => bail!("phone is not in pairing mode (press Pair on the phone)"),
            Msg::PairAbort => bail!("phone aborted pairing"),
            Msg::Unknown => continue,
            other => bail!("expected pair_pub, got {other:?}"),
        }
    };
    let Some(phone_pub) = hex32(&phone_pub) else {
        let _ = write_msg(writer, &Msg::PairAbort);
        bail!("bad phone_pub in pair_pub");
    };
    let shared = pc_priv.diffie_hellman(&PublicKey::from(phone_pub));
    if !shared.was_contributory() {
        let _ = write_msg(writer, &Msg::PairAbort);
        bail!("phone's key is not contributory (all-zero shared secret); pairing aborted");
    }
    let mut reveal = pc_pub;
    if tamper_reveal {
        reveal[0] ^= 1;
    }
    write_msg(
        writer,
        &Msg::PairReveal {
            pc_pub: hex::encode(reveal),
        },
    )?;
    let keys = derive_pair_keys(shared.as_bytes(), &nonce, &pc_pub, &phone_pub);
    Ok((phone_id, phone_name, keys))
}

impl PairingInProgress {
    /// The 6-digit code; the phone shows the same one.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// `phone_id` from the phone's `hello`.
    pub fn phone_id(&self) -> &str {
        &self.phone_id
    }

    /// Phone name from the phone's `hello`.
    pub fn phone_name(&self) -> &str {
        &self.phone_name
    }

    /// Finish with the code the user typed (surrounding whitespace ignored).
    ///
    /// Mismatch → `pair_abort` is sent and the error is `"code mismatch"`.
    /// Match → `pair_confirm`, then `pair_ok` must arrive within
    /// [`CONFIRM_DEADLINE`] with a MAC that verifies. Only then is a
    /// [`Pairing`] returned (the caller saves it).
    pub fn confirm(mut self, typed: &str) -> anyhow::Result<Pairing> {
        // The phone may have given up while the human was reading the code.
        self.check_phone_still_pairing()?;
        if typed.trim() != self.code {
            self.finished = true;
            let _ = write_msg(&mut self.writer, &Msg::PairAbort);
            bail!("code mismatch");
        }
        let mac = confirm_mac(&self.keys.confirm_key, "pc-confirm");
        write_msg(
            &mut self.writer,
            &Msg::PairConfirm {
                mac: hex::encode(mac),
            },
        )
        .context("sending pair_confirm")?;
        self.finished = true;

        let want = confirm_mac(&self.keys.confirm_key, "phone-confirm");
        let mut timed = DeadlineReader {
            inner: &mut self.reader,
            deadline: Instant::now() + CONFIRM_DEADLINE,
        };
        loop {
            match read_timed(&mut timed).context("waiting for pair_ok")? {
                Msg::PairOk { mac } if verify(&want, &mac) => break,
                Msg::PairOk { .. } => {
                    bail!("phone's pair_ok MAC does not verify; pairing not saved")
                }
                Msg::PairAbort => bail!("phone aborted pairing (it rejected the confirmation)"),
                Msg::Unknown => continue,
                other => bail!("expected pair_ok, got {other:?}"),
            }
        }
        Ok(Pairing {
            pc_id: self.pc_id.clone(),
            phone_id: self.phone_id.clone(),
            phone_name: self.phone_name.clone(),
            secret_b64: B64.encode(self.keys.secret),
        })
    }

    /// Without blocking: fail if the phone already aborted or closed.
    fn check_phone_still_pairing(&mut self) -> anyhow::Result<()> {
        loop {
            self.writer.set_nonblocking(true)?;
            let peek = self.reader.fill_buf().map(|b| b.is_empty());
            self.writer.set_nonblocking(false)?;
            match peek {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e).context("pairing connection lost"),
                Ok(true) => bail!("phone closed the pairing connection (pairing window over?)"),
                Ok(false) => {}
            }
            // Something arrived: read it (the rest of the frame is on its way).
            let mut timed = DeadlineReader {
                inner: &mut self.reader,
                deadline: Instant::now() + CONFIRM_DEADLINE,
            };
            match read_timed(&mut timed).context("reading from the phone")? {
                Msg::PairAbort => bail!("phone aborted pairing"),
                Msg::Unknown => continue,
                other => bail!("unexpected {other:?} while waiting for the code"),
            }
        }
    }
}

impl Drop for PairingInProgress {
    fn drop(&mut self) {
        if !self.finished {
            let _ = write_msg(&mut self.writer, &Msg::PairAbort);
        }
        let _ = self.writer.shutdown(Shutdown::Both);
    }
}

/// Test hooks for the phone's defences. Not part of the API.
#[doc(hidden)]
pub mod testing {
    use super::*;

    /// Like [`pair_begin`], but reveals a key other than the committed one.
    pub fn pair_begin_tampered_reveal(
        addr: SocketAddr,
        pc_id: &str,
        pc_name: &str,
    ) -> anyhow::Result<PairingInProgress> {
        begin(addr, pc_id, pc_name, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "phonecam-pairing-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn sample() -> Pairing {
        Pairing {
            pc_id: new_pc_id(),
            phone_id: "0123456789abcdef0123456789abcdef".into(),
            phone_name: "Redmi Note 11".into(),
            secret_b64: base64::engine::general_purpose::STANDARD.encode([9u8; 32]),
        }
    }

    #[test]
    fn pairing_saved_0600() {
        let dir = tmp("save").join("phonecam");
        let path = dir.join("pairing.json");
        let p = sample();
        save_pairing(&path, &p).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let dmode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(dmode & 0o777, 0o700);
        let back = load_pairing(&path).unwrap().unwrap();
        assert_eq!(back, p);
        assert_eq!(back.secret().unwrap(), [9u8; 32]);
        // Overwriting keeps 0600 and leaves no temp files behind.
        let mut p2 = sample();
        p2.phone_name = "Pixel".into();
        save_pairing(&path, &p2).unwrap();
        assert_eq!(load_pairing(&path).unwrap().unwrap(), p2);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[test]
    fn save_tightens_an_existing_loose_file() {
        let dir = tmp("loose");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pairing.json");
        std::fs::write(&path, "{}").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        save_pairing(&path, &sample()).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn missing_pairing_is_none() {
        assert!(load_pairing(&tmp("none").join("pairing.json"))
            .unwrap()
            .is_none());
    }

    #[test]
    fn corrupt_pairing_is_an_error() {
        let dir = tmp("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pairing.json");
        std::fs::write(&path, "not json").unwrap();
        assert!(load_pairing(&path).is_err());
    }

    #[test]
    fn secret_must_be_32_bytes() {
        let mut p = sample();
        p.secret_b64 = base64::engine::general_purpose::STANDARD.encode([1u8; 16]);
        assert!(p.secret().is_err());
        p.secret_b64 = "%%%".into();
        assert!(p.secret().is_err());
    }

    #[test]
    fn pc_id_is_32_lowercase_hex_and_random() {
        let a = new_pc_id();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_ne!(a, new_pc_id());
    }

    #[test]
    fn hostname_is_not_empty() {
        assert!(!hostname().is_empty());
    }
}
