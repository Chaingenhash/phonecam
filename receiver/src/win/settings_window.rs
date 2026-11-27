//! "Settings…": picture size, horizon lock, smoothing, quality, phone address.
use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, TBM_SETPOS, TBM_SETRANGE,
    TRACKBAR_CLASSW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::w;

use super::ui;
use crate::config::{config_path, load_config, save_config};
use crate::desktop::{ApplyWhen, Quality, Settings, SIZES};

/// `TBM_GETPOS` (WM_USER): not in windows-rs.
const TBM_GETPOS: u32 = WM_USER;
const ID_720: i32 = 301;
const ID_1080: i32 = 302;
const ID_LEVEL: i32 = 303;
const ID_SMOOTH: i32 = 304;
const ID_LOWER: i32 = 306;
const ID_NORMAL: i32 = 307;
const ID_HIGH: i32 = 308;
const ID_ADVANCED: i32 = 310;
const ID_SAVE: i32 = 312;
const ID_CANCEL: i32 = 313;
const CLASS: windows_core::PCWSTR = w!("phonecam-settings");

#[derive(Clone, Copy)]
struct State {
    hwnd: HWND,
    r720: HWND,
    r1080: HWND,
    level: HWND,
    smooth: HWND,
    smooth_label: HWND,
    quality: [HWND; 3],
    adv_label: HWND,
    phone: HWND,
    message: HWND,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn check(h: HWND, on: bool) {
    unsafe {
        SendMessageW(h, BM_SETCHECK, Some(WPARAM(on as usize)), None);
    }
}

fn checked(h: HWND) -> bool {
    unsafe { SendMessageW(h, BM_GETCHECK, None, None).0 == 1 }
}

fn smooth_text(tenths: isize) -> String {
    format!("{:.1} s", tenths as f32 / 10.0)
}

/// Opens the window (or brings it forward) with the saved settings.
pub fn open() {
    if let Some(h) = STATE.with_borrow(|s| s.as_ref().map(|s| s.hwnd)) {
        ui::present(h);
        return;
    }
    let cfg = config_path()
        .and_then(|p| load_config(&p))
        .unwrap_or_default();
    let s = Settings::from_config(&cfg);
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
    }
    ui::register_class(CLASS, Some(wndproc));
    let hwnd = ui::top_window(CLASS, "phonecam settings", 460, 336);
    let f = ui::ui_font(hwnd, false, 1.0);
    let label = |t: &str, y: i32| ui::control(hwnd, w!("STATIC"), t, 0, 16, y + 3, 110, 22, 0, f);
    let radio = |t: &str, x: i32, y: i32, wd: i32, id: i32, first: bool| {
        let group = if first { WS_GROUP.0 | WS_TABSTOP.0 } else { 0 };
        ui::control(
            hwnd,
            w!("BUTTON"),
            t,
            group | BS_AUTORADIOBUTTON as u32,
            x,
            y,
            wd,
            24,
            id,
            f,
        )
    };
    label("Picture size", 16);
    let r720 = radio("1280 × 720", 130, 16, 120, ID_720, true);
    let r1080 = radio("1920 × 1080", 260, 16, 130, ID_1080, false);
    label("Horizon lock", 52);
    let level = ui::control(
        hwnd,
        w!("BUTTON"),
        "Keep the picture level",
        WS_GROUP.0 | WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
        130,
        52,
        240,
        24,
        ID_LEVEL,
        f,
    );
    label("   Smoothing", 86);
    let smooth = ui::control(
        hwnd,
        TRACKBAR_CLASSW,
        "",
        WS_TABSTOP.0,
        126,
        84,
        240,
        30,
        ID_SMOOTH,
        f,
    );
    let smooth_label = ui::control(hwnd, w!("STATIC"), "", 0, 372, 89, 70, 22, 0, f);
    label("Quality", 126);
    let quality = [
        radio("Lower", 130, 126, 80, ID_LOWER, true),
        radio("Normal", 214, 126, 90, ID_NORMAL, false),
        radio("High", 308, 126, 80, ID_HIGH, false),
    ];
    ui::control(
        hwnd,
        w!("BUTTON"),
        "Advanced ▸",
        WS_GROUP.0 | WS_TABSTOP.0,
        16,
        162,
        110,
        26,
        ID_ADVANCED,
        f,
    );
    let adv_label = ui::control(
        hwnd,
        w!("STATIC"),
        "Phone address (blank = find it automatically)",
        0,
        16,
        196,
        420,
        22,
        0,
        f,
    );
    let phone = ui::control(
        hwnd,
        w!("EDIT"),
        &s.phone,
        WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
        16,
        218,
        240,
        24,
        0,
        f,
    );
    // Own row, full width: room for the address error in two lines.
    let message = ui::control(hwnd, w!("STATIC"), "", 0, 16, 250, 428, 40, 0, f);
    ui::control(
        hwnd,
        w!("BUTTON"),
        "Save",
        WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
        248,
        296,
        96,
        28,
        ID_SAVE,
        f,
    );
    ui::control(
        hwnd,
        w!("BUTTON"),
        "Cancel",
        WS_TABSTOP.0,
        352,
        296,
        96,
        28,
        ID_CANCEL,
        f,
    );

    check(if s.size == SIZES[1] { r1080 } else { r720 }, true);
    check(level, s.level);
    let tenths = (s.smooth_s * 10.0).round() as isize;
    unsafe {
        SendMessageW(
            smooth,
            TBM_SETRANGE,
            Some(WPARAM(1)),
            Some(LPARAM(50 << 16)),
        );
        SendMessageW(smooth, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(tenths)));
    }
    ui::set_text(smooth_label, &smooth_text(tenths));
    let qi = match s.quality {
        Quality::Lower => 0,
        Quality::Normal => 1,
        Quality::High => 2,
    };
    check(quality[qi], true);
    let advanced = !s.phone.is_empty();
    ui::show(adv_label, advanced);
    ui::show(phone, advanced);
    STATE.set(Some(State {
        hwnd,
        r720,
        r1080,
        level,
        smooth,
        smooth_label,
        quality,
        adv_label,
        phone,
        message,
    }));
    ui::present(hwnd);
}

fn read(s: &State) -> Settings {
    let tenths = unsafe { SendMessageW(s.smooth, TBM_GETPOS, None, None).0 };
    let quality = if checked(s.quality[0]) {
        Quality::Lower
    } else if checked(s.quality[2]) {
        Quality::High
    } else {
        Quality::Normal
    };
    let _ = s.r720;
    Settings {
        size: if checked(s.r1080) { SIZES[1] } else { SIZES[0] },
        level: checked(s.level),
        smooth_s: tenths as f32 / 10.0,
        quality,
        phone: ui::get_text(s.phone),
    }
}

/// Validates and saves; `true` = close the window.
fn save(s: &State) -> bool {
    let new = read(s);
    let path = match config_path() {
        Ok(p) => p,
        Err(e) => {
            ui::set_text(s.message, &format!("Cannot save: {e:#}"));
            return false;
        }
    };
    let mut cfg = load_config(&path).unwrap_or_default();
    let old = Settings::from_config(&cfg);
    if let Err(e) = new.apply_to(&mut cfg) {
        ui::show(s.adv_label, true);
        ui::show(s.phone, true);
        ui::set_text(s.message, &format!("{e:#}"));
        return false;
    }
    if let Err(e) = save_config(&path, &cfg) {
        ui::set_text(s.message, &format!("Cannot save: {e:#}"));
        return false;
    }
    match super::tray::apply_settings(&old, &new, cfg, s.hwnd) {
        ApplyWhen::WhenIdle => {
            ui::set_text(s.message, "Saved. Applies at the next call.");
            false
        }
        _ => true,
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_HSCROLL => {
                STATE.with_borrow(|s| {
                    if let Some(s) = s.as_ref() {
                        let t = SendMessageW(s.smooth, TBM_GETPOS, None, None).0;
                        ui::set_text(s.smooth_label, &smooth_text(t));
                    }
                });
                LRESULT(0)
            }
            WM_COMMAND => {
                match (wp.0 & 0xffff) as i32 {
                    ID_ADVANCED => STATE.with_borrow(|s| {
                        if let Some(s) = s.as_ref() {
                            ui::show(s.adv_label, true);
                            ui::show(s.phone, true);
                        }
                    }),
                    ID_SAVE => {
                        // Copy the handles out: saving can show a message box,
                        // whose message loop may destroy this window (STATE).
                        let state = STATE.with_borrow(|s| *s);
                        if state.is_some_and(|s| save(&s)) && IsWindow(Some(hwnd)).as_bool() {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    ID_CANCEL => {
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
