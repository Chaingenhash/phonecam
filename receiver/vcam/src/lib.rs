//! `phonecam_vcam.dll`: the media source behind the "Phone Camera" virtual
//! camera. Windows' Frame Server loads it (as LocalService, session 0) when an
//! app opens the camera; it serves NV12 frames at 30 fps. Ported from
//! Microsoft's VCamSample (github.com/smourier/VCamSample).
//!
//! Every COM entry point that does real work runs inside [`guard`]: a panic
//! must never unwind into Frame Server.
#![cfg(windows)]
#![allow(non_snake_case)]

mod activate;
mod attrs;
mod frames;
mod log;
mod register;
mod shm;
mod source;
mod stream;

use windows_core::{Error, Result, GUID, HRESULT};

/// `{11febcb2-31db-44ac-8740-bb7bb7a5f2c2}`
pub const CLSID_PHONECAM_VCAM: GUID = GUID::from_u128(0x11febcb2_31db_44ac_8740_bb7bb7a5f2c2);

/// Frame rate offered to apps.
pub const FPS: u32 = 30;

/// `Mutex::lock` that ignores poisoning: a panic caught by [`guard`] must not
/// leave the stream unusable until Frame Server restarts.
pub(crate) trait LockAny<T> {
    fn lock_any(&self) -> std::sync::MutexGuard<'_, T>;
}

impl<T> LockAny<T> for std::sync::Mutex<T> {
    fn lock_any(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Runs `f`, turning a panic into `E_UNEXPECTED` (and a log line).
pub(crate) fn guard<T>(what: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => {
            if let Err(e) = &r {
                log::line(&format!("{what}: {e}"));
            }
            r
        }
        Err(_) => {
            log::line(&format!("{what}: panicked"));
            Err(Error::from_hresult(HRESULT(0x8000_FFFF_u32 as i32)))
        }
    }
}

pub use register::{DllCanUnloadNow, DllGetClassObject, DllRegisterServer, DllUnregisterServer};
