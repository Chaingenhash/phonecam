//! `phonecam.exe` entry point: virtual camera, receiver daemon, (tray).
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use log::{error, info, warn};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
use windows_core::HSTRING;

use super::shm_sink::{watch_consumers, SharedMemSink};
use super::vcam::VirtualCamera;
use super::{instance, logging, tray};
use crate::config::{config_path, load_config, pairing_path, Config};
use crate::daemon::{self, load_pairing_or_unpaired, DaemonHandle, DaemonSender};
use crate::daemon_cfg::{daemon_config, Overrides};

/// `%ProgramData%\phonecam` (shared with the DLL; created by the installer).
pub fn shared_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into());
    PathBuf::from(base).join("phonecam")
}

/// The running receiver: daemon threads plus the consumer watcher.
pub struct Daemon {
    handle: DaemonHandle,
    size: (u32, u32),
    stop: Arc<AtomicBool>,
    watcher: Option<JoinHandle<()>>,
}

impl Daemon {
    /// Starts the receiver with `cfg`; tells the DLL the picture size.
    pub fn start(cfg: &Config) -> anyhow::Result<Daemon> {
        let dc = daemon_config(&Overrides::default(), cfg, &pairing_path()?)?;
        let size_file = shared_dir().join("output-size.txt");
        if let Err(e) = std::fs::write(
            &size_file,
            frameshare::format_output_size(dc.width, dc.height),
        ) {
            warn!("cannot write {}: {e}", size_file.display());
        }
        let pairing = load_pairing_or_unpaired(&dc.pairing_path);
        match &pairing {
            Some(p) => info!("paired with {} ({})", p.phone_name, p.phone_id),
            None => info!("not paired"),
        }
        let size = (dc.width, dc.height);
        let sink = SharedMemSink::new(dc.width, dc.height);
        let handle = daemon::spawn(dc, pairing, sink)?;
        let stop = Arc::new(AtomicBool::new(false));
        let watcher = watch_consumers(handle.sender(), stop.clone())?;
        Ok(Daemon {
            handle,
            size,
            stop,
            watcher: Some(watcher),
        })
    }

    /// Output picture size.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn sender(&self) -> DaemonSender {
        self.handle.sender()
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.watcher.take() {
            let _ = w.join();
        }
        self.handle.shutdown();
    }
}

/// Registers the camera, retrying for ~10 s: at login (or right after the
/// Frame Server service restarts) the first attempts can fail.
pub fn register_camera() -> windows_core::Result<VirtualCamera> {
    let mut last = None;
    for attempt in 1..=10 {
        match VirtualCamera::register() {
            Ok(c) => return Ok(c),
            Err(e) => {
                warn!("registering the virtual camera failed (attempt {attempt}): {e}");
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
    }
    Err(last.unwrap_or_else(windows_core::Error::empty))
}

fn fatal(msg: &str) -> ! {
    error!("{msg}");
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(msg),
            &HSTRING::from("phonecam"),
            MB_OK | MB_ICONERROR,
        );
    }
    std::process::exit(1);
}

/// Runs the app until the user quits.
pub fn run() {
    logging::init();
    info!("phonecam {} starting", env!("CARGO_PKG_VERSION"));
    let Some(_instance) = instance::acquire() else {
        info!("already running: asking it to show its status");
        tray::signal_running_instance();
        return;
    };
    let config = config_path()
        .and_then(|p| load_config(&p))
        .unwrap_or_else(|e| fatal(&format!("phonecam settings are invalid:\n\n{e:#}")));
    let daemon = Daemon::start(&config)
        .unwrap_or_else(|e| fatal(&format!("phonecam could not start:\n\n{e:#}")));
    // After Daemon::start: it writes output-size.txt, which the DLL reads
    // when Windows builds the camera's source.
    let camera = register_camera().unwrap_or_else(|e| {
        fatal(&format!(
            "phonecam needs Windows 11 and a complete installation.\n\n{e}"
        ))
    });
    tray::run(daemon, camera, config);
    info!("quit");
}
