//! What the Windows tray shows, as plain functions (tested on any OS).
use crate::cli::sanitize;
use crate::status::StatusSnapshot;

/// Longest tray line (the tooltip limit is 127 UTF-16 units; menus stay short).
pub const MAX_TRAY_CHARS: usize = 63;

/// The one-line state for the tray menu and tooltip.
pub fn tray_line(s: &StatusSnapshot) -> String {
    if !s.paired {
        return "Not paired".into();
    }
    if s.connection == "rejected" {
        return "Phone rejected this PC – pair again".into();
    }
    let (pre, post) = match s.connection.as_str() {
        "connected" if s.camera_blocked => ("", " – camera blocked, open phonecam on the phone"),
        "connected" if s.streaming => ("", " – streaming"),
        "connected" => ("", " – ready"),
        "connecting" => ("Connecting to ", "…"),
        _ => ("Looking for ", "…"),
    };
    let budget = MAX_TRAY_CHARS.saturating_sub(pre.chars().count() + post.chars().count());
    let name: String = sanitize(s.phone.as_deref().unwrap_or("phone"))
        .chars()
        .take(budget)
        .collect();
    format!("{pre}{name}{post}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(connection: &str) -> StatusSnapshot {
        StatusSnapshot {
            paired: true,
            phone: Some("Redmi Note 11".into()),
            connection: connection.into(),
            ..Default::default()
        }
    }

    #[test]
    fn tray_line_states() {
        let unpaired = StatusSnapshot {
            connection: "unpaired".into(),
            ..Default::default()
        };
        assert_eq!(tray_line(&unpaired), "Not paired");
        assert_eq!(
            tray_line(&snap("rejected")),
            "Phone rejected this PC – pair again"
        );
        let blocked = StatusSnapshot {
            camera_blocked: true,
            ..snap("connected")
        };
        assert_eq!(
            tray_line(&blocked),
            "Redmi Note 11 – camera blocked, open phonecam on the phone"
        );
        let streaming = StatusSnapshot {
            streaming: true,
            ..snap("connected")
        };
        assert_eq!(tray_line(&streaming), "Redmi Note 11 – streaming");
        assert_eq!(tray_line(&snap("connected")), "Redmi Note 11 – ready");
        assert_eq!(tray_line(&snap("searching")), "Looking for Redmi Note 11…");
        assert_eq!(
            tray_line(&snap("connecting")),
            "Connecting to Redmi Note 11…"
        );
    }

    #[test]
    fn tray_line_sanitizes_and_caps_long_names() {
        let s = StatusSnapshot {
            phone: Some(format!("\u{1b}[31m{}", "x".repeat(200))),
            ..snap("connected")
        };
        let line = tray_line(&s);
        assert!(line.chars().count() <= MAX_TRAY_CHARS, "{line}");
        assert!(!line.chars().any(char::is_control), "{line:?}");
        assert!(line.ends_with("– ready"), "{line}");
    }
}
