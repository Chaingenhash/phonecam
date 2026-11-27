//! Wires RTP parsing, depacketizing, decoding and the sink together, and
//! keeps the device fed with a placeholder while no stream is arriving.
//!
//! The placeholder is the test card ([`crate::card`]) carrying the current
//! [`Banner`]. Each message's card is rendered the first time it is shown and
//! kept, so idle ticks only write a cached frame.
//!
//! During ordinary loss recovery (RTP still arriving, waiting for the next
//! IDR) nothing is written, so consumers keep showing the last good frame.
//!
//! Horizon lock: with a [`CameraInfo`] announcing orientation, each frame is
//! decoded at its own size and warped to the output through a
//! [`Leveler`] view. A frame without orientation reuses the last view while
//! the last orientation is at most [`HOLD_TICKS`] old (RTP time); after that
//! it is centre-cropped and the leveler reset. Without levelling, a frame of
//! another size than the output is centre-cropped (level enabled) or
//! dropped (level disabled: today's behaviour, byte for byte).
//!
//! All timing comes from the `now` arguments (and RTP timestamps) so
//! behaviour is deterministic; only the `mean_warp_ms` statistic reads the
//! clock.
use std::time::{Duration, Instant};

use log::{debug, warn};

use crate::card::{card_yuyv, Banner};
use crate::control::proto::CameraInfo;
use crate::decode::Decoder;
use crate::depacketize::{AccessUnit, Depacketizer, DepacketizerStats, PAYLOAD_TYPE};
use crate::level::{centre_crop_view, CameraModel, LevelView, Leveler, Quat};
use crate::rtp::RtpPacket;
use crate::sink::FrameSink;
use crate::warp::warp_to_yuyv;
use crate::yuv::{i420_to_yuyv, I420};

/// Minimum spacing between decoder-error warnings.
const LOG_INTERVAL: Duration = Duration::from_secs(1);

/// RTP video clock rate.
const RTP_HZ: f32 = 90_000.0;
/// Reuse the last levelled view on frames without orientation while the last
/// orientation is at most this old: 500 ms of RTP time.
const HOLD_TICKS: i32 = 45_000;
/// Upper bound of the leveler's time step: a first, late or reordered frame
/// never feeds a negative or huge step.
const MAX_DT_S: f32 = 0.5;
/// Weight of each new frame in `mean_warp_ms` (exponential mean over ~32 frames).
const WARP_MEAN_WEIGHT: f64 = 1.0 / 32.0;

pub const LEVEL_OFF: &str = "off";
pub const LEVEL_NO_ORIENTATION: &str = "no_orientation";
pub const LEVEL_ON: &str = "on";

pub struct PipelineConfig {
    pub width: usize,
    pub height: usize,
    /// No valid RTP datagram for this long means the stream is idle.
    pub idle_after: Duration,
    /// No decoded frame written for this long means the stream is idle even
    /// though RTP is still arriving (e.g. it never decodes).
    pub stale_after: Duration,
    /// Placeholder cadence while idle.
    pub placeholder_every: Duration,
    /// Horizon lock enabled in the config. When false, frames go through
    /// exactly the pre-levelling path and [`Pipeline::set_level`] is ignored.
    pub level_enabled: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PipelineStats {
    pub datagrams: u64,
    pub garbage: u64,
    pub decode_errors: u64,
    pub frames_written: u64,
    pub placeholders_written: u64,
    pub depacketizer: DepacketizerStats,
    /// [`LEVEL_OFF`], [`LEVEL_NO_ORIENTATION`] or [`LEVEL_ON`], as of the
    /// last frame written (or the last [`Pipeline::set_level`]).
    pub level_state: &'static str,
    /// Roll and zoom of the last levelled frame; 0 and 1 when not levelling.
    pub roll_deg: f32,
    pub zoom: f32,
    /// Running mean of the warp time per warped frame (levelled or
    /// centre-cropped); 0 until a frame is warped.
    pub mean_warp_ms: f64,
}

/// Levelling state of one stream (a camera that sends orientation).
struct Level {
    cam: CameraInfo,
    smooth_s: f32,
    /// Built for the decoded picture size `(w, h)`.
    leveler: Option<(usize, usize, Leveler)>,
    last_view: Option<LevelView>,
    /// RTP timestamp of the last frame that carried orientation.
    last_orient_ts: Option<u32>,
}

impl Level {
    fn new(cam: CameraInfo, smooth_s: f32) -> Self {
        Level {
            cam,
            smooth_s,
            leveler: None,
            last_view: None,
            last_orient_ts: None,
        }
    }

    /// The levelled view for a `src_w`x`src_h` frame at RTP time `ts`, or
    /// `None` when orientation lapsed (the caller centre-crops).
    fn view(
        &mut self,
        orientation: Option<[i16; 4]>,
        ts: u32,
        (src_w, src_h): (usize, usize),
        (out_w, out_h): (usize, usize),
    ) -> Option<LevelView> {
        if self
            .leveler
            .as_ref()
            .is_none_or(|(w, h, _)| (*w, *h) != (src_w, src_h))
        {
            let model = CameraModel {
                width: src_w,
                height: src_h,
                hfov_deg: self.cam.hfov_deg,
                sensor_orientation: self.cam.sensor_orientation,
            };
            let leveler = Leveler::new(model, out_w, out_h, self.smooth_s);
            self.leveler = Some((src_w, src_h, leveler));
            self.last_view = None;
            self.last_orient_ts = None;
        }
        let (_, _, leveler) = self.leveler.as_mut().expect("built above");
        // Signed RTP-time distance from the last orientation (wraps).
        let since = |t: u32| ts.wrapping_sub(t) as i32;
        match orientation {
            Some(q) => {
                let dt = self
                    .last_orient_ts
                    .map_or(0.0, |t| since(t) as f32 / RTP_HZ)
                    .clamp(0.0, MAX_DT_S);
                let view = leveler.update(Quat::from_i16(q), dt);
                self.last_view = Some(view);
                self.last_orient_ts = Some(ts);
                Some(view)
            }
            None if self.last_orient_ts.is_some_and(|t| since(t) <= HOLD_TICKS) => self.last_view,
            None => {
                leveler.reset();
                self.last_view = None;
                self.last_orient_ts = None;
                None
            }
        }
    }
}

/// How a decoded picture reached `out`.
enum Shown {
    /// Same size as the output, converted as is.
    Plain,
    /// Warped through a levelled view, taking this long.
    Levelled(LevelView, Duration),
    /// Centre-cropped and scaled, taking this long.
    Cropped(Duration),
    /// Not written: a picture of this size cannot be shown.
    Dropped(usize, usize),
}

pub struct Pipeline<S: FrameSink> {
    cfg: PipelineConfig,
    sink: S,
    depacketizer: Depacketizer,
    decoder: Decoder,
    out: Vec<u8>,
    /// Rendered test cards, by [`Banner::index`].
    cards: [Option<Vec<u8>>; Banner::ALL.len()],
    banner: Banner,
    last_frame: Option<Instant>,
    last_rtp: Option<Instant>,
    last_placeholder: Option<Instant>,
    last_error_log: Option<Instant>,
    last_written_rtp_ts: Option<u32>,
    level: Option<Level>,
    stats: PipelineStats,
}

impl<S: FrameSink> Pipeline<S> {
    pub fn new(cfg: PipelineConfig, sink: S) -> anyhow::Result<Self> {
        let cfg_level_enabled = cfg.level_enabled;
        let mut cards: [Option<Vec<u8>>; Banner::ALL.len()] = Default::default();
        cards[Banner::NoSignal.index()] =
            Some(card_yuyv(cfg.width, cfg.height, Banner::NoSignal.text()));
        Ok(Self {
            out: vec![0; cfg.width * cfg.height * 2],
            cards,
            banner: Banner::NoSignal,
            cfg,
            sink,
            depacketizer: Depacketizer::new(),
            decoder: Decoder::new()?,
            last_frame: None,
            last_rtp: None,
            last_placeholder: None,
            last_error_log: None,
            last_written_rtp_ts: None,
            level: None,
            stats: PipelineStats {
                level_state: if cfg_level_enabled {
                    LEVEL_NO_ORIENTATION
                } else {
                    LEVEL_OFF
                },
                zoom: 1.0,
                ..PipelineStats::default()
            },
        })
    }

    pub fn on_datagram(&mut self, buf: &[u8], now: Instant) -> anyhow::Result<()> {
        self.stats.datagrams += 1;
        let pkt = match RtpPacket::parse(buf) {
            Ok(p) => p,
            Err(e) => {
                self.stats.garbage += 1;
                debug!("ignoring non-RTP datagram ({} bytes): {e:?}", buf.len());
                return Ok(());
            }
        };
        if pkt.payload_type == PAYLOAD_TYPE {
            self.last_rtp = Some(now);
        }
        let Some(au) = self.depacketizer.push(&pkt) else {
            return Ok(());
        };
        match self.decode(&au) {
            Ok(Some(Shown::Dropped(w, h))) => {
                let (ow, oh) = (self.cfg.width, self.cfg.height);
                self.decoder.log_mismatch(w, h, ow, oh);
            }
            Ok(Some(shown)) => {
                self.note_shown(shown);
                self.sink.write_frame(&self.out)?;
                self.stats.frames_written += 1;
                self.last_frame = Some(now);
                self.last_written_rtp_ts = Some(au.timestamp);
            }
            Ok(None) => {}
            Err(e) => {
                self.stats.decode_errors += 1;
                // Later P frames would decode against broken references.
                self.depacketizer.require_idr();
                let due = self
                    .last_error_log
                    .is_none_or(|t| now.saturating_duration_since(t) >= LOG_INTERVAL);
                if due {
                    self.last_error_log = Some(now);
                    warn!("decoder error (resyncs at next IDR): {e:#}");
                }
            }
        }
        Ok(())
    }

    /// Writes a placeholder if the stream is idle: no valid RTP for
    /// `idle_after`, or no decoded frame written for `stale_after`. Otherwise
    /// writes nothing, so the device keeps the last good frame.
    pub fn on_tick(&mut self, now: Instant) -> anyhow::Result<()> {
        let recent = |t: Option<Instant>, limit: Duration| {
            t.is_some_and(|t| now.saturating_duration_since(t) < limit)
        };
        let streaming = recent(self.last_rtp, self.cfg.idle_after)
            && recent(self.last_frame, self.cfg.stale_after);
        if streaming {
            return Ok(());
        }
        let due = self
            .last_placeholder
            .is_none_or(|t| now.saturating_duration_since(t) >= self.cfg.placeholder_every);
        if due {
            let card = self.cards[self.banner.index()]
                .as_deref()
                .expect("the current banner's card is rendered by set_banner");
            self.sink.write_frame(card)?;
            self.stats.placeholders_written += 1;
            self.last_placeholder = Some(now);
        }
        Ok(())
    }

    /// The message on the placeholder. A change is written on the next idle
    /// tick (not after the placeholder cadence); a message's card is rendered
    /// the first time it is set.
    pub fn set_banner(&mut self, banner: Banner) {
        if banner == self.banner {
            return;
        }
        let (w, h) = (self.cfg.width, self.cfg.height);
        self.cards[banner.index()].get_or_insert_with(|| card_yuyv(w, h, banner.text()));
        self.banner = banner;
        self.last_placeholder = None;
    }

    /// The stream's camera (from the phone's `started`; `None` = none sent
    /// or levelling off). Levelling needs `orientation`; any history is
    /// dropped. Ignored when the config disables levelling.
    pub fn set_level(&mut self, cam: Option<CameraInfo>, smooth_s: f32) {
        if !self.cfg.level_enabled {
            return;
        }
        self.level = cam
            .filter(|c| c.orientation)
            .map(|c| Level::new(c, smooth_s));
        self.set_level_stats(LEVEL_NO_ORIENTATION, 0.0, 1.0);
        if self.level.is_some() {
            self.stats.level_state = LEVEL_ON;
        }
    }

    /// New smoothing for the current and later streams' levelling.
    pub fn set_smoothing(&mut self, smooth_s: f32) {
        if let Some(l) = self.level.as_mut() {
            l.smooth_s = smooth_s;
            if let Some((_, _, lv)) = l.leveler.as_mut() {
                lv.set_smooth_s(smooth_s);
            }
        }
    }

    /// Decodes `au` into `self.out`. `Ok(None)` = no picture yet.
    fn decode(&mut self, au: &AccessUnit) -> anyhow::Result<Option<Shown>> {
        let (out_w, out_h) = (self.cfg.width, self.cfg.height);
        if !self.cfg.level_enabled {
            // Today's path: an exact-size picture or nothing (the decoder
            // logs the mismatch).
            let written = self.decoder.decode_into(au, out_w, out_h, &mut self.out)?;
            return Ok(written.then_some(Shown::Plain));
        }
        let out = &mut self.out;
        let level = &mut self.level;
        self.decoder.decode_frame(au, |pic: &I420| {
            let src = (pic.width, pic.height);
            if level.is_none() && src == (out_w, out_h) {
                i420_to_yuyv(pic, out);
                return Shown::Plain;
            }
            let even =
                |w: usize, h: usize| w > 0 && h > 0 && w.is_multiple_of(2) && h.is_multiple_of(2);
            if !even(src.0, src.1) || !even(out_w, out_h) {
                return Shown::Dropped(src.0, src.1);
            }
            let levelled = level
                .as_mut()
                .and_then(|l| l.view(au.orientation, au.timestamp, src, (out_w, out_h)));
            let view = levelled.unwrap_or_else(|| centre_crop_view(src.0, src.1, out_w, out_h));
            let start = Instant::now();
            warp_to_yuyv(pic, &view, out_w, out_h, out);
            let took = start.elapsed();
            match levelled {
                Some(v) => Shown::Levelled(v, took),
                None => Shown::Cropped(took),
            }
        })
    }

    fn note_shown(&mut self, shown: Shown) {
        let warp = match shown {
            Shown::Plain | Shown::Dropped(..) => return,
            Shown::Levelled(v, took) => {
                self.set_level_stats(LEVEL_ON, v.roll_deg, v.zoom);
                took
            }
            Shown::Cropped(took) => {
                self.set_level_stats(LEVEL_NO_ORIENTATION, 0.0, 1.0);
                took
            }
        };
        let ms = warp.as_secs_f64() * 1000.0;
        let m = &mut self.stats.mean_warp_ms;
        *m = if *m == 0.0 {
            ms
        } else {
            *m + (ms - *m) * WARP_MEAN_WEIGHT
        };
    }

    fn set_level_stats(&mut self, state: &'static str, roll_deg: f32, zoom: f32) {
        self.stats.level_state = state;
        self.stats.roll_deg = roll_deg;
        self.stats.zoom = zoom;
    }

    pub fn banner(&self) -> Banner {
        self.banner
    }

    /// RTP timestamp of the access unit behind the last decoded frame written.
    pub fn last_written_rtp_ts(&self) -> Option<u32> {
        self.last_written_rtp_ts
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }

    pub fn stats(&self) -> PipelineStats {
        PipelineStats {
            depacketizer: self.depacketizer.stats(),
            ..self.stats
        }
    }
}
