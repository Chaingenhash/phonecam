//! The status socket (`$XDG_RUNTIME_DIR/phonecam.sock`, mode 0600): the wire
//! types, the server ([`serve`]) and the client ([`StatusClient`]).
//!
//! Line-delimited JSON: each request line gets one reply line, except `pair`,
//! which gets `show_code` (the code for the user to type on the phone) and
//! then, on the same connection, the final `paired` or `error`. A connection
//! may carry several requests.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Printed by every client command when nothing answers on the socket.
pub const NOT_RUNNING: &str = "phonecam daemon is not running (systemctl --user start phonecam)";
/// The server waits this long for a client's next request line.
pub const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(130);
/// After `show_code`, how long `phonecam pair` waits for the final reply (a
/// human types the code on the phone; its pairing window is 2 min).
pub const PAIR_RESULT_TIMEOUT: Duration = Duration::from_secs(150);

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum StatusRequest {
    Status,
    Pair {
        phone_id: Option<String>,
    },
    Forget,
    Start,
    /// The saved settings (reply `settings`).
    GetSettings,
    /// Save and apply a change (reply `applied` or `error`).
    SetSettings {
        change: crate::desktop::SettingsChange,
    },
}

// One short-lived reply per request: boxing the snapshot would only add churn.
#[allow(clippy::large_enum_variant)]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "r", rename_all = "snake_case")]
pub enum StatusReply {
    Status(StatusSnapshot),
    /// `(phone_id, name, ip)` of each discovered phone.
    Phones {
        phones: Vec<(String, String, String)>,
    },
    /// Interim reply to `pair`: show this code; the user types it on the
    /// phone. Only ever sent to a client whose uid matches the daemon's, over
    /// the 0600 socket. The final reply (`paired` / `error`) follows.
    ShowCode {
        code: String,
    },
    Paired {
        phone_name: String,
    },
    Error {
        msg: String,
    },
    Ok,
    /// Reply to `get_settings`. `pending`: saved changes wait for the camera
    /// to be free; `pinned`: settings a daemon command-line flag overrides.
    Settings {
        settings: crate::desktop::Settings,
        pending: bool,
        pinned: Vec<String>,
    },
    /// Reply to `set_settings`.
    Applied {
        when: crate::desktop::Applied,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct StatusSnapshot {
    pub phone: Option<String>,
    pub phone_ip: Option<String>,
    pub paired: bool,
    /// `"unpaired"`, `"searching"`, `"connecting"`, `"connected"` or `"rejected"`.
    pub connection: String,
    pub rtt_ms: Option<f64>,
    pub consumer_active: bool,
    pub streaming: bool,
    pub resolution: String,
    /// Capture → device write, `(p50, p95, max)` over the last 10 s.
    pub latency_ms: Option<(f64, f64, f64)>,
    pub loss_pct: f64,
    pub frames_dropped: u64,
    pub phone_fps: Option<f32>,
    pub phone_kbps: Option<u32>,
    pub phone_dropped_aus: Option<u64>,
    pub battery_c: Option<f32>,
    /// The daemon's usage watcher died: consumers are unknown and on-demand
    /// start/stop is off until the daemon restarts.
    #[serde(default)]
    pub usage_watch_lost: bool,
    /// Android refused the phone camera (app not started from the screen).
    #[serde(default)]
    pub camera_blocked: bool,
    /// Horizon lock; absent from daemons without the feature.
    #[serde(default)]
    pub level: Option<LevelStatus>,
    /// What a bar icon shows; absent from older daemons.
    #[serde(default)]
    pub indicator: Option<crate::desktop::Indicator>,
}

/// The horizon lock as `phonecam status` shows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LevelStatus {
    /// `"on"`, `"off"` or `"no_orientation"`.
    pub state: String,
    pub roll_deg: f32,
    pub zoom: f32,
}

#[cfg(unix)]
mod socket;
#[cfg(unix)]
pub use socket::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_tagged_by_cmd() {
        assert_eq!(
            serde_json::to_string(&StatusRequest::Status).unwrap(),
            r#"{"cmd":"status"}"#
        );
        let r: StatusRequest = serde_json::from_str(r#"{"cmd":"pair","phone_id":null}"#).unwrap();
        assert_eq!(r, StatusRequest::Pair { phone_id: None });
        // The code is typed on the phone: there is no request to send it.
        assert!(
            serde_json::from_str::<StatusRequest>(r#"{"cmd":"pair_code","code":"1"}"#).is_err()
        );
    }

    #[test]
    fn snapshot_without_indicator_parses() {
        let mut v = serde_json::to_value(StatusSnapshot::default()).unwrap();
        v.as_object_mut().unwrap().remove("indicator");
        let s: StatusSnapshot = serde_json::from_value(v).unwrap();
        assert_eq!(s.indicator, None);
    }

    #[test]
    fn status_reply_roundtrips() {
        let snap = StatusSnapshot {
            phone: Some("Redmi".into()),
            connection: "connected".into(),
            latency_ms: Some((78.0, 104.0, 131.0)),
            ..Default::default()
        };
        let all = [
            StatusReply::Status(snap),
            StatusReply::Phones {
                phones: vec![("id".into(), "name".into(), "1.2.3.4".into())],
            },
            StatusReply::ShowCode {
                code: "012345".into(),
            },
            StatusReply::Paired {
                phone_name: "p".into(),
            },
            StatusReply::Error { msg: "e".into() },
            StatusReply::Ok,
        ];
        for r in all {
            let s = serde_json::to_string(&r).unwrap();
            assert_eq!(serde_json::from_str::<StatusReply>(&s).unwrap(), r, "{s}");
        }
        let s = serde_json::to_string(&StatusReply::Ok).unwrap();
        assert_eq!(s, r#"{"r":"ok"}"#);
    }
}
