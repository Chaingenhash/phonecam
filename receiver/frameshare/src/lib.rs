//! Shared-memory frame handoff between `phonecam.exe` (writer) and
//! `phonecam_vcam.dll` (reader, inside Windows' Frame Server).
//!
//! Layout of the section (`SECTION_BYTES`): a [`Header`] at offset 0 (page
//! `HEADER_BYTES`), then two NV12 frame slots of `SLOT_BYTES`. The writer
//! fills the slot that is not `latest`, then publishes it; the reader copies
//! `latest` and discards the copy if two newer frames were published while it
//! copied (the slot may have been overwritten). The DLL publishes how many
//! streams are running (`consumers`) with a heartbeat; a stale heartbeat
//! means nobody is watching.
//!
//! Pure Rust over a raw pointer, so the protocol is tested on any OS.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const MAGIC: u32 = u32::from_le_bytes(*b"PCF1");
pub const VERSION: u32 = 2;
pub const HEADER_BYTES: usize = 4096;
pub const MAX_W: u32 = 1920;
pub const MAX_H: u32 = 1080;
pub const SLOT_BYTES: usize = (MAX_W * MAX_H * 3 / 2) as usize;
pub const SECTION_BYTES: usize = HEADER_BYTES + 2 * SLOT_BYTES;
/// A DLL heartbeat older than this means no consumers.
pub const STALE_MS: u64 = 2000;

/// At offset 0 of the section. All fields atomic: two processes share it.
#[repr(C)]
pub struct Header {
    pub magic: AtomicU32,
    pub version: AtomicU32,
    /// Size of the frame in each slot, `width << 32 | height` (writer).
    pub slot_size: [AtomicU64; 2],
    /// Slot (0 or 1) holding the newest complete frame (writer).
    pub latest: AtomicU32,
    /// Frames published so far; 0 = none yet (writer).
    pub frame_seq: AtomicU64,
    /// Streams started and not stopped (DLL).
    pub consumers: AtomicU32,
    /// `GetTickCount64` of the DLL's last sign of life (DLL).
    pub dll_heartbeat_ms: AtomicU64,
    /// Time of the writer's last frame (writer).
    pub writer_heartbeat_ms: AtomicU64,
}

const _: () = assert!(std::mem::size_of::<Header>() <= HEADER_BYTES);

/// What [`Shared::read_frame`] copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub seq: u64,
}

/// A view of a mapped section.
pub struct Shared {
    base: *mut u8,
}

// SAFETY: every shared field is accessed through atomics; slot bytes are
// published with Release/Acquire on `latest`/`frame_seq`.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    /// # Safety
    /// `base` points to at least `SECTION_BYTES` mapped, writable bytes,
    /// aligned to 8, valid for the lifetime of the returned value.
    pub unsafe fn from_raw(base: *mut u8) -> Shared {
        Shared { base }
    }

    fn header(&self) -> &Header {
        // SAFETY: from_raw's contract; Header is all atomics (any bytes valid).
        unsafe { &*(self.base as *const Header) }
    }

    fn slot(&self, i: u32) -> *mut u8 {
        // SAFETY: i is 0 or 1, both slots lie inside the section.
        unsafe { self.base.add(HEADER_BYTES + (i as usize & 1) * SLOT_BYTES) }
    }

    fn valid(&self) -> bool {
        let h = self.header();
        h.magic.load(Ordering::Acquire) == MAGIC && h.version.load(Ordering::Acquire) == VERSION
    }

    /// DLL side, after creating or opening the section: stamps a fresh
    /// section; a section already in use is left alone.
    pub fn init(&self) {
        if self.valid() {
            return;
        }
        let h = self.header();
        h.version.store(VERSION, Ordering::Release);
        h.magic.store(MAGIC, Ordering::Release);
    }

    /// Writer: publish one NV12 frame (`nv12.len() == width*height*3/2`).
    /// A size that does not fit a slot ([`frame_fits`]) is not published:
    /// `false`.
    pub fn write_frame(&self, width: u32, height: u32, nv12: &[u8], now_ms: u64) -> bool {
        if !frame_fits(width, height) {
            return false;
        }
        let h = self.header();
        let next = 1 - (h.latest.load(Ordering::Acquire) & 1);
        let n = nv12.len().min(frame_bytes(width, height));
        // SAFETY: n <= SLOT_BYTES; source and slot do not overlap.
        unsafe { std::ptr::copy_nonoverlapping(nv12.as_ptr(), self.slot(next), n) };
        h.slot_size[next as usize].store(((width as u64) << 32) | height as u64, Ordering::Release);
        h.latest.store(next, Ordering::Release);
        h.frame_seq.fetch_add(1, Ordering::AcqRel);
        h.writer_heartbeat_ms.store(now_ms, Ordering::Release);
        true
    }

    /// Writer: running streams, 0 if the section is not stamped or the DLL's
    /// heartbeat is older than `STALE_MS`.
    pub fn consumers(&self, now_ms: u64) -> u32 {
        if !self.valid() {
            return 0;
        }
        let h = self.header();
        if now_ms.saturating_sub(h.dll_heartbeat_ms.load(Ordering::Acquire)) > STALE_MS {
            return 0;
        }
        h.consumers.load(Ordering::Acquire)
    }

    /// Reader: copy the newest frame into `out` (resized). `None` before the
    /// first frame or if the frame changed under the copy twice in a row.
    pub fn read_frame(&self, out: &mut Vec<u8>) -> Option<FrameInfo> {
        self.read_frame_with(out, || {})
    }

    /// [`Self::read_frame`] with a hook run after each copy (tests use it to
    /// publish frames "during" the copy).
    fn read_frame_with(&self, out: &mut Vec<u8>, during_copy: impl Fn()) -> Option<FrameInfo> {
        let h = self.header();
        for _ in 0..2 {
            let seq = h.frame_seq.load(Ordering::Acquire);
            if seq == 0 {
                return None;
            }
            let slot = h.latest.load(Ordering::Acquire) & 1;
            // The size belongs to the slot: a publish to the other slot
            // cannot pair these pixels with another frame's size.
            let size = h.slot_size[slot as usize].load(Ordering::Acquire);
            let (width, height) = ((size >> 32) as u32, size as u32);
            if !frame_fits(width, height) {
                return None;
            }
            let n = frame_bytes(width, height);
            out.resize(n, 0);
            // SAFETY: n <= SLOT_BYTES; `out` holds n bytes.
            unsafe { std::ptr::copy_nonoverlapping(self.slot(slot), out.as_mut_ptr(), n) };
            during_copy();
            // One newer frame went to the other slot; two may have reused ours.
            if h.frame_seq.load(Ordering::Acquire).wrapping_sub(seq) < 2 {
                return Some(FrameInfo { width, height, seq });
            }
        }
        None
    }

    /// DLL: publish the number of running streams.
    pub fn set_consumers(&self, n: u32, now_ms: u64) {
        let h = self.header();
        h.consumers.store(n, Ordering::Release);
        h.dll_heartbeat_ms.store(now_ms, Ordering::Release);
    }

    /// DLL: still alive.
    pub fn heartbeat(&self, now_ms: u64) {
        self.header()
            .dll_heartbeat_ms
            .store(now_ms, Ordering::Release);
    }
}

/// Whether a `width`x`height` NV12 frame fits a slot: even sides,
/// 2..=MAX_W by 2..=MAX_H.
pub fn frame_fits(width: u32, height: u32) -> bool {
    let ok = |v: u32, max: u32| (2..=max).contains(&v) && v.is_multiple_of(2);
    ok(width, MAX_W) && ok(height, MAX_H)
}

fn frame_bytes(width: u32, height: u32) -> usize {
    (width as usize) * (height as usize) * 3 / 2
}

/// Packed YUYV (4:2:2) to NV12 (4:2:0): Y copied, each chroma sample the
/// average of the two source rows. `width`, `height` even; `dst` holds
/// `width*height*3/2` bytes.
pub fn yuyv_to_nv12(src: &[u8], width: usize, height: usize, dst: &mut [u8]) {
    let (y_plane, uv_plane) = dst.split_at_mut(width * height);
    for (row, line) in src.chunks_exact(width * 2).take(height).enumerate() {
        let y = &mut y_plane[row * width..(row + 1) * width];
        for (o, px) in y.iter_mut().zip(line.iter().step_by(2)) {
            *o = *px;
        }
    }
    for r in 0..height / 2 {
        let a = &src[2 * r * width * 2..(2 * r + 1) * width * 2];
        let b = &src[(2 * r + 1) * width * 2..(2 * r + 2) * width * 2];
        let uv = &mut uv_plane[r * width..(r + 1) * width];
        let avg = |k: usize| (a[k] as u16 + b[k] as u16).div_ceil(2) as u8;
        for (i, pair) in uv.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            *pair = [avg(i * 4 + 1), avg(i * 4 + 3)];
        }
    }
}

/// Nearest-neighbour NV12 resize (`sw`x`sh` to `dw`x`dh`, all even): keeps a
/// picture on screen when the stream size and the frame size disagree.
pub fn scale_nv12_nearest(src: &[u8], sw: usize, sh: usize, dst: &mut [u8], dw: usize, dh: usize) {
    let (sy, suv) = src.split_at(sw * sh);
    let (dy, duv) = dst.split_at_mut(dw * dh);
    for (r, row) in dy.chunks_exact_mut(dw).take(dh).enumerate() {
        let srow = &sy[(r * sh / dh) * sw..][..sw];
        for (c, px) in row.iter_mut().enumerate() {
            *px = srow[c * sw / dw];
        }
    }
    let (scw, dcw) = (sw / 2, dw / 2);
    for (r, row) in duv.chunks_exact_mut(dw).take(dh / 2).enumerate() {
        let srow = &suv[(r * (sh / 2) / (dh / 2)) * sw..][..sw];
        for (c, pair) in row.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let k = (c * scw / dcw) * 2;
            *pair = [srow[k], srow[k + 1]];
        }
    }
}

/// `output-size.txt` contents (`"1280x720"`): even sides, 2..=MAX.
pub fn read_output_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.trim().split_once('x')?;
    let (w, h): (u32, u32) = (w.parse().ok()?, h.parse().ok()?);
    frame_fits(w, h).then_some((w, h))
}

pub fn format_output_size(width: u32, height: u32) -> String {
    format!("{width}x{height}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page-aligned heap "section".
    struct Section {
        buf: Vec<u8>,
        off: usize,
    }

    impl Section {
        fn new() -> Section {
            let buf = vec![0u8; SECTION_BYTES + 4096];
            let off = buf.as_ptr().align_offset(4096);
            Section { buf, off }
        }
        fn shared(&mut self) -> Shared {
            // SAFETY: `SECTION_BYTES` bytes from `off` are inside `buf`, aligned.
            unsafe { Shared::from_raw(self.buf.as_mut_ptr().add(self.off)) }
        }
    }

    fn pattern(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
            .collect()
    }

    #[test]
    fn write_then_read_roundtrip() {
        let mut sec = Section::new();
        let sh = sec.shared();
        sh.init();
        let len = 1280 * 720 * 3 / 2;
        let a = pattern(len, 1);
        sh.write_frame(1280, 720, &a, 5);
        let mut out = Vec::new();
        let info = sh.read_frame(&mut out).unwrap();
        assert_eq!(
            info,
            FrameInfo {
                width: 1280,
                height: 720,
                seq: 1
            }
        );
        assert_eq!(out, a);
        let first_slot = sh.header().latest.load(Ordering::Acquire);
        let b = pattern(len, 7);
        sh.write_frame(1280, 720, &b, 6);
        assert_eq!(sh.read_frame(&mut out).unwrap().seq, 2);
        assert_eq!(out, b);
        assert_ne!(sh.header().latest.load(Ordering::Acquire), first_slot);
    }

    #[test]
    fn read_before_first_frame_is_none() {
        let mut sec = Section::new();
        let sh = sec.shared();
        sh.init();
        assert_eq!(sh.read_frame(&mut Vec::new()), None);
    }

    #[test]
    fn reader_discards_frame_overwritten_during_copy() {
        let mut sec = Section::new();
        let sh = sec.shared();
        sh.init();
        let len = 64 * 32 * 3 / 2;
        sh.write_frame(64, 32, &pattern(len, 1), 1);
        let mut out = Vec::new();
        // Two frames published during every copy: never a consistent one.
        let r = sh.read_frame_with(&mut out, || {
            sh.header().frame_seq.fetch_add(2, Ordering::AcqRel);
        });
        assert_eq!(r, None);
        // One frame during the copy wrote the other slot: the copy is fine.
        let r = sh.read_frame_with(&mut out, || {
            sh.header().frame_seq.fetch_add(1, Ordering::AcqRel);
        });
        assert!(r.is_some());
    }

    #[test]
    fn stale_heartbeat_means_no_consumers() {
        let mut sec = Section::new();
        let sh = sec.shared();
        sh.init();
        sh.set_consumers(2, 10_000);
        assert_eq!(sh.consumers(11_999), 2);
        assert_eq!(sh.consumers(12_001), 0);
        sh.heartbeat(12_000);
        assert_eq!(sh.consumers(12_001), 2);
    }

    #[test]
    fn wrong_magic_means_no_consumers() {
        let mut sec = Section::new();
        let sh = sec.shared();
        sh.init();
        sh.set_consumers(1, 100);
        sh.header().magic.store(0xdead_beef, Ordering::Release);
        assert_eq!(sh.consumers(100), 0);
    }

    #[test]
    fn init_keeps_an_existing_section() {
        let mut sec = Section::new();
        let sh = sec.shared();
        sh.init();
        sh.write_frame(64, 32, &pattern(64 * 32 * 3 / 2, 3), 1);
        sh.init();
        assert_eq!(sh.read_frame(&mut Vec::new()).unwrap().seq, 1);
    }

    #[test]
    fn yuyv_to_nv12_known_values() {
        // 4x2: row 0 Y0 U Y1 V = 16 100 17 200 | 18 100 19 200
        //      row 1             = 20 110 21 210 | 22 110 23 210
        let src = [
            16, 100, 17, 200, 18, 100, 19, 200, //
            20, 110, 21, 210, 22, 110, 23, 210,
        ];
        let mut dst = [0u8; 4 * 2 * 3 / 2];
        yuyv_to_nv12(&src, 4, 2, &mut dst);
        assert_eq!(&dst[..8], &[16, 17, 18, 19, 20, 21, 22, 23]);
        assert_eq!(&dst[8..], &[105, 205, 105, 205]);
    }

    #[test]
    fn output_size_parse() {
        assert_eq!(read_output_size("1920x1080\n"), Some((1920, 1080)));
        assert_eq!(read_output_size("1280x720"), Some((1280, 720)));
        assert_eq!(read_output_size("1921x1080"), None);
        assert_eq!(read_output_size("4096x2160"), None);
        assert_eq!(read_output_size("abc"), None);
        assert_eq!(format_output_size(1280, 720), "1280x720\n");
    }

    #[test]
    fn scale_nv12_nearest_halves_and_doubles() {
        // 4x2 source: Y = 0..8, UV row = (100,200),(110,210).
        let src = [0, 1, 2, 3, 4, 5, 6, 7, 100, 200, 110, 210];
        let mut half = [0u8; 2 * 2 * 3 / 2];
        scale_nv12_nearest(&src, 4, 2, &mut half, 2, 2);
        assert_eq!(half, [0, 2, 4, 6, 100, 200]);
        let mut double = [0u8; 8 * 4 * 3 / 2];
        scale_nv12_nearest(&src, 4, 2, &mut double, 8, 4);
        assert_eq!(&double[..8], &[0, 0, 1, 1, 2, 2, 3, 3]);
        assert_eq!(&double[24..32], &[4, 4, 5, 5, 6, 6, 7, 7]);
        assert_eq!(&double[32..40], &[100, 200, 100, 200, 110, 210, 110, 210]);
    }

    #[test]
    fn frame_fits_limits() {
        assert!(frame_fits(1280, 720));
        assert!(frame_fits(1920, 1080));
        assert!(frame_fits(2, 2));
        assert!(!frame_fits(0, 0));
        assert!(!frame_fits(1281, 720));
        assert!(!frame_fits(2560, 1440));
        assert!(!frame_fits(1920, 1082));
    }

    #[test]
    fn writer_skips_frames_that_do_not_fit() {
        let mut sec = Section::new();
        let sh = sec.shared();
        sh.init();
        assert!(!sh.write_frame(2560, 1440, &[0u8; 64], 1));
        assert!(!sh.write_frame(0, 0, &[], 1));
        assert_eq!(sh.read_frame(&mut Vec::new()), None);
        assert!(sh.write_frame(64, 32, &pattern(64 * 32 * 3 / 2, 1), 1));
    }

    #[test]
    fn reader_rejects_bad_dimensions() {
        let mut sec = Section::new();
        let sh = sec.shared();
        sh.init();
        sh.write_frame(64, 32, &pattern(64 * 32 * 3 / 2, 1), 1);
        let slot = sh.header().latest.load(Ordering::Acquire) as usize;
        for (w, h) in [(0u64, 0u64), (63, 32), (4096, 2160)] {
            sh.header().slot_size[slot].store((w << 32) | h, Ordering::Release);
            assert_eq!(sh.read_frame(&mut Vec::new()), None, "{w}x{h}");
        }
    }

    #[test]
    fn dimensions_belong_to_the_slot_read() {
        let mut sec = Section::new();
        let sh = sec.shared();
        sh.init();
        let a = pattern(64 * 32 * 3 / 2, 1);
        sh.write_frame(64, 32, &a, 1);
        let slot_a = sh.header().latest.load(Ordering::Acquire);
        sh.write_frame(32, 16, &pattern(32 * 16 * 3 / 2, 2), 2);
        // A reader that loaded `latest` just before the second publish.
        sh.header().latest.store(slot_a, Ordering::Release);
        let mut out = Vec::new();
        let info = sh.read_frame(&mut out).unwrap();
        assert_eq!((info.width, info.height), (64, 32));
        assert_eq!(out, a);
    }
}
