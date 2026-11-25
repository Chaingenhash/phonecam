//! I420 -> YUYV conversion and a deterministic "no signal" placeholder frame.

/// Borrowed planar I420 frame. Strides may exceed the plane widths.
pub struct I420<'a> {
    pub width: usize,
    pub height: usize,
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    pub y_stride: usize,
    pub uv_stride: usize,
}

/// Convert I420 to packed YUYV (Y0 U Y1 V per pixel pair).
///
/// Requires even width and height (always true for real capture sizes) and
/// `dst.len() == width * height * 2`; panics otherwise.
pub fn i420_to_yuyv(src: &I420, dst: &mut [u8]) {
    let (w, h) = (src.width, src.height);
    debug_assert!(
        w % 2 == 0 && h % 2 == 0,
        "i420_to_yuyv needs even dimensions"
    );
    assert_eq!(dst.len(), w * h * 2, "dst must be width*height*2 bytes");
    for (row, out) in dst.chunks_exact_mut(w * 2).enumerate() {
        let yrow = &src.y[row * src.y_stride..][..w];
        let crow = (row / 2) * src.uv_stride;
        let urow = &src.u[crow..][..w / 2];
        let vrow = &src.v[crow..][..w / 2];
        for (((o, yy), &u), &v) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(yrow.as_chunks::<2>().0)
            .zip(urow)
            .zip(vrow)
        {
            o[0] = yy[0];
            o[1] = u;
            o[2] = yy[1];
            o[3] = v;
        }
    }
}

/// Deterministic "no signal" frame: dark grey with a lighter centred bar.
pub fn placeholder_yuyv(width: usize, height: usize) -> Vec<u8> {
    const BG_Y: u8 = 40;
    const BAR_Y: u8 = 180;
    let mut out = vec![0u8; width * height * 2];
    let (x0, x1) = (width / 4, width - width / 4);
    let (y0, y1) = (height * 7 / 16, height - height * 7 / 16);
    for (row, line) in out.chunks_exact_mut(width * 2).enumerate() {
        for (x, px) in line.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let bar = (y0..y1).contains(&row) && (x0..x1).contains(&x);
            px[0] = if bar { BAR_Y } else { BG_Y };
            px[1] = 128;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_2x2() {
        let src = I420 {
            width: 2,
            height: 2,
            y: &[10, 20, 30, 40],
            u: &[100],
            v: &[200],
            y_stride: 2,
            uv_stride: 1,
        };
        let mut dst = [0u8; 8];
        i420_to_yuyv(&src, &mut dst);
        assert_eq!(dst, [10, 100, 20, 200, 30, 100, 40, 200]);
    }

    #[test]
    fn honours_stride() {
        let y = [10, 20, 99, 99, 30, 40, 99, 99];
        let u = [100, 77, 77];
        let v = [200, 66, 66];
        let src = I420 {
            width: 2,
            height: 2,
            y: &y,
            u: &u,
            v: &v,
            y_stride: 4,
            uv_stride: 3,
        };
        let mut dst = [0u8; 8];
        i420_to_yuyv(&src, &mut dst);
        assert_eq!(dst, [10, 100, 20, 200, 30, 100, 40, 200]);
    }

    #[test]
    fn chroma_row_is_half_of_luma_row() {
        let y = [1, 2, 3, 4, 5, 6, 7, 8];
        let src = I420 {
            width: 2,
            height: 4,
            y: &y,
            u: &[11, 12],
            v: &[21, 22],
            y_stride: 2,
            uv_stride: 1,
        };
        let mut dst = [0u8; 16];
        i420_to_yuyv(&src, &mut dst);
        assert_eq!(
            dst,
            [1, 11, 2, 21, 3, 11, 4, 21, 5, 12, 6, 22, 7, 12, 8, 22]
        );
    }

    #[test]
    fn placeholder_size_and_not_black() {
        let p = placeholder_yuyv(64, 48);
        assert_eq!(p.len(), 64 * 48 * 2);
        assert!(p.iter().step_by(2).any(|&y| y > 16));
        assert_eq!(p, placeholder_yuyv(64, 48));
    }
}
