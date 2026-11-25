//! Destination for finished YUYV frames.
use std::io;

pub trait FrameSink {
    /// Writes one complete YUYV frame.
    fn write_frame(&mut self, yuyv: &[u8]) -> io::Result<()>;
}
