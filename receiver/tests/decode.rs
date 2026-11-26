mod testutil;

use phonecam::decode::Decoder;
use phonecam::depacketize::AccessUnit;
use testutil::{encode_test_frames, nal_types};

fn au(data: Vec<u8>, i: usize) -> AccessUnit {
    AccessUnit {
        data,
        timestamp: i as u32 * 3000,
        is_idr: i == 0,
        orientation: None,
    }
}

#[test]
fn helper_idr_starts_with_sps_pps() {
    let frames = encode_test_frames(320, 240, 2);
    let t = nal_types(&frames[0]);
    assert_eq!(&t[..3], &[7, 8, 5], "IDR AU must be SPS, PPS, IDR slice");
    assert!(frames[0].starts_with(&[0, 0, 0, 1]));
}

#[test]
fn decodes_encoded_frames() {
    let frames = encode_test_frames(320, 240, 5);
    let mut dec = Decoder::new().unwrap();
    let mut out = vec![0u8; 320 * 240 * 2];
    for (i, f) in frames.into_iter().enumerate() {
        out.fill(0);
        assert!(
            dec.decode_into(&au(f, i), 320, 240, &mut out).unwrap(),
            "frame {i}"
        );
        let centre = (120 * 320 + 160) * 2;
        let y = out[centre] as i32;
        assert!((y - 81).abs() <= 8, "frame {i}: Y={y}");
    }
}

#[test]
fn size_mismatch_returns_false() {
    let frames = encode_test_frames(320, 240, 1);
    let mut dec = Decoder::new().unwrap();
    let mut out = vec![0xAAu8; 640 * 480 * 2];
    let got = dec
        .decode_into(
            &au(frames.into_iter().next().unwrap(), 0),
            640,
            480,
            &mut out,
        )
        .unwrap();
    assert!(!got);
    assert!(out.iter().all(|&b| b == 0xAA), "out must be untouched");
}

#[test]
fn corrupt_au_does_not_panic() {
    let mut dec = Decoder::new().unwrap();
    let mut out = vec![0u8; 320 * 240 * 2];
    let junk = AccessUnit {
        data: vec![0, 0, 0, 1, 0x65, 0xde, 0xad, 0xbe, 0xef, 0x11, 0x22],
        timestamp: 0,
        is_idr: true,
        orientation: None,
    };
    // Either Ok(false) or Err is acceptable; it must not panic or write a frame.
    assert!(!matches!(
        dec.decode_into(&junk, 320, 240, &mut out),
        Ok(true)
    ));
}
