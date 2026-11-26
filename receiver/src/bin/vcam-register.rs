//! Dev tool (Windows): register the "Phone Camera" virtual camera for this
//! session, keep it for N seconds (default 600), then remove it.
//! `vcam-register.exe [seconds]`

#[cfg(not(windows))]
fn main() {
    eprintln!("vcam-register only runs on Windows");
}

#[cfg(windows)]
fn main() -> windows_core::Result<()> {
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows_core::w;

    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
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
        println!("Phone Camera registered for {secs} s");
        std::thread::sleep(std::time::Duration::from_secs(secs));
        cam.Remove()?;
        println!("removed");
    }
    Ok(())
}
