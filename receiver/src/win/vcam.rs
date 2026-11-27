//! Registers "Phone Camera" with Windows for as long as the app runs.
use windows::Win32::Media::MediaFoundation::{
    IMFVirtualCamera, MFCreateVirtualCamera, MFStartup, MFVirtualCameraAccess_CurrentUser,
    MFVirtualCameraLifetime_Session, MFVirtualCameraType_SoftwareCameraSource, MFSTARTUP_NOSOCKET,
    MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows_core::w;

pub struct VirtualCamera {
    cam: IMFVirtualCamera,
}

impl VirtualCamera {
    /// Initialises COM (multithreaded) and Media Foundation on this thread
    /// and registers the camera (session lifetime: it goes away with us).
    pub fn register() -> windows_core::Result<VirtualCamera> {
        unsafe {
            // A second registration (new picture size) finds COM and MF
            // already started on this thread; both calls are reference counted.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)?;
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
}

impl Drop for VirtualCamera {
    fn drop(&mut self) {
        unsafe {
            let _ = self.cam.Remove();
            let _ = self.cam.Shutdown();
        }
    }
}
