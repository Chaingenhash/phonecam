//! Status socket messages (`$XDG_RUNTIME_DIR/phonecam.sock`): one JSON
//! request, one JSON reply. The socket server and client live elsewhere; these
//! are the plain wire types.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum StatusRequest {
    Status,
    Pair { phone_id: Option<String> },
    PairCode { code: String },
    Forget,
    Start,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "r", rename_all = "snake_case")]
pub enum StatusReply {
    Status(StatusSnapshot),
    /// `(phone_id, name, ip)` of each discovered phone.
    Phones {
        phones: Vec<(String, String, String)>,
    },
    AwaitingCode,
    Paired {
        phone_name: String,
    },
    Error {
        msg: String,
    },
    Ok,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_tagged_by_cmd() {
        assert_eq!(
            serde_json::to_string(&StatusRequest::Status).unwrap(),
            r#"{"cmd":"status"}"#
        );
        let r: StatusRequest =
            serde_json::from_str(r#"{"cmd":"pair_code","code":"012345"}"#).unwrap();
        assert_eq!(
            r,
            StatusRequest::PairCode {
                code: "012345".into()
            }
        );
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
            StatusReply::AwaitingCode,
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
