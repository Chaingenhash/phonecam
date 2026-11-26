//! `~/.config/phonecam/config.toml` (optional) and the standard paths.
//!
//! ```toml
//! width = 1280          # output size
//! height = 720
//! grace_s = 10          # keep streaming this long after the last consumer
//! phone = "192.168.1.83"   # skip mDNS; "ip" or "ip:port"
//! control_port = 5005   # port used with a bare `phone = "ip"`
//! bitrate = 4000000     # bps asked of the phone's encoder
//! udp_port = 5004       # UDP port the stream arrives on
//!
//! [camera]              # image quality; each key optional (phone default)
//! edge = "hq"           # off | fast | hq
//! noise_reduction = "minimal"  # off | fast | hq | minimal
//! sharpness = 4         # 0..=6 (Qualcomm phones only)
//!
//! [level]               # horizon lock; each key optional
//! enabled = true
//! smooth_s = 1.0        # 0..=5 seconds of roll smoothing
//! capture_width = 1440  # even, <= 4096; unset = 1440x1080 whatever the output
//! capture_height = 1080
//! ```

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};

use crate::control::proto::CameraSettings;

/// The phone's control port (TCP).
pub const DEFAULT_CONTROL_PORT: u16 = 5005;

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
/// Unknown keys and sections are errors, so a typo never silently drops a setting.
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    /// UDP port the stream arrives on (the `--port` flag overrides it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp_port: Option<u16>,
    /// Unknown keys inside `[camera]` are errors (typos would otherwise be silent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<LevelConfig>,
}

impl Config {
    /// The `phone` override as a socket address: `"ip"` uses `control_port`
    /// (default 5005), `"ip:port"` (or `"[v6]:port"`) its own port. `None`
    /// when unset (use mDNS).
    pub fn phone_addr(&self) -> anyhow::Result<Option<SocketAddr>> {
        let Some(phone) = self.phone.as_deref().map(str::trim) else {
            return Ok(None);
        };
        if let Ok(sa) = phone.parse::<SocketAddr>() {
            return Ok(Some(sa));
        }
        if let Ok(ip) = phone.parse::<IpAddr>() {
            let port = self.control_port.unwrap_or(DEFAULT_CONTROL_PORT);
            return Ok(Some(SocketAddr::new(ip, port)));
        }
        bail!("config: phone = {phone:?} is not an IP address or ip:port")
    }
}

/// The `[level]` section: horizon lock. Unknown keys are errors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LevelConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smooth_s: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_height: Option<u32>,
}

/// The horizon lock's settings with defaults applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelSettings {
    pub enabled: bool,
    /// Roll smoothing time constant, seconds.
    pub smooth_s: f32,
    pub capture_width: u32,
    pub capture_height: u32,
}

impl Default for LevelSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            smooth_s: 1.0,
            capture_width: 1440,
            capture_height: 1080,
        }
    }
}

/// Load the config; a missing file is the default config.
pub fn load_config(path: &Path) -> anyhow::Result<Config> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Write the config to `path` (creating its directory): written to a
/// temporary file first, then renamed over the old one.
pub fn save_config(path: &Path, cfg: &Config) -> anyhow::Result<()> {
    let text = toml::to_string(cfg).context("serialising the config")?;
    let dir = path.parent().context("config path has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

/// `~/.config/phonecam` (Windows: `%APPDATA%\\phonecam`).
#[cfg(not(windows))]
pub fn config_dir() -> anyhow::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".config").join("phonecam"))
}

/// `%APPDATA%\\phonecam`.
#[cfg(windows)]
pub fn config_dir() -> anyhow::Result<PathBuf> {
    let appdata = std::env::var_os("APPDATA")
        .filter(|h| !h.is_empty())
        .context("APPDATA is not set")?;
    Ok(PathBuf::from(appdata).join("phonecam"))
}

/// `~/.config/phonecam/config.toml`.
pub fn config_path() -> anyhow::Result<PathBuf> {
    Ok(config_dir()?.join("config.toml"))
}

/// `~/.config/phonecam/pairing.json`.
pub fn pairing_path() -> anyhow::Result<PathBuf> {
    Ok(config_dir()?.join("pairing.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::proto::{EdgeMode, NoiseReduction};
    use std::net::SocketAddr;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "phonecam-config-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn config_missing_is_default() {
        let c = load_config(&tmp("missing").join("config.toml")).unwrap();
        assert_eq!(c.width, None);
        assert_eq!(c.height, None);
        assert_eq!(c.grace_s, None);
        assert_eq!(c.phone, None);
        assert_eq!(c.control_port, None);
    }

    #[test]
    fn config_parses_all_fields() {
        let p = tmp("full").join("config.toml");
        std::fs::write(
            &p,
            "width = 1920\nheight = 1080\ngrace_s = 3\nphone = \"192.168.1.83\"\ncontrol_port = 6000\n",
        )
        .unwrap();
        let c = load_config(&p).unwrap();
        assert_eq!(c.width, Some(1920));
        assert_eq!(c.height, Some(1080));
        assert_eq!(c.grace_s, Some(3));
        assert_eq!(c.phone.as_deref(), Some("192.168.1.83"));
        assert_eq!(c.control_port, Some(6000));
    }

    #[test]
    fn config_parses_camera_and_bitrate() {
        let p = tmp("cam").join("config.toml");
        std::fs::write(
            &p,
            "bitrate = 8000000\n[camera]\nedge = \"hq\"\nnoise_reduction = \"minimal\"\nsharpness = 4\n",
        )
        .unwrap();
        let c = load_config(&p).unwrap();
        assert_eq!(c.bitrate, Some(8_000_000));
        assert_eq!(
            c.camera,
            Some(CameraSettings {
                edge: Some(EdgeMode::Hq),
                noise_reduction: Some(NoiseReduction::Minimal),
                sharpness: Some(4),
            })
        );
    }

    #[test]
    fn config_parses_level_and_rejects_typos() {
        let p = tmp("level").join("config.toml");
        std::fs::write(
            &p,
            "[level]\nenabled = false\nsmooth_s = 0.5\ncapture_width = 1280\ncapture_height = 960\n",
        )
        .unwrap();
        let c = load_config(&p).unwrap();
        assert_eq!(
            c.level,
            Some(LevelConfig {
                enabled: Some(false),
                smooth_s: Some(0.5),
                capture_width: Some(1280),
                capture_height: Some(960),
            })
        );
        std::fs::write(&p, "[level]\nsmooth = 1\n").unwrap();
        assert!(load_config(&p).is_err());
    }

    #[test]
    fn config_camera_typo_is_an_error() {
        for bad in [
            "[camera]\nnoise_reducton = \"minimal\"\n",
            "[camera]\nedge = \"high\"\n",
        ] {
            let p = tmp("camtypo").join("config.toml");
            std::fs::write(&p, bad).unwrap();
            assert!(load_config(&p).is_err(), "{bad}");
        }
    }

    #[test]
    fn config_unknown_top_level_key_is_an_error() {
        for bad in ["[Camera]\nedge = \"off\"\n", "bitrat = 8000000\n"] {
            let p = tmp("toptypo").join("config.toml");
            std::fs::write(&p, bad).unwrap();
            assert!(load_config(&p).is_err(), "{bad}");
        }
    }

    #[test]
    fn config_syntax_error_is_an_error() {
        let p = tmp("bad").join("config.toml");
        std::fs::write(&p, "width = \"wide\"\n").unwrap();
        let e = load_config(&p).unwrap_err();
        assert!(format!("{e:#}").contains("config.toml"), "{e:#}");
    }

    #[test]
    fn phone_override_ip_uses_control_port() {
        let mut c = Config {
            phone: Some("192.168.1.83".into()),
            ..Default::default()
        };
        let want: SocketAddr = "192.168.1.83:5005".parse().unwrap();
        assert_eq!(c.phone_addr().unwrap(), Some(want));
        c.control_port = Some(6000);
        let want: SocketAddr = "192.168.1.83:6000".parse().unwrap();
        assert_eq!(c.phone_addr().unwrap(), Some(want));
    }

    #[test]
    fn phone_override_ip_port_wins() {
        let c = Config {
            phone: Some("10.0.0.2:7000".into()),
            control_port: Some(6000),
            ..Default::default()
        };
        let want: SocketAddr = "10.0.0.2:7000".parse().unwrap();
        assert_eq!(c.phone_addr().unwrap(), Some(want));
        let c = Config {
            phone: Some("fe80::1".into()),
            ..Default::default()
        };
        let want: SocketAddr = "[fe80::1]:5005".parse().unwrap();
        assert_eq!(c.phone_addr().unwrap(), Some(want));
    }

    #[test]
    fn phone_override_absent_or_bad() {
        assert_eq!(Config::default().phone_addr().unwrap(), None);
        let c = Config {
            phone: Some("my-phone.lan".into()),
            ..Default::default()
        };
        assert!(c.phone_addr().is_err());
    }

    #[test]
    fn udp_port_parses_and_roundtrips() {
        let c: Config = toml::from_str("udp_port = 5006").unwrap();
        assert_eq!(c.udp_port, Some(5006));
        let cfg = Config {
            width: Some(1920),
            height: Some(1080),
            bitrate: Some(8_000_000),
            phone: Some("192.168.1.83".into()),
            udp_port: Some(5006),
            level: Some(LevelConfig {
                enabled: Some(false),
                smooth_s: Some(2.5),
                ..Default::default()
            }),
            ..Default::default()
        };
        let path = tmp("save").join("sub").join("config.toml");
        save_config(&path, &cfg).unwrap();
        assert_eq!(load_config(&path).unwrap(), cfg);
        let text = std::fs::read_to_string(&path).unwrap();
        for unset in ["grace_s", "control_port", "camera", "capture_width"] {
            assert!(!text.contains(unset), "{unset} written: {text}");
        }
    }
}
