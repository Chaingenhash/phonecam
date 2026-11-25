//! Destination for finished YUYV frames.
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::mem::size_of;
use std::os::fd::AsRawFd;
use std::path::Path;

use anyhow::Context;

pub trait FrameSink {
    /// Writes one complete YUYV frame.
    fn write_frame(&mut self, yuyv: &[u8]) -> io::Result<()>;
}

// --- Minimal linux/videodev2.h bindings (x86_64 layout) ---

const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const V4L2_PIX_FMT_YUYV: u32 = u32::from_le_bytes(*b"YUYV");
const V4L2_FIELD_NONE: u32 = 1;
const V4L2_COLORSPACE_SRGB: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

/// The kernel's `fmt` union is 200 bytes with 8-byte alignment (it contains
/// pointers in `v4l2_window`); `raw` reproduces that size and alignment.
#[repr(C)]
union V4l2FormatUnion {
    pix: V4l2PixFormat,
    raw: [u64; 25],
}

#[repr(C)]
struct V4l2Format {
    type_: u32,
    fmt: V4l2FormatUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2Fract {
    numerator: u32,
    denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2OutputParm {
    capability: u32,
    outputmode: u32,
    timeperframe: V4l2Fract,
    extendedmode: u32,
    writebuffers: u32,
    reserved: [u32; 4],
}

#[repr(C)]
union V4l2StreamparmUnion {
    output: V4l2OutputParm,
    raw: [u8; 200],
}

#[repr(C)]
struct V4l2Streamparm {
    type_: u32,
    parm: V4l2StreamparmUnion,
}

const _: () = assert!(size_of::<V4l2Format>() == 208);
const _: () = assert!(size_of::<V4l2Streamparm>() == 204);

/// `_IOWR(type, nr, size)` as encoded by the kernel on x86_64.
const fn iowr(ty: u8, nr: u8, size: usize) -> libc::c_ulong {
    const IOC_READ_WRITE: libc::c_ulong = 3;
    (IOC_READ_WRITE << 30)
        | ((size as libc::c_ulong) << 16)
        | ((ty as libc::c_ulong) << 8)
        | nr as libc::c_ulong
}

const VIDIOC_S_FMT: libc::c_ulong = iowr(b'V', 5, size_of::<V4l2Format>());
const VIDIOC_S_PARM: libc::c_ulong = iowr(b'V', 22, size_of::<V4l2Streamparm>());

/// Writes YUYV frames to a v4l2loopback output device.
pub struct LoopbackSink {
    file: File,
    frame_size: usize,
}

impl LoopbackSink {
    pub fn open(path: &Path, width: u32, height: u32) -> anyhow::Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .open(path)
            .with_context(|| format!("cannot open {} for writing", path.display()))?;
        let fd = file.as_raw_fd();

        let mut fmt = V4l2Format {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            fmt: V4l2FormatUnion {
                pix: V4l2PixFormat {
                    width,
                    height,
                    pixelformat: V4L2_PIX_FMT_YUYV,
                    field: V4L2_FIELD_NONE,
                    bytesperline: width * 2,
                    sizeimage: width * height * 2,
                    colorspace: V4L2_COLORSPACE_SRGB,
                    priv_: 0,
                    flags: 0,
                    ycbcr_enc: 0,
                    quantization: 0,
                    xfer_func: 0,
                },
            },
        };
        // SAFETY: `fd` is open for the lifetime of `file`; `fmt` is a live,
        // correctly sized `#[repr(C)]` v4l2_format the kernel reads and writes.
        let rc = unsafe { libc::ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut V4l2Format) };
        if rc < 0 {
            return Err(io::Error::last_os_error())
                .with_context(|| format!("VIDIOC_S_FMT failed on {}", path.display()));
        }

        let mut parm = V4l2Streamparm {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            parm: V4l2StreamparmUnion { raw: [0; 200] },
        };
        parm.parm.output = V4l2OutputParm {
            capability: 0,
            outputmode: 0,
            timeperframe: V4l2Fract {
                numerator: 1,
                denominator: 30,
            },
            extendedmode: 0,
            writebuffers: 0,
            reserved: [0; 4],
        };
        // SAFETY: same as above, for a live `#[repr(C)]` v4l2_streamparm.
        let rc = unsafe { libc::ioctl(fd, VIDIOC_S_PARM, &mut parm as *mut V4l2Streamparm) };
        if rc < 0 {
            return Err(io::Error::last_os_error())
                .with_context(|| format!("VIDIOC_S_PARM failed on {}", path.display()));
        }

        Ok(Self {
            file,
            frame_size: (width * height * 2) as usize,
        })
    }
}

impl FrameSink for LoopbackSink {
    fn write_frame(&mut self, yuyv: &[u8]) -> io::Result<()> {
        if yuyv.len() != self.frame_size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "frame is {} bytes, device expects {}",
                    yuyv.len(),
                    self.frame_size
                ),
            ));
        }
        let n = self.file.write(yuyv)?;
        if n != yuyv.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                format!("short write to v4l2 device: {n} of {} bytes", yuyv.len()),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_videodev2_h() {
        assert_eq!(VIDIOC_S_FMT, 0xC0D0_5605);
        assert_eq!(VIDIOC_S_PARM, 0xC0CC_5616);
    }

    #[test]
    fn yuyv_fourcc() {
        assert_eq!(V4L2_PIX_FMT_YUYV, 0x5659_5559);
    }
}
