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
        let Some(pic) = self
            .inner
            .decode(&au.data)
            .context("OpenH264 decode failed")?
        else {
            return Ok(false);
        };
        let (w, h) = pic.dimensions();
        if (w, h) != (width, height) {
            let now = Instant::now();
            if self
                .last_mismatch_log
                .is_none_or(|t| now.duration_since(t) >= LOG_INTERVAL)
            {
                self.last_mismatch_log = Some(now);
                log::warn!("decoded picture is {w}x{h}, expected {width}x{height}; dropping");
            }
            return Ok(false);
        }
        let (y_stride, u_stride, _) = pic.strides();
        i420_to_yuyv(
            &I420 {
                width: w,
                height: h,
                y: pic.y(),
                u: pic.u(),
                v: pic.v(),
                y_stride,
                uv_stride: u_stride,
            },
            out,
        );
        Ok(true)
    }
}
