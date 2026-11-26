//! "Status…": the `phonecam status` text, refreshed every second.
use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{w, HSTRING};

use super::logging::log_dir;
use super::ui;

const ID_LOGS: i32 = 101;
const ID_CLOSE: i32 = 102;
const CLASS: windows_core::PCWSTR = w!("phonecam-status");

struct State {
    hwnd: HWND,
    edit: HWND,
    shown: String,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Opens the window (or brings it forward) showing `text`.
pub fn open(text: &str) {
    if let Some(h) = STATE.with_borrow(|s| s.as_ref().map(|s| s.hwnd)) {
        ui::present(h);
        refresh(text);
        return;
    }
    ui::register_class(CLASS, Some(wndproc));
    let hwnd = ui::top_window(CLASS, "phonecam status", 600, 196);
    let font = ui::ui_font(hwnd, false, 1.0);
    let edit = ui::control(
        hwnd,
        w!("EDIT"),
        "",
        (WS_BORDER.0 | WS_VSCROLL.0) | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
        12,
        12,
        576,
        132,
        0,
        ui::mono_font(hwnd),
    );
    ui::control(
        hwnd,
        w!("BUTTON"),
        "Open log folder",
        0,
        12,
        156,
        140,
        28,
        ID_LOGS,
        font,
    );
    ui::control(
        hwnd,
        w!("BUTTON"),
        "Close",
        BS_DEFPUSHBUTTON as u32,
        492,
        156,
        96,
        28,
        ID_CLOSE,
        font,
    );
    STATE.set(Some(State {
        hwnd,
        edit,
        shown: String::new(),
    }));
    refresh(text);
    ui::present(hwnd);
}

/// New text, if the window is open (only repainted when it changed).
pub fn refresh(text: &str) {
    STATE.with_borrow_mut(|s| {
        if let Some(s) = s.as_mut() {
            let crlf = text.trim_end().replace('\n', "\r\n");
            if crlf != s.shown {
                ui::set_text(s.edit, &crlf);
                s.shown = crlf;
            }
        }
    });
}

pub fn is_open() -> bool {
    STATE.with_borrow(|s| s.is_some())
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_COMMAND => {
                match (wp.0 & 0xffff) as i32 {
                    ID_LOGS => {
                        let dir = HSTRING::from(log_dir().as_os_str());
                        ShellExecuteW(None, w!("open"), &dir, None, None, SW_SHOWNORMAL);
                    }
                    ID_CLOSE => {
                        let _ = DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                STATE.set(None);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
