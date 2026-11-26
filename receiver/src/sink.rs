//! Destination for finished YUYV frames.
use std::io;

pub trait FrameSink {
    /// Writes one complete YUYV frame.
    fn write_frame(&mut self, yuyv: &[u8]) -> io::Result<()>;
}

#[cfg(target_os = "linux")]
mod loopback;
#[cfg(target_os = "linux")]
pub use loopback::{watch_client_usage, LoopbackSink};
