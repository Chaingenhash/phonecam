//! The single video stream (`IMFMediaStream2`).
use std::sync::Mutex;

use windows::Win32::Foundation::{E_POINTER, S_OK};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, IKsControl_Impl, KSIDENTIFIER, PINNAME_VIDEO_CAPTURE,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows_core::{implement, Interface, Ref, Result, GUID, HRESULT};

use crate::attrs::{delegate_attributes, new_store};
use crate::{frames, guard, log, FPS};

/// `ERROR_SET_NOT_FOUND` as an HRESULT: "no such property set".
const SET_NOT_FOUND: HRESULT = HRESULT(0x8007_0492_u32 as i32);

struct State {
    state: MF_STREAM_STATE,
    queue: Option<IMFMediaEventQueue>,
    source: Option<IMFMediaSource>,
    allocator: Option<IMFVideoSampleAllocatorEx>,
    feed: frames::Feed,
    buf: Vec<u8>,
    /// When the last sample went out (pacing).
    last: Option<std::time::Instant>,
    /// Samples delivered since the stream started (diagnostics).
    delivered: u64,
}

#[implement(IMFMediaStream2, IKsControl, IMFAttributes)]
pub struct Stream {
    attrs: IMFAttributes,
    descriptor: IMFStreamDescriptor,
    width: u32,
    height: u32,
    st: Mutex<State>,
}

delegate_attributes!(Stream_Impl);

fn video_type(w: u32, h: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, ((FPS as u64) << 32) | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
        t.SetUINT32(&MF_MT_DEFAULT_STRIDE, w)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        t.SetUINT32(&MF_MT_AVG_BITRATE, w * h * 3 / 2 * 8 * FPS)?;
        Ok(t)
    }
}

impl Stream {
    pub fn new(width: u32, height: u32) -> Result<Stream> {
        let attrs = new_store()?;
        unsafe {
            attrs.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
            attrs.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
            attrs.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
            attrs.SetUINT32(
                &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                MFFrameSourceTypes_Color.0 as u32,
            )?;
            let t = video_type(width, height)?;
            let descriptor = MFCreateStreamDescriptor(0, &[Some(t.clone())])?;
            descriptor.GetMediaTypeHandler()?.SetCurrentMediaType(&t)?;
            Ok(Stream {
                attrs,
                descriptor,
                width,
                height,
                st: Mutex::new(State {
                    state: MF_STREAM_STATE_STOPPED,
                    queue: Some(MFCreateEventQueue()?),
                    source: None,
                    allocator: None,
                    feed: frames::Feed::new(),
                    last: None,
                    delivered: 0,
                    buf: Vec::new(),
                }),
            })
        }
    }

    pub fn set_source(&self, source: IMFMediaSource) {
        if let Ok(mut st) = self.st.lock() {
            st.source = Some(source);
        }
    }

    pub fn descriptor(&self) -> IMFStreamDescriptor {
        self.descriptor.clone()
    }

    pub fn set_allocator(&self, a: &windows_core::IUnknown) -> Result<()> {
        let mut st = self
            .st
            .lock()
            .map_err(|_| windows::Win32::Foundation::E_UNEXPECTED)?;
        st.allocator = Some(a.cast()?);
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        self.st
            .lock()
            .map(|s| s.state != MF_STREAM_STATE_STOPPED)
            .unwrap_or(false)
    }

    pub fn start(&self, media_type: Option<&IMFMediaType>) -> Result<()> {
        let mut st = self
            .st
            .lock()
            .map_err(|_| windows::Win32::Foundation::E_UNEXPECTED)?;
        let (Some(queue), Some(alloc)) = (st.queue.clone(), st.allocator.clone()) else {
            return Err(MF_E_SHUTDOWN.into());
        };
        let t = match media_type {
            Some(t) => t.clone(),
            None => unsafe {
                self.descriptor
                    .GetMediaTypeHandler()?
                    .GetCurrentMediaType()?
            },
        };
        unsafe {
            alloc.InitializeSampleAllocator(10, &t)?;
            queue.QueueEventParamVar(
                MEStreamStarted.0 as u32,
                &GUID::zeroed(),
                S_OK,
                std::ptr::null(),
            )?;
        }
        st.state = MF_STREAM_STATE_RUNNING;
        st.last = None;
        st.delivered = 0;
        frames::set_consumers(1);
        log::line(&format!("stream start {}x{}", self.width, self.height));
        Ok(())
    }

    pub fn stop(&self) -> Result<()> {
        let mut st = self
            .st
            .lock()
            .map_err(|_| windows::Win32::Foundation::E_UNEXPECTED)?;
        let (Some(queue), Some(alloc)) = (st.queue.clone(), st.allocator.clone()) else {
            return Err(MF_E_SHUTDOWN.into());
        };
        unsafe {
            alloc.UninitializeSampleAllocator()?;
            queue.QueueEventParamVar(
                MEStreamStopped.0 as u32,
                &GUID::zeroed(),
                S_OK,
                std::ptr::null(),
            )?;
        }
        st.state = MF_STREAM_STATE_STOPPED;
        frames::set_consumers(0);
        log::line("stream stop");
        Ok(())
    }

    pub fn shutdown(&self) {
        if let Ok(mut st) = self.st.lock() {
            if let Some(q) = st.queue.take() {
                let _ = unsafe { q.Shutdown() };
            }
            st.source = None;
            st.allocator = None;
            st.state = MF_STREAM_STATE_STOPPED;
        }
        frames::set_consumers(0);
    }

    fn queue(&self) -> Result<IMFMediaEventQueue> {
        self.st
            .lock()
            .ok()
            .and_then(|s| s.queue.clone())
            .ok_or_else(|| MF_E_SHUTDOWN.into())
    }

    /// One frame into an allocator sample.
    fn produce(&self, token: Option<&windows_core::IUnknown>) -> Result<()> {
        let mut st = self
            .st
            .lock()
            .map_err(|_| windows::Win32::Foundation::E_UNEXPECTED)?;
        let (Some(queue), Some(alloc)) = (st.queue.clone(), st.allocator.clone()) else {
            return Err(MF_E_SHUTDOWN.into());
        };
        let (w, h) = (self.width as usize, self.height as usize);
        let st = &mut *st;
        // Frame Server asks for the next sample as soon as one is delivered:
        // hold each one until its 1/30 s slot, like a real sensor.
        let period = std::time::Duration::from_micros(1_000_000 / FPS as u64);
        if let Some(last) = st.last {
            let due = last + period;
            let now = std::time::Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            }
            st.last = Some(due.max(now - period));
        } else {
            st.last = Some(std::time::Instant::now());
        }
        st.buf.resize(w * h * 3 / 2, 0);
        st.feed.next(w, h, &mut st.buf);
        unsafe {
            let sample = alloc.AllocateSample()?;
            sample.SetSampleTime(MFGetSystemTime())?;
            sample.SetSampleDuration(10_000_000 / FPS as i64)?;
            let buffer = sample.GetBufferByIndex(0)?;
            let b2: IMF2DBuffer2 = buffer.cast()?;
            let (mut scan0, mut pitch, mut start, mut len) =
                (std::ptr::null_mut(), 0i32, std::ptr::null_mut(), 0u32);
            b2.Lock2DSize(
                MF2DBuffer_LockFlags_Write,
                &mut scan0,
                &mut pitch,
                &mut start,
                &mut len,
            )?;
            copy_nv12(&st.buf, w, h, scan0, pitch as isize);
            b2.Unlock2D()?;
            if let Some(t) = token {
                sample.SetUnknown(&MFSampleExtension_Token, t)?;
            }
            queue.QueueEventParamUnk(MEMediaSample.0 as u32, &GUID::zeroed(), S_OK, &sample)?;
        }
        st.delivered += 1;
        if st.delivered <= 3 || st.delivered % 300 == 0 {
            log::line(&format!("sample {} delivered", st.delivered));
        }
        Ok(())
    }
}

/// Copy a packed NV12 frame (rows of `w`) into a locked 2D buffer with
/// `pitch` (the UV plane follows `h` rows of the Y plane, same pitch).
unsafe fn copy_nv12(src: &[u8], w: usize, h: usize, scan0: *mut u8, pitch: isize) {
    if scan0.is_null() || pitch.unsigned_abs() < w {
        return;
    }
    for (row, line) in src.chunks_exact(w).take(h + h / 2).enumerate() {
        std::ptr::copy_nonoverlapping(line.as_ptr(), scan0.offset(row as isize * pitch), w);
    }
}

impl IMFMediaEventGenerator_Impl for Stream_Impl {
    fn GetEvent(&self, flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        // Not under the lock: a blocking GetEvent would hold it forever.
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

impl IMFMediaStream_Impl for Stream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        self.st
            .lock()
            .ok()
            .and_then(|s| s.source.clone())
            .ok_or_else(|| MF_E_SHUTDOWN.into())
    }
    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        Ok(self.descriptor.clone())
    }
    fn RequestSample(&self, token: Ref<windows_core::IUnknown>) -> Result<()> {
        guard("RequestSample", || self.produce(token.as_ref()))
    }
}

impl IMFMediaStream2_Impl for Stream_Impl {
    fn SetStreamState(&self, value: MF_STREAM_STATE) -> Result<()> {
        log::line(&format!("SetStreamState {}", value.0));
        guard("SetStreamState", || {
            let cur = self
                .st
                .lock()
                .map(|s| s.state)
                .unwrap_or(MF_STREAM_STATE_STOPPED);
            if cur == value {
                return Ok(());
            }
            match value {
                MF_STREAM_STATE_PAUSED if cur == MF_STREAM_STATE_RUNNING => {
                    if let Ok(mut s) = self.st.lock() {
                        s.state = value;
                    }
                    Ok(())
                }
                MF_STREAM_STATE_RUNNING => self.start(None),
                MF_STREAM_STATE_STOPPED => self.stop(),
                _ => Err(MF_E_INVALID_STATE_TRANSITION.into()),
            }
        })
    }
    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        Ok(self
            .st
            .lock()
            .map(|s| s.state)
            .unwrap_or(MF_STREAM_STATE_STOPPED))
    }
}

impl IKsControl_Impl for Stream_Impl {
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
