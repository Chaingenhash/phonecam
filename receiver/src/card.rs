//! The "no signal" placeholder: a procedurally drawn colour-bar test card
//! with a black band across the middle carrying a status line.
//!
//! Everything is generated here (no image is embedded): 75% colour bars in
//! SMPTE order over the top two thirds, an 11-step grey ramp, a thin row of
//! the bars reversed, and the status text in a small built-in bitmap font.
//! Colours are BT.601 limited range. Rendering is deterministic.

/// Windows wording of the banners that point at a command (no terminal there).
pub const WIN_UNPAIRED: &str = "Not paired - tray icon menu: Pair phone";
pub const WIN_REJECTED: &str = "Phone rejected this PC - tray icon menu: Pair phone";
pub const WIN_PHONE_ERROR: &str = "Phone camera error - tray icon menu: Status";

/// What the placeholder says. The daemon core picks one from its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Banner {
    /// Nothing to report (idle, nobody watching, or the stream stalled).
    NoSignal,
    Unpaired,
    /// Searching for / connecting to the phone, not streamed yet this time.
    Connecting,
    /// The session dropped while a consumer was watching the stream.
    Lost,
    /// Connected, a consumer is watching, `start` sent, no `started` yet.
    Starting,
    Rejected,
    PhoneError,
    /// Android refused the camera: the app must be opened on the phone once.
    CameraBlocked,
}

impl Banner {
    pub const ALL: [Banner; 8] = [
        Banner::NoSignal,
        Banner::Unpaired,
        Banner::Connecting,
        Banner::Lost,
        Banner::Starting,
        Banner::Rejected,
        Banner::PhoneError,
        Banner::CameraBlocked,
    ];

    /// ASCII only: the font has no other glyphs.
    pub fn text(self) -> &'static str {
        match self {
            Banner::NoSignal => "NO SIGNAL",
            Banner::Unpaired if cfg!(windows) => WIN_UNPAIRED,
            Banner::Rejected if cfg!(windows) => WIN_REJECTED,
            Banner::PhoneError if cfg!(windows) => WIN_PHONE_ERROR,
            Banner::Unpaired => "Phone camera not paired - run: phonecam pair",
            Banner::Connecting => "Connecting to phone...",
            Banner::Lost => "Phone connection lost - reconnecting...",
            Banner::Starting => "Starting phone camera...",
            Banner::Rejected => "Phone rejected this PC - run: phonecam pair",
            Banner::PhoneError => "Phone camera error - see phonecam status",
            Banner::CameraBlocked => "Phone camera blocked - open phonecam on the phone once",
        }
    }

    /// Position in [`Banner::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }
}

/// The test card with `text` in its band, as packed YUYV.
pub fn card_yuyv(width: usize, height: usize, text: &str) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 2];
    render_card(width, height, text, &mut out);
    out
}

/// Draw the test card into `out` (`width * height * 2` bytes of YUYV).
/// `width` should be even (YUYV); `text` characters without a glyph are
/// drawn as `?`.
pub fn render_card(width: usize, height: usize, text: &str, out: &mut [u8]) {
    assert_eq!(
        out.len(),
        width * height * 2,
        "out must be width*height*2 bytes"
    );
    if width < 2 || height == 0 {
        out.fill(128);
        return;
    }
    let row_bytes = width * 2;
    let bars_end = height * 2 / 3;
    let ramp_end = height * 11 / 12;

    let mut bars = vec![0u8; row_bytes];
    fill_segments(&mut bars, BARS.iter().map(|&(r, g, b)| rgb_to_yuv(r, g, b)));
    let mut ramp = vec![0u8; row_bytes];
    fill_segments(
        &mut ramp,
        (0..RAMP_STEPS).map(|i| {
            let v = (RAMP_TOP * (RAMP_STEPS - 1 - i) / (RAMP_STEPS - 1)) as u8;
            rgb_to_yuv(v, v, v)
        }),
    );
    let mut reversed = vec![0u8; row_bytes];
    fill_segments(
        &mut reversed,
        BARS.iter().rev().map(|&(r, g, b)| rgb_to_yuv(r, g, b)),
    );
    for (row, line) in out.chunks_exact_mut(row_bytes).enumerate() {
        line.copy_from_slice(match row {
            r if r < bars_end => &bars,
            r if r < ramp_end => &ramp,
            _ => &reversed,
        });
    }

    // The black band.
    let band = (((height * 12 + 50) / 100) & !1).max(2).min(height);
    let band_top = (height - band) / 2;
    let band_rows = band_top..band_top + band;
    let black = rgb_to_yuv(0, 0, 0);
    for line in out[band_rows.start * row_bytes..band_rows.end * row_bytes]
        .as_chunks_mut::<4>()
        .0
    {
        line.copy_from_slice(&[black.0, black.1, black.0, black.2]);
    }

    // The text: cap height ~55% of the band, smaller if it does not fit.
    let chars: Vec<&[u8; GLYPH_H]> = text
        .chars()
        .map(|c| glyph(c).unwrap_or_else(|| glyph('?').expect("'?' glyph")))
        .collect();
    if chars.is_empty() {
        return;
    }
    let n = chars.len();
    let bold = |s: usize| s / 4;
    let text_w = |s: usize| n * CELL_W * s - s + bold(s);
    let max_w = width * 94 / 100;
    let mut scale = ((band * 55 + 50 * CAP_H) / (100 * CAP_H)).max(1);
    while scale > 1 && text_w(scale) > max_w {
        scale -= 1;
    }
    let (s, b) = (scale as i64, bold(scale) as i64);
    let left = (width as i64 - text_w(scale) as i64) / 2;
    let top = band_top as i64 + (band as i64 - CAP_H as i64 * s) / 2;
    let (rows_lo, rows_hi) = (band_rows.start as i64, band_rows.end as i64);
    for (i, g) in chars.iter().enumerate() {
        let gx = left + (i * CELL_W) as i64 * s;
        for (gy, &bits) in g.iter().enumerate() {
            for col in 0..GLYPH_W {
                if bits & (1 << (GLYPH_W - 1 - col)) == 0 {
                    continue;
                }
                let x0 = gx + col as i64 * s;
                let y0 = top + gy as i64 * s;
                for py in y0.max(rows_lo)..(y0 + s).min(rows_hi) {
                    for px in x0.max(0)..(x0 + s + b).min(width as i64) {
                        out[(py as usize * width + px as usize) * 2] = TEXT_Y;
                    }
                }
            }
        }
    }
}

/// BT.601 limited range: Y 16..=235, U/V 16..=240.
fn rgb_to_yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r, g, b) = (f64::from(r), f64::from(g), f64::from(b));
    let y = 16.0 + (65.481 * r + 128.553 * g + 24.966 * b) / 255.0;
    let u = 128.0 + (-37.797 * r - 74.203 * g + 112.0 * b) / 255.0;
    let v = 128.0 + (112.0 * r - 93.786 * g - 18.214 * b) / 255.0;
    (y.round() as u8, u.round() as u8, v.round() as u8)
}

/// Fill one YUYV row with equal-width segments of the given colours; every
/// edge falls on an even x so a pixel pair never straddles two colours.
fn fill_segments(row: &mut [u8], colours: impl ExactSizeIterator<Item = (u8, u8, u8)>) {
    row.fill(128);
    let pairs = row.len() / 4;
    let n = colours.len();
    let mut start = 0;
    for (i, (y, u, v)) in colours.enumerate() {
        let end = pairs * (i + 1) / n;
        for p in &mut row[start * 4..end * 4].as_chunks_mut::<4>().0.iter_mut() {
            *p = [y, u, y, v];
        }
        start = end;
    }
}

/// Text luma (white); chroma stays neutral.
const TEXT_Y: u8 = 235;
/// 75% bars, SMPTE order: grey, yellow, cyan, green, magenta, red, blue.
const BARS: [(u8, u8, u8); 7] = [
    (191, 191, 191),
    (191, 191, 0),
    (0, 191, 191),
    (0, 191, 0),
    (191, 0, 191),
    (191, 0, 0),
    (0, 0, 191),
];
/// Grey ramp: light grey (75%) down to black.
const RAMP_STEPS: usize = 11;
const RAMP_TOP: usize = 191;

// ------------------------------------------------------------------- font
//
// A 5x7 bitmap font drawn for this file (rows top to bottom, bit 4 is the
// leftmost column), with two extra rows for descenders. Cell: 6 columns.

const GLYPH_W: usize = 5;
const GLYPH_H: usize = 9;
/// Rows 0..7 are the capital height; 7 and 8 are descenders.
const CAP_H: usize = 7;
const CELL_W: usize = GLYPH_W + 1;

#[rustfmt::skip]
const FONT: &[(char, [u8; GLYPH_H])] = &[
    (' ', [0, 0, 0, 0, 0, 0, 0, 0, 0]),
    ('!', [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100, 0, 0]),
    ('\'', [0b00100, 0b00100, 0b01000, 0, 0, 0, 0, 0, 0]),
    ('(', [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010, 0, 0]),
    (')', [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000, 0, 0]),
    ('+', [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0, 0, 0]),
    (',', [0, 0, 0, 0, 0, 0b01100, 0b00100, 0b01000, 0]),
    ('-', [0, 0, 0, 0b11111, 0, 0, 0, 0, 0]),
    ('.', [0, 0, 0, 0, 0, 0b01100, 0b01100, 0, 0]),
    ('/', [0b00001, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b10000, 0, 0]),
    ('0', [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110, 0, 0]),
    ('1', [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110, 0, 0]),
    ('2', [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111, 0, 0]),
    ('3', [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110, 0, 0]),
    ('4', [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010, 0, 0]),
    ('5', [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110, 0, 0]),
    ('6', [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110, 0, 0]),
    ('7', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0, 0]),
    ('8', [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110, 0, 0]),
    ('9', [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100, 0, 0]),
    (':', [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0, 0, 0]),
    ('=', [0, 0, 0b11111, 0, 0b11111, 0, 0, 0, 0]),
    ('?', [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100, 0, 0]),
    ('A', [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001, 0, 0]),
    ('B', [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110, 0, 0]),
    ('C', [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110, 0, 0]),
    ('D', [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110, 0, 0]),
    ('E', [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111, 0, 0]),
    ('F', [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000, 0, 0]),
    ('G', [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111, 0, 0]),
    ('H', [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001, 0, 0]),
    ('I', [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110, 0, 0]),
    ('J', [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100, 0, 0]),
    ('K', [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001, 0, 0]),
    ('L', [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111, 0, 0]),
    ('M', [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001, 0, 0]),
    ('N', [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001, 0, 0]),
    ('O', [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110, 0, 0]),
    ('P', [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000, 0, 0]),
    ('Q', [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101, 0, 0]),
    ('R', [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001, 0, 0]),
    ('S', [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110, 0, 0]),
    ('T', [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0]),
    ('U', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110, 0, 0]),
    ('V', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100, 0, 0]),
    ('W', [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010, 0, 0]),
    ('X', [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001, 0, 0]),
    ('Y', [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0]),
    ('Z', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111, 0, 0]),
    ('_', [0, 0, 0, 0, 0, 0, 0b11111, 0, 0]),
    ('a', [0, 0, 0b01110, 0b00001, 0b01111, 0b10001, 0b01111, 0, 0]),
    ('b', [0b10000, 0b10000, 0b10110, 0b11001, 0b10001, 0b10001, 0b11110, 0, 0]),
    ('c', [0, 0, 0b01110, 0b10000, 0b10000, 0b10001, 0b01110, 0, 0]),
    ('d', [0b00001, 0b00001, 0b01101, 0b10011, 0b10001, 0b10001, 0b01111, 0, 0]),
    ('e', [0, 0, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110, 0, 0]),
    ('f', [0b00110, 0b01001, 0b01000, 0b11100, 0b01000, 0b01000, 0b01000, 0, 0]),
    ('g', [0, 0, 0b01111, 0b10001, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110]),
    ('h', [0b10000, 0b10000, 0b10110, 0b11001, 0b10001, 0b10001, 0b10001, 0, 0]),
    ('i', [0b00100, 0, 0b01100, 0b00100, 0b00100, 0b00100, 0b01110, 0, 0]),
    ('j', [0b00010, 0, 0b00110, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100]),
    ('k', [0b10000, 0b10000, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0, 0]),
    ('l', [0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110, 0, 0]),
    ('m', [0, 0, 0b11010, 0b10101, 0b10101, 0b10101, 0b10101, 0, 0]),
    ('n', [0, 0, 0b10110, 0b11001, 0b10001, 0b10001, 0b10001, 0, 0]),
    ('o', [0, 0, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110, 0, 0]),
    ('p', [0, 0, 0b11110, 0b10001, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000]),
    ('q', [0, 0, 0b01111, 0b10001, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001]),
    ('r', [0, 0, 0b10110, 0b11001, 0b10000, 0b10000, 0b10000, 0, 0]),
    ('s', [0, 0, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110, 0, 0]),
    ('t', [0b01000, 0b01000, 0b11100, 0b01000, 0b01000, 0b01001, 0b00110, 0, 0]),
    ('u', [0, 0, 0b10001, 0b10001, 0b10001, 0b10011, 0b01101, 0, 0]),
    ('v', [0, 0, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100, 0, 0]),
    ('w', [0, 0, 0b10001, 0b10001, 0b10101, 0b10101, 0b01010, 0, 0]),
    ('x', [0, 0, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0, 0]),
    ('y', [0, 0, 0b10001, 0b10001, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110]),
    ('z', [0, 0, 0b11111, 0b00010, 0b00100, 0b01000, 0b11111, 0, 0]),
];

fn glyph(c: char) -> Option<&'static [u8; GLYPH_H]> {
    FONT.iter().find(|(k, _)| *k == c).map(|(_, g)| g)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 1280;
    const H: usize = 720;

    fn y(f: &[u8], w: usize, x: usize, row: usize) -> u8 {
        f[(row * w + x) * 2]
    }

    /// (Y, U, V) of the pixel pair holding x.
    fn yuv(f: &[u8], w: usize, x: usize, row: usize) -> (u8, u8, u8) {
        let i = (row * w + (x & !1)) * 2;
        (f[i + (x & 1) * 2], f[i + 1], f[i + 3])
    }

    /// (first row, last row, first col, last col) of the text pixels.
    fn text_box(f: &[u8], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
        let mut b: Option<(usize, usize, usize, usize)> = None;
        for row in 0..h {
            for x in 0..w {
                if y(f, w, x, row) == TEXT_Y {
                    let n = (row, row, x, x);
                    b = Some(b.map_or(n, |o| (o.0.min(row), o.1.max(row), o.2.min(x), o.3.max(x))));
                }
            }
        }
        b
    }

    #[test]
    fn texts_are_ascii_and_distinct() {
        let texts: Vec<&str> = Banner::ALL.iter().map(|b| b.text()).collect();
        assert_eq!(texts[0], "NO SIGNAL");
        assert_eq!(Banner::Connecting.text(), "Connecting to phone...");
        #[cfg(not(windows))]
        assert_eq!(
            Banner::Unpaired.text(),
            "Phone camera not paired - run: phonecam pair"
        );
        assert_eq!(
            Banner::Lost.text(),
            "Phone connection lost - reconnecting..."
        );
        assert_eq!(Banner::Starting.text(), "Starting phone camera...");
        #[cfg(not(windows))]
        {
            assert_eq!(
                Banner::Rejected.text(),
                "Phone rejected this PC - run: phonecam pair"
            );
            assert_eq!(
                Banner::PhoneError.text(),
                "Phone camera error - see phonecam status"
            );
        }
        #[cfg(windows)]
        assert_eq!(
            [Banner::Unpaired, Banner::Rejected, Banner::PhoneError].map(Banner::text),
            [WIN_UNPAIRED, WIN_REJECTED, WIN_PHONE_ERROR]
        );
        for (i, b) in Banner::ALL.iter().enumerate() {
            assert_eq!(b.index(), i);
            assert!(b.text().is_ascii());
            for c in b.text().chars() {
                assert!(glyph(c).is_some(), "no glyph for {c:?}");
            }
        }
        let mut uniq = texts.clone();
        uniq.dedup();
        assert_eq!(uniq.len(), texts.len());
    }

    #[test]
    fn deterministic_and_sized() {
        let a = card_yuyv(W, H, "Connecting to phone...");
        assert_eq!(a.len(), W * H * 2);
        assert_eq!(a, card_yuyv(W, H, "Connecting to phone..."));
        let mut b = vec![0xAB; W * H * 2];
        render_card(W, H, "Connecting to phone...", &mut b);
        assert_eq!(a, b, "render_card overwrites every byte");
    }

    #[test]
    fn bt601_limited_range() {
        // 75% yellow.
        assert_eq!(rgb_to_yuv(191, 191, 0), (161, 44, 142));
        assert_eq!(rgb_to_yuv(0, 0, 0), (16, 128, 128));
        assert_eq!(rgb_to_yuv(255, 255, 255), (235, 128, 128));
        let f = card_yuyv(W, H, "NO SIGNAL");
        for p in f.as_chunks::<4>().0 {
            for v in [p[0], p[2]] {
                assert!((16..=235).contains(&v), "Y {v}");
            }
            for v in [p[1], p[3]] {
                assert!((16..=240).contains(&v), "U/V {v}");
            }
        }
    }

    #[test]
    fn seven_bars_in_smpte_order() {
        let f = card_yuyv(W, H, "NO SIGNAL");
        let row = H / 5; // well inside the bars, above the band
        for (i, &(r, g, b)) in BARS.iter().enumerate() {
            let x = W * (2 * i + 1) / 14; // middle of bar i
            assert_eq!(yuv(&f, W, x, row), rgb_to_yuv(r, g, b), "bar {i}");
        }
        // Grey ramp, light to black, then the bars reversed.
        let ramp_row = H * 3 / 4;
        let first = yuv(&f, W, W / 22, ramp_row);
        let last = yuv(&f, W, W - W / 22, ramp_row);
        assert!(first.0 > last.0);
        assert_eq!(last, (16, 128, 128));
        let rev = yuv(&f, W, W / 14, H - 2);
        assert_eq!(rev, yuv(&f, W, W - W / 14, row), "reversed bars");
    }

    #[test]
    fn colour_edges_fall_on_pixel_pairs() {
        // Chroma is shared per pair: both pixels of a pair have one colour
        // everywhere outside the text.
        for (w, h) in [(W, H), (1920, 1080), (640, 480), (322, 242)] {
            let f = card_yuyv(w, h, "");
            for p in f.as_chunks::<4>().0 {
                assert_eq!(p[0], p[2], "{w}x{h}");
            }
        }
    }

    #[test]
    fn black_band_with_white_text_in_the_middle() {
        let f = card_yuyv(W, H, "NO SIGNAL");
        // Band edges: black at the left edge of the frame mid-height.
        assert_eq!(yuv(&f, W, 2, H / 2), (16, 128, 128));
        let (top, bottom, left, right) = text_box(&f, W, H).expect("text drawn");
        // Centred.
        let cx = (left + right) / 2;
        let cy = (top + bottom) / 2;
        assert!(cx.abs_diff(W / 2) <= 4, "cx {cx}");
        assert!(cy.abs_diff(H / 2) <= 4, "cy {cy}");
        // Cap height 50-60% of the band (about 12% of the frame).
        let band = H as f64 * 0.12;
        let cap = (bottom - top + 1) as f64;
        assert!((0.5..=0.6).contains(&(cap / band)), "cap {cap} band {band}");
        // Text pixels are neutral (only luma changed).
        assert_eq!(yuv(&f, W, cx, cy).1, 128);
    }

    #[test]
    fn same_look_at_1080p() {
        let small = card_yuyv(W, H, "NO SIGNAL");
        let big = card_yuyv(1920, 1080, "NO SIGNAL");
        let (t1, b1, l1, r1) = text_box(&small, W, H).unwrap();
        let (t2, b2, l2, r2) = text_box(&big, 1920, 1080).unwrap();
        let rel = |a: usize, b: usize, n: usize| (b - a) as f64 / n as f64;
        assert!((rel(t1, b1, H) - rel(t2, b2, 1080)).abs() < 0.01);
        assert!((rel(l1, r1, W) - rel(l2, r2, 1920)).abs() < 0.02);
    }

    #[test]
    fn different_messages_differ() {
        let frames: Vec<Vec<u8>> = Banner::ALL
            .iter()
            .map(|b| card_yuyv(640, 480, b.text()))
            .collect();
        for i in 0..frames.len() {
            for j in i + 1..frames.len() {
                assert_ne!(frames[i], frames[j], "{i} vs {j}");
            }
        }
    }

    #[test]
    fn long_text_is_scaled_down_to_fit() {
        for (w, h) in [(W, H), (640, 480), (320, 240)] {
            let f = card_yuyv(w, h, Banner::Unpaired.text());
            let (_, _, left, right) = text_box(&f, w, h).expect("text drawn");
            assert!(left > 0 && right < w - 1, "{w}x{h}: {left}..{right}");
            // Still centred.
            assert!(((left + right) / 2).abs_diff(w / 2) <= 4);
        }
    }

    #[test]
    fn tiny_frames_do_not_panic() {
        for (w, h) in [(2, 2), (16, 8), (64, 48)] {
            let f = card_yuyv(w, h, Banner::Lost.text());
            assert_eq!(f.len(), w * h * 2);
        }
    }

    #[test]
    fn windows_banner_texts_have_glyphs() {
        assert_eq!(WIN_UNPAIRED, "Not paired - tray icon menu: Pair phone");
        assert_eq!(
            WIN_REJECTED,
            "Phone rejected this PC - tray icon menu: Pair phone"
        );
        assert_eq!(
            WIN_PHONE_ERROR,
            "Phone camera error - tray icon menu: Status"
        );
        for t in [WIN_UNPAIRED, WIN_REJECTED, WIN_PHONE_ERROR] {
            assert!(t.is_ascii());
            for c in t.chars() {
                assert!(glyph(c).is_some(), "no glyph for {c:?} in {t:?}");
            }
            let f = card_yuyv(W, H, t);
            let (_, _, left, right) = text_box(&f, W, H).expect("text drawn");
            assert!(left > 0 && right < W - 1, "{t:?}: {left}..{right}");
        }
    }
}
