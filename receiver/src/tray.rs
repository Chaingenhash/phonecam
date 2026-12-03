//! `phonecam tray`: a StatusNotifierItem tray icon for desktops other than
//! Omarchy (KDE, GNOME with the AppIndicator extension, XFCE, Waybar, …).
//! It polls the daemon's status socket and changes settings through it; what
//! it shows comes from [`crate::tray_model`].
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use ksni::blocking::TrayMethods;
use log::{info, warn};
use notify_rust::{Notification, Timeout};

use crate::cli::{format_applied, format_status, friendly_error};
use crate::desktop::{tray_line, SettingsChange};
use crate::status::{
    socket_path, StatusClient, StatusReply, StatusRequest, NOT_RUNNING, PAIR_RESULT_TIMEOUT,
};
use crate::tray_model::{
    self, icon_argb, icon_state, notification_body, MenuItem, TrayAction, TrayState,
};

const POLL: Duration = Duration::from_secs(2);

/// Work the menu hands to the worker thread (callbacks must not block).
enum Job {
    Set(SettingsChange),
    Act(TrayAction),
}

struct Tray {
    state: TrayState,
    jobs: Sender<Job>,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "phonecam".into()
    }

    fn title(&self) -> String {
        "phonecam".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Hardware
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let s = icon_state(&self.state);
        [22, 32, 48]
            .into_iter()
            .map(|n| ksni::Icon {
                width: n as i32,
                height: n as i32,
                data: icon_argb(s, n),
            })
            .collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let line = match &self.state {
            TrayState::Off => "phonecam is not running".into(),
            TrayState::Ready(s, _) => tray_line(s),
        };
        ksni::ToolTip {
            title: "phonecam".into(),
            description: notification_body(&line),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        tray_model::menu(&self.state)
            .into_iter()
            .map(to_ksni)
            .collect()
    }

    fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
        // Keep waiting: tray hosts often start after the session's apps.
        info!("no tray host yet ({reason:?}); waiting for one");
        true
    }
}

fn send(t: &Tray, job: Job) {
    let _ = t.jobs.send(job);
}

/// Menu labels treat `_` as an access-key marker.
fn label(s: &str) -> String {
    s.replace('_', "__")
}

fn to_ksni(item: MenuItem) -> ksni::MenuItem<Tray> {
    use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu};
    match item {
        MenuItem::Label(text) => StandardItem {
            label: label(&text),
            enabled: false,
            ..Default::default()
        }
        .into(),
        MenuItem::Separator => ksni::MenuItem::Separator,
        MenuItem::Check {
            label: text,
            checked,
            change,
        } => CheckmarkItem {
            label: label(&text),
            checked,
            activate: Box::new(move |t: &mut Tray| send(t, Job::Set(change.clone()))),
            ..Default::default()
        }
        .into(),
        MenuItem::Submenu(text, items) => {
            let radios: Vec<_> = items
                .iter()
                .filter_map(|i| match i {
                    MenuItem::Radio {
                        label,
                        checked,
                        change,
                        ..
                    } => Some((label.clone(), *checked, change.clone())),
                    _ => None,
                })
                .collect();
            let submenu = if radios.len() == items.len() {
                let selected = radios.iter().position(|r| r.1).unwrap_or(usize::MAX);
                let options = radios
                    .iter()
                    .map(|r| RadioItem {
                        label: label(&r.0),
                        ..Default::default()
                    })
                    .collect();
                let changes: Vec<SettingsChange> = radios.into_iter().map(|r| r.2).collect();
                vec![RadioGroup {
                    selected,
                    select: Box::new(move |t: &mut Tray, i| {
                        if let Some(c) = changes.get(i) {
                            send(t, Job::Set(c.clone()));
                        }
                    }),
                    options,
                }
                .into()]
            } else {
                items.into_iter().map(to_ksni).collect()
            };
            SubMenu {
                label: label(&text),
                submenu,
                ..Default::default()
            }
            .into()
        }
        MenuItem::Radio {
            label: text,
            change,
            ..
        } => StandardItem {
            label: label(&text),
            activate: Box::new(move |t: &mut Tray| send(t, Job::Set(change.clone()))),
            ..Default::default()
        }
        .into(),
        MenuItem::Action(a, text) => StandardItem {
            label: label(&text),
            activate: Box::new(move |t: &mut Tray| send(t, Job::Act(a))),
            ..Default::default()
        }
        .into(),
    }
}

fn notify(body: &str, timeout: Timeout) -> Option<notify_rust::NotificationHandle> {
    Notification::new()
        .appname("phonecam")
        .summary("phonecam")
        .body(&notification_body(body))
        .icon("camera-web")
        .timeout(timeout)
        .show()
        .map_err(|e| warn!("notification: {e}"))
        .ok()
}

fn connect() -> anyhow::Result<StatusClient> {
    StatusClient::connect(&socket_path()?)
}

/// The daemon's state, or `Off` when it does not answer.
fn poll() -> TrayState {
    let Ok(mut c) = connect() else {
        return TrayState::Off;
    };
    let Ok(StatusReply::Status(snap)) = c.request(&StatusRequest::Status) else {
        return TrayState::Off;
    };
    // An older daemon has no settings: show the status only.
    let settings = match c.request(&StatusRequest::GetSettings) {
        Ok(StatusReply::Settings {
            settings,
            pending,
            pinned,
        }) => Some((settings, pending, pinned)),
        _ => None,
    };
    TrayState::Ready(snap, settings)
}

fn set(change: SettingsChange, state: &TrayState) -> String {
    let pinned =
        matches!(state, TrayState::Ready(_, Some((_, _, p))) if p.iter().any(|p| p == "size"));
    let size_pinned = pinned && change.size.is_some();
    let reply = connect().and_then(|mut c| c.request(&StatusRequest::SetSettings { change }));
    match reply {
        Ok(StatusReply::Applied { when }) => format_applied(when, size_pinned),
        Ok(StatusReply::Error { msg }) => friendly_error(&msg),
        Ok(other) => format!("unexpected reply from the daemon: {other:?}"),
        Err(_) => NOT_RUNNING.into(),
    }
}

fn status_text() -> String {
    match connect().and_then(|mut c| c.request(&StatusRequest::Status)) {
        Ok(StatusReply::Status(s)) => format_status(&s),
        Ok(StatusReply::Error { msg }) => friendly_error(&msg),
        _ => NOT_RUNNING.into(),
    }
}

/// `phonecam pair` through notifications: the code stays on screen until
/// the pairing ends.
fn pair() {
    let mut c = match connect() {
        Ok(c) => c,
        Err(_) => {
            notify(NOT_RUNNING, Timeout::Default);
            return;
        }
    };
    let first = c.request(&StatusRequest::Pair { phone_id: None });
    let code = match first {
        Ok(StatusReply::ShowCode { code }) => code,
        Ok(StatusReply::Phones { .. }) => {
            notify(
                "Several phones found: run `phonecam pair` in a terminal to choose one.",
                Timeout::Default,
            );
            return;
        }
        Ok(StatusReply::Error { msg }) => {
            notify(
                &format!("Pairing failed: {}", friendly_error(&msg)),
                Timeout::Default,
            );
            return;
        }
        _ => {
            notify(
                "Pairing failed: the daemon did not answer.",
                Timeout::Default,
            );
            return;
        }
    };
    let shown = notify(
        &format!("Enter this code on the phone: {code}"),
        Timeout::Never,
    );
    let result = c.read_reply(PAIR_RESULT_TIMEOUT);
    if let Some(h) = shown {
        h.close();
    }
    let text = match result {
        Ok(StatusReply::Paired { phone_name }) => format!("Paired with {phone_name}."),
        Ok(StatusReply::Error { msg }) => format!("Pairing failed: {}", friendly_error(&msg)),
        _ => "Pairing failed: the daemon did not answer.".into(),
    };
    notify(&text, Timeout::Default);
}

/// Runs jobs and polls the daemon every [`POLL`]; pushes changes to the tray.
fn worker(handle: ksni::blocking::Handle<Tray>, jobs: Receiver<Job>) {
    let mut state = poll();
    handle.update(|t| t.state = state.clone());
    loop {
        match jobs.recv_timeout(POLL) {
            Ok(Job::Set(change)) => {
                notify(&set(change, &state), Timeout::Default);
            }
            Ok(Job::Act(TrayAction::Pair)) => {
                std::thread::spawn(pair);
            }
            Ok(Job::Act(TrayAction::Status)) => {
                notify(&status_text(), Timeout::Default);
            }
            Ok(Job::Act(TrayAction::Quit)) | Err(RecvTimeoutError::Disconnected) => {
                handle.shutdown().wait();
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let next = poll();
        if next != state {
            state = next;
            if handle.update(|t| t.state = state.clone()).is_none() {
                return;
            }
        }
    }
}

/// `phonecam tray`: runs until Quit.
pub fn run() -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel();
    let tray = Tray {
        state: TrayState::Off,
        jobs: tx,
    };
    let handle = tray
        .assume_sni_available(true)
        .spawn()
        .map_err(|e| anyhow::anyhow!("cannot start the tray icon: {e}"))?;
    worker(handle, rx);
    Ok(())
}
