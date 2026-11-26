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
#[derive(Clone, Copy, Debug, PartialEq)]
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

/// `_IOR(type, nr, size)` on x86_64.
const fn ior(ty: u8, nr: u8, size: usize) -> libc::c_ulong {
    const IOC_READ: libc::c_ulong = 2;
    (IOC_READ << 30)
        | ((size as libc::c_ulong) << 16)
        | ((ty as libc::c_ulong) << 8)
        | nr as libc::c_ulong
}

/// `_IOW(type, nr, size)` on x86_64.
const fn iow(ty: u8, nr: u8, size: usize) -> libc::c_ulong {
    const IOC_WRITE: libc::c_ulong = 1;
    (IOC_WRITE << 30)
        | ((size as libc::c_ulong) << 16)
        | ((ty as libc::c_ulong) << 8)
        | nr as libc::c_ulong
}

#[repr(C)]
struct V4l2EventSubscription {
    type_: u32,
    id: u32,
    flags: u32,
    reserved: [u32; 5],
}

#[repr(C)]
struct V4l2Event {
    type_: u32,
    /// The event union; for client-usage events the first `u32` is the count.
    u: V4l2EventUnion,
    pending: u32,
    sequence: u32,
    timestamp: libc::timespec,
    id: u32,
    reserved: [u32; 8],
}

#[repr(C, align(8))]
struct V4l2EventUnion([u8; 64]);

const _: () = assert!(size_of::<V4l2EventSubscription>() == 32);
const _: () = assert!(size_of::<V4l2Event>() == 136);

/// `V4L2_EVENT_PRIVATE_START + 0x08E00000 + 1`, v4l2loopback 0.15.4.
const V4L2_EVENT_PRI_CLIENT_USAGE: u32 = 0x10E0_0001;
/// Deliver an event with the current state right after subscribing.
const V4L2_EVENT_SUB_FL_SEND_INITIAL: u32 = 1;
const VIDIOC_SUBSCRIBE_EVENT: libc::c_ulong = iow(b'V', 90, size_of::<V4l2EventSubscription>());
const VIDIOC_DQEVENT: libc::c_ulong = ior(b'V', 89, size_of::<V4l2Event>());

/// Reads the client count out of a client-usage event payload.
fn usage_count(ev: &V4l2Event) -> u32 {
    u32::from_ne_bytes([ev.u.0[0], ev.u.0[1], ev.u.0[2], ev.u.0[3]])
}

/// Blocks forever, calling `on_count` with each v4l2loopback client-usage
/// event (count 1 while a consumer is streaming, 0 otherwise). Subscribes with
/// `V4L2_EVENT_SUB_FL_SEND_INITIAL`, so the first call reports the current
/// state. Returns only on error.
pub fn watch_client_usage(dev: &File, mut on_count: impl FnMut(u32)) -> anyhow::Result<()> {
    let fd = dev.as_raw_fd();
    let sub = V4l2EventSubscription {
        type_: V4L2_EVENT_PRI_CLIENT_USAGE,
        id: 0,
        flags: V4L2_EVENT_SUB_FL_SEND_INITIAL,
        reserved: [0; 5],
    };
    // SAFETY: valid fd; `sub` is a live repr(C) struct of the size the ioctl encodes.
    if unsafe { libc::ioctl(fd, VIDIOC_SUBSCRIBE_EVENT, &sub) } < 0 {
        return Err(io::Error::last_os_error()).context("VIDIOC_SUBSCRIBE_EVENT failed");
    }
    loop {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLPRI,
            revents: 0,
        };
        // SAFETY: one valid pollfd; 1000 ms timeout.
        let rc = unsafe { libc::poll(&mut pfd, 1, 1000) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e).context("poll failed");
        }
        if pfd.revents & (libc::POLLERR | libc::POLLNVAL | libc::POLLHUP) != 0 {
            anyhow::bail!(
                "device fd failed while watching (revents={:#x})",
                pfd.revents
            );
        }
        if pfd.revents & libc::POLLPRI == 0 {
            continue;
        }
        // SAFETY: V4l2Event is plain integers; all-zero is valid.
        let mut ev: V4l2Event = unsafe { std::mem::zeroed() };
        // SAFETY: valid fd; `ev` is a live repr(C) struct of the encoded size.
        if unsafe { libc::ioctl(fd, VIDIOC_DQEVENT, &mut ev) } < 0 {
            let e = io::Error::last_os_error();
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) {
                continue;
            }
            return Err(e).context("VIDIOC_DQEVENT failed");
        }
        if ev.type_ == V4L2_EVENT_PRI_CLIENT_USAGE {
            on_count(usage_count(&ev));
        }
    }
}

const VIDIOC_S_FMT: libc::c_ulong = iowr(b'V', 5, size_of::<V4l2Format>());
const VIDIOC_S_PARM: libc::c_ulong = iowr(b'V', 22, size_of::<V4l2Streamparm>());

fn yuyv_format(width: u32, height: u32) -> V4l2PixFormat {
    V4l2PixFormat {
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
    }
}

fn fourcc(v: u32) -> String {
    String::from_utf8_lossy(&v.to_le_bytes()).into_owned()
}

/// The driver may silently adjust a format it can't honour (e.g. a
/// v4l2loopback device already fixed at another size by a reader); writing
/// frames of the wrong size would then fail or corrupt the picture.
fn check_format(want: &V4l2PixFormat, got: &V4l2PixFormat) -> anyhow::Result<()> {
    if (got.width, got.height, got.pixelformat, got.sizeimage)
        != (want.width, want.height, want.pixelformat, want.sizeimage)
    {
        anyhow::bail!(
            "device accepted {}x{} {} ({} bytes/frame) instead of the requested \
             {}x{} {} ({} bytes/frame); is another program using it at a \
             different size?",
            got.width,
            got.height,
            fourcc(got.pixelformat),
            got.sizeimage,
            want.width,
            want.height,
            fourcc(want.pixelformat),
            want.sizeimage
        );
    }
    Ok(())
}

/// Writes one frame in a single `write`, retrying when a signal interrupts it.
/// v4l2loopback takes a frame per `write`, so a short write is an error.
fn write_whole_frame<W: Write>(w: &mut W, frame: &[u8]) -> io::Result<()> {
    let n = loop {
        match w.write(frame) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            r => break r?,
        }
    };
    if n != frame.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            format!("short write to v4l2 device: {n} of {} bytes", frame.len()),
        ));
    }
    Ok(())
}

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

        let want = yuyv_format(width, height);
        let mut fmt = V4l2Format {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            fmt: V4l2FormatUnion { pix: want },
        };
        // SAFETY: `fd` is open for the lifetime of `file`; `fmt` is a live,
        // correctly sized `#[repr(C)]` v4l2_format the kernel reads and writes.
        let rc = unsafe { libc::ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut V4l2Format) };
        if rc < 0 {
            return Err(io::Error::last_os_error())
                .with_context(|| format!("VIDIOC_S_FMT failed on {}", path.display()));
        }
        // SAFETY: `pix` is the variant we wrote and the kernel filled for a
        // VIDEO_OUTPUT buffer type.
        let got = unsafe { fmt.fmt.pix };
        check_format(&want, &got).with_context(|| format!("{}", path.display()))?;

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
        write_whole_frame(&mut self.file, yuyv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_videodev2_h() {
        assert_eq!(VIDIOC_S_FMT, 0xC0D0_5605);
        assert_eq!(VIDIOC_S_PARM, 0xC0CC_5616);
        assert_eq!(VIDIOC_SUBSCRIBE_EVENT, 0x4020_565A);
        assert_eq!(VIDIOC_DQEVENT, 0x8088_5659);
    }

    #[test]
    fn usage_count_reads_first_u32() {
        // SAFETY: plain integers.
        let mut ev: V4l2Event = unsafe { std::mem::zeroed() };
        ev.u.0[0] = 1;
        assert_eq!(usage_count(&ev), 1);
    }

    /// Fails with `Interrupted` a few times, then accepts whole writes.
    struct Flaky {
        interrupts: usize,
        written: Vec<u8>,
    }

    impl Write for Flaky {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.interrupts > 0 {
                self.interrupts -= 1;
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn write_retries_on_interrupted() {
        let mut w = Flaky {
            interrupts: 3,
            written: Vec::new(),
        };
        write_whole_frame(&mut w, &[1, 2, 3, 4]).unwrap();
        assert_eq!(w.written, [1, 2, 3, 4]);
    }

    #[test]
    fn write_reports_other_errors() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let e = write_whole_frame(&mut Broken, &[1, 2]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
    }

    fn pix(width: u32, height: u32) -> V4l2PixFormat {
        yuyv_format(width, height)
    }

    #[test]
    fn format_readback_accepts_exact_match() {
        assert!(check_format(&pix(640, 480), &pix(640, 480)).is_ok());
    }

    #[test]
    fn format_readback_rejects_adjusted_format() {
        let want = pix(1280, 720);
        let mut got = pix(1280, 720);
        got.width = 1920;
        let err = check_format(&want, &got).unwrap_err().to_string();
        assert!(err.contains("1920x720"), "{err}");

        let mut got = pix(1280, 720);
        got.pixelformat = u32::from_le_bytes(*b"MJPG");
        let err = check_format(&want, &got).unwrap_err().to_string();
        assert!(err.contains("MJPG"), "{err}");

        let mut got = pix(1280, 720);
        got.sizeimage += 1;
        assert!(check_format(&want, &got).is_err());
    }

    #[test]
    fn yuyv_fourcc() {
        assert_eq!(V4L2_PIX_FMT_YUYV, 0x5659_5559);
    }
}
