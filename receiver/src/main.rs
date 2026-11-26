//! phonecam receiver: H.264/RTP over UDP in, YUYV frames to a v4l2loopback device out.
use std::io;
use std::net::{IpAddr, UdpSocket};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::Parser;
use log::info;

use phonecam_receiver::pipeline::{Pipeline, PipelineConfig};
use phonecam_receiver::sink::LoopbackSink;

const STATS_EVERY: Duration = Duration::from_secs(5);
const RCVBUF_BYTES: libc::c_int = 4 * 1024 * 1024;

#[derive(Parser)]
#[command(
    version,
    about = "Receive a phone camera stream and expose it as a webcam"
)]
struct Args {
    /// v4l2loopback output device.
    #[arg(long, default_value = "/dev/video10")]
    device: PathBuf,
    /// UDP port to listen on.
    #[arg(long, default_value_t = 5004)]
    port: u16,
    /// Output frame width.
    #[arg(long, default_value_t = 1280)]
    width: u32,
    /// Output frame height.
    #[arg(long, default_value_t = 720)]
    height: u32,
    /// Address to bind.
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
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
    let args = Args::parse();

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
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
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
