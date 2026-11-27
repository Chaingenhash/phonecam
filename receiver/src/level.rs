//! Horizon-level geometry: from the phone's orientation quaternion to an
//! output-pixel -> source-pixel homography that keeps the horizon level.
//!
//! Conventions (pure rotation camera model, hand-written 3×3 math):
//! - Device frame (Android): x right, y up, z out of the screen. The quaternion
//!   (`TYPE_GAME_ROTATION_VECTOR`) rotates device coordinates into world
//!   coordinates, world Z = up.
//! - Camera frame: image x right, image y down, z forward (along the optical
//!   axis). The device→camera axis map is the back-camera table of the plan,
//!   keyed by `sensor_orientation` (see [`camera_axes`]).
//! - Pixel coordinates are indices with (0,0) at the top-left pixel; the
//!   principal point is at (width/2, height/2) of the respective image.
//! - `LevelView::roll_deg` is φ, the rotation about the optical axis applied
//!   to the (smoothed) camera to bring world-up to image-up: the target camera
//!   is `R_s,cam · Rz(φ)`. A camera rolled clockwise in the image by θ reports
//!   φ = −θ; 0 means already level.
//! - `LevelView::zoom` is magnification relative to the 16:9 centre crop of the
//!   source (1.0 = the centre crop, the framing without levelling).

type M3 = [[f32; 3]; 3];

/// Optical axis within this angle of vertical (phone flat): roll is
/// undefined, keep the last one.
const FLAT_DEG: f32 = 15.0;
/// Time constant of the zoom-out easing.
const ZOOM_OUT_S: f32 = 0.5;
const ZOOM_SEARCH_ITERS: usize = 20;
/// Give up widening the zoom search beyond this (a degenerate pose).
const ZOOM_SEARCH_MAX: f32 = 64.0;
/// Shake smoothing may hold the view at most this far from the actual pose;
/// larger gaps (intentional moves) are passed through. Bounds the zoom the
/// smoothing lag can demand.
const MAX_SMOOTH_CORRECTION_DEG: f32 = 4.0;

/// Unit quaternion `w + xi + yj + zk`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub w: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Quat {
    pub const IDENTITY: Quat = Quat {
        w: 1.0,
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// From the wire form (`w, x, y, z` as value × 32767), normalised. A zero
    /// quaternion becomes the identity.
    pub fn from_i16(q: [i16; 4]) -> Quat {
        let [w, x, y, z] = q.map(|v| v as f32 / 32767.0);
        Quat { w, x, y, z }.normalised()
    }

    fn normalised(self) -> Quat {
        let n = self.dot(self).sqrt();
        if n < 1e-9 {
            return Quat::IDENTITY;
        }
        Quat {
            w: self.w / n,
            x: self.x / n,
            y: self.y / n,
            z: self.z / n,
        }
    }

    /// Rotation angle between two orientations, in radians.
    fn angle_to(self, o: Quat) -> f32 {
        2.0 * self.dot(o).abs().min(1.0).acos()
    }

    fn dot(self, o: Quat) -> f32 {
        self.w * o.w + self.x * o.x + self.y * o.y + self.z * o.z
    }

    /// Spherical interpolation along the shortest arc: `t = 0` → self,
    /// `t = 1` → other.
    pub fn slerp(self, other: Quat, t: f32) -> Quat {
        let mut o = other;
        let mut d = self.dot(o);
        if d < 0.0 {
            o = Quat {
                w: -o.w,
                x: -o.x,
                y: -o.y,
                z: -o.z,
            };
            d = -d;
        }
        let (a, b) = if d > 0.9995 {
            (1.0 - t, t)
        } else {
            let theta = d.min(1.0).acos();
            let s = theta.sin();
            (((1.0 - t) * theta).sin() / s, (t * theta).sin() / s)
        };
        Quat {
            w: a * self.w + b * o.w,
            x: a * self.x + b * o.x,
            y: a * self.y + b * o.y,
            z: a * self.z + b * o.z,
        }
        .normalised()
    }

    /// Rotation matrix (device → world for an Android rotation vector).
    pub fn to_mat3(self) -> [[f32; 3]; 3] {
        let Quat { w, x, y, z } = self;
        [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y - w * z),
                2.0 * (x * z + w * y),
            ],
            [
                2.0 * (x * y + w * z),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z - w * x),
            ],
            [
                2.0 * (x * z - w * y),
                2.0 * (y * z + w * x),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ]
    }
}

/// The capture camera as reported by the phone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraModel {
    pub width: usize,
    pub height: usize,
    pub hfov_deg: f32,
    pub sensor_orientation: u16,
}

impl CameraModel {
    /// Focal length in source pixels.
    pub fn focal_px(&self) -> f32 {
        (self.width as f32 / 2.0) / (self.hfov_deg.to_radians() / 2.0).tan()
    }
}

/// One frame's levelling.
#[derive(Clone, Copy, Debug)]
pub struct LevelView {
    /// Output pixel → source pixel (homogeneous).
    pub h: [[f32; 3]; 3],
    pub roll_deg: f32,
    pub zoom: f32,
}

/// Camera → device rotation for the back camera: columns are the camera
/// axes (image x, image y, optical z) in device coordinates. Unknown values
/// are treated as 0.
fn camera_axes(sensor_orientation: u16) -> M3 {
    let (x, y): ([f32; 3], [f32; 3]) = match sensor_orientation {
        90 => ([0.0, -1.0, 0.0], [-1.0, 0.0, 0.0]),
        180 => ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        270 => ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
        _ => ([1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
    };
    let z = [0.0, 0.0, -1.0];
    [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]]
}

fn mul(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

fn transpose(a: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = a[j][i];
        }
    }
    r
}

/// Rotation about the optical (z) axis.
fn rot_z(rad: f32) -> M3 {
    let (s, c) = rad.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

/// Map a point through a homography; `None` if it lands behind the camera.
fn apply(h: &M3, x: f32, y: f32) -> Option<(f32, f32)> {
    let w = h[2][0] * x + h[2][1] * y + h[2][2];
    if w <= 1e-6 {
        return None;
    }
    Some((
        (h[0][0] * x + h[0][1] * y + h[0][2]) / w,
        (h[1][0] * x + h[1][1] * y + h[1][2]) / w,
    ))
}

/// Source pixels per output pixel of the largest centred out-aspect crop.
fn crop_scale(src_w: usize, src_h: usize, out_w: usize, out_h: usize) -> f32 {
    let crop_w = (src_w as f32).min(src_h as f32 * out_w as f32 / out_h as f32);
    crop_w / out_w as f32
}

/// Largest centred crop of the output aspect, scaled to the output size: the
/// framing used without orientation.
pub fn centre_crop_view(src_w: usize, src_h: usize, out_w: usize, out_h: usize) -> LevelView {
    let s = crop_scale(src_w, src_h, out_w, out_h);
    let ox = (src_w as f32 - out_w as f32 * s) / 2.0;
    let oy = (src_h as f32 - out_h as f32 * s) / 2.0;
    LevelView {
        h: [[s, 0.0, ox], [0.0, s, oy], [0.0, 0.0, 1.0]],
        roll_deg: 0.0,
        zoom: 1.0,
    }
}

/// Per-stream levelling state: smoothed orientation, last roll, current zoom.
pub struct Leveler {
    cam: CameraModel,
    out_w: usize,
    out_h: usize,
    smooth_s: f32,
    cam_axes: M3,
    /// Source pixels per output pixel at zoom 1 (the centre crop).
    base_scale: f32,
    smoothed: Option<Quat>,
    last_roll: f32,
    zoom: Option<f32>,
}

impl Leveler {
    pub fn new(cam: CameraModel, out_w: usize, out_h: usize, smooth_s: f32) -> Self {
        Leveler {
            cam,
            out_w,
            out_h,
            smooth_s,
            cam_axes: camera_axes(cam.sensor_orientation),
            base_scale: crop_scale(cam.width, cam.height, out_w, out_h),
            smoothed: None,
            last_roll: 0.0,
            zoom: None,
        }
    }

    /// Change the smoothing time constant (keeps the current state).
    pub fn set_smooth_s(&mut self, smooth_s: f32) {
        self.smooth_s = smooth_s;
    }

    /// Forget smoothing, roll and zoom history (orientation lost).
    pub fn reset(&mut self) {
        self.smoothed = None;
        self.last_roll = 0.0;
        self.zoom = None;
    }

    /// Level the frame captured at orientation `q`, `dt_s` after the previous one.
    pub fn update(&mut self, q: Quat, dt_s: f32) -> LevelView {
        let mut smoothed = match self.smoothed {
            Some(prev) if self.smooth_s > 0.0 => prev.slerp(q, 1.0 - (-dt_s / self.smooth_s).exp()),
            _ => q,
        };
        let gap = smoothed.angle_to(q);
        let max_gap = MAX_SMOOTH_CORRECTION_DEG.to_radians();
        if gap > max_gap {
            smoothed = q.slerp(smoothed, max_gap / gap);
        }

        let (mut roll, mut correction) = self.target(q, smoothed);
        let needed = match self.needed_zoom(&correction) {
            Some(z) => z,
            None => {
                // Safety net: no zoom hides the smoothing lag; level the
                // actual pose this frame and restart smoothing from it.
                smoothed = q;
                (roll, correction) = self.target(q, q);
                self.needed_zoom(&correction).unwrap_or(ZOOM_SEARCH_MAX)
            }
        };
        self.smoothed = Some(smoothed);
        self.last_roll = roll;

        let zoom = match self.zoom {
            Some(cur) if needed <= cur => {
                let eased = cur + (needed - cur) * (1.0 - (-dt_s / ZOOM_OUT_S).exp());
                if self.corners_inside(&self.homography(&correction, eased)) {
                    eased
                } else {
                    needed
                }
            }
            _ => needed,
        };
        self.zoom = Some(zoom);

        LevelView {
            h: self.homography(&correction, zoom),
            roll_deg: roll.to_degrees(),
            zoom,
        }
    }

    /// Roll φ and correction C = R_a,camᵀ · R_s,cam · Rz(φ) for actual
    /// orientation `q` and smoothed orientation `smoothed`.
    fn target(&self, q: Quat, smoothed: Quat) -> (f32, M3) {
        let actual = mul(&q.to_mat3(), &self.cam_axes);
        let smooth = mul(&smoothed.to_mat3(), &self.cam_axes);
        // World up in the smoothed camera frame: Rᵀ·(0,0,1) = third row of R.
        let up = smooth[2];
        let roll = if up[2].abs() > FLAT_DEG.to_radians().cos() {
            self.last_roll
        } else {
            up[0].atan2(-up[1])
        };
        let target = mul(&smooth, &rot_z(roll));
        (roll, mul(&transpose(&actual), &target))
    }

    /// H = K · C · K_out⁻¹, K_out with focal `f · zoom / base_scale` centred
    /// on the output.
    fn homography(&self, correction: &M3, zoom: f32) -> M3 {
        let f = self.cam.focal_px();
        let (cx, cy) = (self.cam.width as f32 / 2.0, self.cam.height as f32 / 2.0);
        let k = [[f, 0.0, cx], [0.0, f, cy], [0.0, 0.0, 1.0]];
        let fo = f * zoom / self.base_scale;
        let (ox, oy) = (self.out_w as f32 / 2.0, self.out_h as f32 / 2.0);
        let k_out_inv = [
            [1.0 / fo, 0.0, -ox / fo],
            [0.0, 1.0 / fo, -oy / fo],
            [0.0, 0.0, 1.0],
        ];
        mul(&mul(&k, correction), &k_out_inv)
    }

    fn corners_inside(&self, h: &M3) -> bool {
        let (w, hgt) = (self.cam.width as f32, self.cam.height as f32);
        let (ox, oy) = ((self.out_w - 1) as f32, (self.out_h - 1) as f32);
        [(0.0, 0.0), (ox, 0.0), (0.0, oy), (ox, oy)]
            .iter()
            .all(|&(x, y)| match apply(h, x, y) {
                Some((sx, sy)) => sx >= 0.0 && sx <= w - 1.0 && sy >= 0.0 && sy <= hgt - 1.0,
                None => false,
            })
    }

    /// Smallest zoom ≥ 1 (the centre crop) whose output corners all map
    /// inside the source; `None` if none up to `ZOOM_SEARCH_MAX` does.
    fn needed_zoom(&self, correction: &M3) -> Option<f32> {
        let fits = |z: f32| self.corners_inside(&self.homography(correction, z));
        let mut lo = 1.0;
        if fits(lo) {
            return Some(lo);
        }
        let mut hi = 2.0;
        while !fits(hi) {
            if hi >= ZOOM_SEARCH_MAX {
                return None;
            }
            lo = hi;
            hi *= 2.0;
        }
        for _ in 0..ZOOM_SEARCH_ITERS {
            let mid = (lo + hi) / 2.0;
            if fits(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Some(hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 1440;
    const H: usize = 1080;
    const OUT_W: usize = 1280;
    const OUT_H: usize = 720;
    const DT: f32 = 1.0 / 30.0;

    fn cam() -> CameraModel {
        CameraModel {
            width: W,
            height: H,
            hfov_deg: 70.0,
            sensor_orientation: 90,
        }
    }

    fn leveler(smooth_s: f32) -> Leveler {
        Leveler::new(cam(), OUT_W, OUT_H, smooth_s)
    }

    type M3 = [[f32; 3]; 3];

    fn mul(a: &M3, b: &M3) -> M3 {
        let mut r = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        r
    }

    fn transpose(a: &M3) -> M3 {
        let mut r = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                r[i][j] = a[j][i];
            }
        }
        r
    }

    fn rot_x(deg: f32) -> M3 {
        let (s, c) = deg.to_radians().sin_cos();
        [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
    }

    fn rot_z(deg: f32) -> M3 {
        let (s, c) = deg.to_radians().sin_cos();
        [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
    }

    /// Rotation matrix -> unit quaternion (Shepperd).
    fn quat_of(m: &M3) -> Quat {
        let t = m[0][0] + m[1][1] + m[2][2];
        if t > 0.0 {
            let s = (t + 1.0).sqrt() * 2.0;
            Quat {
                w: 0.25 * s,
                x: (m[2][1] - m[1][2]) / s,
                y: (m[0][2] - m[2][0]) / s,
                z: (m[1][0] - m[0][1]) / s,
            }
        } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
            let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
            Quat {
                w: (m[2][1] - m[1][2]) / s,
                x: 0.25 * s,
                y: (m[0][1] + m[1][0]) / s,
                z: (m[0][2] + m[2][0]) / s,
            }
        } else if m[1][1] > m[2][2] {
            let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
            Quat {
                w: (m[0][2] - m[2][0]) / s,
                x: (m[0][1] + m[1][0]) / s,
                y: 0.25 * s,
                z: (m[1][2] + m[2][1]) / s,
            }
        } else {
            let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
            Quat {
                w: (m[1][0] - m[0][1]) / s,
                x: (m[0][2] + m[2][0]) / s,
                y: (m[1][2] + m[2][1]) / s,
                z: 0.25 * s,
            }
        }
    }

    /// Camera (image x right, y down, z forward) -> world for a camera looking
    /// horizontally along world +Y with a level image: x -> X, y -> -Z, z -> Y.
    fn level_camera() -> M3 {
        [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]]
    }

    /// Device orientation quaternion for a given camera->world rotation, using
    /// the SO 90 axis table (camera axes in device coordinates).
    fn device_quat(cam_to_world: &M3) -> Quat {
        let cam_to_device = camera_axes(90);
        quat_of(&mul(cam_to_world, &transpose(&cam_to_device)))
    }

    /// Phone upright facing the scene, camera rolled by `tilt_deg` about its
    /// optical axis (positive = clockwise as seen in the image). The leveler
    /// reports the correction, so `roll_deg ≈ -tilt_deg`.
    fn pose(tilt_deg: f32) -> Quat {
        device_quat(&mul(&level_camera(), &rot_z(tilt_deg)))
    }

    fn map(v: &LevelView, x: f32, y: f32) -> (f32, f32) {
        apply(&v.h, x, y).expect("point maps in front of the camera")
    }

    fn corners_inside(v: &LevelView) -> bool {
        let (ow, oh) = ((OUT_W - 1) as f32, (OUT_H - 1) as f32);
        [(0.0, 0.0), (ow, 0.0), (0.0, oh), (ow, oh)]
            .iter()
            .all(|&(x, y)| match apply(&v.h, x, y) {
                Some((sx, sy)) => (0.0..W as f32).contains(&sx) && (0.0..H as f32).contains(&sy),
                None => false,
            })
    }

    #[test]
    fn level_phone_landscape_is_identity_like() {
        // Landscape with device +x up: the SO 90 table puts image -y = +x_d,
        // so world-up is image-up.
        let device_to_world: M3 = [[0.0, -1.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]];
        let q = quat_of(&device_to_world);
        let up_in_device = [
            device_to_world[2][0],
            device_to_world[2][1],
            device_to_world[2][2],
        ];
        assert!((up_in_device[0] - 1.0).abs() < 1e-6, "device +x is up");
        let (a, b) = (q.to_mat3(), pose(0.0).to_mat3());
        assert!(
            (0..9).all(|i| (a[i / 3][i % 3] - b[i / 3][i % 3]).abs() < 1e-5),
            "same as pose(0)"
        );

        let v = leveler(0.0).update(q, DT);
        let crop = centre_crop_view(W, H, OUT_W, OUT_H);
        assert!(v.roll_deg.abs() < 0.5, "roll {}", v.roll_deg);
        assert!(
            (v.zoom / crop.zoom - 1.0).abs() < 0.01,
            "zoom {} vs {}",
            v.zoom,
            crop.zoom
        );
        let (x, y) = map(&v, 0.0, 0.0);
        assert!(x.abs() < 1.0 && (y - 135.0).abs() < 1.0, "({x}, {y})");
    }

    #[test]
    fn roll_90_levels_portrait() {
        // Natural portrait: device +y up, screen towards the user (-Y),
        // camera looking along +Y.
        let device_to_world: M3 = [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
        let v = leveler(0.0).update(quat_of(&device_to_world), DT);
        assert!((v.roll_deg.abs() - 90.0).abs() < 0.5, "roll {}", v.roll_deg);
        let cx = (OUT_W / 2) as f32;
        let (tx, ty) = map(&v, cx, 0.0);
        let (bx, by) = map(&v, cx, (OUT_H - 1) as f32);
        assert!(
            (bx - tx).abs() > 500.0,
            "column runs along source x: {tx} -> {bx}"
        );
        assert!((by - ty).abs() < 1.0, "source y constant: {ty} -> {by}");
        assert!(corners_inside(&v));
    }

    #[test]
    fn zoom_corners_inside_at_any_angle() {
        let mut lv = leveler(0.0);
        for step in 0..72 {
            let tilt = step as f32 * 5.0;
            let v = lv.update(pose(tilt), DT);
            assert!(
                corners_inside(&v),
                "tilt {tilt}: corner outside at zoom {}",
                v.zoom
            );
            let fresh = leveler(0.0).update(pose(tilt), DT);
            assert!(corners_inside(&fresh), "fresh tilt {tilt}");
        }
    }

    #[test]
    fn flat_phone_keeps_last_roll() {
        let mut lv = leveler(0.0);
        let v = lv.update(pose(-30.0), DT);
        assert!((v.roll_deg - 30.0).abs() < 0.5, "roll {}", v.roll_deg);
        // Pitch the camera down until it looks straight at the floor (still
        // rolled about its optical axis): the optical axis is vertical.
        let flat = device_quat(&mul(&mul(&level_camera(), &rot_x(-90.0)), &rot_z(-30.0)));
        let optical = mul(&flat.to_mat3(), &camera_axes(90));
        assert!((optical[2][2] + 1.0).abs() < 1e-5, "looking straight down");
        for _ in 0..10 {
            let v = lv.update(flat, DT);
            assert!((v.roll_deg - 30.0).abs() < 0.5, "flat roll {}", v.roll_deg);
            assert!(corners_inside(&v));
        }
    }

    #[test]
    fn smoothing_lags_then_converges() {
        let mut lv = leveler(0.25);
        lv.update(pose(0.0), DT);
        // One frame of lag: the slerp alone would leave ~8.75° to go; the
        // MAX_SMOOTH_CORRECTION_DEG cap holds it at 4°, so roll ≈ 6°.
        let v = lv.update(pose(-10.0), DT);
        assert!((v.roll_deg - 6.0).abs() < 0.2, "one frame: {}", v.roll_deg);
        let mut v = v;
        for _ in 0..60 {
            v = lv.update(pose(-10.0), DT);
        }
        assert!((v.roll_deg - 10.0).abs() < 0.2, "after 2 s: {}", v.roll_deg);
        assert!(corners_inside(&v));
    }

    #[test]
    fn zoom_in_immediate_out_eased() {
        let mut lv = leveler(0.0);
        let level = lv.update(pose(0.0), DT);
        let zoom_min = centre_crop_view(W, H, OUT_W, OUT_H).zoom;
        assert!((level.zoom - zoom_min).abs() < 0.01);
        let needed = leveler(0.0).update(pose(45.0), DT).zoom;
        assert!(needed > zoom_min * 1.1, "45° needs zoom: {needed}");
        let tilted = lv.update(pose(45.0), DT);
        assert!(tilted.zoom >= needed - 1e-4, "{} < {needed}", tilted.zoom);
        assert!(corners_inside(&tilted));
        let back = lv.update(pose(0.0), DT);
        assert!(back.zoom > zoom_min + 0.01, "eases out: {}", back.zoom);
        let mut v = back;
        for _ in 0..90 {
            v = lv.update(pose(0.0), DT);
        }
        assert!(
            (v.zoom / zoom_min - 1.0).abs() < 0.01,
            "after 3 s: {}",
            v.zoom
        );
    }

    #[test]
    fn centre_crop_view_maps_corners() {
        let v = centre_crop_view(W, H, OUT_W, OUT_H);
        let (x, y) = map(&v, 0.0, 0.0);
        assert!(x.abs() < 1e-3 && (y - 135.0).abs() < 1e-3, "({x}, {y})");
        let (x, y) = map(&v, 1279.0, 719.0);
        assert!(
            (x - 1439.0).abs() < 0.5 && (y - 944.0).abs() < 0.5,
            "({x}, {y})"
        );
        assert_eq!(v.roll_deg, 0.0);
    }

    #[test]
    fn quat_from_i16_normalises() {
        let q = Quat::from_i16([32767, 0, 0, 0]);
        assert_eq!(
            q,
            Quat {
                w: 1.0,
                x: 0.0,
                y: 0.0,
                z: 0.0
            }
        );
        let q = Quat::from_i16([16384, 16384, 0, 0]);
        let n = (q.w * q.w + q.x * q.x + q.y * q.y + q.z * q.z).sqrt();
        assert!((n - 1.0).abs() < 1e-6);
    }

    #[test]
    fn pitch_step_keeps_corners_inside() {
        // Camera pitched about its (level) image x axis by `deg`.
        let pitch = |deg: f32| device_quat(&mul(&level_camera(), &rot_x(deg)));
        let check = |v: &LevelView, what: &str| {
            assert!(
                corners_inside(v),
                "{what}: corner outside at zoom {}",
                v.zoom
            );
            assert!(v.zoom < 2.0, "{what}: zoom {}", v.zoom);
        };
        for step in [10.0, 30.0, 60.0] {
            let mut lv = leveler(0.25);
            check(&lv.update(pitch(0.0), DT), "start");
            for frame in 0..60 {
                check(
                    &lv.update(pitch(step), DT),
                    &format!("step {step}, frame {frame}"),
                );
            }
        }
        // Sweep at 200°/s for 1 s.
        let mut lv = leveler(0.25);
        for frame in 0..=30 {
            let deg = 200.0 * frame as f32 * DT;
            check(&lv.update(pitch(deg), DT), &format!("sweep {deg}°"));
        }
    }

    #[test]
    fn smoothing_correction_capped_at_4deg() {
        let mut lv = leveler(0.25);
        lv.update(pose(0.0), DT);
        let smoothed = lv.update(pose(-20.0), DT).roll_deg;
        let unsmoothed = leveler(0.0).update(pose(-20.0), DT).roll_deg;
        assert!((unsmoothed - 20.0).abs() < 0.5, "unsmoothed {unsmoothed}");
        assert!(
            (smoothed - unsmoothed).abs() <= 4.0 + 0.1,
            "smoothed {smoothed} vs unsmoothed {unsmoothed}"
        );
    }
}
