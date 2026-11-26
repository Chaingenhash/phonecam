//! phonecam receiver: H.264/RTP over UDP in, YUYV frames to a v4l2loopback device out.
use std::io;
use std::net::{IpAddr, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Parser, Subcommand};
use log::info;

use phonecam::pipeline::{Pipeline, PipelineConfig};
use phonecam::sink::{watch_client_usage, LoopbackSink};

const STATS_EVERY: Duration = Duration::from_secs(5);
/// About 0.5 s of a 1080p stream at 8 Mbit/s: enough to ride out a scheduling
/// hiccup, small enough that a backlog is dropped rather than shown late.
const RCVBUF_BYTES: libc::c_int = 512 * 1024;
/// Largest frame side accepted on the command line.
const MAX_DIMENSION: u32 = 4096;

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
}

#[derive(clap::Args)]
struct Args {
    /// v4l2loopback output device.
    #[arg(long, default_value = "/dev/video10")]
    device: PathBuf,
    /// UDP port to listen on.
    #[arg(long, default_value_t = 5004)]
    port: u16,
    /// Output frame width (even, 2..=4096); must match the phone's resolution.
    #[arg(long, default_value_t = 1280, value_parser = parse_dimension)]
    width: u32,
    /// Output frame height (even, 2..=4096); must match the phone's resolution.
    #[arg(long, default_value_t = 720, value_parser = parse_dimension)]
    height: u32,
    /// Address to bind.
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
    /// Also log v4l2loopback client-usage events (a consumer started/stopped streaming).
    #[arg(long)]
    watch_usage: bool,
}

fn parse_dimension(s: &str) -> Result<u32, String> {
    let v: u32 = s.parse().map_err(|e| format!("not a number: {e}"))?;
    if v == 0 || !v.is_multiple_of(2) || v > MAX_DIMENSION {
        return Err(format!(
            "must be an even number between 2 and {MAX_DIMENSION}, got {v}"
        ));
    }
    Ok(v)
}

/// Errors the receive loop just retries: the read timeout, and a signal
/// (e.g. SIGSTOP/SIGCONT from Ctrl-Z/fg, or suspend/resume) interrupting it.
fn is_benign_recv_error(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

fn rcvbuf(sock: &UdpSocket) -> io::Result<libc::c_int> {
    let mut v: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: the fd is valid for the lifetime of `sock`; `v` and `len` are
    // live and `len` holds the size of `v`.
    let rc = unsafe {
        libc::getsockopt(
            sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            &mut v as *mut libc::c_int as *mut libc::c_void,
            &mut len,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(v)
    }
}

fn set_rcvbuf(sock: &UdpSocket, bytes: libc::c_int) -> io::Result<()> {
    // SAFETY: the fd is valid for the lifetime of `sock`; the option value is a
    // live c_int and the length passed matches its size.
    let rc = unsafe {
        libc::setsockopt(
            sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            &bytes as *const libc::c_int as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    match Cli::parse().command {
        Command::Daemon(args) => daemon(args),
    }
}

fn daemon(args: Args) -> anyhow::Result<()> {
    if args.watch_usage {
        // A second fd: event subscriptions are per open file. Detached thread;
        // it dies with the process.
        match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&args.device)
        {
            Ok(dev) => {
                std::thread::spawn(move || {
                    if let Err(e) = watch_client_usage(&dev) {
                        log::warn!("--watch-usage stopped: {e:#}");
                    }
                });
            }
            Err(e) => log::warn!("--watch-usage: cannot open {}: {e}", args.device.display()),
        }
    }

    let sink = LoopbackSink::open(&args.device, args.width, args.height)?;
    let mut pipeline = Pipeline::new(
        PipelineConfig {
            width: args.width as usize,
            height: args.height as usize,
            idle_after: Duration::from_millis(500),
            stale_after: Duration::from_secs(3),
            placeholder_every: Duration::from_millis(200),
        },
        sink,
    )?;

    let sock = UdpSocket::bind((args.bind, args.port))
        .with_context(|| format!("cannot bind UDP {}:{}", args.bind, args.port))?;
    sock.set_read_timeout(Some(Duration::from_millis(50)))?;
    if let Err(e) = set_rcvbuf(&sock, RCVBUF_BYTES) {
        log::warn!("could not set SO_RCVBUF to {RCVBUF_BYTES}: {e}");
    }
    match rcvbuf(&sock) {
        // Linux reports double the requested value (bookkeeping overhead) and
        // caps the request at net.core.rmem_max.
        Ok(v) => info!("UDP receive buffer: {v} bytes (requested {RCVBUF_BYTES})"),
        Err(e) => log::warn!("could not read SO_RCVBUF: {e}"),
    }
    info!(
        "listening on {}:{}, writing {}x{} to {}",
        args.bind,
        args.port,
        args.width,
        args.height,
        args.device.display()
    );

    let mut buf = vec![0u8; 65536];
    let mut last_stats = Instant::now();
    let mut work = Duration::ZERO; // decode+write time of frames in this window
    let mut work_frames = 0u64;

    loop {
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => {
                let before = pipeline.stats().frames_written;
                let start = Instant::now();
                pipeline
                    .on_datagram(&buf[..n], start)
                    .context("frame sink failed (is the v4l2loopback device gone?)")?;
                if pipeline.stats().frames_written > before {
                    work += start.elapsed();
                    work_frames += 1;
                }
            }
            Err(e) if is_benign_recv_error(e.kind()) => {}
            Err(e) => return Err(e).context("UDP receive failed"),
        }
        let now = Instant::now();
        pipeline
            .on_tick(now)
            .context("frame sink failed (is the v4l2loopback device gone?)")?;

        if now.duration_since(last_stats) >= STATS_EVERY {
            let s = pipeline.stats();
            let mean_ms = if work_frames > 0 {
                work.as_secs_f64() * 1000.0 / work_frames as f64
            } else {
                0.0
            };
            info!(
                "packets={} lost={} frames_emitted={} frames_dropped={} frames_written={} \
                 placeholders={} decode_errors={} garbage={} mean_decode_write_ms={:.2}",
                s.depacketizer.packets,
                s.depacketizer.lost,
                s.depacketizer.frames_emitted,
                s.depacketizer.frames_dropped,
                s.frames_written,
                s.placeholders_written,
                s.decode_errors,
                s.garbage,
                mean_ms
            );
            work = Duration::ZERO;
            work_frames = 0;
            last_stats = now;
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

    #[test]
    fn cli_rejects_bad_sizes() {
        assert!(Cli::try_parse_from(["r", "daemon", "--width", "0"]).is_err());
        assert!(Cli::try_parse_from(["r", "daemon", "--height", "721"]).is_err());
        assert!(Cli::try_parse_from(["r", "daemon", "--width", "8192"]).is_err());
        let Command::Daemon(a) =
            Cli::try_parse_from(["r", "daemon", "--width", "1920", "--height", "1080"])
                .unwrap()
                .command;
        assert_eq!((a.width, a.height), (1920, 1080));
    }

    #[test]
    fn interrupted_recv_is_benign() {
        for k in [
            io::ErrorKind::WouldBlock,
            io::ErrorKind::TimedOut,
            io::ErrorKind::Interrupted,
        ] {
            assert!(is_benign_recv_error(k), "{k:?}");
        }
        assert!(!is_benign_recv_error(io::ErrorKind::PermissionDenied));
    }
}
