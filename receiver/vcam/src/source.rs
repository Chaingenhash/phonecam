//! The media source (`IMFMediaSourceEx`) with its one stream.
use std::sync::Mutex;

use windows::Win32::Foundation::{E_INVALIDARG, E_POINTER, S_OK};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, IKsControl_Impl, KSCAMERAPROFILE_Legacy, KSIDENTIFIER,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows_core::{implement, w, ComObject, Interface, Ref, Result, BOOL, GUID, HRESULT};

use crate::attrs::{delegate_attributes, new_store};
use crate::stream::Stream;
use crate::{frames, guard, log};

const SET_NOT_FOUND: HRESULT = HRESULT(0x8007_0492_u32 as i32);

#[implement(
    IMFMediaSourceEx,
    IMFGetService,
    IKsControl,
    IMFSampleAllocatorControl,
    IMFAttributes
)]
pub struct Source {
    attrs: IMFAttributes,
    stream: ComObject<Stream>,
    descriptor: IMFPresentationDescriptor,
    queue: Mutex<Option<IMFMediaEventQueue>>,
}

delegate_attributes!(Source_Impl);

impl Source {
    /// The source, its stream wired back to it. `activator` attributes are
    /// copied in (Frame Server sets some on the activator).
    pub fn create(activator: &IMFAttributes) -> Result<ComObject<Source>> {
        let attrs = new_store()?;
        let (w, h) = frames::output_size();
        log::line(&format!("source create {w}x{h}"));
        unsafe {
            activator.CopyAllItems(&attrs)?;
            let profiles = MFCreateSensorProfileCollection()?;
            let p =
                MFCreateSensorProfile(&KSCAMERAPROFILE_Legacy, 0, windows_core::PCWSTR::null())?;
            p.AddProfileFilter(0, w!("((RES==;FRT<=30,1;SUT==))"))?;
            profiles.AddProfile(&p)?;
            attrs.SetUnknown(&MF_DEVICEMFT_SENSORPROFILE_COLLECTION, &profiles)?;
        }
        let stream = ComObject::new(Stream::new(w, h)?);
        let descriptor =
            unsafe { MFCreatePresentationDescriptor(Some(&[Some(stream.descriptor())]))? };
        let source = Source {
            attrs,
            stream: stream.clone(),
            descriptor,
            queue: Mutex::new(Some(unsafe { MFCreateEventQueue()? })),
        };
        let obj = ComObject::new(source);
        let ex: IMFMediaSourceEx = obj.to_interface();
        stream.set_source(ex.cast()?);
        Ok(obj)
    }

    /// After `Shutdown` the source answers MF_E_SHUTDOWN to everything.
    pub fn is_shut_down(&self) -> bool {
        self.queue.lock().map(|q| q.is_none()).unwrap_or(true)
    }

    fn queue(&self) -> Result<IMFMediaEventQueue> {
        self.queue
            .lock()
            .ok()
            .and_then(|q| q.clone())
            .ok_or_else(|| MF_E_SHUTDOWN.into())
    }

    fn start(&self, pd: &IMFPresentationDescriptor) -> Result<()> {
        let queue = self.queue()?;
        unsafe {
            if pd.GetStreamDescriptorCount()? != 1 {
                return Err(E_INVALIDARG.into());
            }
            let mut selected = BOOL(0);
            let mut desc = None;
            pd.GetStreamDescriptorByIndex(0, &mut selected, &mut desc)?;
            let desc = desc.ok_or(E_POINTER)?;
            let running = self.stream.is_running();
            log::line(&format!(
                "Source::Start selected={} running={running}",
                selected.as_bool()
            ));
            if selected.as_bool() && !running {
                self.descriptor.SelectStream(0)?;
                let unk: windows_core::IUnknown = self.stream.to_interface();
                queue.QueueEventParamUnk(MENewStream.0 as u32, &GUID::zeroed(), S_OK, &unk)?;
                let t = desc.GetMediaTypeHandler()?.GetCurrentMediaType()?;
                self.stream.start(Some(&t))?;
            } else if !selected.as_bool() && running {
                self.descriptor.DeselectStream(0)?;
                self.stream.stop()?;
            }
            let time = PROPVARIANT::from(MFGetSystemTime());
            queue.QueueEventParamVar(MESourceStarted.0 as u32, &GUID::zeroed(), S_OK, &time)?;
        }
        log::line("source start");
        Ok(())
    }
}

impl IMFMediaEventGenerator_Impl for Source_Impl {
    fn GetEvent(&self, flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        unsafe { self.queue()?.GetEvent(flags.0) }
    }
    fn BeginGetEvent(
        &self,
        cb: Ref<IMFAsyncCallback>,
        state: Ref<windows_core::IUnknown>,
    ) -> Result<()> {
        unsafe { self.queue()?.BeginGetEvent(cb.as_ref(), state.as_ref()) }
    }
    fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        unsafe { self.queue()?.EndGetEvent(result.as_ref()) }
    }
    fn QueueEvent(
        &self,
        met: u32,
        ext: *const GUID,
        hr: HRESULT,
        v: *const PROPVARIANT,
    ) -> Result<()> {
        unsafe { self.queue()?.QueueEventParamVar(met, ext, hr, v) }
    }
}

impl IMFMediaSource_Impl for Source_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }
    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        self.queue()?;
        unsafe { self.descriptor.Clone() }
    }
    fn Start(
        &self,
        pd: Ref<IMFPresentationDescriptor>,
        fmt: *const GUID,
        pos: *const PROPVARIANT,
    ) -> Result<()> {
        guard("Source::Start", || {
            let pd = pd.ok()?;
            if pos.is_null() {
                return Err(E_POINTER.into());
            }
            if !fmt.is_null() && unsafe { *fmt } != GUID::zeroed() {
                return Err(E_INVALIDARG.into());
            }
            self.start(pd)
        })
    }
    fn Stop(&self) -> Result<()> {
        guard("Source::Stop", || {
            let queue = self.queue()?;
            unsafe {
                if self.stream.is_running() {
                    self.stream.stop()?;
                }
                self.descriptor.DeselectStream(0)?;
                let time = PROPVARIANT::from(MFGetSystemTime());
                queue.QueueEventParamVar(MESourceStopped.0 as u32, &GUID::zeroed(), S_OK, &time)?;
            }
            log::line("source stop");
            Ok(())
        })
    }
    fn Pause(&self) -> Result<()> {
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }
    fn Shutdown(&self) -> Result<()> {
        guard("Source::Shutdown", || {
            let q = self.queue.lock().ok().and_then(|mut q| q.take());
            let Some(q) = q else {
                return Err(MF_E_SHUTDOWN.into());
            };
            let _ = unsafe { q.Shutdown() };
            self.stream.shutdown();
            log::line("source shutdown");
            Ok(())
        })
    }
}

impl IMFMediaSourceEx_Impl for Source_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        Ok(self.attrs.clone())
    }
    fn GetStreamAttributes(&self, id: u32) -> Result<IMFAttributes> {
        if id != 0 {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        Ok(self.stream.to_interface())
    }
    fn SetD3DManager(&self, _manager: Ref<windows_core::IUnknown>) -> Result<()> {
        // CPU samples only: frames come from shared memory.
        Ok(())
    }
}

impl IMFGetService_Impl for Source_Impl {
    fn GetService(
        &self,
        _: *const GUID,
        _: *const GUID,
        _: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}

impl IMFSampleAllocatorControl_Impl for Source_Impl {
    fn SetDefaultAllocator(&self, id: u32, allocator: Ref<windows_core::IUnknown>) -> Result<()> {
        if id != 0 {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        self.stream.set_allocator(allocator.ok()?)
    }
    fn GetAllocatorUsage(
        &self,
        id: u32,
        input: *mut u32,
        usage: *mut MFSampleAllocatorUsage,
    ) -> Result<()> {
        if input.is_null() || usage.is_null() {
            return Err(E_POINTER.into());
        }
        if id != 0 {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        unsafe {
            *input = id;
            *usage = MFSampleAllocatorUsage_UsesProvidedAllocator;
        }
        Ok(())
    }
}

impl IKsControl_Impl for Source_Impl {
    fn KsProperty(
        &self,
        p: *const KSIDENTIFIER,
        _: u32,
        _: *mut core::ffi::c_void,
        _: u32,
        ret: *mut u32,
    ) -> Result<()> {
        if p.is_null() || ret.is_null() {
            return Err(E_POINTER.into());
        }
        Err(SET_NOT_FOUND.into())
    }
    fn KsMethod(
        &self,
        m: *const KSIDENTIFIER,
        _: u32,
        _: *mut core::ffi::c_void,
        _: u32,
        ret: *mut u32,
    ) -> Result<()> {
        if m.is_null() || ret.is_null() {
            return Err(E_POINTER.into());
        }
        Err(SET_NOT_FOUND.into())
    }
    fn KsEvent(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut core::ffi::c_void,
        _: u32,
        ret: *mut u32,
    ) -> Result<()> {
        if ret.is_null() {
            return Err(E_POINTER.into());
        }
        Err(SET_NOT_FOUND.into())
    }
}
