//! The tray icon, its menu and the hidden window that owns them.
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{w, HSTRING, PCWSTR};

use log::{error, info};

use super::app::Daemon;
use super::ui::SendHwnd;
use super::vcam::CameraService;
use super::{pair_window, settings_window, status_window, ui};
use crate::cli::format_status;
use crate::config::Config;
use crate::daemon::{DaemonInput, DaemonSender};
use crate::desktop::{
    apply_plan, camera_maybe_in_use, status_from_reply, tray_line, ApplyWhen, Settings,
};
use crate::status::{StatusRequest, StatusSnapshot};

pub const CLASS: PCWSTR = w!("phonecam-tray");
/// Registered message a second phonecam.exe posts: "open Status".
pub const SHOW_STATUS_MSG: PCWSTR = w!("phonecam-show-status");

const WM_TRAY: u32 = WM_APP + 1;
/// A status poll's result (boxed `Option<StatusSnapshot>`).
const WM_STATUS: u32 = WM_APP + 4;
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
    camera: CameraService,
    /// The daemon the status poller asks (replaced on restart).
    poll_target: Arc<Mutex<Option<DaemonSender>>>,
    last: StatusSnapshot,
    taskbar_created: u32,
    show_status: u32,
    /// Saved settings waiting for the camera to be free.
    pending: Option<Config>,
    /// The settings the running receiver was started with.
    config: Config,
}

fn error_box(owner: Option<HWND>, text: &str) {
    unsafe {
        MessageBoxW(
            owner,
            &HSTRING::from(text),
            w!("phonecam"),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// Restarts the receiver with `cfg` (settings that the phone only takes
/// when a stream starts). If `cfg` does not start, the previous settings
/// are started again. A size change registers the camera again. No APP
/// borrow is held while a message box runs (it pumps messages).
fn restart(cfg: Config, owner: Option<HWND>) {
    let (old, old_cfg) = APP.with_borrow_mut(|a| {
        a.as_mut()
            .map(|a| (a.daemon.take(), a.config.clone()))
            .unwrap_or_default()
    });
    let old_size = old.as_ref().map(Daemon::size);
    if let Some(d) = old {
        d.stop();
    }
    let (daemon, running_cfg) = match Daemon::start(&cfg) {
        Ok(d) => {
            info!("receiver restarted with new settings");
            (Some(d), cfg)
        }
        Err(e) => {
            error!("cannot restart the receiver: {e:#}");
            error_box(
                owner,
                &format!(
                    "phonecam could not apply the settings, keeping the previous ones:\n\n{e:#}"
                ),
            );
            match Daemon::start(&old_cfg) {
                Ok(d) => (Some(d), old_cfg),
                Err(e) => {
                    error!("cannot start the receiver again: {e:#}");
                    error_box(
                        owner,
                        &format!("phonecam stopped working; quit and start it again.\n\n{e:#}"),
                    );
                    (None, old_cfg)
                }
            }
        }
    };
    let resized = daemon
        .as_ref()
        .map(Daemon::size)
        .is_some_and(|s| Some(s) != old_size);
    APP.with_borrow_mut(|a| {
        if let Some(a) = a.as_mut() {
            *a.poll_target.lock().unwrap_or_else(|e| e.into_inner()) =
                daemon.as_ref().map(Daemon::sender);
            a.daemon = daemon;
            a.config = running_cfg;
            a.pending = None;
        }
    });
    if resized {
        // Frame Server keeps a source (and its size) alive across calls:
        // remove and register the camera so it builds a new one.
        let r = APP.with_borrow(|a| a.as_ref().map(|a| a.camera.reregister()));
        match r.unwrap_or(Ok(())) {
            Ok(()) => info!("virtual camera registered again for the new size"),
            Err(e) => {
                error!("cannot register the virtual camera: {e}");
                error_box(owner, &format!("Phone Camera could not be set up again; quit phonecam and start it again.\n\n{e}"));
            }
        }
    }
}

/// Saved settings from the Settings window: smoothing now, the rest now or
/// when the camera is next free. Asks the daemon for a fresh state; if it
/// does not answer, the camera counts as in use.
pub fn apply_settings(old: &Settings, new: &Settings, cfg: Config, owner: HWND) -> ApplyWhen {
    let sender = APP.with_borrow(|a| {
        a.as_ref()
            .and_then(|a| a.daemon.as_ref().map(|d| d.sender()))
    });
    let fresh = sender
        .as_ref()
        .and_then(|tx| status_from_reply(tx.request(StatusRequest::Status, None)));
    let busy = camera_maybe_in_use(fresh.as_ref());
    let (smooth, when) = apply_plan(old, new, busy);
    if let (Some(s), Some(tx)) = (smooth, &sender) {
        tx.send(DaemonInput::SetSmoothing(s));
    }
    match when {
        ApplyWhen::Now => restart(cfg, Some(owner)),
        ApplyWhen::WhenIdle => APP.with_borrow_mut(|a| {
            if let Some(a) = a.as_mut() {
                a.pending = Some(cfg);
            }
        }),
        ApplyWhen::Never => APP.with_borrow_mut(|a| {
            // Smoothing only: remember it for the next restart.
            if let Some(a) = a.as_mut() {
                a.config = cfg;
            }
        }),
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

/// Asks the daemon now (user actions); the 1 s poll runs on its own thread.
fn refresh() {
    let sender = APP.with_borrow(|a| {
        a.as_ref()
            .and_then(|a| a.daemon.as_ref().map(|d| d.sender()))
    });
    if let Some(tx) = sender {
        on_status(status_from_reply(tx.request(StatusRequest::Status, None)));
    }
}

/// A status result. `None` (no answer): keep showing the last state, and
/// never treat it as idle.
fn on_status(snap: Option<StatusSnapshot>) {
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
    if !camera_maybe_in_use(Some(&snap)) {
        if let Some(cfg) = APP.with_borrow_mut(|a| a.as_mut().and_then(|a| a.pending.take())) {
            restart(cfg, None);
        }
    }
}

/// Polls the daemon every second off the GUI thread (a slow daemon must not
/// freeze the tray) and posts each result to `hwnd`.
fn spawn_poller(
    hwnd: HWND,
    target: Arc<Mutex<Option<DaemonSender>>>,
    stop: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    let to = SendHwnd::of(hwnd);
    std::thread::Builder::new()
        .name("status-poll".into())
        .spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let tx = target.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(tx) = tx {
                    let snap = status_from_reply(tx.request(StatusRequest::Status, None));
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    to.post_box(WM_STATUS, snap);
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .ok()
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
            WM_STATUS => {
                let snap: Option<StatusSnapshot> = ui::unbox(lp);
                on_status(snap);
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
pub fn run(daemon: Daemon, camera: CameraService, config: Config) {
    ui::register_class(CLASS, Some(wndproc));
    let poll_target = Arc::new(Mutex::new(Some(daemon.sender())));
    let stop = Arc::new(AtomicBool::new(false));
    let poller;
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
            camera,
            poll_target: poll_target.clone(),
            last: StatusSnapshot::default(),
            pending: None,
            config,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            show_status: RegisterWindowMessageW(SHOW_STATUS_MSG),
        }));
        let _ = Shell_NotifyIconW(NIM_ADD, &notify_data(hwnd, "phonecam"));
        poller = spawn_poller(hwnd, poll_target, stop.clone());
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
    stop.store(true, Ordering::SeqCst);
    if let Some(p) = poller {
        let _ = p.join();
    }
    if let Some(d) = APP.with_borrow_mut(|a| a.as_mut().and_then(|a| a.daemon.take())) {
        d.stop();
    }
    // Removes the camera (CameraService's Drop).
    APP.set(None);
}

/// Asks the running phonecam.exe to open its Status window. Waits up to
/// 15 s for its tray window: it may still be starting (camera registration
/// retries for ~10 s at sign-in).
pub fn signal_running_instance() {
    for _ in 0..60 {
        unsafe {
            if let Ok(h) = FindWindowW(CLASS, None) {
                let m = RegisterWindowMessageW(SHOW_STATUS_MSG);
                let _ = PostMessageW(Some(h), m, WPARAM(0), LPARAM(0));
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}
