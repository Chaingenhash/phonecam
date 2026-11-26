//! Control channel wire format: 4-byte big-endian length + UTF-8 JSON object.
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

pub const MAX_FRAME: usize = 65536;

/// Camera2 `EDGE_MODE` (sharpening) as named in config and on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeMode {
    Off,
    Fast,
    Hq,
}

/// Camera2 `NOISE_REDUCTION_MODE` as named in config and on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoiseReduction {
    Off,
    Fast,
    Hq,
    Minimal,
}

/// Image-quality overrides: the `[camera]` section of `config.toml` and the
/// `camera` object of `start`. A field left out means the phone's default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<EdgeMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_reduction: Option<NoiseReduction>,
    /// Qualcomm vendor sharpness strength; other phones ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpness: Option<u8>,
}

impl CameraSettings {
    pub const MAX_SHARPNESS: u8 = 6;

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What the phone's camera reports in `started`: the field of view and
/// orientation geometry the horizon lock needs. A wire type from the phone, so
/// unknown fields are accepted (newer phones may add some).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CameraInfo {
    /// Horizontal field of view of the capture, degrees.
    pub hfov_deg: f32,
    /// Camera2 `SENSOR_ORIENTATION`: 0, 90, 180 or 270.
    pub sensor_orientation: u16,
    pub capture_width: u32,
    pub capture_height: u32,
    /// The phone sends orientation samples (RTP header extension) with frames.
    pub orientation: bool,
}

impl CameraInfo {
    /// Whether the geometry is plausible enough to level with. Phones other
    /// than the tested ones may report nonsense; levelling with it would give
    /// a NaN homography (a flat frame), so such info means "no orientation".
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(self.hfov_deg > 1.0 && self.hfov_deg < 170.0) {
            return Err("hfov_deg out of range");
        }
        if ![0, 90, 180, 270].contains(&self.sensor_orientation) {
            return Err("sensor_orientation not 0/90/180/270");
        }
        let ok = |v: u32| v > 0 && v.is_multiple_of(2) && v <= 4096;
        if !ok(self.capture_width) || !ok(self.capture_height) {
            return Err("capture size not even, positive and <= 4096");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    Hello {
        v: u32,
        phone_id: String,
        name: String,
        paired: bool,
        nonce: String,
    },
    Auth {
        pc_id: String,
        pc_nonce: String,
        mac: String,
    },
    AuthOk {
        mac: String,
    },
    AuthFail,
    PairStart {
        pc_id: String,
        pc_name: String,
        pc_commit: String,
    },
    PairPub {
        phone_pub: String,
    },
    PairReveal {
        pc_pub: String,
    },
    /// Phone → PC, once the user typed the PC's code on the phone:
    /// `HMAC(confirm_key, "phone-confirm")`.
    PairConfirm {
        mac: String,
    },
    /// PC → phone, after verifying `pair_confirm` and saving:
    /// `HMAC(confirm_key, "pc-confirm")`.
    PairOk {
        mac: String,
    },
    PairAbort,
    PairRefused,
    Start {
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        udp_port: u16,
        /// Omitted when `None`: the phone then uses its own defaults.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera: Option<CameraSettings>,
        /// Ask the phone to send orientation with each frame. Omitted when
        /// `None` (horizon lock off): the start is then byte-identical to a
        /// phone without the feature.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        orientation: Option<bool>,
        /// Capture size when it differs from the output size (horizon lock
        /// crops from a larger capture).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capture_width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capture_height: Option<u32>,
    },
    Stop,
    Ping {
        pc_us: i64,
    },
    Pong {
        pc_us: i64,
        phone_us: i64,
    },
    Started {
        ssrc: u32,
        clock: String,
        /// Absent from phones without the horizon-lock feature.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera: Option<CameraInfo>,
    },
    Stopped {
        reason: String,
    },
    Error {
        msg: String,
    },
    Stats {
        fps: f32,
        kbps: u32,
        dropped_aus: u64,
        battery_c: f32,
    },
    #[serde(other)]
    Unknown,
}

pub fn write_msg(w: &mut impl Write, m: &Msg) -> io::Result<()> {
    let body = serde_json::to_vec(m).map_err(io::Error::other)?;
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf)?;
    w.flush()
}

pub fn read_msg(r: &mut impl Read) -> io::Result<Msg> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    #[test]
    fn camera_info_validate() {
        let ok = CameraInfo {
            hfov_deg: 66.0,
            sensor_orientation: 90,
            capture_width: 1440,
            capture_height: 1080,
            orientation: true,
        };
        assert_eq!(ok.validate(), Ok(()));
        let bad = |f: &dyn Fn(&mut CameraInfo)| {
            let mut c = ok;
            f(&mut c);
            c.validate().unwrap_err()
        };
        for h in [0.0, 1.0, 170.0, 180.0, f32::NAN] {
            assert_eq!(bad(&|c| c.hfov_deg = h), "hfov_deg out of range", "{h}");
        }
        assert_eq!(
            bad(&|c| c.sensor_orientation = 45),
            "sensor_orientation not 0/90/180/270"
        );
        assert_eq!(
            bad(&|c| c.capture_width = 1441),
            "capture size not even, positive and <= 4096"
        );
        assert_eq!(
            bad(&|c| c.capture_height = 0),
            "capture size not even, positive and <= 4096"
        );
        assert_eq!(
            bad(&|c| c.capture_width = 8192),
            "capture size not even, positive and <= 4096"
        );
    }

    use super::*;

    fn s(x: &str) -> String {
        x.to_string()
    }

    fn all() -> Vec<Msg> {
        vec![
            Msg::Hello {
                v: 1,
                phone_id: s("ab"),
                name: s("Pixel"),
                paired: true,
                nonce: s("00"),
            },
            Msg::Auth {
                pc_id: s("a"),
                pc_nonce: s("b"),
                mac: s("c"),
            },
            Msg::AuthOk { mac: s("c") },
            Msg::AuthFail,
            Msg::PairStart {
                pc_id: s("a"),
                pc_name: s("pc"),
                pc_commit: s("c"),
            },
            Msg::PairPub { phone_pub: s("p") },
            Msg::PairReveal { pc_pub: s("p") },
            Msg::PairConfirm { mac: s("m") },
            Msg::PairOk { mac: s("m") },
            Msg::PairAbort,
            Msg::PairRefused,
            Msg::Start {
                width: 1280,
                height: 720,
                fps: 30,
                bitrate: 4_000_000,
                udp_port: 5004,
                camera: None,
                orientation: None,
                capture_width: None,
                capture_height: None,
            },
            Msg::Start {
                width: 1280,
                height: 720,
                fps: 30,
                bitrate: 4_000_000,
                udp_port: 5004,
                camera: Some(CameraSettings {
                    edge: Some(EdgeMode::Off),
                    noise_reduction: Some(NoiseReduction::Fast),
                    sharpness: Some(0),
                }),
                orientation: None,
                capture_width: None,
                capture_height: None,
            },
            Msg::Stop,
            Msg::Ping { pc_us: -5 },
            Msg::Pong {
                pc_us: 1,
                phone_us: 2,
            },
            Msg::Started {
                ssrc: 7,
                clock: s("boottime"),
                camera: None,
            },
            Msg::Stopped {
                reason: s("requested"),
            },
            Msg::Error { msg: s("boom") },
            Msg::Stats {
                fps: 29.5,
                kbps: 4000,
                dropped_aus: 3,
                battery_c: 31.5,
            },
            Msg::Unknown,
        ]
    }

    fn framed(body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn roundtrip_all_variants() {
        for m in all() {
            let mut buf = Vec::new();
            write_msg(&mut buf, &m).unwrap();
            let got = read_msg(&mut buf.as_slice()).unwrap();
            assert_eq!(got, m);
        }
    }

    #[test]
    fn frame_is_be_length_prefixed() {
        let mut buf = Vec::new();
        write_msg(&mut buf, &Msg::Ping { pc_us: 1 }).unwrap();
        assert_eq!(&buf[..4], &[0, 0, 0, 0x16]);
        assert_eq!(&buf[4..], br#"{"t":"ping","pc_us":1}"#);
    }

    #[test]
    fn oversize_rejected() {
        let mut data = ((MAX_FRAME + 1) as u32).to_be_bytes().to_vec();
        data.extend_from_slice(b"{}");
        let mut r = data.as_slice();
        let e = read_msg(&mut r).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert_eq!(r, b"{}", "body must not be read");
    }

    #[test]
    fn start_without_camera_omits_field() {
        let m = Msg::Start {
            width: 1280,
            height: 720,
            fps: 30,
            bitrate: 4_000_000,
            udp_port: 5004,
            camera: None,
            orientation: None,
            capture_width: None,
            capture_height: None,
        };
        let body = serde_json::to_string(&m).unwrap();
        assert_eq!(
            body,
            r#"{"t":"start","width":1280,"height":720,"fps":30,"bitrate":4000000,"udp_port":5004}"#
        );
    }

    #[test]
    fn start_camera_wire_format() {
        let cam = CameraSettings {
            edge: Some(EdgeMode::Hq),
            noise_reduction: Some(NoiseReduction::Minimal),
            sharpness: Some(4),
        };
        let m = Msg::Start {
            width: 1280,
            height: 720,
            fps: 30,
            bitrate: 4_000_000,
            udp_port: 5004,
            camera: Some(cam),
            orientation: None,
            capture_width: None,
            capture_height: None,
        };
        let body = serde_json::to_string(&m).unwrap();
        assert!(
            body.ends_with(r#""camera":{"edge":"hq","noise_reduction":"minimal","sharpness":4}}"#),
            "{body}"
        );
        let partial = CameraSettings {
            sharpness: Some(2),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_string(&partial).unwrap(),
            r#"{"sharpness":2}"#
        );
        assert!(CameraSettings::default().is_empty() && !partial.is_empty());
    }

    fn start_with(orientation: Option<bool>, w: Option<u32>, h: Option<u32>) -> Msg {
        Msg::Start {
            width: 1280,
            height: 720,
            fps: 30,
            bitrate: 4_000_000,
            udp_port: 5004,
            camera: None,
            orientation,
            capture_width: w,
            capture_height: h,
        }
    }

    #[test]
    fn start_level_fields_roundtrip() {
        let m = start_with(Some(true), Some(1440), Some(1080));
        let body = serde_json::to_string(&m).unwrap();
        assert!(
            body.ends_with(r#""orientation":true,"capture_width":1440,"capture_height":1080}"#),
            "{body}"
        );
        let got = read_msg(&mut framed(body.as_bytes()).as_slice()).unwrap();
        assert_eq!(got, m);
    }

    #[test]
    fn start_without_level_fields_unchanged() {
        let body = serde_json::to_string(&start_with(None, None, None)).unwrap();
        assert_eq!(
            body,
            r#"{"t":"start","width":1280,"height":720,"fps":30,"bitrate":4000000,"udp_port":5004}"#
        );
        let old = br#"{"t":"start","width":1280,"height":720,"fps":30,"bitrate":4000000,"udp_port":5004}"#;
        let got = read_msg(&mut framed(old).as_slice()).unwrap();
        assert_eq!(got, start_with(None, None, None));
    }

    #[test]
    fn started_camera_roundtrip() {
        let cam = CameraInfo {
            hfov_deg: 66.5,
            sensor_orientation: 90,
            capture_width: 1440,
            capture_height: 1080,
            orientation: true,
        };
        let m = Msg::Started {
            ssrc: 7,
            clock: s("boottime"),
            camera: Some(cam),
        };
        let body = serde_json::to_string(&m).unwrap();
        assert!(
            body.contains(r#""camera":{"hfov_deg":66.5,"sensor_orientation":90,"capture_width":1440,"capture_height":1080,"orientation":true}"#),
            "{body}"
        );
        assert_eq!(
            read_msg(&mut framed(body.as_bytes()).as_slice()).unwrap(),
            m
        );
        let plain = Msg::Started {
            ssrc: 7,
            clock: s("boottime"),
            camera: None,
        };
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            r#"{"t":"started","ssrc":7,"clock":"boottime"}"#
        );
    }

    #[test]
    fn started_camera_tolerates_unknown_fields() {
        let body = br#"{"t":"started","ssrc":7,"clock":"boottime","camera":{"hfov_deg":66.5,"sensor_orientation":270,"capture_width":1440,"capture_height":1080,"orientation":false,"lens":"wide"}}"#;
        let Msg::Started { camera, .. } = read_msg(&mut framed(body).as_slice()).unwrap() else {
            panic!("not started");
        };
        let cam = camera.unwrap();
        assert_eq!((cam.sensor_orientation, cam.orientation), (270, false));
    }

    #[test]
    fn unknown_type_is_unknown() {
        let m = read_msg(&mut framed(br#"{"t":"keyframe"}"#).as_slice()).unwrap();
        assert_eq!(m, Msg::Unknown);
    }

    #[test]
    fn unknown_type_with_extra_fields_is_unknown() {
        let m =
            read_msg(&mut framed(br#"{"t":"keyframe","n":3,"x":{"a":[1]}}"#).as_slice()).unwrap();
        assert_eq!(m, Msg::Unknown);
    }

    #[test]
    fn missing_t_is_error() {
        let e = read_msg(&mut framed(br#"{"pc_us":1}"#).as_slice()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn bad_json_is_error() {
        let e = read_msg(&mut framed(b"{nope").as_slice()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }
}
