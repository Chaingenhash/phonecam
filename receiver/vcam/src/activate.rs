//! The activator Frame Server creates through the class factory.
use std::sync::Mutex;

use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Media::MediaFoundation::*;
use windows_core::{implement, ComObject, Interface, Result, GUID};

use crate::attrs::{delegate_attributes, new_store};
use crate::source::Source;
use crate::{guard, log, CLSID_PHONECAM_VCAM};

#[implement(IMFActivate)]
pub struct Activator {
    attrs: IMFAttributes,
    source: Mutex<Option<ComObject<Source>>>,
}

delegate_attributes!(Activator_Impl);

impl Activator {
    pub fn new() -> Result<Activator> {
        let attrs = new_store()?;
        unsafe {
            attrs.SetUINT32(&MF_VIRTUALCAMERA_PROVIDE_ASSOCIATED_CAMERA_SOURCES, 1)?;
            attrs.SetGUID(&MFT_TRANSFORM_CLSID_Attribute, &CLSID_PHONECAM_VCAM)?;
        }
        Ok(Activator {
            attrs,
            source: Mutex::new(None),
        })
    }
}

impl IMFActivate_Impl for Activator_Impl {
    fn ActivateObject(&self, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> Result<()> {
        guard("ActivateObject", || {
            if ppv.is_null() {
                return Err(E_POINTER.into());
            }
            unsafe { *ppv = std::ptr::null_mut() };
            let mut slot = self
                .source
                .lock()
                .map_err(|_| windows::Win32::Foundation::E_UNEXPECTED)?;
            // A source Frame Server shut down earlier is dead: build a new one.
            if slot.as_ref().is_none_or(|s| s.is_shut_down()) {
                *slot = Some(Source::create(&self.attrs)?);
            }
            let src: IMFMediaSourceEx = slot.as_ref().ok_or(E_POINTER)?.to_interface();
            unsafe { src.query(riid, ppv).ok() }
        })
    }
    fn ShutdownObject(&self) -> Result<()> {
        log::line("activator shutdown");
        Ok(())
    }
    fn DetachObject(&self) -> Result<()> {
        if let Ok(mut s) = self.source.lock() {
            *s = None;
        }
        Ok(())
    }
}
