//! phonecam.exe's end of `Global\phonecam-frames` (created by the DLL).
use frameshare::{Shared, SECTION_BYTES};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_MAPPED_VIEW_ADDRESS,
};
use windows_core::w;

/// An open view of the section.
pub struct SharedMap {
    shared: Shared,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    handle: HANDLE,
}

// SAFETY: the view is only accessed through `Shared` (atomics + copies).
unsafe impl Send for SharedMap {}

impl SharedMap {
    /// Opens the section if the DLL has created it.
    pub fn open() -> windows_core::Result<SharedMap> {
        unsafe {
            let handle = OpenFileMappingW(
                (FILE_MAP_READ | FILE_MAP_WRITE).0,
                false,
                w!("Global\\phonecam-frames"),
            )?;
            let view = MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SECTION_BYTES);
            if view.Value.is_null() {
                let e = windows_core::Error::from_thread();
                let _ = CloseHandle(handle);
                return Err(e);
            }
            Ok(SharedMap {
                shared: Shared::from_raw(view.Value as *mut u8),
                view,
                handle,
            })
        }
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }
}

impl Drop for SharedMap {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Milliseconds since boot (same clock as the DLL's heartbeat).
pub fn now_ms() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}
