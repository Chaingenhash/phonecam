//! phonecam: use a phone as a webcam. H.264/RTP over UDP in, YUYV frames to
//! a v4l2loopback device out; the phone camera runs only while a consumer
//! streams from the device.
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand};

use phonecam::cli;
use phonecam::config::{
    config_path, load_config, pairing_path, Config, LevelConfig, LevelSettings,
};
use phonecam::control::proto::CameraSettings;
use phonecam::daemon::{self, DaemonConfig};
use phonecam::status::{socket_path, StatusClient, StatusReply, StatusRequest};

/// Largest frame side accepted on the command line.
const MAX_DIMENSION: u32 = 4096;
const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;
const DEFAULT_FPS: u32 = 30;
const DEFAULT_BITRATE: u32 = 4_000_000;
const DEFAULT_GRACE_S: u64 = 10;
const DEFAULT_UDP_PORT: u16 = 5004;
const BITRATE_RANGE: std::ops::RangeInclusive<u32> = 100_000..=50_000_000;

#[derive(Parser)]
#[command(version, about = "Use a phone as a webcam")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Receive a phone camera stream and expose it as a webcam.
    Daemon(Args),
    /// Pair with a phone (press "Pair new PC" in the phone app first).
    Pair {
        /// The phone's id, when several phones are found on the network.
        #[arg(long)]
        phone: Option<String>,
    },
    /// Show the running daemon's state.
    Status {
        /// Print the raw JSON snapshot.
        #[arg(long)]
        json: bool,
    },
    /// Forget the paired phone.
    Forget,
    /// Ask the phone to start streaming now (e.g. after it stopped on an error).
    Start,
}

#[derive(clap::Args)]
struct Args {
    /// v4l2loopback output device.
    #[arg(long, default_value = "/dev/video10")]
    device: PathBuf,
    /// UDP port to listen on [default: config `udp_port`, else 5004].
    #[arg(long)]
    port: Option<u16>,
    /// Output frame width (even, 2..=4096) [default: config `width`, else 1280].
    #[arg(long, value_parser = parse_dimension)]
    width: Option<u32>,
    /// Output frame height (even, 2..=4096) [default: config `height`, else 720].
    #[arg(long, value_parser = parse_dimension)]
    height: Option<u32>,
    /// Address to bind.
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
    /// Log every v4l2loopback client-usage event (a consumer started/stopped
    /// streaming) at info level.
    #[arg(long)]
    watch_usage: bool,
}

fn parse_dimension(s: &str) -> Result<u32, String> {
    let v: u32 = s.parse().map_err(|e| format!("not a number: {e}"))?;
    check_dimension(v)
}

fn check_dimension(v: u32) -> Result<u32, String> {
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
fn daemon_config(
    args: &Args,
    config: &Config,
    pairing_path: &Path,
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
    })
}

/// A request whose only good answer is `Ok`.
fn simple(client: &mut StatusClient, req: StatusRequest, done: &str) -> anyhow::Result<()> {
    match client.request(&req)? {
        StatusReply::Ok => {
            println!("{done}");
            Ok(())
        }
        StatusReply::Error { msg } => anyhow::bail!("{msg}"),
        other => anyhow::bail!("unexpected reply from the daemon: {other:?}"),
    }
}

fn client_command(cmd: Command) -> anyhow::Result<()> {
    let mut client = StatusClient::connect(&socket_path()?)?;
    match cmd {
        Command::Daemon(_) => unreachable!("not a client command"),
        Command::Pair { phone } => cli::pair(&mut client, phone, &mut std::io::stdout()),
        Command::Status { json } => match client.request(&StatusRequest::Status)? {
            StatusReply::Status(s) if json => {
                println!("{}", serde_json::to_string_pretty(&s)?);
                Ok(())
            }
            StatusReply::Status(s) => {
                print!("{}", cli::format_status(&s));
                Ok(())
            }
            StatusReply::Error { msg } => anyhow::bail!("{msg}"),
            other => anyhow::bail!("unexpected reply from the daemon: {other:?}"),
        },
        Command::Forget => simple(&mut client, StatusRequest::Forget, "Pairing forgotten."),
        Command::Start => simple(&mut client, StatusRequest::Start, "Start requested."),
    }
}

pub fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Daemon(args) => {
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
                .init();
            let config = load_config(&config_path()?)?;
            let cfg = daemon_config(&args, &config, &pairing_path()?)?;
            daemon::run(cfg, &args.device)
        }
        cmd => {
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
                .init();
            if let Err(e) = client_command(cmd) {
                eprintln!("{e:#}");
                std::process::exit(1);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_are_validated() {
        assert_eq!(parse_dimension("1280"), Ok(1280));
        assert_eq!(parse_dimension("4096"), Ok(4096));
        assert!(parse_dimension("0").is_err());
        assert!(parse_dimension("641").is_err());
        assert!(parse_dimension("4098").is_err());
        assert!(parse_dimension("abc").is_err());
    }

    fn args(argv: &[&str]) -> Args {
        let mut v = vec!["r", "daemon"];
        v.extend_from_slice(argv);
        let Command::Daemon(a) = Cli::try_parse_from(v).unwrap().command else {
            panic!("not daemon")
        };
        a
    }

    #[test]
    fn cli_rejects_bad_sizes() {
        assert!(Cli::try_parse_from(["r", "daemon", "--width", "0"]).is_err());
        assert!(Cli::try_parse_from(["r", "daemon", "--height", "721"]).is_err());
        assert!(Cli::try_parse_from(["r", "daemon", "--width", "8192"]).is_err());
        let a = args(&["--width", "1920", "--height", "1080"]);
        assert_eq!((a.width, a.height), (Some(1920), Some(1080)));
    }

    #[test]
    fn client_subcommands_parse() {
        let c = |v: &[&str]| Cli::try_parse_from(v).unwrap().command;
        assert!(matches!(c(&["r", "pair"]), Command::Pair { phone: None }));
        assert!(
            matches!(c(&["r", "pair", "--phone", "ab"]), Command::Pair { phone: Some(p) } if p == "ab")
        );
        assert!(matches!(
            c(&["r", "status"]),
            Command::Status { json: false }
        ));
        assert!(matches!(
            c(&["r", "status", "--json"]),
            Command::Status { json: true }
        ));
        assert!(matches!(c(&["r", "forget"]), Command::Forget));
        assert!(matches!(c(&["r", "start"]), Command::Start));
    }

    #[test]
    fn daemon_config_defaults() {
        let c = daemon_config(&args(&[]), &Config::default(), Path::new("/p.json")).unwrap();
        assert_eq!(
            (c.width, c.height, c.fps, c.bitrate),
            (1280, 720, 30, 4_000_000)
        );
        assert_eq!(c.udp_port, 5004);
        assert_eq!(c.grace, Duration::from_secs(10));
        assert_eq!(c.phone_override, None);
        assert_eq!(c.pairing_path, Path::new("/p.json"));
        assert!(!c.log_usage);
        assert_eq!(c.camera, None);
    }

    #[test]
    fn daemon_config_camera_and_bitrate() {
        let file = Config {
            bitrate: Some(8_000_000),
            camera: Some(CameraSettings {
                sharpness: Some(5),
                ..Default::default()
            }),
            ..Default::default()
        };
        let c = daemon_config(&args(&[]), &file, Path::new("/p.json")).unwrap();
        assert_eq!(c.bitrate, 8_000_000);
        assert_eq!(c.camera.unwrap().sharpness, Some(5));
    }

    #[test]
    fn daemon_config_rejects_bad_camera_values() {
        let sharp = Config {
            camera: Some(CameraSettings {
                sharpness: Some(7),
                ..Default::default()
            }),
            ..Default::default()
        };
        let Err(e) = daemon_config(&args(&[]), &sharp, Path::new("/p.json")) else {
            panic!("sharpness 7 accepted");
        };
        assert!(format!("{e:#}").contains("sharpness"), "{e:#}");
        for br in [0, 99_999, 50_000_001] {
            let c = Config {
                bitrate: Some(br),
                ..Default::default()
            };
            assert!(
                daemon_config(&args(&[]), &c, Path::new("/p.json")).is_err(),
                "{br}"
            );
        }
    }

    #[test]
    fn config_camera_empty_sends_nothing() {
        let c = Config {
            camera: Some(CameraSettings::default()),
            ..Default::default()
        };
        assert_eq!(
            daemon_config(&args(&[]), &c, Path::new("/p.json"))
                .unwrap()
                .camera,
            None
        );
    }

    fn level_cfg(l: LevelConfig) -> Config {
        Config {
            level: Some(l),
            ..Default::default()
        }
    }

    #[test]
    fn config_level_defaults() {
        let c = daemon_config(&args(&[]), &Config::default(), Path::new("/p.json")).unwrap();
        assert_eq!(
            c.level,
            LevelSettings {
                enabled: true,
                smooth_s: 1.0,
                capture_width: 1440,
                capture_height: 1080
            }
        );
    }

    #[test]
    fn config_level_overrides() {
        let file = level_cfg(LevelConfig {
            enabled: Some(false),
            smooth_s: Some(1.5),
            capture_width: Some(1280),
            capture_height: Some(960),
        });
        let c = daemon_config(&args(&[]), &file, Path::new("/p.json")).unwrap();
        assert_eq!(
            c.level,
            LevelSettings {
                enabled: false,
                smooth_s: 1.5,
                capture_width: 1280,
                capture_height: 960
            }
        );
    }

    #[test]
    fn config_level_rejects_bad_values() {
        let bad = [
            LevelConfig {
                smooth_s: Some(-1.0),
                ..Default::default()
            },
            LevelConfig {
                smooth_s: Some(5.5),
                ..Default::default()
            },
            LevelConfig {
                smooth_s: Some(f32::NAN),
                ..Default::default()
            },
            LevelConfig {
                capture_width: Some(1281),
                ..Default::default()
            },
            LevelConfig {
                capture_height: Some(1081),
                ..Default::default()
            },
            // Smaller than the 1280x720 output.
            LevelConfig {
                capture_width: Some(1024),
                capture_height: Some(768),
                ..Default::default()
            },
            LevelConfig {
                capture_width: Some(4098),
                ..Default::default()
            },
        ];
        for l in bad {
            assert!(
                daemon_config(&args(&[]), &level_cfg(l), Path::new("/p.json")).is_err(),
                "{l:?}"
            );
        }
    }

    #[test]
    fn level_disabled_skips_capture_checks() {
        let file = level_cfg(LevelConfig {
            enabled: Some(false),
            ..Default::default()
        });
        let a = args(&["--width", "1920", "--height", "1080"]);
        assert!(daemon_config(&a, &file, Path::new("/p.json")).is_ok());
        let odd = level_cfg(LevelConfig {
            enabled: Some(false),
            capture_width: Some(1281),
            ..Default::default()
        });
        assert!(daemon_config(&a, &odd, Path::new("/p.json")).is_ok());
    }

    #[test]
    fn level_default_capture_derived_for_large_output() {
        let a = args(&["--width", "1920", "--height", "1080"]);
        let c = daemon_config(&a, &Config::default(), Path::new("/p.json")).unwrap();
        assert_eq!(
            (c.level.capture_width, c.level.capture_height),
            (1440, 1080)
        );
    }

    #[test]
    fn level_default_capture_for_720p_is_1440x1080() {
        let c = daemon_config(&args(&[]), &Config::default(), Path::new("/p.json")).unwrap();
        assert_eq!(
            (c.level.capture_width, c.level.capture_height),
            (1440, 1080)
        );
    }

    #[test]
    fn daemon_config_cli_over_file() {
        let file = Config {
            width: Some(1920),
            height: Some(1080),
            grace_s: Some(3),
            phone: Some("10.0.0.2".into()),
            control_port: None,
            ..Default::default()
        };
        let c = daemon_config(
            &args(&["--width", "640", "--watch-usage"]),
            &file,
            Path::new("/p"),
        )
        .unwrap();
        assert_eq!((c.width, c.height), (640, 1080));
        assert_eq!(c.grace, Duration::from_secs(3));
        assert_eq!(c.phone_override, Some("10.0.0.2:5005".parse().unwrap()));
        assert!(c.log_usage);
        let bad = Config {
            width: Some(641),
            ..Default::default()
        };
        assert!(daemon_config(&args(&[]), &bad, Path::new("/p")).is_err());
    }

    #[test]
    fn port_precedence() {
        let file = Config {
            udp_port: Some(5006),
            ..Default::default()
        };
        let p = Path::new("/p.json");
        let c = |a: &[&str], f: &Config| daemon_config(&args(a), f, p).unwrap().udp_port;
        assert_eq!(c(&["--port", "6000"], &file), 6000);
        assert_eq!(c(&[], &file), 5006);
        assert_eq!(c(&[], &Config::default()), 5004);
    }
}
