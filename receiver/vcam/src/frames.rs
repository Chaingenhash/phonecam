//! Where the stream's pixels come from.
use crate::log;

/// The size to advertise: `%ProgramData%\phonecam\output-size.txt`, written
/// by phonecam.exe; 1280x720 when missing or invalid.
pub fn output_size() -> (u32, u32) {
    std::fs::read_to_string(log::shared_dir().join("output-size.txt"))
        .ok()
        .and_then(|t| frameshare::read_output_size(&t))
        .unwrap_or((1280, 720))
}

/// A test pattern (grey, a white bar sweeping left to right): NV12 into `buf`
/// (`w*h*3/2` bytes, rows of `w` bytes).
pub fn pattern(frame: u64, w: usize, h: usize, buf: &mut [u8]) {
    let (y, uv) = buf.split_at_mut(w * h);
    y.fill(90);
    uv.fill(128);
    let bar = w / 16;
    let x0 = ((frame as usize) * 8) % w.max(1);
    for row in y.chunks_exact_mut(w) {
        for px in row.iter_mut().skip(x0).take(bar) {
            *px = 235;
        }
    }
}
