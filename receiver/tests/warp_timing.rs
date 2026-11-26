//! Warp budget: a 1280x720 output from a 1440x1080 source in <= 8 ms.
//! Run with `cargo test --release --test warp_timing -- --ignored --nocapture`.

use phonecam::level::LevelView;
use phonecam::warp::warp_to_yuyv;
use phonecam::yuv::I420;
use std::time::Instant;

#[test]
#[ignore]
fn warp_1280x720_under_8ms() {
    let (sw, sh, ow, oh) = (1440usize, 1080usize, 1280usize, 720usize);
    let y: Vec<u8> = (0..sw * sh).map(|i| (i * 31 % 251) as u8).collect();
    let u = vec![120u8; sw * sh / 4];
    let v = vec![130u8; sw * sh / 4];
    let src = I420 {
        width: sw,
        height: sh,
        y: &y,
        u: &u,
        v: &v,
        y_stride: sw,
        uv_stride: sw / 2,
    };
    // Output pixel -> source pixel: scale 1.3 and roll 30 degrees about the centres.
    let (s, c, sn) = (1.3f32, 30f32.to_radians().cos(), 30f32.to_radians().sin());
    let (ocx, ocy, scx, scy) = (
        ow as f32 / 2.0,
        oh as f32 / 2.0,
        sw as f32 / 2.0,
        sh as f32 / 2.0,
    );
    let view = LevelView {
        h: [
            [s * c, -s * sn, scx - s * (c * ocx - sn * ocy)],
            [s * sn, s * c, scy - s * (sn * ocx + c * ocy)],
            [0.0, 0.0, 1.0],
        ],
        roll_deg: 30.0,
        zoom: 1.3,
    };
    let mut out = vec![0u8; ow * oh * 2];
    warp_to_yuyv(&src, &view, ow, oh, &mut out); // warm up
    let mut t: Vec<f64> = (0..30)
        .map(|_| {
            let t0 = Instant::now();
            warp_to_yuyv(&src, &view, ow, oh, &mut out);
            t0.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = t[t.len() / 2];
    println!(
        "warp median {median:.2} ms (min {:.2}, max {:.2})",
        t[0], t[29]
    );
    assert!(median < 8.0, "median {median:.2} ms");
}
