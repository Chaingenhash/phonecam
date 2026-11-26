//! H.264 decoding via OpenH264, producing YUYV frames.
use std::time::{Duration, Instant};

use anyhow::Context;
use openh264::formats::YUVSource;

use crate::depacketize::AccessUnit;
use crate::yuv::{i420_to_yuyv, I420};

/// Minimum spacing between size-mismatch warnings.
const LOG_INTERVAL: Duration = Duration::from_secs(1);

/// Wrapper around the OpenH264 decoder that emits YUYV.
pub struct Decoder {
    inner: openh264::decoder::Decoder,
    last_mismatch_log: Option<Instant>,
}

impl Decoder {
    pub fn new() -> anyhow::Result<Self> {
        let inner = openh264::decoder::Decoder::new().context("creating OpenH264 decoder")?;
        Ok(Self {
            inner,
            last_mismatch_log: None,
        })
    }

    /// Decodes one AU and, if it yields a picture, hands it to `f` at its own
    /// size. Ok(Some(r)) = picture produced, Ok(None) = no picture yet,
    /// Err = decoder error.
    pub fn decode_frame<R>(
        &mut self,
        au: &AccessUnit,
        f: impl FnOnce(&I420) -> R,
    ) -> anyhow::Result<Option<R>> {
        let Some(pic) = self
            .inner
            .decode(&au.data)
            .context("OpenH264 decode failed")?
        else {
            return Ok(None);
        };
        let (width, height) = pic.dimensions();
        let (y_stride, uv_stride, _) = pic.strides();
        Ok(Some(f(&I420 {
            width,
            height,
            y: pic.y(),
            u: pic.u(),
            v: pic.v(),
            y_stride,
            uv_stride,
        })))
    }

    /// Decodes one AU and writes YUYV into `out` if a picture of exactly
    /// (width,height) results. Ok(true)=frame written, Ok(false)=no picture
    /// or size mismatch (logged, rate-limited), Err = decoder error.
    ///
    /// `out` must be `width * height * 2` bytes when a matching picture is
    /// produced.
    pub fn decode_into(
        &mut self,
        au: &AccessUnit,
        width: usize,
        height: usize,
        out: &mut [u8],
    ) -> anyhow::Result<bool> {
        let written = self.decode_frame(au, |pic| {
            if (pic.width, pic.height) == (width, height) {
                i420_to_yuyv(pic, out);
                Ok(())
            } else {
                Err((pic.width, pic.height))
            }
        })?;
        match written {
            None => Ok(false),
            Some(Ok(())) => Ok(true),
            Some(Err((w, h))) => {
                self.log_mismatch(w, h, width, height);
                Ok(false)
            }
        }
    }

    pub(crate) fn log_mismatch(&mut self, w: usize, h: usize, width: usize, height: usize) {
        let now = Instant::now();
        if self
            .last_mismatch_log
            .is_none_or(|t| now.duration_since(t) >= LOG_INTERVAL)
        {
            self.last_mismatch_log = Some(now);
            log::warn!("decoded picture is {w}x{h}, expected {width}x{height}; dropping");
        }
    }
}
