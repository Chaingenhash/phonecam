//! Wires RTP parsing, depacketizing, decoding and the sink together, and
//! keeps the device fed with a placeholder while no stream is arriving.
//!
//! All timing comes from the `now` arguments so behaviour is deterministic.
use std::time::{Duration, Instant};

use log::{debug, warn};

use crate::decode::Decoder;
use crate::depacketize::{Depacketizer, DepacketizerStats};
use crate::rtp::RtpPacket;
use crate::sink::FrameSink;
use crate::yuv::placeholder_yuyv;

/// Minimum spacing between decoder-error warnings.
const LOG_INTERVAL: Duration = Duration::from_secs(1);

pub struct PipelineConfig {
    pub width: usize,
    pub height: usize,
    /// No decoded frame for this long means the stream is idle.
    pub idle_after: Duration,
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
    placeholder: Vec<u8>,
    last_frame: Option<Instant>,
    last_placeholder: Option<Instant>,
    last_error_log: Option<Instant>,
    stats: PipelineStats,
}

impl<S: FrameSink> Pipeline<S> {
    pub fn new(cfg: PipelineConfig, sink: S) -> anyhow::Result<Self> {
        let placeholder = placeholder_yuyv(cfg.width, cfg.height);
        Ok(Self {
            out: vec![0; cfg.width * cfg.height * 2],
            placeholder,
            cfg,
            sink,
            depacketizer: Depacketizer::new(),
            decoder: Decoder::new()?,
            last_frame: None,
            last_placeholder: None,
            last_error_log: None,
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
            }
            Ok(false) => {}
            Err(e) => {
                self.stats.decode_errors += 1;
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

    /// Writes a placeholder if nothing has been streamed recently.
    pub fn on_tick(&mut self, now: Instant) -> anyhow::Result<()> {
        let streaming = self
            .last_frame
            .is_some_and(|t| now.saturating_duration_since(t) < self.cfg.idle_after);
        if streaming {
            return Ok(());
        }
        let due = self.last_placeholder.is_none_or(|t| {
            now.saturating_duration_since(t) >= self.cfg.placeholder_every
        });
        if due {
            self.sink.write_frame(&self.placeholder)?;
            self.stats.placeholders_written += 1;
            self.last_placeholder = Some(now);
        }
        Ok(())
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
