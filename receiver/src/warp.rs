//! Warp a decoded I420 frame into a packed YUYV output through a homography.
//!
//! Conventions (shared with [`crate::level`]): a pixel index is used directly
//! as its coordinate, so luma sample `(x, y)` sits at coordinate `(x, y)`.
//! `LevelView::h` maps an output coordinate to a source coordinate. Chroma
//! planes are half resolution with the sample of 2×2 cell `(cx, cy)` centred
//! on the cell, at luma coordinate `(2cx + 0.5, 2cy + 0.5)`. Each output 2×2
//! cell therefore takes one chroma pair, sampled (bilinear on the half-res
//! planes) at the mapped position of the cell centre; this makes the identity
//! view byte-equal to [`crate::yuv::i420_to_yuyv`]. Samples are clamped to the
//! source edge.

use crate::level::LevelView;
use crate::yuv::I420;

/// Warp `src` through `view` into `out` (packed YUYV, `out_w * out_h * 2`
/// bytes). Rows are split over scoped threads.
///
/// Panics unless `out_w` and `out_h` are even, `out.len() == out_w * out_h * 2`
/// and the source dimensions are even.
pub fn warp_to_yuyv(src: &I420, view: &LevelView, out_w: usize, out_h: usize, out: &mut [u8]) {
    assert!(
        out_w.is_multiple_of(2) && out_h.is_multiple_of(2),
        "warp needs even output dims"
    );
    assert!(
        src.width.is_multiple_of(2)
            && src.height.is_multiple_of(2)
            && src.width > 0
            && src.height > 0,
        "warp needs even, non-empty source dims"
    );
    assert_eq!(out.len(), out_w * out_h * 2, "out must be out_w*out_h*2");
    if out_w == 0 || out_h == 0 {
        return;
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    // Whole row pairs per chunk: a chroma pair serves two output rows.
    let pairs = out_h / 2;
    let pairs_per = pairs.div_ceil(threads).max(1);
    let chunk_bytes = pairs_per * 2 * out_w * 2;
    let h = &view.h;
    let n_chunks = out.len().div_ceil(chunk_bytes);
    std::thread::scope(|s| {
        for (i, chunk) in out.chunks_mut(chunk_bytes).enumerate() {
            let first_row = i * pairs_per * 2;
            if i + 1 == n_chunks {
                warp_rows(src, h, out_w, first_row, chunk);
            } else {
                s.spawn(move || warp_rows(src, h, out_w, first_row, chunk));
            }
        }
    });
}

#[inline]
fn map(h: &[[f32; 3]; 3], x: f32, y: f32) -> (f32, f32) {
    let w = h[2][0] * x + h[2][1] * y + h[2][2];
    let inv = 1.0 / w;
    (
        (h[0][0] * x + h[0][1] * y + h[0][2]) * inv,
        (h[1][0] * x + h[1][1] * y + h[1][2]) * inv,
    )
}

/// Bilinear sample of one plane at `(fx, fy)`, clamped to the plane.
#[inline]
fn bilinear(p: &[u8], stride: usize, w: usize, hgt: usize, fx: f32, fy: f32) -> u8 {
    // f32::max/min return the other operand for NaN, so NaN clamps to 0.
    let fx = fx.max(0.0).min((w - 1) as f32);
    let fy = fy.max(0.0).min((hgt - 1) as f32);
    let x0 = fx as usize;
    let y0 = fy as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(hgt - 1);
    let ax = fx - x0 as f32;
    let ay = fy - y0 as f32;
    let r0 = y0 * stride;
    let r1 = y1 * stride;
    let top = p[r0 + x0] as f32 * (1.0 - ax) + p[r0 + x1] as f32 * ax;
    let bot = p[r1 + x0] as f32 * (1.0 - ax) + p[r1 + x1] as f32 * ax;
    (top * (1.0 - ay) + bot * ay + 0.5) as u8
}

/// Fill `chunk` (whole row pairs starting at output row `first_row`).
fn warp_rows(src: &I420, h: &[[f32; 3]; 3], out_w: usize, first_row: usize, chunk: &mut [u8]) {
    let (sw, sh) = (src.width, src.height);
    let (cw, ch) = (sw / 2, sh / 2);
    let row_bytes = out_w * 2;
    for (pair, rows) in chunk.chunks_exact_mut(row_bytes * 2).enumerate() {
        let y0 = first_row + pair * 2;
        let (top, bot) = rows.split_at_mut(row_bytes);
        for x in (0..out_w).step_by(2) {
            let (cx, cy) = map(h, x as f32 + 0.5, y0 as f32 + 0.5);
            let (fu, fv) = ((cx - 0.5) * 0.5, (cy - 0.5) * 0.5);
            let u = bilinear(src.u, src.uv_stride, cw, ch, fu, fv);
            let v = bilinear(src.v, src.uv_stride, cw, ch, fu, fv);
            for (dy, row) in [(0, &mut *top), (1, &mut *bot)] {
                let o = &mut row[x * 2..x * 2 + 4];
                let yy = (y0 + dy) as f32;
                let (ax, ay) = map(h, x as f32, yy);
                let (bx, by) = map(h, x as f32 + 1.0, yy);
                o[0] = bilinear(src.y, src.y_stride, sw, sh, ax, ay);
                o[1] = u;
                o[2] = bilinear(src.y, src.y_stride, sw, sh, bx, by);
                o[3] = v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::{centre_crop_view, CameraModel, Leveler, Quat};
    use crate::yuv::i420_to_yuyv;

    struct Frame {
        w: usize,
        h: usize,
        y: Vec<u8>,
        u: Vec<u8>,
        v: Vec<u8>,
    }

    impl Frame {
        fn new(w: usize, h: usize, f: impl Fn(usize, usize) -> (u8, u8, u8)) -> Frame {
            let mut fr = Frame {
                w,
                h,
                y: vec![0; w * h],
                u: vec![0; w * h / 4],
                v: vec![0; w * h / 4],
            };
            for y in 0..h {
                for x in 0..w {
                    let (yy, u, v) = f(x, y);
                    fr.y[y * w + x] = yy;
                    fr.u[(y / 2) * (w / 2) + x / 2] = u;
                    fr.v[(y / 2) * (w / 2) + x / 2] = v;
                }
            }
            fr
        }
        fn i420(&self) -> I420<'_> {
            I420 {
                width: self.w,
                height: self.h,
                y: &self.y,
                u: &self.u,
                v: &self.v,
                y_stride: self.w,
                uv_stride: self.w / 2,
            }
        }
    }

    fn ident() -> LevelView {
        LevelView {
            h: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            roll_deg: 0.0,
            zoom: 1.0,
        }
    }

    #[test]
    fn identity_view_equals_i420_to_yuyv() {
        let f = Frame::new(64, 48, |x, y| {
            (
                (x * 7 + y * 3) as u8,
                (x * 5 + y * 11) as u8,
                (x * 13 + y) as u8,
            )
        });
        let mut want = vec![0u8; 64 * 48 * 2];
        i420_to_yuyv(&f.i420(), &mut want);
        let mut got = vec![0u8; 64 * 48 * 2];
        warp_to_yuyv(&f.i420(), &ident(), 64, 48, &mut got);
        assert_eq!(got, want);
    }

    #[test]
    fn centre_crop_view_crops() {
        // 1440x1080 -> 1280x720: the crop drops 135 rows top and bottom.
        let f = Frame::new(1440, 1080, |_, y| {
            if y < 135 {
                (100, 90, 200)
            } else {
                (100, 128, 128)
            }
        });
        let v = centre_crop_view(1440, 1080, 1280, 720);
        let mut out = vec![0u8; 1280 * 720 * 2];
        warp_to_yuyv(&f.i420(), &v, 1280, 720, &mut out);
        assert!(out
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[1] == 128 && p[3] == 128));
    }

    #[test]
    fn rotation_180_flips() {
        let (w, h) = (64usize, 48usize);
        let f = Frame::new(w, h, |x, y| ((x * 3 + y * 2) as u8, 128, 128));
        let view = LevelView {
            h: [
                [-1.0, 0.0, (w - 1) as f32],
                [0.0, -1.0, (h - 1) as f32],
                [0.0, 0.0, 1.0],
            ],
            roll_deg: 180.0,
            zoom: 1.0,
        };
        let mut out = vec![0u8; w * h * 2];
        warp_to_yuyv(&f.i420(), &view, w, h, &mut out);
        let want = f.y[(h - 1) * w + (w - 1)] as i32;
        assert!((out[0] as i32 - want).abs() <= 1, "{} vs {want}", out[0]);
        // Last pixel maps to source (0,0).
        let last = out[w * h * 2 - 2] as i32;
        assert!((last - f.y[0] as i32).abs() <= 1);
    }

    #[test]
    fn never_reads_outside() {
        let f = Frame::new(1440, 1080, |x, y| ((x ^ y) as u8, x as u8, y as u8));
        let cam = CameraModel {
            width: 1440,
            height: 1080,
            hfov_deg: 66.0,
            sensor_orientation: 90,
        };
        let mut lv = Leveler::new(cam, 1280, 720, 0.25);
        let mut out = vec![0u8; 1280 * 720 * 2];
        for i in 0..40 {
            let a = i as f32 * 0.17;
            let b = i as f32 * 0.31;
            let q = Quat {
                w: (a / 2.0).cos() * (b / 2.0).cos(),
                x: (a / 2.0).sin(),
                y: (b / 2.0).sin(),
                z: (a / 2.0).cos() * (b / 2.0).sin(),
            };
            let q = Quat::from_i16([
                (q.w * 32767.0) as i16,
                (q.x * 32767.0) as i16,
                (q.y * 32767.0) as i16,
                (q.z * 32767.0) as i16,
            ]);
            let view = lv.update(q, 0.033);
            warp_to_yuyv(&f.i420(), &view, 1280, 720, &mut out);
        }
        // Degenerate and extreme homographies must clamp, not panic.
        for h in [
            [[1e6, 0.0, -1e6], [0.0, 1e6, 1e6], [0.0, 0.0, 1.0]],
            [[0.0; 3], [0.0; 3], [0.0; 3]],
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1e-3, 1e-3, 0.0]],
        ] {
            let view = LevelView {
                h,
                roll_deg: 0.0,
                zoom: 1.0,
            };
            warp_to_yuyv(&f.i420(), &view, 1280, 720, &mut out);
        }
    }
}
