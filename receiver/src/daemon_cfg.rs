//! Daemon settings: command-line overrides over `config.toml` over defaults.
//! Shared by the Linux command line and the Windows tray app.
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

use crate::config::{Config, LevelConfig, LevelSettings};
use crate::control::proto::CameraSettings;
use crate::daemon::DaemonConfig;

/// Largest frame side accepted on the command line.
pub const MAX_DIMENSION: u32 = 4096;
pub const DEFAULT_WIDTH: u32 = 1280;
pub const DEFAULT_HEIGHT: u32 = 720;
pub const DEFAULT_FPS: u32 = 30;
pub const DEFAULT_BITRATE: u32 = 4_000_000;
pub const DEFAULT_GRACE_S: u64 = 10;
pub const DEFAULT_UDP_PORT: u16 = 5004;
pub const BITRATE_RANGE: std::ops::RangeInclusive<u32> = 100_000..=50_000_000;

/// What the command line may override (Windows passes `Overrides::default()`).
#[derive(Debug, Clone)]
pub struct Overrides {
    pub port: Option<u16>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bind: IpAddr,
    pub watch_usage: bool,
}

impl Default for Overrides {
    fn default() -> Self {
        Overrides {
            port: None,
            width: None,
            height: None,
            bind: IpAddr::from([0, 0, 0, 0]),
            watch_usage: false,
        }
    }
}

pub fn check_dimension(v: u32) -> Result<u32, String> {
    if v == 0 || !v.is_multiple_of(2) || v > MAX_DIMENSION {
        return Err(format!(
            "must be an even number between 2 and {MAX_DIMENSION}, got {v}"
        ));
    }
    Ok(v)
}

/// Largest capture side the horizon lock accepts.
const MAX_CAPTURE: u32 = 4096;
/// Longest roll smoothing, seconds.
const MAX_SMOOTH_S: f32 = 5.0;

/// `[level]` over its defaults. Capture sizes are only derived and checked
/// when levelling is on; unset ones are 1440x1080 whatever the output (the
/// warp upscales), explicit ones must be even, at least the output size and
/// at most 4096.
fn level_settings(l: LevelConfig, width: u32, height: u32) -> anyhow::Result<LevelSettings> {
    let d = LevelSettings::default();
    let enabled = l.enabled.unwrap_or(d.enabled);
    let smooth_s = l.smooth_s.unwrap_or(d.smooth_s);
    if !(0.0..=MAX_SMOOTH_S).contains(&smooth_s) {
        anyhow::bail!(
            "config level.smooth_s: must be between 0 and {MAX_SMOOTH_S}, got {smooth_s}"
        );
    }
    if !enabled {
        return Ok(LevelSettings {
            enabled,
            smooth_s,
            capture_width: l.capture_width.unwrap_or(d.capture_width),
            capture_height: l.capture_height.unwrap_or(d.capture_height),
        });
    }
    // Unset sizes default to 1440x1080 whatever the output: it is the largest
    // 4:3 the phone's H.264 level 4 takes, and the warp upscales it.
    let s = LevelSettings {
        enabled,
        smooth_s,
        capture_width: l.capture_width.unwrap_or(d.capture_width),
        capture_height: l.capture_height.unwrap_or(d.capture_height),
    };
    for (key, set, v, out) in [
        ("capture_width", l.capture_width, s.capture_width, width),
        ("capture_height", l.capture_height, s.capture_height, height),
    ] {
        if set.is_some() && (v % 2 != 0 || v > MAX_CAPTURE || v < out) {
            anyhow::bail!(
                "config level.{key}: must be even, at least the output size ({out}) and at most {MAX_CAPTURE}, got {v}"
            );
        }
    }
    Ok(s)
}

/// Command line over config file over defaults.
pub fn daemon_config(
    args: &Overrides,
    config: &Config,
    pairing_path: &Path,
    settings_file: Option<&Path>,
) -> anyhow::Result<DaemonConfig> {
    let dim = |cli: Option<u32>, file: Option<u32>, key: &str, default: u32| match cli {
        Some(v) => Ok(v),
        None => file
            .map(|v| check_dimension(v).map_err(|e| anyhow::anyhow!("config {key}: {e}")))
            .unwrap_or(Ok(default)),
    };
    let bitrate = config.bitrate.unwrap_or(DEFAULT_BITRATE);
    if !BITRATE_RANGE.contains(&bitrate) {
        anyhow::bail!(
            "config bitrate: must be between {} and {} bps, got {bitrate}",
            BITRATE_RANGE.start(),
            BITRATE_RANGE.end()
        );
    }
    if let Some(v) = config.camera.and_then(|c| c.sharpness) {
        if v > CameraSettings::MAX_SHARPNESS {
            anyhow::bail!(
                "config camera.sharpness: must be 0..={}, got {v}",
                CameraSettings::MAX_SHARPNESS
            );
        }
    }
    let width = dim(args.width, config.width, "width", DEFAULT_WIDTH)?;
    let height = dim(args.height, config.height, "height", DEFAULT_HEIGHT)?;
    let level = level_settings(config.level.unwrap_or_default(), width, height)?;
    Ok(DaemonConfig {
        width,
        height,
        fps: DEFAULT_FPS,
        bitrate,
        udp_port: args.port.or(config.udp_port).unwrap_or(DEFAULT_UDP_PORT),
        camera: config.camera.filter(|c| !c.is_empty()),
        level,
        grace: Duration::from_secs(config.grace_s.unwrap_or(DEFAULT_GRACE_S)),
        phone_override: config.phone_addr()?,
        pairing_path: pairing_path.to_path_buf(),
        bind: args.bind,
        log_usage: args.watch_usage,
        settings_file: settings_file.map(Path::to_path_buf),
        pinned: if args.width.is_some() || args.height.is_some() {
            vec!["size".into()]
        } else {
            Vec::new()
        },
    })
}
