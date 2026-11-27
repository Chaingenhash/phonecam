//! "Pair phone…": the `phonecam pair` dialogue in a window.
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{w, HSTRING};

use super::ui::{self, SendHwnd};
use crate::cli::sanitize;
use crate::daemon::DaemonSender;
use crate::status::StatusReply;

const ID_OK: i32 = 201;
const ID_CANCEL: i32 = 202;
const WM_PAIR_CODE: u32 = WM_APP + 2;
const WM_PAIR_DONE: u32 = WM_APP + 3;
const CLASS: windows_core::PCWSTR = w!("phonecam-pair");
const INTRO: &str = "On the phone, open phonecam and tap Pair new PC.\r\nThen click Continue.";

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Intro,
    Waiting,
    Choose,
    Done,
}

struct State {
    hwnd: HWND,
    text: HWND,
    code: HWND,
    list: HWND,
    ok: HWND,
    cancel_btn: HWND,
    sender: DaemonSender,
    cancel: Arc<AtomicBool>,
    phones: Vec<String>,
    stage: Stage,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Opens the window (or brings it forward).
pub fn open(sender: DaemonSender) {
    if let Some(h) = STATE.with_borrow(|s| s.as_ref().map(|s| s.hwnd)) {
        ui::present(h);
        return;
    }
    ui::register_class(CLASS, Some(wndproc));
    let hwnd = ui::top_window(CLASS, "Pair phone", 440, 260);
    let font = ui::ui_font(hwnd, false, 1.0);
    // Tall enough for an error line plus the instructions (4 lines).
    let text = ui::control(hwnd, w!("STATIC"), INTRO, 0, 16, 16, 408, 96, 0, font);
    let code = ui::control(
        hwnd,
        w!("STATIC"),
        "",
        windows::Win32::System::SystemServices::SS_CENTER.0,
        16,
        116,
        408,
        56,
        0,
        ui::ui_font(hwnd, true, 2.6),
    );
    let list = ui::control(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_BORDER.0 | WS_VSCROLL.0 | LBS_NOTIFY as u32,
        16,
        116,
        408,
        86,
        0,
        font,
    );
    let ok = ui::control(
        hwnd,
        w!("BUTTON"),
        "Continue",
        BS_DEFPUSHBUTTON as u32,
        224,
        218,
        96,
        28,
        ID_OK,
        font,
    );
    let cancel_btn = ui::control(
        hwnd,
        w!("BUTTON"),
        "Cancel",
        0,
        328,
        218,
        96,
        28,
        ID_CANCEL,
        font,
    );
    ui::show(code, false);
    ui::show(list, false);
    STATE.set(Some(State {
        hwnd,
        text,
        code,
        list,
        ok,
        cancel_btn,
        sender,
        cancel: Arc::new(AtomicBool::new(false)),
        phones: Vec::new(),
        stage: Stage::Intro,
    }));
    ui::present(hwnd);
}

fn set_stage(s: &mut State, stage: Stage) {
    s.stage = stage;
    ui::show(s.code, stage == Stage::Waiting);
    ui::show(s.list, stage == Stage::Choose);
    ui::show(
        s.ok,
        matches!(stage, Stage::Intro | Stage::Choose | Stage::Done),
    );
    ui::enable(s.ok, true);
    ui::set_text(
        s.ok,
        match stage {
            Stage::Choose => "Pair",
            Stage::Done => "Try again",
            _ => "Continue",
        },
    );
    ui::set_text(
        s.cancel_btn,
        if stage == Stage::Done {
            "Close"
        } else {
            "Cancel"
        },
    );
}

fn start(s: &mut State, phone_id: Option<String>) {
    s.cancel.store(true, Ordering::SeqCst);
    let cancel = Arc::new(AtomicBool::new(false));
    s.cancel = cancel.clone();
    ui::set_text(s.text, "Contacting the phone…");
    ui::set_text(s.code, "");
    set_stage(s, Stage::Waiting);
    ui::show(s.ok, false);
    let target = SendHwnd::of(s.hwnd);
    let sender = s.sender.clone();
    std::thread::spawn(move || {
        let r = sender.pair_with(
            phone_id,
            |code| {
                if !cancel.load(Ordering::SeqCst) {
                    target.post_box(WM_PAIR_CODE, code.to_string());
                }
            },
            || cancel.load(Ordering::SeqCst),
        );
        if !cancel.load(Ordering::SeqCst) {
            target.post_box(WM_PAIR_DONE, r);
        }
    });
}

fn on_code(s: &mut State, code: String) {
    let code = sanitize(&code);
    let shown = if code.len() == 6 {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code
    };
    ui::set_text(s.text, "Enter this code on the phone, then tap Pair:");
    ui::set_text(s.code, &shown);
}

fn on_done(s: &mut State, r: StatusReply) {
    match r {
        StatusReply::Paired { phone_name } => {
            ui::set_text(s.text, &format!("Paired with {}.", sanitize(&phone_name)));
            set_stage(s, Stage::Done);
            ui::show(s.ok, false);
        }
        StatusReply::Phones { phones } => {
            unsafe { SendMessageW(s.list, LB_RESETCONTENT, None, None) };
            s.phones.clear();
            for (id, name, ip) in phones {
                let line = HSTRING::from(format!("{}  ({})", sanitize(&name), sanitize(&ip)));
                unsafe {
                    SendMessageW(
                        s.list,
                        LB_ADDSTRING,
                        None,
                        Some(LPARAM(line.as_ptr() as isize)),
                    );
                }
                s.phones.push(id);
            }
            unsafe { SendMessageW(s.list, LB_SETCURSEL, Some(WPARAM(0)), None) };
            ui::set_text(s.text, "Several phones found. Choose yours:");
            set_stage(s, Stage::Choose);
        }
        StatusReply::Error { msg } => {
            ui::set_text(
                s.text,
                &format!("Pairing failed: {}\r\n\r\n{INTRO}", sanitize(&msg)),
            );
            set_stage(s, Stage::Done);
        }
        other => {
            ui::set_text(s.text, &format!("Pairing failed: {other:?}"));
            set_stage(s, Stage::Done);
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_COMMAND => {
                match (wp.0 & 0xffff) as i32 {
                    ID_OK => STATE.with_borrow_mut(|s| {
                        if let Some(s) = s.as_mut() {
                            match s.stage {
                                Stage::Choose => {
                                    let i = SendMessageW(s.list, LB_GETCURSEL, None, None).0;
                                    let id = usize::try_from(i)
                                        .ok()
                                        .and_then(|i| s.phones.get(i).cloned());
                                    start(s, id);
                                }
                                Stage::Intro | Stage::Done => start(s, None),
                                Stage::Waiting => {}
                            }
                        }
                    }),
                    ID_CANCEL => {
                        let _ = DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_PAIR_CODE => {
                let code: String = ui::unbox(lp);
                STATE.with_borrow_mut(|s| s.as_mut().map(|s| on_code(s, code)));
                LRESULT(0)
            }
            WM_PAIR_DONE => {
                let r: StatusReply = ui::unbox(lp);
                STATE.with_borrow_mut(|s| s.as_mut().map(|s| on_done(s, r)));
                LRESULT(0)
            }
            WM_DESTROY => {
                if let Some(s) = STATE.take() {
                    s.cancel.store(true, Ordering::SeqCst);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
