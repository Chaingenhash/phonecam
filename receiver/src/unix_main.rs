//! phonecam: use a phone as a webcam. H.264/RTP over UDP in, YUYV frames to
//! a v4l2loopback device out; the phone camera runs only while a consumer
//! streams from the device.
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};

use phonecam::cli;
use phonecam::config::{config_path, load_config, pairing_path, Config};
use std::os::unix::process::CommandExt;

use phonecam::daemon::{self, DaemonConfig, Exit};
use phonecam::daemon_cfg::{self, check_dimension, Overrides};
use phonecam::desktop::parse_set_args;
use phonecam::status::{socket_path, StatusClient, StatusReply, StatusRequest};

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
    /// Show the saved settings.
    Settings {
        /// Print JSON: {"settings":{…},"pending":bool,"pinned":[…]}.
        #[arg(long)]
        json: bool,
    },
    /// Show a tray icon with the state and a settings menu (desktops with a
    /// StatusNotifierItem tray; on Omarchy use the bar widget instead).
    #[cfg(target_os = "linux")]
    Tray,
    /// Change settings: size=720p|1080p level=on|off smoothing=<0-5> quality=lower|normal|high
    Set {
        #[arg(required = true, value_name = "KEY=VALUE")]
        values: Vec<String>,
    },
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

/// Command line over config file over defaults.
fn daemon_config(
    args: &Args,
    config: &Config,
    pairing_path: &Path,
) -> anyhow::Result<DaemonConfig> {
    daemon_cfg::daemon_config(&args.overrides(), config, pairing_path, None)
}

impl Args {
    fn overrides(&self) -> Overrides {
        Overrides {
            port: self.port,
            width: self.width,
            height: self.height,
            bind: self.bind,
            watch_usage: self.watch_usage,
        }
    }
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

/// The binary to re-exec: after `cargo install` replaced it, Linux names the
/// running one `… (deleted)`; the new file at the same path is the one to run.
fn restart_exe(exe: PathBuf) -> PathBuf {
    match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) if !exe.exists() => PathBuf::from(s),
        _ => exe,
    }
}

fn client_command(cmd: Command) -> anyhow::Result<()> {
    let mut client = StatusClient::connect(&socket_path()?)?;
    match cmd {
        Command::Daemon(_) => unreachable!("not a client command"),
        #[cfg(target_os = "linux")]
        Command::Tray => unreachable!("not a client command"),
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
        Command::Settings { json } => match client.request(&StatusRequest::GetSettings)? {
            StatusReply::Settings {
                settings,
                pending,
                pinned,
            } => {
                if json {
                    let v = serde_json::json!({
                        "settings": settings,
                        "pending": pending,
                        "pinned": pinned,
                    });
                    println!("{v}");
                } else {
                    print!("{}", cli::format_settings(&settings, pending, &pinned));
                }
                Ok(())
            }
            StatusReply::Error { msg } => anyhow::bail!("{}", cli::friendly_error(&msg)),
            other => anyhow::bail!("unexpected reply from the daemon: {other:?}"),
        },
        Command::Set { values } => {
            let change = parse_set_args(&values)?;
            let size_named = change.size.is_some();
            let pinned = match client.request(&StatusRequest::GetSettings)? {
                StatusReply::Settings { pinned, .. } => pinned,
                StatusReply::Error { msg } => anyhow::bail!("{}", cli::friendly_error(&msg)),
                other => anyhow::bail!("unexpected reply from the daemon: {other:?}"),
            };
            match client.request(&StatusRequest::SetSettings { change })? {
                StatusReply::Applied { when } => {
                    let pinned_size = size_named && pinned.iter().any(|p| p == "size");
                    println!("{}", cli::format_applied(when, pinned_size));
                    Ok(())
                }
                StatusReply::Error { msg } => anyhow::bail!("{}", cli::friendly_error(&msg)),
                other => anyhow::bail!("unexpected reply from the daemon: {other:?}"),
            }
        }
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
            let mut cfg = daemon_config(&args, &config, &pairing_path()?)?;
            cfg.settings_file = Some(config_path()?);
            match daemon::run(cfg, &args.device)? {
                Exit::Restart => {
                    log::info!("restarting to apply settings");
                    let exe = restart_exe(std::env::current_exe()?);
                    let err = std::process::Command::new(&exe)
                        .args(std::env::args_os().skip(1))
                        .exec();
                    Err(anyhow::Error::new(err)
                        .context(format!("cannot restart {}", exe.display())))
                }
            }
        }
        #[cfg(target_os = "linux")]
        Command::Tray => {
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
                .init();
            phonecam::tray::run()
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
    use phonecam::config::{LevelConfig, LevelSettings};
    use phonecam::control::proto::CameraSettings;
    use std::time::Duration;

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
    fn settings_and_set_parse() {
        let c = |v: &[&str]| Cli::try_parse_from(v).map(|c| c.command);
        assert!(matches!(
            c(&["r", "settings", "--json"]),
            Ok(Command::Settings { json: true })
        ));
        assert!(matches!(
            c(&["r", "settings"]),
            Ok(Command::Settings { json: false })
        ));
        assert!(
            matches!(c(&["r", "set", "size=1080p", "level=off"]), Ok(Command::Set { values }) if values == ["size=1080p", "level=off"])
        );
        assert!(c(&["r", "set"]).is_err());
        assert!(matches!(c(&["r", "tray"]), Ok(Command::Tray)));
    }

    #[test]
    fn restart_runs_the_installed_binary() {
        assert_eq!(
            restart_exe(PathBuf::from("/nonexistent/phonecam (deleted)")),
            PathBuf::from("/nonexistent/phonecam")
        );
        assert_eq!(
            restart_exe(PathBuf::from("/usr/bin/phonecam")),
            PathBuf::from("/usr/bin/phonecam")
        );
    }

    #[test]
    fn pinned_size_from_flags() {
        let p = Path::new("/p.json");
        let f = Config::default();
        let c = daemon_config(&args(&["--width", "1920", "--height", "1080"]), &f, p).unwrap();
        assert_eq!(c.pinned, ["size"]);
        let c = daemon_config(&args(&[]), &f, p).unwrap();
        assert!(c.pinned.is_empty());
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
