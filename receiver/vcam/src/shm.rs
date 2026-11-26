//! The DLL's end of `Global\phonecam-frames`: created here (Frame Server runs
//! as LocalService, which may create global objects) with a DACL that lets
//! the interactive user's phonecam.exe open it.
use std::sync::OnceLock;

use frameshare::{Shared, SECTION_BYTES};
use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL, INVALID_HANDLE_VALUE};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, FILE_MAP_ALL_ACCESS, PAGE_READWRITE,
};
use windows_core::{w, Result};

use crate::log;

/// SYSTEM and LocalService: all; interactive users: read/write.
const SDDL: windows_core::PCWSTR = w!("D:(A;;GA;;;SY)(A;;GA;;;LS)(A;;GRGW;;;IU)");

struct Mapping {
    shared: Shared,
    _handle: HANDLE,
}

// SAFETY: the handle is only kept open; the view is accessed through atomics.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

static MAPPING: OnceLock<Option<Mapping>> = OnceLock::new();

fn create() -> Result<Mapping> {
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(SDDL, SDDL_REVISION_1, &mut sd, None)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let h = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            Some(&sa),
            PAGE_READWRITE,
            0,
            SECTION_BYTES as u32,
            w!("Global\\phonecam-frames"),
        );
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        let h = h?;
        let view = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, SECTION_BYTES);
        if view.Value.is_null() {
            return Err(windows_core::Error::from_thread());
        }
        let shared = Shared::from_raw(view.Value as *mut u8);
        shared.init();
        Ok(Mapping { shared, _handle: h })
    }
}

/// The section, created on first use; `None` (logged once) if that failed.
pub fn shared() -> Option<&'static Shared> {
    MAPPING
        .get_or_init(|| match create() {
            Ok(m) => {
                log::line("shared memory ready");
                Some(m)
            }
            Err(e) => {
                log::line(&format!("shared memory unavailable: {e}"));
                None
            }
        })
        .as_ref()
        .map(|m| &m.shared)
}

pub fn now_ms() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}
