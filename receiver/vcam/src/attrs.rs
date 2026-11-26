//! `IMFAttributes` delegated to an inner attribute store (field `attrs`).
macro_rules! delegate_attributes {
    ($impl_ty:ty) => {
        impl windows::Win32::Media::MediaFoundation::IMFAttributes_Impl for $impl_ty {
            fn GetItem(
                &self,
                k: *const windows_core::GUID,
                v: *mut windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
            ) -> windows_core::Result<()> {
                unsafe { self.attrs.GetItem(k, (!v.is_null()).then_some(v)) }
            }
            fn GetItemType(
                &self,
                k: *const windows_core::GUID,
            ) -> windows_core::Result<windows::Win32::Media::MediaFoundation::MF_ATTRIBUTE_TYPE>
            {
                unsafe { self.attrs.GetItemType(k) }
            }
            fn CompareItem(
                &self,
                k: *const windows_core::GUID,
                v: *const windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
            ) -> windows_core::Result<windows_core::BOOL> {
                unsafe { self.attrs.CompareItem(k, v) }
            }
            fn Compare(
                &self,
                theirs: windows_core::Ref<windows::Win32::Media::MediaFoundation::IMFAttributes>,
                m: windows::Win32::Media::MediaFoundation::MF_ATTRIBUTES_MATCH_TYPE,
            ) -> windows_core::Result<windows_core::BOOL> {
                unsafe { self.attrs.Compare(theirs.as_ref(), m) }
            }
            fn GetUINT32(&self, k: *const windows_core::GUID) -> windows_core::Result<u32> {
                unsafe { self.attrs.GetUINT32(k) }
            }
            fn GetUINT64(&self, k: *const windows_core::GUID) -> windows_core::Result<u64> {
                unsafe { self.attrs.GetUINT64(k) }
            }
            fn GetDouble(&self, k: *const windows_core::GUID) -> windows_core::Result<f64> {
                unsafe { self.attrs.GetDouble(k) }
            }
            fn GetGUID(
                &self,
                k: *const windows_core::GUID,
            ) -> windows_core::Result<windows_core::GUID> {
                unsafe { self.attrs.GetGUID(k) }
            }
            fn GetStringLength(&self, k: *const windows_core::GUID) -> windows_core::Result<u32> {
                unsafe { self.attrs.GetStringLength(k) }
            }
            fn GetString(
                &self,
                k: *const windows_core::GUID,
                buf: windows_core::PWSTR,
                cch: u32,
                len: *mut u32,
            ) -> windows_core::Result<()> {
                if buf.is_null() {
                    return Err(windows::Win32::Foundation::E_POINTER.into());
                }
                unsafe {
                    let s = std::slice::from_raw_parts_mut(buf.0, cch as usize);
                    self.attrs.GetString(k, s, (!len.is_null()).then_some(len))
                }
            }
            fn GetAllocatedString(
                &self,
                k: *const windows_core::GUID,
                v: *mut windows_core::PWSTR,
                len: *mut u32,
            ) -> windows_core::Result<()> {
                unsafe { self.attrs.GetAllocatedString(k, v, len) }
            }
            fn GetBlobSize(&self, k: *const windows_core::GUID) -> windows_core::Result<u32> {
                unsafe { self.attrs.GetBlobSize(k) }
            }
            fn GetBlob(
                &self,
                k: *const windows_core::GUID,
                buf: *mut u8,
                cb: u32,
                size: *mut u32,
            ) -> windows_core::Result<()> {
                if buf.is_null() {
                    return Err(windows::Win32::Foundation::E_POINTER.into());
                }
                unsafe {
                    let s = std::slice::from_raw_parts_mut(buf, cb as usize);
                    self.attrs.GetBlob(k, s, (!size.is_null()).then_some(size))
                }
            }
            fn GetAllocatedBlob(
                &self,
                k: *const windows_core::GUID,
                buf: *mut *mut u8,
                size: *mut u32,
            ) -> windows_core::Result<()> {
                unsafe { self.attrs.GetAllocatedBlob(k, buf, size) }
            }
            fn GetUnknown(
                &self,
                k: *const windows_core::GUID,
                riid: *const windows_core::GUID,
                ppv: *mut *mut core::ffi::c_void,
            ) -> windows_core::Result<()> {
                use windows_core::Interface;
                unsafe {
                    (Interface::vtable(&self.attrs).GetUnknown)(
                        Interface::as_raw(&self.attrs),
                        k,
                        riid,
                        ppv,
                    )
                    .ok()
                }
            }
            fn SetItem(
                &self,
                k: *const windows_core::GUID,
                v: *const windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
            ) -> windows_core::Result<()> {
                unsafe { self.attrs.SetItem(k, v) }
            }
            fn DeleteItem(&self, k: *const windows_core::GUID) -> windows_core::Result<()> {
                unsafe { self.attrs.DeleteItem(k) }
            }
            fn DeleteAllItems(&self) -> windows_core::Result<()> {
                unsafe { self.attrs.DeleteAllItems() }
            }
            fn SetUINT32(&self, k: *const windows_core::GUID, v: u32) -> windows_core::Result<()> {
                unsafe { self.attrs.SetUINT32(k, v) }
            }
            fn SetUINT64(&self, k: *const windows_core::GUID, v: u64) -> windows_core::Result<()> {
                unsafe { self.attrs.SetUINT64(k, v) }
            }
            fn SetDouble(&self, k: *const windows_core::GUID, v: f64) -> windows_core::Result<()> {
                unsafe { self.attrs.SetDouble(k, v) }
            }
            fn SetGUID(
                &self,
                k: *const windows_core::GUID,
                v: *const windows_core::GUID,
            ) -> windows_core::Result<()> {
                unsafe { self.attrs.SetGUID(k, v) }
            }
            fn SetString(
                &self,
                k: *const windows_core::GUID,
                v: &windows_core::PCWSTR,
            ) -> windows_core::Result<()> {
                unsafe { self.attrs.SetString(k, *v) }
            }
            fn SetBlob(
                &self,
                k: *const windows_core::GUID,
                buf: *const u8,
                cb: u32,
            ) -> windows_core::Result<()> {
                if buf.is_null() {
                    return Err(windows::Win32::Foundation::E_POINTER.into());
                }
                unsafe {
                    self.attrs
                        .SetBlob(k, std::slice::from_raw_parts(buf, cb as usize))
                }
            }
            fn SetUnknown(
                &self,
                k: *const windows_core::GUID,
                v: windows_core::Ref<windows_core::IUnknown>,
            ) -> windows_core::Result<()> {
                unsafe { self.attrs.SetUnknown(k, v.as_ref()) }
            }
            fn LockStore(&self) -> windows_core::Result<()> {
                unsafe { self.attrs.LockStore() }
            }
            fn UnlockStore(&self) -> windows_core::Result<()> {
                unsafe { self.attrs.UnlockStore() }
            }
            fn GetCount(&self) -> windows_core::Result<u32> {
                unsafe { self.attrs.GetCount() }
            }
            fn GetItemByIndex(
                &self,
                i: u32,
                k: *mut windows_core::GUID,
                v: *mut windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
            ) -> windows_core::Result<()> {
                unsafe { self.attrs.GetItemByIndex(i, k, (!v.is_null()).then_some(v)) }
            }
            fn CopyAllItems(
                &self,
                dest: windows_core::Ref<windows::Win32::Media::MediaFoundation::IMFAttributes>,
            ) -> windows_core::Result<()> {
                unsafe { self.attrs.CopyAllItems(dest.as_ref()) }
            }
        }
    };
}
pub(crate) use delegate_attributes;

/// A new, empty attribute store.
pub fn new_store() -> windows_core::Result<windows::Win32::Media::MediaFoundation::IMFAttributes> {
    let mut a = None;
    unsafe { windows::Win32::Media::MediaFoundation::MFCreateAttributes(&mut a, 0)? };
    a.ok_or_else(|| windows::Win32::Foundation::E_UNEXPECTED.into())
}
