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
//! All timing comes from the `now` arguments so behaviour is deterministic.
use std::time::{Duration, Instant};

use log::{debug, warn};

use crate::card::{card_yuyv, Banner};
use crate::decode::Decoder;
use crate::depacketize::{Depacketizer, DepacketizerStats, PAYLOAD_TYPE};
use crate::rtp::RtpPacket;
use crate::sink::FrameSink;

/// Minimum spacing between decoder-error warnings.
const LOG_INTERVAL: Duration = Duration::from_secs(1);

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
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PipelineStats {
    pub datagrams: u64,
    pub garbage: u64,
    pub decode_errors: u64,
    pub frames_written: u64,
    pub placeholders_written: u64,
    pub depacketizer: DepacketizerStats,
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
    stats: PipelineStats,
}

impl<S: FrameSink> Pipeline<S> {
    pub fn new(cfg: PipelineConfig, sink: S) -> anyhow::Result<Self> {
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
            stats: PipelineStats::default(),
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
        match self
            .decoder
            .decode_into(&au, self.cfg.width, self.cfg.height, &mut self.out)
        {
            Ok(true) => {
                self.sink.write_frame(&self.out)?;
                self.stats.frames_written += 1;
                self.last_frame = Some(now);
                self.last_written_rtp_ts = Some(au.timestamp);
            }
            Ok(false) => {}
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
