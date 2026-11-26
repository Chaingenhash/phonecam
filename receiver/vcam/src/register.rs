//! DLL exports: class factory and self-registration (HKLM, as Frame Server
//! requires).
use std::ffi::c_void;

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_POINTER, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows_core::{
    implement, IUnknown, Interface, Ref, Result, BOOL, GUID, HRESULT, HSTRING, PCWSTR,
};

use crate::activate::Activator;
use crate::{guard, log, CLSID_PHONECAM_VCAM};

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> Result<()> {
        guard("CreateInstance", || {
            if ppv.is_null() {
                return Err(E_POINTER.into());
            }
            unsafe { *ppv = std::ptr::null_mut() };
            if outer.is_some() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let act: windows::Win32::Media::MediaFoundation::IMFActivate = Activator::new()?.into();
            unsafe { act.query(riid, ppv).ok() }
        })
    }
    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

#[no_mangle]
pub extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    guard("DllGetClassObject", || {
        if clsid.is_null() || ppv.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *ppv = std::ptr::null_mut() };
        if unsafe { *clsid } != CLSID_PHONECAM_VCAM {
            return Err(CLASS_E_CLASSNOTAVAILABLE.into());
        }
        log::line("DllGetClassObject");
        let f: IClassFactory = Factory.into();
        unsafe { f.query(riid, ppv).ok() }
    })
    .map_or_else(|e| e.code(), |_| S_OK)
}

/// The DLL stays loaded for the life of the process: simpler than tracking
/// every object Frame Server may still hold.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

fn module_path() -> Result<String> {
    let mut module = HMODULE::default();
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(module_path as *const () as *const u16),
            &mut module,
        )?;
        let mut buf = [0u16; 1024];
        let n = GetModuleFileNameW(Some(module), &mut buf) as usize;
        Ok(String::from_utf16_lossy(&buf[..n]))
    }
}

fn clsid_key() -> String {
    format!("Software\\Classes\\CLSID\\{{{:?}}}", CLSID_PHONECAM_VCAM)
}

fn set_sz(key: HKEY, name: Option<&str>, value: &str) -> Result<()> {
    let data: Vec<u8> = value
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let name = name.map(HSTRING::from);
    let pname = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    unsafe { RegSetValueExW(key, pname, None, REG_SZ, Some(&data)).ok() }
}

#[no_mangle]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    guard("DllRegisterServer", || {
        let path = module_path()?;
        let sub = HSTRING::from(format!("{}\\InprocServer32", clsid_key()));
        let mut key = HKEY::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                &sub,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut key,
                None,
            )
            .ok()?;
        }
        let r = set_sz(key, None, &path).and_then(|_| set_sz(key, Some("ThreadingModel"), "Both"));
        unsafe {
            let _ = RegCloseKey(key);
        }
        log::line(&format!("registered {path}"));
        r
    })
    .map_or_else(|e| e.code(), |_| S_OK)
}

#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    let key = HSTRING::from(clsid_key());
    let r = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, &key) };
    log::line("unregistered");
    if r.is_ok() {
        S_OK
    } else {
        r.to_hresult()
    }
}
