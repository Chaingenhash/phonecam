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
