//! Registers "Phone Camera" with Windows for as long as the app runs, from a
//! thread of its own in the COM multithreaded apartment (the GUI thread is
//! single-threaded, as shell APIs expect).
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use log::{info, warn};
use windows::Win32::Media::MediaFoundation::{
    IMFVirtualCamera, MFCreateVirtualCamera, MFStartup, MFVirtualCameraAccess_CurrentUser,
    MFVirtualCameraLifetime_Session, MFVirtualCameraType_SoftwareCameraSource, MFSTARTUP_NOSOCKET,
    MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows_core::w;

struct VirtualCamera {
    cam: IMFVirtualCamera,
}

impl VirtualCamera {
    /// Registers the camera (session lifetime: it goes away with us). COM
    /// and Media Foundation must be started on this thread.
    fn register() -> windows_core::Result<VirtualCamera> {
        unsafe {
            let cam = MFCreateVirtualCamera(
                MFVirtualCameraType_SoftwareCameraSource,
                MFVirtualCameraLifetime_Session,
                MFVirtualCameraAccess_CurrentUser,
                w!("Phone Camera"),
                w!("{11febcb2-31db-44ac-8740-bb7bb7a5f2c2}"),
                None,
            )?;
            cam.Start(None)?;
            Ok(VirtualCamera { cam })
        }
    }

    /// [`Self::register`], retried for ~10 s: at sign-in (or right after the
    /// Frame Server service restarts) the first attempts can fail.
    fn register_with_retry() -> windows_core::Result<VirtualCamera> {
        let mut last = None;
        for attempt in 1..=10 {
            match VirtualCamera::register() {
                Ok(c) => return Ok(c),
                Err(e) => {
                    warn!("registering the virtual camera failed (attempt {attempt}): {e}");
                    last = Some(e);
                    thread::sleep(Duration::from_secs(1));
                }
            }
        }
        Err(last.unwrap_or_else(windows_core::Error::empty))
    }
}

impl Drop for VirtualCamera {
    fn drop(&mut self) {
        unsafe {
            let _ = self.cam.Remove();
            let _ = self.cam.Shutdown();
        }
    }
}

enum Cmd {
    /// Remove the camera and register it again (new picture size: Windows
    /// then builds a new source).
    Reregister(mpsc::Sender<windows_core::Result<()>>),
    Quit,
}

/// The camera registration, owned by its own MTA thread.
pub struct CameraService {
    tx: mpsc::Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
}

impl CameraService {
    /// Registers the camera; returns once the first registration finished.
    pub fn start() -> windows_core::Result<CameraService> {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                let started = unsafe {
                    CoInitializeEx(None, COINIT_MULTITHREADED)
                        .ok()
                        .and_then(|_| MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET))
                };
                let mut cam = match started.and_then(|_| VirtualCamera::register_with_retry()) {
                    Ok(c) => {
                        let _ = ready_tx.send(Ok(()));
                        Some(c)
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                for cmd in rx {
                    match cmd {
                        Cmd::Reregister(reply) => {
                            cam = None; // Remove first
                            let r = VirtualCamera::register_with_retry().map(|c| {
                                info!("virtual camera registered again");
                                cam = Some(c);
                            });
                            let _ = reply.send(r);
                        }
                        Cmd::Quit => break,
                    }
                }
                drop(cam);
            })
            .map_err(|e| windows_core::Error::new(windows_core::HRESULT(-1), e.to_string()))?;
        ready_rx
            .recv()
            .unwrap_or_else(|_| Err(windows_core::Error::empty()))?;
        Ok(CameraService {
            tx,
            thread: Some(thread),
        })
    }

    /// Registers the camera again; blocks until done.
    pub fn reregister(&self) -> windows_core::Result<()> {
        let (reply, rx) = mpsc::channel();
        if self.tx.send(Cmd::Reregister(reply)).is_err() {
            return Err(windows_core::Error::empty());
        }
        rx.recv()
            .unwrap_or_else(|_| Err(windows_core::Error::empty()))
    }
}

impl Drop for CameraService {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
