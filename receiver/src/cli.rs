//! The client commands' text: `phonecam status` formatting and the
//! `phonecam pair` dialogue (both talk to the daemon over the status socket).

#[cfg(unix)]
use std::io::Write;

#[cfg(unix)]
use anyhow::{bail, Context};

use crate::status::StatusSnapshot;
#[cfg(unix)]
use crate::status::{StatusClient, StatusReply, StatusRequest, PAIR_RESULT_TIMEOUT};

#[cfg(not(windows))]
const UNPAIRED_HINT: &str = "not paired  (run `phonecam pair`)";
#[cfg(windows)]
const UNPAIRED_HINT: &str = "not paired  (tray icon menu: Pair phone)";

/// Longest phone name printed.
const MAX_NAME_CHARS: usize = 64;

/// A phone-supplied name made safe for a terminal: control characters
/// removed, at most 64 characters.
pub fn sanitize(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect()
}

fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "-".into(), |v| v.to_string())
}

/// The five-line `phonecam status` text.
pub fn format_status(s: &StatusSnapshot) -> String {
    let phone = if s.paired {
        let name = sanitize(s.phone.as_deref().unwrap_or("?"));
        let ip = s
            .phone_ip
            .as_deref()
            .map(|ip| format!(" ({})", sanitize(ip)))
            .unwrap_or_default();
        let rtt = s
            .rtt_ms
            .filter(|_| s.connection == "connected")
            .map(|r| format!(", rtt {r:.0} ms"))
            .unwrap_or_default();
        format!("{name}{ip}  paired, {}{rtt}", s.connection)
    } else {
        UNPAIRED_HINT.to_string()
    };
    let consumer = match (s.consumer_active, s.streaming) {
        _ if s.usage_watch_lost => {
            "unknown (usage events unavailable; on-demand start/stop is off — restart the daemon)"
                .to_string()
        }
        (true, true) => format!("active — streaming {}", s.resolution),
        (true, false) => "active — not streaming".to_string(),
        (false, true) => format!("none — still streaming {} (grace period)", s.resolution),
        (false, false) => "none — idle".to_string(),
    };
    let latency = match s.latency_ms {
        Some((p50, p95, max)) => {
            format!("p50 {p50:.0} ms  p95 {p95:.0} ms  max {max:.0} ms   (capture → device)")
        }
        None => "-  (no measured frames in the last 10 s)".to_string(),
    };
    let network = format!(
        "loss {:.1}%  frames dropped {}  phone send-queue drops {}",
        s.loss_pct,
        s.frames_dropped,
        opt(s.phone_dropped_aus)
    );
    let phone_stats = if s.phone_fps.is_none() && s.phone_kbps.is_none() && s.battery_c.is_none() {
        "-  (no stats: not streaming)".to_string()
    } else {
        format!(
            "{} fps  {} kbps  battery {} °C",
            s.phone_fps
                .map_or_else(|| "-".into(), |f| format!("{f:.1}")),
            opt(s.phone_kbps),
            s.battery_c
                .map_or_else(|| "-".into(), |b| format!("{b:.0}")),
        )
    };
    let hint = if s.camera_blocked {
        "hint:     phone camera blocked by Android - open phonecam on the phone once\n"
    } else {
        ""
    };
    let level = match s.level.as_ref().map(|l| (l.state.as_str(), l)) {
        None => String::new(),
        Some(("on", l)) => format!(
            "level:    on (roll {:.0}°, zoom {:.2}x)\n",
            l.roll_deg, l.zoom
        ),
        Some(("off", _)) => "level:    off\n".to_string(),
        Some(("no_orientation", _)) => "level:    no orientation from phone\n".to_string(),
        Some((other, _)) => format!("level:    {}\n", sanitize(other)),
    };
    format!(
        "phone:    {phone}\nconsumer: {consumer}\nlatency:  {latency}\nnetwork:  {network}\nphone:    {phone_stats}\n{level}{hint}"
    )
}

#[cfg(unix)]
/// The `phonecam pair` dialogue: ask the daemon to pair, print the code for
/// the user to type on the phone, then wait for the phone to confirm. Several
/// phones on the network → list them on `out` and fail asking for `--phone`.
pub fn pair(
    client: &mut StatusClient,
    phone_id: Option<String>,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    match client.request(&StatusRequest::Pair { phone_id })? {
        StatusReply::ShowCode { code } => {
            writeln!(out, "Enter this code on the phone: {}", sanitize(&code))?;
            writeln!(out, "Waiting for the phone… (Ctrl-C cancels)")?;
            out.flush()?;
        }
        StatusReply::Phones { phones } => {
            writeln!(out, "Several phones found on the network:")?;
            for (id, name, ip) in &phones {
                writeln!(
                    out,
                    "  {}  {}  ({})",
                    sanitize(id),
                    sanitize(name),
                    sanitize(ip)
                )?;
            }
            bail!("choose one with `phonecam pair --phone <ID>`");
        }
        StatusReply::Error { msg } => bail!("{msg}"),
        other => bail!("unexpected reply from the daemon: {other:?}"),
    }
    match client
        .read_reply(PAIR_RESULT_TIMEOUT)
        .context("waiting for the phone to confirm")?
    {
        StatusReply::Paired { phone_name } => {
            writeln!(out, "Paired with {}.", sanitize(&phone_name))?;
            Ok(())
        }
        StatusReply::Error { msg } => bail!("{msg}"),
        other => bail!("unexpected reply from the daemon: {other:?}"),
    }
}

/// What the user sees for a daemon error. A daemon from before a request
/// existed answers `bad request: unknown variant …`: say to restart it.
pub fn friendly_error(msg: &str) -> String {
    if msg.starts_with("bad request: unknown variant") {
        "the running phonecam daemon is older than this command; restart it: systemctl --user restart phonecam".into()
    } else {
        msg.into()
    }
}

/// `phonecam settings`.
pub fn format_settings(s: &crate::desktop::Settings, pending: bool, pinned: &[String]) -> String {
    let mut t = format!(
        "Picture size: {}x{}\nHorizon lock: {}\nSmoothing: {:.1} s\nQuality: {}\n",
        s.size.0,
        s.size.1,
        if s.level { "on" } else { "off" },
        s.smooth_s,
        match s.quality {
            crate::desktop::Quality::Lower => "lower",
            crate::desktop::Quality::Normal => "normal",
            crate::desktop::Quality::High => "high",
        }
    );
    if pending {
        t.push_str("(changes waiting for the next call)\n");
    }
    if pinned.iter().any(|p| p == "size") {
        t.push_str("(size set by a command-line flag)\n");
    }
    t
}

/// `phonecam set`'s one line; `size_pinned_and_changed`: the change named a
/// size that a command-line flag overrides.
pub fn format_applied(a: crate::desktop::Applied, size_pinned_and_changed: bool) -> String {
    use crate::desktop::Applied;
    match a {
        Applied::Live | Applied::Now => "Applied.",
        Applied::NextCall => "Saved. Applies at the next call.",
        Applied::None if size_pinned_and_changed => {
            "Saved; the size is set by a command-line flag."
        }
        Applied::None => "No change.",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{Applied, Quality, Settings};

    #[test]
    fn old_daemon_message() {
        let m = friendly_error(
            "bad request: unknown variant `get_settings`, expected one of `status`, `pair`",
        );
        assert!(m.contains("systemctl --user restart phonecam"), "{m}");
        assert!(m.contains("older"), "{m}");
        assert_eq!(friendly_error("x"), "x");
    }

    #[test]
    fn settings_text() {
        let s = Settings {
            size: (1920, 1080),
            level: false,
            smooth_s: 2.5,
            quality: Quality::High,
            phone: String::new(),
        };
        let t = format_settings(&s, true, &["size".into()]);
        for want in [
            "Picture size: 1920x1080",
            "Horizon lock: off",
            "Smoothing: 2.5 s",
            "Quality: high",
            "(changes waiting for the next call)",
            "(size set by a command-line flag)",
        ] {
            assert!(t.contains(want), "{want} in {t}");
        }
        let plain = format_settings(&s, false, &[]);
        assert!(!plain.contains('('), "{plain}");
    }

    #[test]
    fn applied_text() {
        assert_eq!(
            format_applied(Applied::NextCall, false),
            "Saved. Applies at the next call."
        );
        assert_eq!(
            format_applied(Applied::None, true),
            "Saved; the size is set by a command-line flag."
        );
        assert_eq!(format_applied(Applied::None, false), "No change.");
        assert_eq!(format_applied(Applied::Live, false), "Applied.");
        assert_eq!(format_applied(Applied::Now, false), "Applied.");
    }
}
