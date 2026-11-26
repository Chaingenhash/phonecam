//! Render the placeholder test card for every status message as binary PPM
//! (RGB) files, to look at the design without a v4l2loopback device:
//!
//!     cargo run --example card -- <out-dir> [width height]
use std::fs;
use std::path::PathBuf;

use phonecam::card::{card_yuyv, Banner};

/// BT.601 limited-range YUYV to 8-bit RGB.
fn yuyv_to_rgb(yuyv: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(yuyv.len() / 2 * 3);
    for p in yuyv.as_chunks::<4>().0 {
        let (u, v) = (f64::from(p[1]) - 128.0, f64::from(p[3]) - 128.0);
        for y in [p[0], p[2]] {
            let c = 1.164 * (f64::from(y) - 16.0);
            for x in [c + 1.596 * v, c - 0.392 * u - 0.813 * v, c + 2.017 * u] {
                rgb.push(x.round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    rgb
}

fn slug(b: Banner) -> &'static str {
    match b {
        Banner::NoSignal => "no-signal",
        Banner::Unpaired => "unpaired",
        Banner::Connecting => "connecting",
        Banner::Lost => "lost",
        Banner::Starting => "starting",
        Banner::Rejected => "rejected",
        Banner::PhoneError => "error",
        Banner::CameraBlocked => "blocked",
    }
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().unwrap_or_else(|| ".".into()));
    let w: usize = args.next().map_or(Ok(1280), |s| s.parse())?;
    let h: usize = args.next().map_or(Ok(720), |s| s.parse())?;
    fs::create_dir_all(&dir)?;
    for b in Banner::ALL {
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        ppm.extend(yuyv_to_rgb(&card_yuyv(w, h, b.text())));
        let path = dir.join(format!("placeholder-{}.ppm", slug(b)));
        fs::write(&path, ppm)?;
        println!("{}", path.display());
    }
    Ok(())
}
