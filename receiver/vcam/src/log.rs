//! `%ProgramData%\phonecam\vcam\vcam.log`: one line per event, truncated at
//! load when over 1 MB. Logging never fails the caller. The `vcam` folder is
//! writable only by SYSTEM, LocalService and Administrators (installer), so a
//! standard user cannot redirect these writes.
use crate::LockAny;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, Once};

const MAX_BYTES: u64 = 1024 * 1024;

static LOCK: Mutex<()> = Mutex::new(());
static TRIM: Once = Once::new();

pub fn shared_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into());
    PathBuf::from(base).join("phonecam")
}

pub fn line(msg: &str) {
    let path = shared_dir().join("vcam").join("vcam.log");
    let _g = LOCK.lock_any();
    TRIM.call_once(|| {
        if std::fs::metadata(&path)
            .map(|m| m.len() > MAX_BYTES)
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(&path);
        }
    });
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let _ = writeln!(f, "{secs:.3} [{}] {msg}", std::process::id());
    }
}
