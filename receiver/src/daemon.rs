//! The daemon: on-demand streaming, discovery, the control session with
//! reconnection, latency, and the UDP source filter.
//!
//! [`DaemonCore`] holds all decisions and does no I/O: inputs go in through
//! [`DaemonCore::handle`] / [`DaemonCore::tick`] with the current time, and
//! [`Action`]s come out. [`spawn`] / [`run`] are the thin I/O shell around it:
//!
//! - **video thread**: UDP → [`Pipeline`] → sink (Plan 1), dropping datagrams
//!   whose source is not the authenticated phone. It never blocks on control:
//!   frame times and stats go out with `try_send`, and source changes come in
//!   with `try_recv`.
//! - **control thread**: owns the core and the [`SessionHandle`], and carries
//!   out actions. Each `Connect` runs `connect_session` on its own thread.
//! - **discovery** (mDNS browse) and the **usage watcher** feed inputs.
//! - **status socket** ([`serve_status`]): each client's requests are
//!   forwarded to the control thread, which answers them.
//! - **pairing** (`phonecam pair`): one worker thread at a time runs
//!   `pair_begin`, hands the code to the CLI (`show_code`; the user types it
//!   on the phone) and `wait_confirm`s the phone's `pair_confirm`. The
//!   control thread saves `pairing.json` before `pair_ok` goes out, then
//!   swaps the core's pairing in place ([`DaemonCore::set_pairing`]).
//!
//! Every input reaches the control thread through one bounded queue.
//! [`DaemonHandle::wait`] returns as soon as the video or control thread ends.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
#[cfg(target_os = "linux")]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context;
use log::{debug, info, warn};

use crate::card::Banner;
use crate::config::{load_config, save_config, LevelSettings};
use crate::control::client::{connect_session, SessionEvent, SessionHandle};
use crate::control::pairing::{
    hostname, load_pairing, new_pc_id, pair_begin, save_pairing, Pairing,
};
use crate::control::proto::{CameraInfo, CameraSettings, Msg};
use crate::daemon_cfg;
use crate::desktop::{self, Applied, Settings, SettingsChange};
use crate::discovery::{browse, PhoneEndpoint};
use crate::latency::{mono_us, ClockSync, LatencyStats, RtpClock};
use crate::ondemand::{Command, OnDemand};
use crate::pipeline::{Pipeline, PipelineConfig, PipelineStats, LEVEL_NO_ORIENTATION, LEVEL_ON};
use crate::sink::FrameSink;
#[cfg(target_os = "linux")]
use crate::sink::{watch_client_usage, LoopbackSink};
#[cfg(target_os = "linux")]
use crate::status::StatusServer;
use crate::status::{self, StatusReply, StatusRequest, StatusSnapshot};

/// Wait before reconnect attempt n (1-based); the last value is the cap.
pub const BACKOFF: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];
/// The phone keeps streaming this long to the IP of a lost controller, so the
/// source filter stays open that long after a session ends.
pub const ORPHAN_WINDOW: Duration = Duration::from_secs(10);

const STATS_EVERY: Duration = Duration::from_secs(5);
/// About 0.5 s of a 1080p stream at 8 Mbit/s: enough to ride out a scheduling
/// hiccup, small enough that a backlog is dropped rather than shown late.
const RCVBUF_BYTES: usize = 512 * 1024;
/// Control-thread input queue. Frame times are ~30/s; when the queue is full
/// the video thread drops them rather than wait.
const INPUT_QUEUE: usize = 1024;
/// Control-thread wake-up interval when no input arrives (timers).
const TICK: Duration = Duration::from_millis(100);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
/// A capture-to-write latency outside `0..=MAX_LATENCY_US` means the phone's
/// pongs and RTP timestamps are on different clocks: the sample is dropped.
pub const MAX_LATENCY_US: i64 = 10_000_000;
/// Minimum spacing of the "latency sample out of range" warning.
const LATENCY_WARN_EVERY: Duration = Duration::from_secs(60);
/// Pair: connect + the 5 s pre-code exchange, until `show_code` (or an error).
const PAIR_REPLY_TIMEOUT: Duration = Duration::from_secs(20);
/// A pairing waiting for the phone's confirmation is dropped after this (the
/// phone's own pairing window, 2 min, normally ends it first).
pub const PAIR_CODE_WAIT: Duration = Duration::from_secs(125);
/// The pairing worker waits this long for the control thread to save.
const PAIR_SAVE_TIMEOUT: Duration = Duration::from_secs(5);

/// Start of the phone's `error` text when Android refused the camera.
pub const CAMERA_BLOCKED_PREFIX: &str = "camera_blocked:";
/// How often a blocked camera is asked again while someone watches.
const CAMERA_BLOCKED_RETRY: Duration = Duration::from_secs(10);

pub struct DaemonConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub udp_port: u16,
    /// Sent in `start`; `None` = phone defaults.
    pub camera: Option<CameraSettings>,
    /// Horizon lock.
    pub level: LevelSettings,
    /// Keep streaming this long after the last consumer leaves.
    pub grace: Duration,
    /// Config `phone = "ip[:port]"`: connect there instead of using mDNS.
    pub phone_override: Option<SocketAddr>,
    pub pairing_path: PathBuf,
    /// UDP bind address (Plan 1 `--bind`).
    pub bind: IpAddr,
    /// Log every client-usage event at info level (Plan 1 `--watch-usage`).
    pub log_usage: bool,
    /// The config file `get_settings`/`set_settings` read and write; `None`
    /// = those requests are refused.
    pub settings_file: Option<PathBuf>,
    /// Settings a command-line flag overrides (`"size"`).
    pub pinned: Vec<String>,
}

/// Why a daemon stopped without an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Saved settings need a fresh start (the camera is free now).
    Restart,
}

const NO_SETTINGS: &str = "settings are not available in this daemon";

/// The video thread's 5 s summary.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct VideoReport {
    /// Cumulative.
    pub stats: PipelineStats,
    /// Mean decode+write time of the frames in the last window.
    pub mean_decode_write_ms: f64,
    /// Cumulative datagrams dropped by the source filter.
    pub foreign: u64,
}

pub enum DaemonInput {
    /// Number of consumers streaming from the device.
    Usage(u32),
    /// The usage watcher stopped (with why): consumers are unknown from now
    /// on, so on-demand start/stop no longer works. Shown by `phonecam status`.
    UsageWatchLost(String),
    Endpoint(PhoneEndpoint),
    Session(SessionEvent),
    Status(StatusRequest, mpsc::Sender<StatusReply>),
    /// The last `Action::Connect` failed before authenticating (no `Closed`
    /// follows). An auth rejection arrives as `Session(AuthRejected)`.
    ConnectFailed(String),
    /// A decoded frame was written at `pc_us` (`mono_us`); its RTP timestamp.
    Frame {
        pc_us: i64,
        rtp_ts: u32,
    },
    Video(VideoReport),
    /// New horizon-lock smoothing, seconds (clamped to 0..=5); applies at once.
    SetSmoothing(f32),
    /// Saved settings need a restart: emit [`Action::Restart`] once no app
    /// uses the camera and the phone has stopped streaming.
    RestartWhenIdle,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Open a session to this address (replaces any current one).
    Connect(SocketAddr),
    Send(Msg),
    CloseSession,
    /// Accept RTP only from this IP; `None` drops everything.
    AllowSource(Option<IpAddr>),
    /// A new stream started (new SSRC). The core has already reset its own
    /// RTP clock; the shell only logs it.
    ResetRtpClock,
    /// The phone started streaming: level with this camera info. `None` when
    /// the phone sent none or the horizon lock is disabled.
    Level(Option<CameraInfo>),
    /// The placeholder's message changed (see [`DaemonCore::banner`]).
    Banner(Banner),
    /// Use this horizon-lock smoothing from now on.
    Smoothing(f32),
    /// Restart the daemon (saved settings); sent once, when the camera is free.
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conn {
    Idle,
    Connecting(SocketAddr),
    Connected(SocketAddr),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PhoneStats {
    fps: f32,
    kbps: u32,
    dropped_aus: u64,
    battery_c: f32,
}

pub struct DaemonCore {
    cfg: DaemonConfig,
    pairing: Option<Pairing>,
    od: OnDemand,
    clock: ClockSync,
    rtp: RtpClock,
    rtp_anchored: bool,
    latency: LatencyStats,
    conn: Conn,
    /// Consecutive failed attempts (selects the backoff step).
    failures: u32,
    /// The phone answered `auth_fail` (or failed its MAC) since the last success.
    rejected: bool,
    next_attempt: Option<Instant>,
    /// Latest endpoint per phone_id.
    phones: HashMap<String, PhoneEndpoint>,
    allowed: Option<IpAddr>,
    /// When a lost session's source stops being allowed.
    allowed_until: Option<Instant>,
    streaming: bool,
    phone_stats: Option<PhoneStats>,
    video: Option<VideoReport>,
    loss_pct: f64,
    /// The usage watcher died: consumers are unknown, on-demand is off.
    usage_watch_lost: bool,
    /// A stream ran while the current consumer was watching (cleared when
    /// nobody watches): a lost session is then "lost", not "connecting".
    streamed_for_consumer: bool,
    /// The phone reported a camera error or an error stop; cleared when a
    /// `start` goes out or the phone starts streaming.
    phone_error: bool,
    /// The phone error was Android refusing the camera (app not started from
    /// the screen); cleared with `phone_error`.
    camera_blocked: bool,
    /// A `start` went out on the current control session.
    start_sent_this_session: bool,
    /// Camera info from the phone's latest `started`.
    camera_info: Option<CameraInfo>,
    /// The last `Action::Level` carried a camera (the pipeline is levelling).
    level_sent: bool,
    /// The pipeline's (state, roll, zoom) from the latest video report of
    /// the current stream; cleared when a stream starts or ends.
    video_level: Option<(&'static str, f32, f32)>,
    /// While `camera_blocked` and a consumer watches: when to ask again
    /// (the user may have opened the app on the phone meanwhile).
    blocked_retry_at: Option<Instant>,
    /// The banner last announced with [`Action::Banner`].
    banner_sent: Option<Banner>,
    /// When "latency sample out of range" was last logged.
    latency_warned: Option<Instant>,
    /// [`Self::connection`] as last seen by `step` (searching and
    /// connecting as one, see [`missing_as_one`]), and since when.
    conn_seen: &'static str,
    conn_since: Instant,
    /// Saved settings wait for the camera to be free (then [`Action::Restart`]).
    restart_pending: bool,
    restart_sent: bool,
    /// `(Instant, mono_us)` at the same moment: maps `now` to the frame clock.
    base: (Instant, i64),
    now: Instant,
}

/// For the indicator's "phone missing for 5 s": retries cycle between
/// `searching` and `connecting`, which is one state to the user.
fn missing_as_one(conn: &str) -> &'static str {
    match conn {
        "searching" | "connecting" => "missing",
        "unpaired" => "unpaired",
        "connected" => "connected",
        "rejected" => "rejected",
        _ => "",
    }
}

fn backoff(failures: u32) -> Duration {
    let i = (failures.max(1) as usize - 1).min(BACKOFF.len() - 1);
    BACKOFF[i]
}

impl DaemonCore {
    pub fn new(cfg: DaemonConfig, pairing: Option<Pairing>) -> Self {
        Self::with_clock(cfg, pairing, Instant::now(), mono_us())
    }

    /// `base` and `base_us` name the same moment on the `Instant` clock and
    /// the `mono_us` clock that frame times and pongs use.
    pub fn with_clock(
        cfg: DaemonConfig,
        pairing: Option<Pairing>,
        base: Instant,
        base_us: i64,
    ) -> Self {
        Self {
            od: OnDemand::new(cfg.grace),
            cfg,
            pairing,
            clock: ClockSync::new(),
            rtp: RtpClock::new(),
            rtp_anchored: false,
            latency: LatencyStats::default(),
            conn: Conn::Idle,
            failures: 0,
            rejected: false,
            next_attempt: None,
            phones: HashMap::new(),
            allowed: None,
            allowed_until: None,
            streaming: false,
            phone_stats: None,
            video: None,
            loss_pct: 0.0,
            usage_watch_lost: false,
            streamed_for_consumer: false,
            phone_error: false,
            camera_blocked: false,
            start_sent_this_session: false,
            camera_info: None,
            level_sent: false,
            video_level: None,
            blocked_retry_at: None,
            banner_sent: None,
            latency_warned: None,
            conn_seen: "",
            conn_since: base,
            restart_pending: false,
            restart_sent: false,
            base: (base, base_us),
            now: base,
        }
    }

    pub fn pairing(&self) -> Option<&Pairing> {
        self.pairing.as_ref()
    }

    /// Saved settings are waiting for a restart.
    pub fn restart_pending(&self) -> bool {
        self.restart_pending
    }

    /// An app is using the camera (as far as the usage watcher knows).
    pub fn consumer_active(&self) -> bool {
        self.od.consumer_active()
    }

    pub fn handle(&mut self, input: DaemonInput, now: Instant) -> Vec<Action> {
        self.now = now;
        let mut acts = Vec::new();
        match input {
            DaemonInput::Usage(n) => self.od.on_usage(n, now),
            DaemonInput::UsageWatchLost(_) => self.usage_watch_lost = true,
            DaemonInput::Endpoint(ep) => {
                self.phones.insert(ep.phone_id.clone(), ep);
            }
            DaemonInput::Session(ev) => self.on_session(ev, now, &mut acts),
            DaemonInput::ConnectFailed(why) => match self.conn {
                Conn::Connecting(_) => {
                    self.conn = Conn::Idle;
                    let wait = if self.rejected {
                        BACKOFF[BACKOFF.len() - 1]
                    } else {
                        self.failures += 1;
                        backoff(self.failures)
                    };
                    self.next_attempt = Some(now + wait);
                }
                // `connect_session` reported Authenticated and then failed: no
                // `Closed` will follow, so treat it as one.
                Conn::Connected(_) => self.on_session(SessionEvent::Closed(why), now, &mut acts),
                Conn::Idle => {}
            },
            DaemonInput::Status(req, reply) => {
                let r = match req {
                    StatusRequest::Status => self.status(),
                    StatusRequest::Start => {
                        self.od.on_manual_start();
                        StatusReply::Ok
                    }
                    // The shell deletes pairing.json first.
                    StatusRequest::Forget => {
                        self.unpair_and_reset(None, &mut acts);
                        StatusReply::Ok
                    }
                    // Pairing needs I/O: the shell runs it (see `pair_target`
                    // and `set_pairing`).
                    StatusRequest::Pair { .. } => StatusReply::Error {
                        msg: "pairing is not available here".into(),
                    },
                    StatusRequest::GetSettings | StatusRequest::SetSettings { .. } => {
                        StatusReply::Error {
                            msg: NO_SETTINGS.into(),
                        }
                    }
                };
                let _ = reply.send(r);
            }
            DaemonInput::Frame { pc_us, rtp_ts } => self.on_frame(pc_us, rtp_ts),
            DaemonInput::Video(r) => self.on_video(r),
            DaemonInput::SetSmoothing(s) if !s.is_nan() => {
                let s = s.clamp(0.0, 5.0);
                self.cfg.level.smooth_s = s;
                acts.push(Action::Smoothing(s));
            }
            DaemonInput::SetSmoothing(_) => {}
            DaemonInput::RestartWhenIdle => self.restart_pending = true,
        }
        self.step(now, &mut acts);
        acts
    }

    /// Replace the pairing in place (new pairing, or `None` = forget): any
    /// current session is dropped and the next attempt uses the new secret
    /// at once, with the backoff reset.
    pub fn set_pairing(&mut self, pairing: Option<Pairing>, now: Instant) -> Vec<Action> {
        self.now = now;
        let mut acts = Vec::new();
        self.unpair_and_reset(pairing, &mut acts);
        self.step(now, &mut acts);
        acts
    }

    fn unpair_and_reset(&mut self, pairing: Option<Pairing>, acts: &mut Vec<Action>) {
        if self.conn != Conn::Idle {
            acts.push(Action::CloseSession);
            self.session_lost(acts);
        }
        self.conn = Conn::Idle;
        self.failures = 0;
        self.rejected = false;
        self.next_attempt = None;
        self.allowed_until = None;
        self.clock = ClockSync::new();
        self.set_allowed(None, acts);
        self.pairing = pairing;
    }

    /// Which phone `phonecam pair` should talk to. `Err` is the reply to send
    /// instead: the list of phones when several were discovered and none was
    /// chosen, or an error.
    pub fn pair_target(&self, phone_id: Option<&str>) -> Result<SocketAddr, Box<StatusReply>> {
        if let Some(o) = self.cfg.phone_override {
            return Ok(o);
        }
        let err = |msg: String| Err(Box::new(StatusReply::Error { msg }));
        if let Some(id) = phone_id {
            return match self.phones.get(&id.to_ascii_lowercase()) {
                Some(ep) => Ok(ep.addr),
                None => err(format!("phone {id} not found on the network")),
            };
        }
        let mut found: Vec<&PhoneEndpoint> = self.phones.values().collect();
        match found.len() {
            0 => err("no phone found on the network; open the app and tap Pair new PC".into()),
            1 => Ok(found[0].addr),
            _ => {
                found.sort_by(|a, b| (&a.name, &a.phone_id).cmp(&(&b.name, &b.phone_id)));
                Err(Box::new(StatusReply::Phones {
                    phones: found
                        .iter()
                        .map(|e| (e.phone_id.clone(), e.name.clone(), e.addr.ip().to_string()))
                        .collect(),
                }))
            }
        }
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        self.now = now;
        let mut acts = Vec::new();
        self.step(now, &mut acts);
        acts
    }

    fn on_session(&mut self, ev: SessionEvent, now: Instant, acts: &mut Vec<Action>) {
        match ev {
            SessionEvent::Authenticated => {
                let Conn::Connecting(addr) = self.conn else {
                    return;
                };
                self.conn = Conn::Connected(addr);
                self.failures = 0;
                self.rejected = false;
                self.next_attempt = None;
                self.clock = ClockSync::new();
                self.start_sent_this_session = false;
                self.od.on_session(true);
                self.allowed_until = None;
                self.set_allowed(Some(addr.ip()), acts);
            }
            SessionEvent::AuthRejected => {
                self.session_lost(acts);
                self.conn = Conn::Idle;
                self.rejected = true;
                self.next_attempt = Some(now + BACKOFF[BACKOFF.len() - 1]);
                self.allowed_until = None;
                self.set_allowed(None, acts);
            }
            SessionEvent::Closed(_) => {
                if let Conn::Connected(_) = self.conn {
                    self.session_lost(acts);
                    self.conn = Conn::Idle;
                    self.failures = 1;
                    self.next_attempt = Some(now + backoff(1));
                    if self.allowed.is_some() {
                        self.allowed_until = Some(now + ORPHAN_WINDOW);
                    }
                }
            }
            SessionEvent::Started { camera, .. } => {
                if let Conn::Connected(_) = self.conn {
                    let camera = camera.map(|mut c| {
                        if c.orientation {
                            if let Err(reason) = c.validate() {
                                warn!("phone camera info rejected ({reason}); horizon lock off");
                                c.orientation = false;
                            }
                        }
                        c
                    });
                    self.camera_info = camera;
                    let level = camera.filter(|_| self.cfg.level.enabled);
                    self.level_sent = level.is_some();
                    self.video_level = None;
                    acts.push(Action::Level(level));
                    self.od.on_phone_started();
                    self.od.arm_idle_stop(now);
                    self.streaming = true;
                    self.streamed_for_consumer = true;
                    self.phone_error = false;
                    self.camera_blocked = false;
                    // The phone settles its pong clock with `started` (the
                    // clock of the encoder's timestamps): earlier pongs may
                    // be on another clock.
                    self.clock = ClockSync::new();
                    self.rtp.reset();
                    self.rtp_anchored = false;
                    acts.push(Action::ResetRtpClock);
                }
            }
            SessionEvent::Stopped { reason } => {
                let requested = reason == "requested";
                self.od.on_phone_stopped(requested);
                self.streaming = false;
                self.phone_error |= !requested;
                self.stream_ended(acts);
            }
            SessionEvent::PhoneError(msg) => {
                self.od.on_phone_stopped(false);
                self.streaming = false;
                self.phone_error = true;
                self.stream_ended(acts);
                self.camera_blocked = msg.starts_with(CAMERA_BLOCKED_PREFIX);
                self.blocked_retry_at = self.camera_blocked.then(|| now + CAMERA_BLOCKED_RETRY);
            }
            SessionEvent::Pong {
                pc_send_us,
                pc_recv_us,
                phone_us,
            } => self.clock.on_pong(pc_send_us, pc_recv_us, phone_us),
            SessionEvent::Stats {
                fps,
                kbps,
                dropped_aus,
                battery_c,
            } => {
                self.phone_stats = Some(PhoneStats {
                    fps,
                    kbps,
                    dropped_aus,
                    battery_c,
                })
            }
        }
    }

    fn session_lost(&mut self, acts: &mut Vec<Action>) {
        self.od.on_session(false);
        self.streaming = false;
        self.phone_stats = None;
        self.camera_info = None;
        self.stream_ended(acts);
    }

    /// The stream ended: the pipeline drops its levelling (and history) so
    /// the next stream starts clean, and its report no longer applies.
    fn stream_ended(&mut self, acts: &mut Vec<Action>) {
        if self.level_sent {
            self.level_sent = false;
            acts.push(Action::Level(None));
        }
        self.video_level = None;
    }

    fn on_frame(&mut self, pc_us: i64, rtp_ts: u32) {
        // Without a clock offset the capture time cannot be placed on the
        // PC clock; skip rather than anchor the RTP clock wrongly.
        let Some(offset) = self.clock.offset_us() else {
            return;
        };
        if !self.rtp_anchored {
            self.rtp.anchor(pc_us + offset);
            self.rtp_anchored = true;
        }
        let capture_phone = self.rtp.capture_us(rtp_ts);
        let latency = pc_us - (capture_phone - offset);
        if !(0..=MAX_LATENCY_US).contains(&latency) {
            let due = self
                .latency_warned
                .is_none_or(|t| self.now.saturating_duration_since(t) >= LATENCY_WARN_EVERY);
            if due {
                self.latency_warned = Some(self.now);
                warn!(
                    "latency sample out of range ({} ms) — clock domains disagree",
                    latency / 1000
                );
            }
            return;
        }
        self.latency.record(pc_us, latency);
    }

    fn on_video(&mut self, r: VideoReport) {
        let (p, l) = (r.stats.depacketizer.packets, r.stats.depacketizer.lost);
        let (pp, pl) = self.video.map_or((0, 0), |v| {
            (v.stats.depacketizer.packets, v.stats.depacketizer.lost)
        });
        let (dp, dl) = (p.saturating_sub(pp), l.saturating_sub(pl));
        self.loss_pct = if dp + dl > 0 {
            dl as f64 * 100.0 / (dp + dl) as f64
        } else {
            0.0
        };
        self.video = Some(r);
        let s = r.stats;
        self.video_level = Some((s.level_state, s.roll_deg, s.zoom));
    }

    fn set_allowed(&mut self, ip: Option<IpAddr>, acts: &mut Vec<Action>) {
        if self.allowed != ip {
            self.allowed = ip;
            acts.push(Action::AllowSource(ip));
        }
    }

    /// Where to connect: the config override, else the paired phone's latest
    /// mDNS endpoint. Unpaired: nowhere.
    fn target(&self) -> Option<SocketAddr> {
        let p = self.pairing.as_ref()?;
        self.cfg
            .phone_override
            .or_else(|| self.phones.get(&p.phone_id).map(|e| e.addr))
    }

    fn step(&mut self, now: Instant, acts: &mut Vec<Action>) {
        if self.conn == Conn::Idle && self.next_attempt.is_none_or(|t| now >= t) {
            if let Some(addr) = self.target() {
                self.conn = Conn::Connecting(addr);
                acts.push(Action::Connect(addr));
            }
        }
        if self.allowed_until.is_some_and(|t| now >= t) {
            self.allowed_until = None;
            self.set_allowed(None, acts);
        }
        if self.camera_blocked
            && self.od.consumer_active()
            && self.blocked_retry_at.is_some_and(|t| now >= t)
        {
            self.blocked_retry_at = None;
            self.od.on_manual_start();
        }
        if let Some(cmd) = self.od.poll(now) {
            acts.push(Action::Send(match cmd {
                Command::Start => {
                    self.start_sent_this_session = true;
                    self.phone_error = false;
                    self.camera_blocked = false;
                    self.start_msg()
                }
                Command::Stop => Msg::Stop,
            }));
        }
        // A stream that survived a control reconnect (or a daemon restart) was
        // started by an earlier session, maybe with older settings: once
        // someone watches, send the current start. The phone no-ops one that
        // is identical to the running stream.
        if matches!(self.conn, Conn::Connected(_))
            && self.od.consumer_active()
            && self.streaming
            && !self.start_sent_this_session
        {
            self.start_sent_this_session = true;
            acts.push(Action::Send(self.start_msg()));
        }
        if !self.od.consumer_active() {
            self.streamed_for_consumer = false;
        }
        let conn = missing_as_one(self.connection());
        if conn != self.conn_seen {
            self.conn_seen = conn;
            self.conn_since = now;
        }
        if self.restart_pending
            && !self.restart_sent
            && !self.od.consumer_active()
            && !self.streaming
        {
            self.restart_sent = true;
            acts.push(Action::Restart);
        }
        let banner = self.banner();
        if self.banner_sent != Some(banner) {
            self.banner_sent = Some(banner);
            acts.push(Action::Banner(banner));
        }
    }

    /// What the placeholder says, from the current state.
    pub fn banner(&self) -> Banner {
        if self.pairing.is_none() {
            return Banner::Unpaired;
        }
        let consumer = self.od.consumer_active();
        match self.conn {
            Conn::Connected(_) if self.camera_blocked => Banner::CameraBlocked,
            Conn::Connected(_) if self.phone_error => Banner::PhoneError,
            // Once streaming, frames cover the card; if they stall it is
            // plain "no signal".
            Conn::Connected(_) if consumer && !self.streaming => Banner::Starting,
            Conn::Connected(_) => Banner::NoSignal,
            _ if self.rejected => Banner::Rejected,
            _ if consumer && self.streamed_for_consumer => Banner::Lost,
            _ => Banner::Connecting,
        }
    }

    fn start_msg(&self) -> Msg {
        let level = self.cfg.level.enabled;
        Msg::Start {
            width: self.cfg.width,
            height: self.cfg.height,
            fps: self.cfg.fps,
            bitrate: self.cfg.bitrate,
            udp_port: self.cfg.udp_port,
            camera: self.cfg.camera,
            orientation: level.then_some(true),
            capture_width: level.then_some(self.cfg.level.capture_width),
            capture_height: level.then_some(self.cfg.level.capture_height),
        }
    }

    /// `"off"`, `"no_orientation"` or `"on"`. The phone's camera info gives
    /// the state; the pipeline's latest report for this stream (every
    /// [`STATS_EVERY`]) downgrades it when frames stopped carrying
    /// orientation, and gives roll and zoom while levelling (else 0 and 1).
    fn level_status(&self) -> status::LevelStatus {
        let announced = self.camera_info.is_some_and(|c| c.orientation);
        let (state, roll_deg, zoom) = match self.video_level {
            _ if !self.cfg.level.enabled => ("off", 0.0, 1.0),
            _ if !announced => (LEVEL_NO_ORIENTATION, 0.0, 1.0),
            Some((LEVEL_NO_ORIENTATION, ..)) => (LEVEL_NO_ORIENTATION, 0.0, 1.0),
            Some((LEVEL_ON, roll, zoom)) => (LEVEL_ON, roll, zoom),
            _ => (LEVEL_ON, 0.0, 1.0),
        };
        status::LevelStatus {
            state: state.into(),
            roll_deg,
            zoom,
        }
    }

    /// `"unpaired"`, `"searching"`, `"connecting"`, `"connected"` or `"rejected"`.
    pub fn connection(&self) -> &'static str {
        match self.conn {
            _ if self.pairing.is_none() => "unpaired",
            Conn::Connected(_) => "connected",
            _ if self.rejected => "rejected",
            Conn::Connecting(_) => "connecting",
            Conn::Idle => "searching",
        }
    }

    fn now_us(&self) -> i64 {
        let since = self.now.saturating_duration_since(self.base.0);
        self.base.1 + i64::try_from(since.as_micros()).unwrap_or(i64::MAX / 2)
    }

    fn latency_ms(&self) -> Option<(f64, f64, f64)> {
        let ms = |us: i64| us as f64 / 1000.0;
        self.latency
            .summary(self.now_us())
            .map(|(a, b, c)| (ms(a), ms(b), ms(c)))
    }

    pub fn status(&self) -> StatusReply {
        let phone_ip = match self.conn {
            Conn::Connecting(a) | Conn::Connected(a) => Some(a.ip()),
            Conn::Idle => self.target().map(|a| a.ip()),
        };
        let ps = self.phone_stats;
        let mut snap = StatusSnapshot {
            phone: self.pairing.as_ref().map(|p| p.phone_name.clone()),
            phone_ip: phone_ip.map(|ip| ip.to_string()),
            paired: self.pairing.is_some(),
            connection: self.connection().into(),
            rtt_ms: self.clock.rtt_us().map(|us| us as f64 / 1000.0),
            consumer_active: self.od.consumer_active(),
            streaming: self.streaming,
            resolution: format!("{}x{}@{}", self.cfg.width, self.cfg.height, self.cfg.fps),
            latency_ms: self.latency_ms(),
            loss_pct: self.loss_pct,
            frames_dropped: self
                .video
                .map_or(0, |v| v.stats.depacketizer.frames_dropped),
            phone_fps: ps.map(|s| s.fps),
            phone_kbps: ps.map(|s| s.kbps),
            phone_dropped_aus: ps.map(|s| s.dropped_aus),
            battery_c: ps.map(|s| s.battery_c),
            usage_watch_lost: self.usage_watch_lost,
            camera_blocked: self.camera_blocked,
            level: Some(self.level_status()),
            indicator: None,
        };
        // Not yet seen by `step`: it changed just now.
        let held = if missing_as_one(&snap.connection) == self.conn_seen {
            self.now.saturating_duration_since(self.conn_since)
        } else {
            Duration::ZERO
        };
        snap.indicator = Some(desktop::indicator(&snap, held));
        StatusReply::Status(snap)
    }

    /// Appended to the video thread's stats line.
    pub fn log_suffix(&self) -> String {
        let lat = match self.latency_ms() {
            Some((a, b, c)) => format!("{a:.0}/{b:.0}/{c:.0}"),
            None => "-".into(),
        };
        format!("conn={} latency_ms(p50/p95/max)={lat}", self.connection())
    }
}

// ---------------------------------------------------------------- I/O shell

enum ShellInput {
    Core(DaemonInput),
    /// A status-socket request; `closed` disconnects when its client leaves.
    Request(
        StatusRequest,
        mpsc::Sender<StatusReply>,
        Option<Receiver<()>>,
    ),
    /// `connect_session` succeeded for attempt `gen`.
    SessionUp(u64, SessionHandle),
    Session(u64, SessionEvent),
    ConnectFailed(u64, String),
    /// Pairing job `job` verified the phone's confirmation: save `pairing`
    /// (before `pair_ok` goes out) and answer on `ack`.
    PairSave {
        job: u64,
        pairing: Pairing,
        ack: mpsc::Sender<Result<(), String>>,
    },
    /// Pairing job `job` is over; on success the new pairing (already saved)
    /// and the client waiting for `Paired`.
    PairEnded {
        job: u64,
        paired: Option<(Pairing, mpsc::Sender<StatusReply>)>,
    },
    Shutdown,
}

/// Feeds inputs to a running daemon.
#[derive(Clone)]
pub struct DaemonSender(SyncSender<ShellInput>);

impl DaemonSender {
    /// Queue an input (blocks while the queue is full). False once the
    /// daemon has stopped.
    pub fn send(&self, input: DaemonInput) -> bool {
        self.0.send(ShellInput::Core(input)).is_ok()
    }

    /// Ask the daemon and wait for its (first) reply. `closed` (for `Pair`)
    /// tells a waiting pairing that its client went away: it reports
    /// `Disconnected` once the sender is dropped.
    pub fn request(&self, req: StatusRequest, closed: Option<Receiver<()>>) -> StatusReply {
        let timeout = match req {
            StatusRequest::Pair { .. } => PAIR_REPLY_TIMEOUT,
            _ => STATUS_TIMEOUT,
        };
        let (tx, rx) = mpsc::channel();
        if self.0.send(ShellInput::Request(req, tx, closed)).is_err() {
            return error("the daemon is stopping");
        }
        rx.recv_timeout(timeout)
            .unwrap_or_else(|_| error("the daemon did not answer"))
    }

    /// Pair with a phone: `on_code` gets the code to type on the phone, then
    /// this waits for the final reply (`paired` / `error`). Returns early with
    /// `phones` (several found) or `error`. `cancelled` is polled every
    /// 200 ms; true aborts the pairing.
    pub fn pair_with(
        &self,
        phone_id: Option<String>,
        mut on_code: impl FnMut(&str),
        cancelled: impl Fn() -> bool,
    ) -> StatusReply {
        // Dropping `alive` tells the worker its client left.
        let (alive, closed) = mpsc::channel::<()>();
        let (tx, rx) = mpsc::channel();
        let req = StatusRequest::Pair { phone_id };
        if self
            .0
            .send(ShellInput::Request(req, tx, Some(closed)))
            .is_err()
        {
            return error("the daemon is stopping");
        }
        let first = rx
            .recv_timeout(PAIR_REPLY_TIMEOUT)
            .unwrap_or_else(|_| error("the daemon did not answer"));
        let StatusReply::ShowCode { code } = &first else {
            return first;
        };
        on_code(code);
        let end = Instant::now() + PAIR_CODE_WAIT + PAIR_REPLY_TIMEOUT;
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(r) => return r,
                Err(RecvTimeoutError::Disconnected) => return error("the pairing ended"),
                Err(RecvTimeoutError::Timeout) => {
                    if cancelled() {
                        drop(alive);
                        return error("pairing cancelled");
                    }
                    if Instant::now() >= end {
                        return error("the daemon did not answer");
                    }
                }
            }
        }
    }

    /// `pair` over the status socket: `show_code` goes to the client as an
    /// interim reply, then the final one is returned. The pairing is
    /// cancelled if the client leaves meanwhile.
    #[cfg(target_os = "linux")]
    pub fn pair(&self, req: StatusRequest, conn: &status::ClientConn) -> StatusReply {
        let StatusRequest::Pair { phone_id } = req else {
            return self.request(req, None);
        };
        let gone = std::cell::Cell::new(false);
        let r = self.pair_with(
            phone_id,
            |code| {
                let show = StatusReply::ShowCode { code: code.into() };
                if conn.send(&show).is_err() {
                    gone.set(true);
                }
            },
            || gone.get() || conn.peer_closed(),
        );
        if gone.get() || conn.peer_closed() {
            return error("client gone");
        }
        r
    }
}

#[cfg(target_os = "linux")]
/// Serve the status socket at `path`, answering from the daemon behind `input`.
pub fn serve_status(path: &Path, input: DaemonSender) -> anyhow::Result<StatusServer> {
    status::serve(path, move |req, conn| match req {
        StatusRequest::Pair { .. } => input.pair(req, conn),
        req => input.request(req, None),
    })
}

/// Reports a thread's end (normal or panic) on the daemon's exit channel.
struct ExitGuard(mpsc::Sender<&'static str>, &'static str);

impl Drop for ExitGuard {
    fn drop(&mut self) {
        let _ = self.0.send(self.1);
    }
}

pub struct DaemonHandle {
    tx: SyncSender<ShellInput>,
    stop: Arc<AtomicBool>,
    video: Option<JoinHandle<anyhow::Result<()>>>,
    control: Option<JoinHandle<()>>,
    /// Names of threads that ended ("video", "control").
    exited: Receiver<&'static str>,
    mdns: Option<mdns_sd::ServiceDaemon>,
    restart: Arc<AtomicBool>,
}

impl DaemonHandle {
    pub fn sender(&self) -> DaemonSender {
        DaemonSender(self.tx.clone())
    }

    pub fn send(&self, input: DaemonInput) -> bool {
        self.sender().send(input)
    }

    /// The current status; a default snapshot (empty `connection`) if the
    /// daemon does not answer.
    pub fn status(&self) -> StatusSnapshot {
        let (tx, rx) = mpsc::channel();
        if !self.send(DaemonInput::Status(StatusRequest::Status, tx)) {
            return StatusSnapshot::default();
        }
        match rx.recv_timeout(STATUS_TIMEOUT) {
            Ok(StatusReply::Status(s)) => s,
            _ => StatusSnapshot::default(),
        }
    }

    /// Ask the daemon (see [`DaemonSender::request`]).
    pub fn request(&self, req: StatusRequest) -> StatusReply {
        self.sender().request(req, None)
    }

    /// Block until the video or the control thread ends, then stop the
    /// rest. `Ok(Exit::Restart)` when saved settings asked for a restart;
    /// any other end (the device or the socket failed, a thread panicked) is
    /// an error, so a supervisor restarts the daemon.
    pub fn wait(mut self) -> anyhow::Result<Exit> {
        let first = self.exited.recv().unwrap_or("control");
        self.stop.store(true, Ordering::SeqCst);
        let video = self.video.take().map(|v| {
            v.join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("video thread panicked")))
        });
        self.stop_all();
        match (first, video) {
            ("control", _) if self.restart.load(Ordering::SeqCst) => Ok(Exit::Restart),
            (_, Some(Err(e))) => Err(e),
            ("video", _) => Err(anyhow::anyhow!("video thread ended")),
            _ => Err(anyhow::anyhow!("control thread ended unexpectedly")),
        }
    }

    pub fn shutdown(mut self) {
        self.stop_all();
    }

    fn stop_all(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.send(ShellInput::Shutdown);
        if let Some(v) = self.video.take() {
            let _ = v.join();
        }
        if let Some(c) = self.control.take() {
            let _ = c.join();
        }
        if let Some(m) = self.mdns.take() {
            let _ = m.shutdown();
        }
    }
}

impl Drop for DaemonHandle {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// Errors the receive loop just retries: the read timeout, and a signal
/// (e.g. SIGSTOP/SIGCONT from Ctrl-Z/fg, or suspend/resume) interrupting it.
fn is_benign_recv_error(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

fn rcvbuf(sock: &UdpSocket) -> io::Result<usize> {
    socket2::SockRef::from(sock).recv_buffer_size()
}

fn set_rcvbuf(sock: &UdpSocket, bytes: usize) -> io::Result<()> {
    socket2::SockRef::from(sock).set_recv_buffer_size(bytes)
}

fn bind_udp(bind: IpAddr, port: u16) -> anyhow::Result<UdpSocket> {
    let sock =
        UdpSocket::bind((bind, port)).with_context(|| format!("cannot bind UDP {bind}:{port}"))?;
    sock.set_read_timeout(Some(Duration::from_millis(50)))?;
    if let Err(e) = set_rcvbuf(&sock, RCVBUF_BYTES) {
        warn!("could not set SO_RCVBUF to {RCVBUF_BYTES}: {e}");
    }
    match rcvbuf(&sock) {
        // Linux reports double the requested value (bookkeeping overhead) and
        // caps the request at net.core.rmem_max.
        Ok(v) => info!("UDP receive buffer: {v} bytes (requested {RCVBUF_BYTES})"),
        Err(e) => warn!("could not read SO_RCVBUF: {e}"),
    }
    Ok(sock)
}

fn same_ip(a: IpAddr, b: IpAddr) -> bool {
    a.to_canonical() == b.to_canonical()
}

/// Control thread -> video thread (never blocks either side).
enum VideoCtl {
    /// Accept RTP only from this IP; `None` drops everything.
    Allow(Option<IpAddr>),
    /// The placeholder's message.
    Banner(Banner),
    /// Camera info for the horizon lock (`None` = off or unavailable).
    Level(Option<CameraInfo>),
    /// Horizon-lock smoothing, seconds.
    Smoothing(f32),
}

/// Plan 1's receive loop plus the source filter. Returns on `stop` or error.
fn video_loop<S: FrameSink>(
    sock: UdpSocket,
    mut pipeline: Pipeline<S>,
    mut smooth_s: f32,
    stop: &AtomicBool,
    tx: &SyncSender<ShellInput>,
    ctl_rx: &Receiver<VideoCtl>,
) -> anyhow::Result<()> {
    let mut allowed: Option<IpAddr> = None;
    let mut foreign = 0u64;
    let mut buf = vec![0u8; 65536];
    let mut last_stats = Instant::now();
    let mut work = Duration::ZERO; // decode+write time of frames in this window
    let mut work_frames = 0u64;
    // `try_send` only: control must never stall video.
    let offer = |input: DaemonInput| {
        let _ = tx.try_send(ShellInput::Core(input));
    };

    while !stop.load(Ordering::Relaxed) {
        while let Ok(c) = ctl_rx.try_recv() {
            match c {
                VideoCtl::Allow(a) => allowed = a,
                VideoCtl::Banner(b) => pipeline.set_banner(b),
                VideoCtl::Level(cam) => {
                    debug!("horizon lock camera info: {cam:?}");
                    pipeline.set_level(cam, smooth_s);
                }
                VideoCtl::Smoothing(s) => {
                    smooth_s = s;
                    pipeline.set_smoothing(s);
                }
            }
        }
        match sock.recv_from(&mut buf) {
            Ok((n, src)) => {
                if allowed.is_some_and(|a| same_ip(a, src.ip())) {
                    let before = pipeline.stats().frames_written;
                    let start = Instant::now();
                    pipeline
                        .on_datagram(&buf[..n], start)
                        .context("frame sink failed (is the v4l2loopback device gone?)")?;
                    if pipeline.stats().frames_written > before {
                        let pc_us = mono_us();
                        work += start.elapsed();
                        work_frames += 1;
                        if let Some(rtp_ts) = pipeline.last_written_rtp_ts() {
                            offer(DaemonInput::Frame { pc_us, rtp_ts });
                        }
                    }
                } else {
                    foreign += 1;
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
            let mean = if work_frames > 0 {
                work.as_secs_f64() * 1000.0 / work_frames as f64
            } else {
                0.0
            };
            offer(DaemonInput::Video(VideoReport {
                stats: pipeline.stats(),
                mean_decode_write_ms: mean,
                foreign,
            }));
            work = Duration::ZERO;
            work_frames = 0;
            last_stats = now;
        }
    }
    Ok(())
}

fn log_stats(r: &VideoReport, suffix: &str) {
    let s = &r.stats;
    info!(
        "packets={} lost={} frames_emitted={} frames_dropped={} frames_written={} \
         placeholders={} decode_errors={} garbage={} foreign={} mean_decode_write_ms={:.2} \
         level={} roll={:.1} zoom={:.2} mean_warp_ms={:.2} {}",
        s.depacketizer.packets,
        s.depacketizer.lost,
        s.depacketizer.frames_emitted,
        s.depacketizer.frames_dropped,
        s.frames_written,
        s.placeholders_written,
        s.decode_errors,
        s.garbage,
        r.foreign,
        r.mean_decode_write_ms,
        s.level_state,
        s.roll_deg,
        s.zoom,
        s.mean_warp_ms,
        suffix
    );
}

/// Opens a session on its own thread. The handle reaches the control thread
/// before any of the session's events, so a `Send` triggered by
/// `Authenticated` always finds it.
fn spawn_connect(
    gen: u64,
    addr: SocketAddr,
    pairing: Option<Pairing>,
    tx: SyncSender<ShellInput>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("control-connect".into())
        .spawn(move || {
            let creds = pairing
                .context("not paired")
                .and_then(|p| Ok((p.secret()?, p.pc_id)));
            let (secret, pc_id) = match creds {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(ShellInput::ConnectFailed(gen, format!("{e:#}")));
                    return;
                }
            };
            let (etx, erx) = mpsc::channel();
            match connect_session(addr, &pc_id, &secret, etx) {
                Ok(h) => {
                    if tx.send(ShellInput::SessionUp(gen, h)).is_err() {
                        return;
                    }
                    for ev in erx {
                        if tx.send(ShellInput::Session(gen, ev)).is_err() {
                            return;
                        }
                    }
                }
                Err(e) => {
                    for ev in erx.try_iter() {
                        let _ = tx.send(ShellInput::Session(gen, ev));
                    }
                    // A rejection was reported as AuthRejected above. A
                    // failure after Authenticated is a lost session to the core.
                    if e.kind() != io::ErrorKind::PermissionDenied {
                        let _ = tx.send(ShellInput::ConnectFailed(gen, e.to_string()));
                    }
                }
            }
        })
        .map(drop)
}

/// The pairing in progress (at most one).
struct PairJob {
    id: u64,
    /// Dropping it (a `Forget`) cancels the worker.
    _cancel: mpsc::Sender<()>,
}

/// Runs one pairing: `pair_begin`, show the code, `wait_confirm` (the control
/// thread saves), report.
struct PairWorker {
    job: u64,
    addr: SocketAddr,
    pc_id: String,
    /// The phone the user chose (`--phone`), checked against its `hello`.
    want_phone: Option<String>,
    /// The client's `Pair` request: `ShowCode`, then `Paired` (sent by the
    /// control thread) or an error.
    reply: mpsc::Sender<StatusReply>,
    closed: Option<Receiver<()>>,
    cancel: Receiver<()>,
    tx: SyncSender<ShellInput>,
}

fn error(msg: impl Into<String>) -> StatusReply {
    StatusReply::Error { msg: msg.into() }
}

fn gone(r: &Receiver<()>) -> bool {
    matches!(r.try_recv(), Err(mpsc::TryRecvError::Disconnected))
}

impl PairWorker {
    fn run(self) {
        let paired = self.pair();
        let _ = self.tx.send(ShellInput::PairEnded {
            job: self.job,
            paired,
        });
    }

    fn pair(&self) -> Option<(Pairing, mpsc::Sender<StatusReply>)> {
        let pip = match pair_begin(self.addr, &self.pc_id, &hostname()) {
            Ok(p) => p,
            Err(e) => {
                info!("pairing failed: {e:#}");
                let _ = self.reply.send(error(format!("{e:#}")));
                return None;
            }
        };
        if let Some(want) = &self.want_phone {
            if !pip.phone_id().eq_ignore_ascii_case(want) {
                let _ = self.reply.send(error(format!(
                    "the phone at {} is {}, not {want}",
                    self.addr.ip(),
                    pip.phone_id()
                )));
                return None; // dropping `pip` sends pair_abort
            }
        }
        info!(
            "pairing with {} ({}): waiting for the code to be typed on the phone",
            pip.phone_name(),
            pip.phone_id()
        );
        let code = pip.code().to_string();
        if self.reply.send(StatusReply::ShowCode { code }).is_err() {
            return None;
        }
        let deadline = Instant::now() + PAIR_CODE_WAIT;
        let keep_waiting = || {
            if self.closed.as_ref().is_some_and(gone) {
                info!("pairing abandoned: the client left");
                return false;
            }
            if gone(&self.cancel) {
                info!("pairing cancelled");
                return false;
            }
            if Instant::now() >= deadline {
                info!("no confirmation within {PAIR_CODE_WAIT:?}; pairing dropped");
                return false;
            }
            true
        };
        // Saved by the control thread, so a racing Forget cannot leave disk
        // and state disagreeing; only then does pair_ok go out.
        let save = |p: &Pairing| -> anyhow::Result<()> {
            let (ack, done) = mpsc::channel();
            self.tx
                .send(ShellInput::PairSave {
                    job: self.job,
                    pairing: p.clone(),
                    ack,
                })
                .map_err(|_| anyhow::anyhow!("the daemon is stopping"))?;
            match done.recv_timeout(PAIR_SAVE_TIMEOUT) {
                Ok(r) => r.map_err(anyhow::Error::msg),
                Err(_) => anyhow::bail!("the daemon did not save the pairing"),
            }
        };
        match pip.wait_confirm(keep_waiting, save) {
            Ok(p) => Some((p, self.reply.clone())),
            Err(e) => {
                info!("pairing failed: {e:#}");
                let _ = self.reply.send(error(format!("{e:#}")));
                None
            }
        }
    }
}

/// The control thread's state around the core.
struct Shell {
    core: DaemonCore,
    session: Option<SessionHandle>,
    /// Attempt counter: events from an older attempt are stale.
    gen: u64,
    tx: SyncSender<ShellInput>,
    video_tx: mpsc::Sender<VideoCtl>,
    pairing_path: PathBuf,
    pair_job: Option<PairJob>,
    jobs: u64,
    settings_file: Option<PathBuf>,
    pinned: Vec<String>,
    /// Set on [`Action::Restart`]: the control loop ends, `wait` reports it.
    restart: Arc<AtomicBool>,
}

impl Shell {
    fn request(
        &mut self,
        req: StatusRequest,
        reply: mpsc::Sender<StatusReply>,
        closed: Option<Receiver<()>>,
        now: Instant,
    ) -> Vec<Action> {
        match req {
            StatusRequest::Pair { phone_id } => {
                // On success the worker answers (ShowCode or an error).
                if let Some(r) = self.start_pairing(phone_id, reply.clone(), closed) {
                    let _ = reply.send(r);
                }
                Vec::new()
            }
            StatusRequest::Forget => match fs::remove_file(&self.pairing_path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    let _ = reply.send(error(format!(
                        "cannot delete {}: {e}",
                        self.pairing_path.display()
                    )));
                    Vec::new()
                }
                _ => {
                    info!("pairing forgotten");
                    // Dropping the job's cancel channel makes its worker abort.
                    if self.pair_job.take().is_some() {
                        info!("pairing in progress cancelled");
                    }
                    self.core
                        .handle(DaemonInput::Status(StatusRequest::Forget, reply), now)
                }
            },
            StatusRequest::GetSettings => {
                let _ = reply.send(self.get_settings());
                Vec::new()
            }
            StatusRequest::SetSettings { change } => {
                let (r, inputs) = self.set_settings(&change);
                let _ = reply.send(r);
                let mut acts = Vec::new();
                for i in inputs {
                    acts.extend(self.core.handle(i, now));
                }
                acts
            }
            req => self.core.handle(DaemonInput::Status(req, reply), now),
        }
    }

    fn get_settings(&self) -> StatusReply {
        let Some(path) = &self.settings_file else {
            return error(NO_SETTINGS);
        };
        match load_config(path) {
            Ok(c) => StatusReply::Settings {
                settings: Settings::from_config(&c),
                pending: self.core.restart_pending(),
                pinned: self.pinned.clone(),
            },
            Err(e) => error(format!("{e:#}")),
        }
    }

    /// Save `change` to the config file; the reply and what the core must do
    /// (live smoothing, a restart once the camera is free). A config file
    /// that does not parse is left as it is.
    fn set_settings(&self, change: &SettingsChange) -> (StatusReply, Vec<DaemonInput>) {
        let Some(path) = &self.settings_file else {
            return (error(NO_SETTINGS), Vec::new());
        };
        let old = match load_config(path) {
            Ok(c) => c,
            Err(e) => return (error(format!("{e:#}")), Vec::new()),
        };
        let mut cfg = old.clone();
        change.write_to(&mut cfg);
        // Refuse what the daemon could not start with after its restart
        // (e.g. a size larger than the horizon lock's capture size).
        if let Err(e) = daemon_cfg::daemon_config(
            &daemon_cfg::Overrides::default(),
            &cfg,
            &self.pairing_path,
            None,
        ) {
            return (error(format!("not saved: {e:#}")), Vec::new());
        }
        if let Err(e) = save_config(path, &cfg) {
            return (error(format!("{e:#}")), Vec::new());
        }
        info!("settings saved: {change:?}");
        let (ol, nl) = (old.level.unwrap_or_default(), cfg.level.unwrap_or_default());
        let smooth = (ol.smooth_s != nl.smooth_s).then(|| nl.smooth_s.unwrap_or(1.0));
        // A size a command-line flag pins is saved but changes nothing now.
        let size_pinned = self.pinned.iter().any(|p| p == "size");
        let restart = (!size_pinned && (old.width, old.height) != (cfg.width, cfg.height))
            || old.bitrate != cfg.bitrate
            || ol.enabled != nl.enabled;
        let mut inputs = Vec::new();
        if let Some(s) = smooth {
            inputs.push(DaemonInput::SetSmoothing(s));
        }
        let applied = match (restart, self.core.consumer_active()) {
            (true, false) => Applied::Now,
            (true, true) => Applied::NextCall,
            (false, _) if smooth.is_some() => Applied::Live,
            (false, _) => Applied::None,
        };
        if restart {
            inputs.push(DaemonInput::RestartWhenIdle);
        }
        (StatusReply::Applied { when: applied }, inputs)
    }

    /// Start a pairing worker, which then answers the request itself.
    /// `Some` is the reply when no worker was started.
    fn start_pairing(
        &mut self,
        phone_id: Option<String>,
        reply: mpsc::Sender<StatusReply>,
        closed: Option<Receiver<()>>,
    ) -> Option<StatusReply> {
        if self.pair_job.is_some() {
            return Some(error(
                "a pairing is already in progress (finish it, or wait 2 minutes)",
            ));
        }
        let addr = match self.core.pair_target(phone_id.as_deref()) {
            Ok(a) => a,
            Err(r) => return Some(*r),
        };
        self.jobs += 1;
        let (cancel_tx, cancel) = mpsc::channel();
        let worker = PairWorker {
            job: self.jobs,
            addr,
            pc_id: self
                .core
                .pairing()
                .map_or_else(new_pc_id, |p| p.pc_id.clone()),
            want_phone: phone_id,
            reply,
            closed,
            cancel,
            tx: self.tx.clone(),
        };
        info!("pairing: contacting {addr}");
        match thread::Builder::new()
            .name("pair".into())
            .spawn(move || worker.run())
        {
            Ok(_) => {
                self.pair_job = Some(PairJob {
                    id: self.jobs,
                    _cancel: cancel_tx,
                });
                None
            }
            Err(e) => Some(error(format!("cannot start pairing: {e}"))),
        }
    }

    /// A pairing worker verified the phone's confirmation. Only the current
    /// job may save (a `Forget` since then cancelled it); saving happens here,
    /// on the control thread, so it cannot race a `Forget`.
    fn pair_save(&mut self, job: u64, p: &Pairing) -> Result<(), String> {
        if !self.pair_job.as_ref().is_some_and(|j| j.id == job) {
            return Err("pairing cancelled by `phonecam forget`".into());
        }
        save_pairing(&self.pairing_path, p).map_err(|e| {
            warn!("pairing confirmed but not saved: {e:#}");
            format!("pairing not saved: {e:#}")
        })
    }

    /// A pairing worker finished. Only the current job may install its
    /// (already saved) pairing: a `Forget` since then cancelled it and
    /// deleted the file.
    fn pair_ended(
        &mut self,
        job: u64,
        paired: Option<(Pairing, mpsc::Sender<StatusReply>)>,
        now: Instant,
    ) -> Vec<Action> {
        let current = self.pair_job.as_ref().is_some_and(|j| j.id == job);
        if current {
            self.pair_job = None;
        }
        let Some((p, reply)) = paired else {
            return Vec::new();
        };
        if !current {
            let _ = reply.send(error("pairing cancelled by `phonecam forget`"));
            return Vec::new();
        }
        info!("paired with {} ({})", p.phone_name, p.phone_id);
        let name = p.phone_name.clone();
        let acts = self.core.set_pairing(Some(p), now);
        let _ = reply.send(StatusReply::Paired { phone_name: name });
        acts
    }

    fn apply(&mut self, acts: Vec<Action>, now: Instant) {
        let mut queue = VecDeque::from(acts);
        while let Some(a) = queue.pop_front() {
            match a {
                Action::Connect(addr) => {
                    self.gen += 1;
                    self.session = None;
                    debug!("connecting to {addr}");
                    let r = spawn_connect(
                        self.gen,
                        addr,
                        self.core.pairing().cloned(),
                        self.tx.clone(),
                    );
                    if let Err(e) = r {
                        warn!("cannot spawn the connect thread: {e}");
                        // No thread will report back: tell the core now.
                        queue.extend(
                            self.core
                                .handle(DaemonInput::ConnectFailed(e.to_string()), now),
                        );
                    }
                }
                Action::Send(m) => match &self.session {
                    Some(s) => {
                        info!("-> phone: {m:?}");
                        if let Err(e) = s.send(m) {
                            // The reader notices the dead socket and reports Closed.
                            warn!("control send failed: {e}");
                        }
                    }
                    None => warn!("no session; dropping {m:?}"),
                },
                Action::CloseSession => {
                    self.gen += 1;
                    self.session = None;
                }
                Action::AllowSource(ip) => {
                    match ip {
                        Some(ip) => info!("accepting RTP from {ip}"),
                        None => info!("accepting no RTP (no authenticated phone)"),
                    }
                    let _ = self.video_tx.send(VideoCtl::Allow(ip));
                }
                Action::ResetRtpClock => debug!("new stream: RTP clock reset"),
                Action::Level(cam) => {
                    debug!("horizon lock camera info: {cam:?}");
                    let _ = self.video_tx.send(VideoCtl::Level(cam));
                }
                Action::Banner(b) => {
                    debug!("placeholder: {}", b.text());
                    let _ = self.video_tx.send(VideoCtl::Banner(b));
                }
                Action::Smoothing(s) => {
                    info!("horizon lock smoothing {s:.1} s");
                    let _ = self.video_tx.send(VideoCtl::Smoothing(s));
                }
                Action::Restart => {
                    info!("camera free: restarting for the saved settings");
                    self.restart.store(true, Ordering::SeqCst);
                }
            }
        }
    }
}

fn control_loop(mut sh: Shell, rx: Receiver<ShellInput>) {
    let mut last_conn = "";
    loop {
        let input = rx.recv_timeout(TICK);
        let now = Instant::now();
        let acts = match input {
            Ok(ShellInput::Core(DaemonInput::Video(r))) => {
                let a = sh.core.handle(DaemonInput::Video(r), now);
                log_stats(&r, &sh.core.log_suffix());
                a
            }
            Ok(ShellInput::Core(DaemonInput::Status(req, reply))) => {
                sh.request(req, reply, None, now)
            }
            Ok(ShellInput::Request(req, reply, closed)) => sh.request(req, reply, closed, now),
            Ok(ShellInput::Core(i)) => sh.core.handle(i, now),
            Ok(ShellInput::SessionUp(g, h)) => {
                if g == sh.gen {
                    sh.session = Some(h);
                }
                Vec::new()
            }
            Ok(ShellInput::Session(g, ev)) if g == sh.gen => {
                match &ev {
                    SessionEvent::Closed(why) => {
                        info!("control session closed: {why}");
                        sh.session = None;
                    }
                    SessionEvent::AuthRejected => {
                        warn!("the phone rejected our credentials (re-pair with `phonecam pair`)")
                    }
                    SessionEvent::Started { ssrc, clock, .. } => {
                        info!("phone streaming (ssrc={ssrc:#010x}, clock={clock})")
                    }
                    SessionEvent::Stopped { reason } => info!("phone stopped streaming: {reason}"),
                    SessionEvent::PhoneError(m) => warn!("phone error: {m}"),
                    _ => {}
                }
                sh.core.handle(DaemonInput::Session(ev), now)
            }
            Ok(ShellInput::ConnectFailed(g, e)) if g == sh.gen => {
                info!("cannot reach the phone: {e}");
                sh.core.handle(DaemonInput::ConnectFailed(e), now)
            }
            Ok(ShellInput::Session(..) | ShellInput::ConnectFailed(..)) => Vec::new(),
            Ok(ShellInput::PairSave { job, pairing, ack }) => {
                let _ = ack.send(sh.pair_save(job, &pairing));
                Vec::new()
            }
            Ok(ShellInput::PairEnded { job, paired }) => sh.pair_ended(job, paired, now),
            Ok(ShellInput::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => sh.core.tick(now),
        };
        sh.apply(acts, now);
        if sh.restart.load(Ordering::SeqCst) {
            return;
        }
        let c = sh.core.connection();
        if c != last_conn {
            info!("phone connection: {c}");
            last_conn = c;
        }
    }
}

/// Start the daemon's threads with `sink` as the output. Usage events are
/// not watched here; feed them with [`DaemonHandle::send`] (see [`run`]).
pub fn spawn<S: FrameSink + Send + 'static>(
    cfg: DaemonConfig,
    pairing: Option<Pairing>,
    sink: S,
) -> anyhow::Result<DaemonHandle> {
    let sock = bind_udp(cfg.bind, cfg.udp_port)?;
    let pipeline_cfg = PipelineConfig {
        width: cfg.width as usize,
        height: cfg.height as usize,
        idle_after: Duration::from_millis(500),
        stale_after: Duration::from_secs(3),
        placeholder_every: Duration::from_millis(200),
        level_enabled: cfg.level.enabled,
    };
    info!(
        "listening on {}:{}, {}x{}@{}",
        cfg.bind, cfg.udp_port, cfg.width, cfg.height, cfg.fps
    );
    let (tx, rx) = mpsc::sync_channel(INPUT_QUEUE);
    let (video_tx, video_rx) = mpsc::channel();
    let (exit_tx, exited) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let restart = Arc::new(AtomicBool::new(false));

    let mdns = if cfg.phone_override.is_some() {
        info!("phone address from config: {:?}", cfg.phone_override);
        None
    } else {
        let (ep_tx, ep_rx) = mpsc::channel::<PhoneEndpoint>();
        match browse(ep_tx) {
            Ok(d) => {
                let tx = tx.clone();
                thread::Builder::new()
                    .name("mdns-forward".into())
                    .spawn(move || {
                        for ep in ep_rx {
                            debug!("mdns: {} ({}) at {}", ep.name, ep.phone_id, ep.addr);
                            if tx
                                .send(ShellInput::Core(DaemonInput::Endpoint(ep)))
                                .is_err()
                            {
                                return;
                            }
                        }
                    })?;
                Some(d)
            }
            Err(e) => {
                warn!("mDNS discovery unavailable ({e:#}); set `phone = \"<ip>\"` in the config");
                None
            }
        }
    };

    let video = {
        let (stop, tx) = (stop.clone(), tx.clone());
        let smooth_s = cfg.level.smooth_s;
        let guard = ExitGuard(exit_tx.clone(), "video");
        thread::Builder::new().name("video".into()).spawn(move || {
            let _guard = guard;
            let pipeline = Pipeline::new(pipeline_cfg, sink)?;
            video_loop(sock, pipeline, smooth_s, &stop, &tx, &video_rx)
        })?
    };
    let (cfg_settings_file, cfg_pinned) = (cfg.settings_file.clone(), cfg.pinned.clone());
    let shell = Shell {
        pairing_path: cfg.pairing_path.clone(),
        core: DaemonCore::new(cfg, pairing),
        session: None,
        gen: 0,
        tx: tx.clone(),
        video_tx,
        pair_job: None,
        jobs: 0,
        settings_file: cfg_settings_file,
        pinned: cfg_pinned,
        restart: restart.clone(),
    };
    let control = {
        let guard = ExitGuard(exit_tx, "control");
        thread::Builder::new()
            .name("control".into())
            .spawn(move || {
                let _guard = guard;
                control_loop(shell, rx)
            })?
    };
    Ok(DaemonHandle {
        tx,
        stop,
        video: Some(video),
        control: Some(control),
        exited,
        mdns,
        restart,
    })
}

/// The stored pairing, or `None` (run unpaired) when it is missing, corrupt
/// or unreadable: a bad file must not stop the daemon, `phonecam pair`
/// replaces it.
pub fn load_pairing_or_unpaired(path: &Path) -> Option<Pairing> {
    match load_pairing(path) {
        Ok(Some(p)) => match p.secret() {
            Ok(_) => Some(p),
            Err(e) => {
                warn!("ignoring {}: {e:#}; running unpaired", path.display());
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            warn!("ignoring {}: {e:#}; running unpaired", path.display());
            None
        }
    }
}

#[cfg(target_os = "linux")]
/// The `phonecam daemon` entry point: write to the v4l2loopback `device`,
/// watch its consumers, serve the status socket, and run until the device or
/// socket fails.
pub fn run(cfg: DaemonConfig, device: &Path) -> anyhow::Result<Exit> {
    let pairing = load_pairing_or_unpaired(&cfg.pairing_path);
    match &pairing {
        Some(p) => info!("paired with {} ({})", p.phone_name, p.phone_id),
        None => info!("not paired; run `phonecam pair` (writing placeholders meanwhile)"),
    }
    let sock_path = status::socket_path()?;
    let sink = LoopbackSink::open(device, cfg.width, cfg.height)?;
    // A second fd: event subscriptions are per open file.
    let usage_dev = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(device)
        .with_context(|| format!("cannot open {} to watch consumers", device.display()))?;
    let log_usage = cfg.log_usage;
    info!("writing to {}", device.display());
    let handle = spawn(cfg, pairing, sink)?;
    let _server = serve_status(&sock_path, handle.sender())?;
    info!("status socket: {}", sock_path.display());
    let input = handle.sender();
    thread::Builder::new().name("usage".into()).spawn(move || {
        let r = watch_client_usage(&usage_dev, |n| {
            if log_usage {
                info!("client usage: count={n}");
            } else {
                debug!("client usage: count={n}");
            }
            input.send(DaemonInput::Usage(n));
        });
        if let Err(e) = r {
            warn!("consumer watch stopped, on-demand start/stop disabled: {e:#}");
            input.send(DaemonInput::UsageWatchLost(format!("{e:#}")));
        }
    })?;
    handle.wait()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn backoff_steps_and_cap() {
        let secs: Vec<u64> = (1..=6).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(secs, vec![1, 2, 5, 10, 10, 10]);
        assert_eq!(backoff(0).as_secs(), 1);
    }

    #[test]
    fn source_match_ignores_v4_mapping() {
        let v4: IpAddr = "192.168.1.83".parse().unwrap();
        let mapped: IpAddr = "::ffff:192.168.1.83".parse().unwrap();
        assert!(same_ip(v4, mapped));
        assert!(!same_ip(v4, "192.168.1.84".parse().unwrap()));
    }
}
