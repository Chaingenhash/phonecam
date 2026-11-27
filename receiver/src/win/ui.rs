//! Small Win32 helpers shared by the tray and its windows.
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, CreateFontW, GetStockObject, COLOR_BTNFACE, DEFAULT_GUI_FONT, FF_MODERN,
    FIXED_PITCH, FW_BOLD, FW_NORMAL, HBRUSH, HFONT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, PCWSTR};

pub fn hinstance() -> HINSTANCE {
    unsafe {
        GetModuleHandleW(None)
            .map(|m| HINSTANCE(m.0))
            .unwrap_or_default()
    }
}

/// Registers a window class (idempotent: a second registration just fails).
pub fn register_class(name: PCWSTR, proc_: WNDPROC) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc_,
            hInstance: hinstance(),
            hIcon: app_icon(32),
            hIconSm: app_icon(16),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as isize as *mut _),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

/// The embedded icon (resource 1) at `size` px.
pub fn app_icon(size: i32) -> HICON {
    unsafe {
        LoadImageW(
            Some(hinstance()),
            PCWSTR(1 as *const u16),
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default()
    }
}

/// Pixels for `v` at 96 dpi, scaled to `hwnd`'s monitor.
pub fn px(hwnd: HWND, v: i32) -> i32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    v * dpi as i32 / 96
}

/// The system message font (bold or not), for `hwnd`'s DPI.
pub fn ui_font(hwnd: HWND, bold: bool, scale: f32) -> HFONT {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut m = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        if SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            m.cbSize,
            Some(&mut m as *mut _ as *mut _),
            0,
            dpi,
        )
        .is_err()
        {
            return HFONT(GetStockObject(DEFAULT_GUI_FONT).0);
        }
        let mut lf = m.lfMessageFont;
        lf.lfHeight = (lf.lfHeight as f32 * scale) as i32;
        lf.lfWeight = if bold {
            FW_BOLD.0 as i32
        } else {
            FW_NORMAL.0 as i32
        };
        CreateFontIndirectW(&lf)
    }
}

/// Consolas at the message font's size, for the status text.
pub fn mono_font(hwnd: HWND) -> HFONT {
    unsafe {
        CreateFontW(
            -px(hwnd, 13),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            (FIXED_PITCH.0 | FF_MODERN.0) as u32,
            windows_core::w!("Consolas"),
        )
    }
}

/// A child control (`class` e.g. "BUTTON", "STATIC", "EDIT", "LISTBOX").
#[allow(clippy::too_many_arguments)]
pub fn control(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
    font: HFONT,
) -> HWND {
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            &HSTRING::from(text),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
            px(parent, x),
            px(parent, y),
            px(parent, w),
            px(parent, h),
            Some(parent),
            Some(HMENU(id as isize as *mut _)),
            Some(hinstance()),
            None,
        )
        .unwrap_or_default();
        set_font(hwnd, font);
        hwnd
    }
}

pub fn set_font(hwnd: HWND, font: HFONT) {
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
}

pub fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
    }
}

pub fn get_text(hwnd: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(hwnd, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..got])
    }
}

pub fn show(hwnd: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
    }
}

pub fn enable(hwnd: HWND, on: bool) {
    unsafe {
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(hwnd, on);
    }
}

/// A top-level tool window of client size `w`x`h` (96-dpi units), centred
/// on the primary screen, not yet shown.
pub fn top_window(class: PCWSTR, title: &str, w: i32, h: i32) -> HWND {
    unsafe {
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            &HSTRING::from(title),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            100,
            100,
            None,
            None,
            Some(hinstance()),
            None,
        )
        .unwrap_or_default();
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut r = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: px(hwnd, w),
            bottom: px(hwnd, h),
        };
        let _ = windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(
            &mut r,
            style,
            false,
            WINDOW_EX_STYLE::default(),
            dpi,
        );
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let _ = SetWindowPos(
            hwnd,
            None,
            (sw - ww) / 2,
            (sh - wh) / 2,
            ww,
            wh,
            SWP_NOZORDER,
        );
        hwnd
    }
}

/// Brings `hwnd` to the front.
pub fn present(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Moves a value into an LPARAM for `PostMessageW`; [`unbox`] takes it back.
pub fn boxed<T>(v: T) -> LPARAM {
    LPARAM(Box::into_raw(Box::new(v)) as isize)
}

/// # Safety
/// `l` came from [`boxed::<T>`] and is unboxed exactly once.
pub unsafe fn unbox<T>(l: LPARAM) -> T {
    *Box::from_raw(l.0 as *mut T)
}

/// An HWND that may cross threads (only used to post messages back).
#[derive(Clone, Copy)]
pub struct SendHwnd(pub isize);
unsafe impl Send for SendHwnd {}

impl SendHwnd {
    pub fn of(h: HWND) -> SendHwnd {
        SendHwnd(h.0 as isize)
    }
    pub fn post(self, msg: u32, l: LPARAM) -> bool {
        unsafe { PostMessageW(Some(HWND(self.0 as *mut _)), msg, WPARAM(0), l).is_ok() }
    }

    /// Posts `v` boxed (see [`boxed`]); frees it again if the window is gone.
    pub fn post_box<T>(self, msg: u32, v: T) -> bool {
        let l = boxed(v);
        let ok = self.post(msg, l);
        if !ok {
            // SAFETY: `l` came from `boxed::<T>` and was not delivered.
            drop(unsafe { unbox::<T>(l) });
        }
        ok
    }
}
