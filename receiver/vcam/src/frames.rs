//! Where the stream's pixels come from.
use crate::{log, shm};

/// The size to advertise: `%ProgramData%\phonecam\output-size.txt`, written
/// by phonecam.exe; 1280x720 when missing or invalid.
pub fn output_size() -> (u32, u32) {
    std::fs::read_to_string(log::shared_dir().join("output-size.txt"))
        .ok()
        .and_then(|t| frameshare::read_output_size(&t))
        .unwrap_or((1280, 720))
}

/// Fills `buf` (NV12, `w`x`h`) with the next frame: the newest one from
/// phonecam.exe when it has this size; otherwise `buf` keeps the last frame
/// delivered, or black before any.
pub struct Feed {
    have_frame: bool,
    scratch: Vec<u8>,
    last_seq: u64,
    logged_mismatch: bool,
}

impl Feed {
    pub fn new() -> Feed {
        Feed {
            have_frame: false,
            scratch: Vec::new(),
            last_seq: 0,
            logged_mismatch: false,
        }
    }

    pub fn next(&mut self, w: usize, h: usize, buf: &mut [u8]) {
        let Some(sh) = shm::shared() else {
            return self.fallback(buf, w, h);
        };
        sh.heartbeat(shm::now_ms());
        match sh.read_frame(&mut self.scratch) {
            Some(info) if info.width as usize == w && info.height as usize == h => {
                if info.seq != self.last_seq {
                    buf.copy_from_slice(&self.scratch[..buf.len()]);
                    self.last_seq = info.seq;
                    self.have_frame = true;
                }
            }
            Some(info) => {
                if !self.logged_mismatch {
                    log::line(&format!(
                        "frame {}x{} does not match stream {w}x{h}: scaling",
                        info.width, info.height
                    ));
                    self.logged_mismatch = true;
                }
                let (fw, fh) = (info.width as usize, info.height as usize);
                if info.seq != self.last_seq && self.scratch.len() >= fw * fh * 3 / 2 {
                    frameshare::scale_nv12_nearest(&self.scratch, fw, fh, buf, w, h);
                    self.last_seq = info.seq;
                    self.have_frame = true;
                }
            }
            None => self.fallback(buf, w, h),
        }
    }

    fn fallback(&mut self, buf: &mut [u8], w: usize, h: usize) {
        if !self.have_frame {
            let (y, uv) = buf.split_at_mut(w * h);
            y.fill(16);
            uv.fill(128);
        }
    }
}

/// Tell phonecam.exe how many streams are running.
pub fn set_consumers(n: u32) {
    if let Some(sh) = shm::shared() {
        sh.set_consumers(n, shm::now_ms());
    }
}
