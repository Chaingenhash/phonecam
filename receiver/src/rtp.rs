//! RTP fixed-header parsing (RFC 3550 section 5.1).

#[derive(Debug, PartialEq)]
pub struct RtpPacket<'a> {
    pub marker: bool,
    pub payload_type: u8,
    pub seq: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub payload: &'a [u8],
}

#[derive(Debug, PartialEq)]
pub enum RtpError {
    TooShort,
    BadVersion,
    BadPadding,
}

impl<'a> RtpPacket<'a> {
    pub fn parse(buf: &'a [u8]) -> Result<Self, RtpError> {
        if buf.len() < 12 {
            return Err(RtpError::TooShort);
        }
        if buf[0] >> 6 != 2 {
            return Err(RtpError::BadVersion);
        }
        let padding = buf[0] & 0x20 != 0;
        let extension = buf[0] & 0x10 != 0;
        let cc = (buf[0] & 0x0F) as usize;
        let mut off = 12 + cc * 4;
        if extension {
            if buf.len() < off + 4 {
                return Err(RtpError::TooShort);
            }
            let words = u16::from_be_bytes([buf[off + 2], buf[off + 3]]) as usize;
            off += 4 + words * 4;
        }
        let mut end = buf.len();
        if padding {
            let pad = *buf.last().unwrap() as usize;
            if pad == 0 || pad > end.saturating_sub(off) {
                return Err(RtpError::BadPadding);
            }
            end -= pad;
        }
        if off > end {
            return Err(RtpError::TooShort);
        }
        Ok(RtpPacket {
            marker: buf[1] & 0x80 != 0,
            payload_type: buf[1] & 0x7F,
            seq: u16::from_be_bytes([buf[2], buf[3]]),
            timestamp: u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]),
            ssrc: u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]),
            payload: &buf[off..end],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_header() {
        let buf = [
            0x80, 0xE0, 0x00, 0x2A, 0x00, 0x00, 0x03, 0xE8, 0xDE, 0xAD, 0xBE, 0xEF, 0x65, 0x01,
        ];
        let p = RtpPacket::parse(&buf).unwrap();
        assert!(p.marker);
        assert_eq!(p.payload_type, 96);
        assert_eq!(p.seq, 42);
        assert_eq!(p.timestamp, 1000);
        assert_eq!(p.ssrc, 0xDEADBEEF);
        assert_eq!(p.payload, &[0x65, 0x01]);
    }

    #[test]
    fn skips_csrc_and_extension() {
        // V=2, X=1, CC=2
        let mut buf = vec![0x92, 0x60, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1];
        buf.extend_from_slice(&[0xAA; 8]); // 2 CSRCs
        buf.extend_from_slice(&[0xBE, 0xDE, 0x00, 0x01, 1, 2, 3, 4]); // ext: 1 word
        buf.extend_from_slice(&[0x65, 0x99]);
        let p = RtpPacket::parse(&buf).unwrap();
        assert!(!p.marker);
        assert_eq!(p.payload, &[0x65, 0x99]);
    }

    #[test]
    fn strips_padding() {
        // V=2, P=1
        let buf = [
            0xA0, 0x60, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0x65, 0x01, 0x00, 0x00, 0x03,
        ];
        let p = RtpPacket::parse(&buf).unwrap();
        assert_eq!(p.payload, &[0x65, 0x01]);
    }

    #[test]
    fn rejects_short() {
        assert_eq!(RtpPacket::parse(&[0x80; 11]), Err(RtpError::TooShort));
    }

    #[test]
    fn rejects_version_1() {
        let buf = [0x40, 0x60, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0x65];
        assert_eq!(RtpPacket::parse(&buf), Err(RtpError::BadVersion));
    }

    #[test]
    fn rejects_padding_longer_than_payload() {
        let buf = [0xA0, 0x60, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0x65, 0x05];
        assert_eq!(RtpPacket::parse(&buf), Err(RtpError::BadPadding));
    }
}
