//! What the Windows tray shows, as plain functions (tested on any OS).
use crate::cli::sanitize;
use crate::config::{Config, LevelConfig};
use crate::status::{StatusReply, StatusSnapshot};
use serde::{Deserialize, Serialize};
use std::time::Duration;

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

/// The snapshot in a status reply; `None` when the daemon did not answer
/// (timeout, queue full): unknown, not "idle".
pub fn status_from_reply(r: StatusReply) -> Option<StatusSnapshot> {
    match r {
        StatusReply::Status(s) => Some(s),
        _ => None,
    }
}

/// Whether an app may be using the camera; an unknown state counts as in use
/// so deferred settings never restart the receiver under a call.
pub fn camera_maybe_in_use(s: Option<&StatusSnapshot>) -> bool {
    s.is_none_or(|s| s.consumer_active || s.streaming)
}

/// Picture sizes offered in Settings.
pub const SIZES: [(u32, u32); 2] = [(1280, 720), (1920, 1080)];
/// Smoothing slider range, seconds.
pub const MAX_SMOOTH_S: f32 = 5.0;

/// Settings "Quality": the bitrate asked of the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    Lower,
    Normal,
    High,
}

impl Quality {
    pub fn bitrate(self) -> u32 {
        match self {
            Quality::Lower => 2_000_000,
            Quality::Normal => 4_000_000,
            Quality::High => 8_000_000,
        }
    }

    pub fn from_bitrate(b: u32) -> Quality {
        match b {
            0..3_000_000 => Quality::Lower,
            3_000_000..6_000_000 => Quality::Normal,
            _ => Quality::High,
        }
    }
}

/// What the Settings window edits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub size: (u32, u32),
    pub level: bool,
    pub smooth_s: f32,
    pub quality: Quality,
    /// `""` = find the phone automatically (mDNS).
    pub phone: String,
}

impl Settings {
    /// From the config file, defaults for what it leaves out (a size other
    /// than the offered ones shows as 1280x720).
    pub fn from_config(c: &Config) -> Settings {
        let size = match (c.width, c.height) {
            (Some(w), Some(h)) if SIZES.contains(&(w, h)) => (w, h),
            _ => SIZES[0],
        };
        let level = c.level.unwrap_or_default();
        Settings {
            size,
            level: level.enabled.unwrap_or(true),
            smooth_s: level.smooth_s.unwrap_or(1.0),
            quality: Quality::from_bitrate(c.bitrate.unwrap_or(4_000_000)),
            phone: c.phone.clone().unwrap_or_default(),
        }
    }

    /// Writes these settings into `c`, keeping every other key. A bad phone
    /// address is an error and leaves `c` unchanged.
    pub fn apply_to(&self, c: &mut Config) -> anyhow::Result<()> {
        let phone = Some(self.phone.trim().to_string()).filter(|p| !p.is_empty());
        let mut next = c.clone();
        next.phone = phone;
        if next.phone_addr().is_err() {
            anyhow::bail!(
                "The phone address must be an IP address, like 192.168.1.20 (or leave it empty)"
            );
        }
        next.width = Some(self.size.0);
        next.height = Some(self.size.1);
        next.bitrate = Some(self.quality.bitrate());
        next.level = Some(LevelConfig {
            enabled: Some(self.level),
            smooth_s: Some(self.smooth_s.clamp(0.0, MAX_SMOOTH_S)),
            ..c.level.unwrap_or_default()
        });
        *c = next;
        Ok(())
    }
}

/// When saved settings reach the receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyWhen {
    /// Nothing to restart.
    Never,
    /// Restart the receiver now (the camera is not in use).
    Now,
    /// Restart it once no app uses the camera (the phone only takes size,
    /// horizon lock and bitrate when a stream starts).
    WhenIdle,
}

/// What saving `new` over `old` does: smoothing applies live (returned),
/// anything else restarts the receiver, deferred while the camera is in use.
pub fn apply_plan(old: &Settings, new: &Settings, camera_in_use: bool) -> (Option<f32>, ApplyWhen) {
    let smoothing = (old.smooth_s != new.smooth_s).then_some(new.smooth_s);
    let restart = old.size != new.size
        || old.level != new.level
        || old.quality != new.quality
        || old.phone.trim() != new.phone.trim();
    let when = match (restart, camera_in_use) {
        (false, _) => ApplyWhen::Never,
        (true, false) => ApplyWhen::Now,
        (true, true) => ApplyWhen::WhenIdle,
    };
    (smoothing, when)
}

/// When a saved settings change takes effect (reply to `set_settings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applied {
    /// Smoothing only: already in effect.
    Live,
    /// The receiver restarts now (the camera is free).
    Now,
    /// The receiver restarts once no app uses the camera.
    NextCall,
    /// Nothing to apply (no change, or a size a command-line flag pins).
    None,
}

/// The camera state a bar icon shows (`phonecam status` decides it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Indicator {
    /// An app uses the camera and the phone streams.
    Live,
    /// An app wants the camera; the phone is starting.
    Starting,
    /// Nothing uses the camera (includes the grace after the last app).
    Idle,
    /// Something needs the user: unpaired, rejected, blocked, phone missing.
    Problem,
}

impl Indicator {
    pub fn as_str(self) -> &'static str {
        match self {
            Indicator::Live => "live",
            Indicator::Starting => "starting",
            Indicator::Idle => "idle",
            Indicator::Problem => "problem",
        }
    }
}

/// How long the phone may be missing (searching/connecting) before it is a problem.
pub const PROBLEM_AFTER: Duration = Duration::from_secs(5);

/// The indicator for `s`; `in_state_for` is how long `s.connection` has held
/// its value. Rows are checked in order, first match wins.
pub fn indicator(s: &StatusSnapshot, in_state_for: Duration) -> Indicator {
    // A missing phone is only a problem once an app wants the camera.
    let missing = s.consumer_active
        && matches!(s.connection.as_str(), "searching" | "connecting")
        && in_state_for > PROBLEM_AFTER;
    if s.usage_watch_lost
        || !s.paired
        || matches!(s.connection.as_str(), "unpaired" | "rejected")
        || s.camera_blocked
        || missing
    {
        Indicator::Problem
    } else if s.consumer_active && s.streaming {
        Indicator::Live
    } else if s.consumer_active {
        Indicator::Starting
    } else {
        Indicator::Idle
    }
}

/// Some settings to change; `None` = keep.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingsChange {
    #[serde(default)]
    pub size: Option<(u32, u32)>,
    #[serde(default)]
    pub level: Option<bool>,
    #[serde(default)]
    pub smooth_s: Option<f32>,
    #[serde(default)]
    pub quality: Option<Quality>,
}

impl SettingsChange {
    /// `s` with this change's fields replaced.
    pub fn applied_to(&self, s: &Settings) -> Settings {
        Settings {
            size: self.size.unwrap_or(s.size),
            level: self.level.unwrap_or(s.level),
            smooth_s: self.smooth_s.unwrap_or(s.smooth_s),
            quality: self.quality.unwrap_or(s.quality),
            phone: s.phone.clone(),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == SettingsChange::default()
    }

    /// Writes only the keys this change names into `c`; every other key,
    /// including values the menus cannot show (a 1600x900 size, a 5 Mbps
    /// bitrate), stays as it is.
    pub fn write_to(&self, c: &mut Config) {
        if let Some((w, h)) = self.size {
            c.width = Some(w);
            c.height = Some(h);
        }
        if let Some(q) = self.quality {
            c.bitrate = Some(q.bitrate());
        }
        if self.level.is_some() || self.smooth_s.is_some() {
            let mut l = c.level.unwrap_or_default();
            if let Some(on) = self.level {
                l.enabled = Some(on);
            }
            if let Some(s) = self.smooth_s {
                l.smooth_s = Some(s.clamp(0.0, MAX_SMOOTH_S));
            }
            c.level = Some(l);
        }
    }
}

/// Parses `phonecam set` arguments: `size=720p|1080p`, `level=on|off`,
/// `smoothing=<0..=5 s>`, `quality=lower|normal|high`.
pub fn parse_set_args(args: &[String]) -> anyhow::Result<SettingsChange> {
    use anyhow::bail;
    if args.is_empty() {
        bail!("nothing to set; use size=720p|1080p, level=on|off, smoothing=<0-5>, quality=lower|normal|high");
    }
    let mut c = SettingsChange::default();
    for a in args {
        let Some((k, v)) = a.split_once('=') else {
            bail!("{a:?}: expected key=value");
        };
        let dup = match k {
            "size" => c
                .size
                .replace(match v {
                    "720p" => SIZES[0],
                    "1080p" => SIZES[1],
                    _ => bail!("{a:?}: size is 720p or 1080p"),
                })
                .is_some(),
            "level" => c
                .level
                .replace(match v {
                    "on" => true,
                    "off" => false,
                    _ => bail!("{a:?}: level is on or off"),
                })
                .is_some(),
            "smoothing" => {
                let s: f32 = v
                    .parse()
                    .ok()
                    .filter(|s: &f32| s.is_finite() && (0.0..=MAX_SMOOTH_S).contains(s))
                    .ok_or_else(|| anyhow::anyhow!("{a:?}: smoothing is seconds, 0 to 5"))?;
                c.smooth_s.replace(s).is_some()
            }
            "quality" => c
                .quality
                .replace(match v {
                    "lower" => Quality::Lower,
                    "normal" => Quality::Normal,
                    "high" => Quality::High,
                    _ => bail!("{a:?}: quality is lower, normal or high"),
                })
                .is_some(),
            _ => bail!("{a:?}: unknown setting (size, level, smoothing, quality)"),
        };
        if dup {
            bail!("{k} given twice");
        }
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::control::proto::CameraSettings;
    use std::time::Duration;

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

    #[test]
    fn quality_mapping() {
        assert_eq!(Quality::Lower.bitrate(), 2_000_000);
        assert_eq!(Quality::Normal.bitrate(), 4_000_000);
        assert_eq!(Quality::High.bitrate(), 8_000_000);
        assert_eq!(Quality::from_bitrate(4_000_000), Quality::Normal);
        assert_eq!(Quality::from_bitrate(1_000_000), Quality::Lower);
        assert_eq!(Quality::from_bitrate(50_000_000), Quality::High);
    }

    #[test]
    fn settings_defaults_from_empty_config() {
        let s = Settings::from_config(&Config::default());
        assert_eq!(
            s,
            Settings {
                size: (1280, 720),
                level: true,
                smooth_s: 1.0,
                quality: Quality::Normal,
                phone: String::new(),
            }
        );
    }

    #[test]
    fn settings_roundtrip_keeps_other_keys() {
        let mut c = Config {
            udp_port: Some(5006),
            camera: Some(CameraSettings {
                sharpness: Some(3),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut s = Settings::from_config(&c);
        s.size = (1920, 1080);
        s.level = false;
        s.smooth_s = 2.5;
        s.quality = Quality::High;
        s.phone = "192.168.1.73".into();
        s.apply_to(&mut c).unwrap();
        assert_eq!(c.udp_port, Some(5006));
        assert_eq!(c.camera.unwrap().sharpness, Some(3));
        assert_eq!((c.width, c.height), (Some(1920), Some(1080)));
        assert_eq!(c.bitrate, Some(8_000_000));
        assert_eq!(c.level.unwrap().enabled, Some(false));
        assert_eq!(c.level.unwrap().smooth_s, Some(2.5));
        assert_eq!(c.phone.as_deref(), Some("192.168.1.73"));
        assert_eq!(Settings::from_config(&c), s);
        s.phone = "  ".into();
        s.apply_to(&mut c).unwrap();
        assert_eq!(c.phone, None);
    }

    #[test]
    fn invalid_phone_address_is_rejected() {
        let mut c = Config {
            width: Some(1280),
            ..Default::default()
        };
        let before = c.clone();
        for bad in ["abc", "1.2.3"] {
            let s = Settings {
                phone: bad.into(),
                size: (1920, 1080),
                ..Settings::from_config(&c)
            };
            let e = s.apply_to(&mut c).unwrap_err();
            assert_eq!(
                format!("{e:#}"),
                "The phone address must be an IP address, like 192.168.1.20 (or leave it empty)",
                "{bad}"
            );
            assert_eq!(c, before, "{bad}");
        }
    }

    #[test]
    fn apply_plan_rules() {
        let old = Settings::from_config(&Config::default());
        let smooth = Settings {
            smooth_s: 2.0,
            ..old.clone()
        };
        assert_eq!(
            apply_plan(&old, &smooth, false),
            (Some(2.0), ApplyWhen::Never)
        );
        assert_eq!(
            apply_plan(&old, &smooth, true),
            (Some(2.0), ApplyWhen::Never)
        );
        let quality = Settings {
            quality: Quality::High,
            ..old.clone()
        };
        assert_eq!(apply_plan(&old, &quality, false), (None, ApplyWhen::Now));
        let both = Settings {
            level: false,
            ..smooth.clone()
        };
        assert_eq!(
            apply_plan(&old, &both, true),
            (Some(2.0), ApplyWhen::WhenIdle)
        );
        assert_eq!(apply_plan(&old, &old, true), (None, ApplyWhen::Never));
    }

    #[test]
    fn size_change_in_call_waits_for_idle() {
        let old = Settings::from_config(&Config::default());
        let big = Settings {
            size: (1920, 1080),
            ..old.clone()
        };
        assert_eq!(apply_plan(&old, &big, true), (None, ApplyWhen::WhenIdle));
        assert_eq!(apply_plan(&old, &big, false), (None, ApplyWhen::Now));
    }

    #[test]
    fn status_unavailable_is_not_idle() {
        let busy = StatusSnapshot {
            streaming: true,
            ..Default::default()
        };
        assert_eq!(
            status_from_reply(StatusReply::Status(busy.clone())),
            Some(busy)
        );
        // A daemon that did not answer tells nothing: never "idle".
        let timeout = StatusReply::Error {
            msg: "the daemon did not answer".into(),
        };
        assert_eq!(status_from_reply(timeout.clone()), None);
        assert!(camera_maybe_in_use(None));
        assert!(camera_maybe_in_use(Some(&StatusSnapshot {
            consumer_active: true,
            ..Default::default()
        })));
        assert!(!camera_maybe_in_use(Some(&StatusSnapshot::default())));
    }

    #[test]
    fn indicator_rows_in_order() {
        let mut s = snap("connected");
        assert_eq!(indicator(&s, Duration::ZERO), Indicator::Idle);
        s.consumer_active = true;
        assert_eq!(indicator(&s, Duration::ZERO), Indicator::Starting);
        s.streaming = true;
        assert_eq!(indicator(&s, Duration::ZERO), Indicator::Live);
        s.usage_watch_lost = true; // row 1 beats live
        assert_eq!(indicator(&s, Duration::ZERO), Indicator::Problem);
    }

    #[test]
    fn indicator_problem_cases() {
        for c in ["unpaired", "rejected"] {
            assert_eq!(
                indicator(&snap(c), Duration::ZERO),
                Indicator::Problem,
                "{c}"
            );
        }
        let mut b = snap("connected");
        b.camera_blocked = true;
        assert_eq!(indicator(&b, Duration::ZERO), Indicator::Problem);
        for c in ["searching", "connecting"] {
            let mut s = snap(c);
            s.consumer_active = true;
            assert_eq!(
                indicator(&s, Duration::from_secs(4)),
                Indicator::Starting,
                "{c} 4 s"
            );
            assert_eq!(
                indicator(&s, Duration::from_secs(6)),
                Indicator::Problem,
                "{c} 6 s"
            );
            s.consumer_active = false; // no app wants the camera: nothing is broken
            assert_eq!(
                indicator(&s, Duration::from_secs(6)),
                Indicator::Idle,
                "{c} idle 6 s"
            );
        }
    }

    #[test]
    fn indicator_grace_is_idle() {
        let mut s = snap("connected");
        s.streaming = true; // last app left, phone still streaming for the grace
        assert_eq!(indicator(&s, Duration::ZERO), Indicator::Idle);
    }

    #[test]
    fn settings_change_applies_only_given_fields() {
        let base = Settings {
            size: SIZES[0],
            level: true,
            smooth_s: 1.0,
            quality: Quality::Normal,
            phone: "10.0.0.2".into(),
        };
        let ch = SettingsChange {
            size: Some(SIZES[1]),
            smooth_s: Some(2.5),
            ..Default::default()
        };
        let n = ch.applied_to(&base);
        assert_eq!(
            (n.size, n.smooth_s, n.level, n.quality, n.phone.as_str()),
            (SIZES[1], 2.5, true, Quality::Normal, "10.0.0.2")
        );
        assert!(SettingsChange::default().is_empty());
        assert!(!ch.is_empty());
    }

    #[test]
    fn parse_set_args_accepts_all_keys() {
        let a: Vec<String> = ["size=1080p", "level=off", "smoothing=0.5", "quality=high"]
            .map(String::from)
            .into();
        assert_eq!(
            parse_set_args(&a).unwrap(),
            SettingsChange {
                size: Some((1920, 1080)),
                level: Some(false),
                smooth_s: Some(0.5),
                quality: Some(Quality::High),
            }
        );
    }

    #[test]
    fn parse_set_args_rejects_bad_input() {
        for bad in [
            &[][..],
            &["size"],
            &["size=4k"],
            &["level=maybe"],
            &["smoothing=6"],
            &["smoothing=NaN"],
            &["smoothing=-1"],
            &["quality=best"],
            &["colour=red"],
            &["level=on", "level=off"],
        ] {
            let a: Vec<String> = bad.iter().map(|s| s.to_string()).collect();
            assert!(parse_set_args(&a).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn quality_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&Quality::Lower).unwrap(), "\"lower\"");
        assert_eq!(serde_json::to_string(&Indicator::Live).unwrap(), "\"live\"");
    }
}
