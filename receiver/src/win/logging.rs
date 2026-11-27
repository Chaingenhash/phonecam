//! `%LOCALAPPDATA%\phonecam\phonecam.log`, rotated at start when over 5 MB
//! (one old copy, `phonecam.old.log`). `RUST_LOG` overrides the `info` level.
use std::fs::OpenOptions;
use std::path::PathBuf;

const MAX_BYTES: u64 = 5 * 1024 * 1024;

pub fn log_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").unwrap_or_else(|| ".".into());
    PathBuf::from(base).join("phonecam")
}

pub fn init() {
    let dir = log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("phonecam.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(&path, dir.join("phonecam.old.log"));
    }
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        // Line-buffered: an error box + exit must not lose the last line.
        b.target(env_logger::Target::Pipe(Box::new(
            std::io::LineWriter::new(f),
        )));
    }
    let _ = b.try_init();
}
