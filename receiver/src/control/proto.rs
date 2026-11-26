//! Control channel wire format: 4-byte big-endian length + UTF-8 JSON object.
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

pub const MAX_FRAME: usize = 65536;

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
