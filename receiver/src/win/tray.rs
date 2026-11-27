//! The tray icon, its menu and the hidden window that owns them.
use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{w, HSTRING, PCWSTR};

use log::{error, info};

use super::app::Daemon;
use super::vcam::VirtualCamera;
use super::{pair_window, settings_window, status_window, ui};
use crate::cli::format_status;
use crate::config::Config;
use crate::daemon::DaemonInput;
use crate::desktop::{apply_plan, tray_line, ApplyWhen, Settings};
use crate::status::{StatusReply, StatusRequest, StatusSnapshot};

pub const CLASS: PCWSTR = w!("phonecam-tray");
/// Registered message a second phonecam.exe posts: "open Status".
pub const SHOW_STATUS_MSG: PCWSTR = w!("phonecam-show-status");

const WM_TRAY: u32 = WM_APP + 1;
const TIMER_STATUS: usize = 1;
const ID_STATE: u32 = 10;
const ID_STATUS: u32 = 11;
const ID_PAIR: u32 = 12;
const ID_SETTINGS: u32 = 13;
const ID_FORGET: u32 = 14;
const ID_QUIT: u32 = 15;

struct App {
    hwnd: HWND,
    daemon: Option<Daemon>,
    /// Re-registered when the picture size changes: Frame Server keeps a
    /// source (and its media type) alive across calls otherwise.
    camera: Option<VirtualCamera>,
    last: StatusSnapshot,
    taskbar_created: u32,
    show_status: u32,
    /// Saved settings waiting for the camera to be free.
    pending: Option<Config>,
}

fn in_use(s: &StatusSnapshot) -> bool {
    s.consumer_active || s.streaming
}

/// Restarts the receiver with `cfg` (settings that the phone only takes
/// when a stream starts).
fn restart(cfg: Config) {
    let old = APP.with_borrow_mut(|a| a.as_mut().and_then(|a| a.daemon.take()));
    let old_size = old.as_ref().map(Daemon::size);
    if let Some(d) = old {
        d.stop();
    }
    match Daemon::start(&cfg) {
        Ok(d) => {
            info!("receiver restarted with new settings");
            let resized = old_size != Some(d.size());
            APP.with_borrow_mut(|a| {
                if let Some(a) = a.as_mut() {
                    a.daemon = Some(d);
                    a.pending = None;
                    if resized {
                        // Drop (Remove) first, then register again: Frame
                        // Server builds a new source with the new size.
                        a.camera = None;
                        match VirtualCamera::register() {
                            Ok(c) => {
                                info!("virtual camera registered again for the new size");
                                a.camera = Some(c);
                            }
                            Err(e) => error!("cannot register the virtual camera: {e}"),
                        }
                    }
                }
            });
        }
        Err(e) => {
            error!("cannot restart the receiver: {e:#}");
            let text = HSTRING::from(format!("phonecam could not apply the settings:\n\n{e:#}"));
            unsafe {
                MessageBoxW(None, &text, w!("phonecam"), MB_OK | MB_ICONERROR);
            }
        }
    }
}

/// Saved settings from the Settings window: smoothing now, the rest now or
/// when the camera is next free.
pub fn apply_settings(old: &Settings, new: &Settings, cfg: Config) -> ApplyWhen {
    let (busy, sender) = APP.with_borrow(|a| {
        a.as_ref()
            .map(|a| (in_use(&a.last), a.daemon.as_ref().map(|d| d.sender())))
            .unwrap_or_default()
    });
    let (smooth, when) = apply_plan(old, new, busy);
    if let (Some(s), Some(tx)) = (smooth, sender) {
        tx.send(DaemonInput::SetSmoothing(s));
    }
    match when {
        ApplyWhen::Now => restart(cfg),
        ApplyWhen::WhenIdle => APP.with_borrow_mut(|a| {
            if let Some(a) = a.as_mut() {
                a.pending = Some(cfg);
            }
        }),
        ApplyWhen::Never => {}
    }
    when
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn notify_data(hwnd: HWND, tip: &str) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: ui::app_icon(16),
        ..Default::default()
    };
    let tip: Vec<u16> = tip.encode_utf16().take(nid.szTip.len() - 1).collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
}

fn tooltip(s: &StatusSnapshot) -> String {
    format!("phonecam – {}", tray_line(s))
}

fn refresh() {
    let snap = APP
        .with_borrow(|a| {
            a.as_ref()
                .and_then(|a| a.daemon.as_ref().map(|d| d.sender()))
        })
        .map(|tx| match tx.request(StatusRequest::Status, None) {
            StatusReply::Status(s) => s,
            _ => StatusSnapshot::default(),
        });
    let Some(snap) = snap else { return };
    APP.with_borrow_mut(|a| {
        if let Some(a) = a.as_mut() {
            if tooltip(&a.last) != tooltip(&snap) {
                let nid = notify_data(a.hwnd, &tooltip(&snap));
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                }
            }
            a.last = snap.clone();
        }
    });
    if status_window::is_open() {
        status_window::refresh(&format_status(&snap));
    }
    if !in_use(&snap) {
        if let Some(cfg) = APP.with_borrow_mut(|a| a.as_mut().and_then(|a| a.pending.take())) {
            restart(cfg);
        }
    }
}

fn show_menu(hwnd: HWND) {
    let last = APP
        .with_borrow(|a| a.as_ref().map(|a| a.last.clone()))
        .unwrap_or_default();
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |id: u32, text: &str, flags: MENU_ITEM_FLAGS| {
            let _ = AppendMenuW(menu, flags, id as usize, &HSTRING::from(text));
        };
        add(ID_STATE, &tray_line(&last), MF_GRAYED);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(ID_STATUS, "Status…", MF_STRING);
        add(ID_PAIR, "Pair phone…", MF_STRING);
        add(ID_SETTINGS, "Settings…", MF_STRING);
        add(
            ID_FORGET,
            "Forget phone",
            if last.paired { MF_STRING } else { MF_GRAYED },
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(ID_QUIT, "Quit", MF_STRING);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

fn open_status() {
    refresh();
    let last = APP
        .with_borrow(|a| a.as_ref().map(|a| a.last.clone()))
        .unwrap_or_default();
    status_window::open(&format_status(&last));
}

fn forget(hwnd: HWND) {
    let (last, sender) = APP.with_borrow(|a| {
        a.as_ref()
            .map(|a| (a.last.clone(), a.daemon.as_ref().map(|d| d.sender())))
            .unwrap_or_default()
    });
    let name = crate::cli::sanitize(last.phone.as_deref().unwrap_or("the phone"));
    let text = HSTRING::from(format!(
        "Forget {name}? The phone must be paired again to use it."
    ));
    let yes = unsafe {
        MessageBoxW(
            Some(hwnd),
            &text,
            w!("phonecam"),
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    };
    if let (true, Some(tx)) = (yes, sender) {
        tx.request(StatusRequest::Forget, None);
        refresh();
    }
}

fn on_command(hwnd: HWND, id: u32) {
    match id {
        ID_STATUS => open_status(),
        ID_PAIR => {
            if let Some(tx) = APP.with_borrow(|a| {
                a.as_ref()
                    .and_then(|a| a.daemon.as_ref().map(|d| d.sender()))
            }) {
                pair_window::open(tx);
            }
        }
        ID_SETTINGS => settings_window::open(),
        ID_FORGET => forget(hwnd),
        ID_QUIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        _ => {}
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (taskbar_created, show_status) = APP
        .with_borrow(|a| a.as_ref().map(|a| (a.taskbar_created, a.show_status)))
        .unwrap_or((0, 0));
    unsafe {
        match msg {
            WM_TRAY => {
                match lp.0 as u32 {
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                    WM_LBUTTONDBLCLK => open_status(),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                on_command(hwnd, (wp.0 & 0xffff) as u32);
                LRESULT(0)
            }
            WM_TIMER => {
                refresh();
                LRESULT(0)
            }
            WM_DESTROY => {
                let nid = notify_data(hwnd, "");
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                PostQuitMessage(0);
                LRESULT(0)
            }
            m if m != 0 && m == taskbar_created => {
                // Explorer restarted: the icon must be added again.
                let tip = APP
                    .with_borrow(|a| a.as_ref().map(|a| tooltip(&a.last)))
                    .unwrap_or_default();
                let _ = Shell_NotifyIconW(NIM_ADD, &notify_data(hwnd, &tip));
                LRESULT(0)
            }
            m if m != 0 && m == show_status => {
                open_status();
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Shows the tray icon and runs the message loop until Quit; then stops
/// the daemon.
pub fn run(daemon: Daemon, camera: VirtualCamera) {
    ui::register_class(CLASS, Some(wndproc));
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            w!("phonecam"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(ui::hinstance()),
            None,
        )
        .unwrap_or_default();
        APP.set(Some(App {
            hwnd,
            daemon: Some(daemon),
            camera: Some(camera),
            last: StatusSnapshot::default(),
            pending: None,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            show_status: RegisterWindowMessageW(SHOW_STATUS_MSG),
        }));
        let _ = Shell_NotifyIconW(NIM_ADD, &notify_data(hwnd, "phonecam"));
        SetTimer(Some(hwnd), TIMER_STATUS, 1000, None);
        refresh();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !IsDialogMessageW(
                windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow(),
                &msg,
            )
            .as_bool()
            {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    if let Some(d) = APP.with_borrow_mut(|a| a.as_mut().and_then(|a| a.daemon.take())) {
        d.stop();
    }
}

/// Asks the running phonecam.exe to open its Status window.
pub fn signal_running_instance() {
    unsafe {
        if let Ok(h) = FindWindowW(CLASS, None) {
            let m = RegisterWindowMessageW(SHOW_STATUS_MSG);
            let _ = PostMessageW(Some(h), m, WPARAM(0), LPARAM(0));
        }
    }
}
