//! Shared test helpers.
#![allow(dead_code)]

use openh264::encoder::{Encoder, EncoderConfig};
use openh264::formats::YUVBuffer;

/// Encode `n` flat-colour frames (Y=81, U=90, V=240) of `w`x`h` with OpenH264.
/// The first frame is an IDR. Each returned element is one Annex-B access unit.
pub fn encode_test_frames(w: u32, h: u32, n: usize) -> Vec<Vec<u8>> {
    let (w, h) = (w as usize, h as usize);
    let config = EncoderConfig::new().skip_frames(false);
    let mut enc = Encoder::with_api_config(openh264::OpenH264API::from_source(), config)
        .expect("encoder init");
    let mut yuv = vec![81u8; w * h];
    yuv.extend(std::iter::repeat_n(90u8, w * h / 4));
    yuv.extend(std::iter::repeat_n(240u8, w * h / 4));
    let src = YUVBuffer::from_vec(yuv, w, h);
    (0..n)
        .map(|_| {
            let au = enc.encode(&src).expect("encode").to_vec();
            assert!(!au.is_empty(), "encoder produced an empty access unit");
            au
        })
        .collect()
}

/// NAL unit types found in an Annex-B buffer, in order.
pub fn nal_types(annexb: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < annexb.len() {
        if annexb[i..i + 3] == [0, 0, 1] {
            out.push(annexb[i + 3] & 0x1f);
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}
