//! H.264 RTP packetizer (RFC 6184): single NAL unit and FU-A modes.

const MAX_PAYLOAD: usize = 1200;
const PAYLOAD_TYPE: u8 = 96;

/// Splits an Annex-B access unit into NAL units (start codes removed).
fn split_annexb(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new(); // (start-code position, payload begin)
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::new();
    for (k, &(_, begin)) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(data.len(), |s| s.0);
        // A 4-byte start code leaves one extra zero on the previous NAL.
        if k + 1 < starts.len() && end > begin && data[end - 1] == 0 {
            end -= 1;
        }
        if end > begin {
            nals.push(&data[begin..end]);
        }
    }
    nals
}

fn header(marker: bool, seq: u16, ts: u32, ssrc: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(12 + MAX_PAYLOAD);
    p.push(0x80);
    p.push(((marker as u8) << 7) | PAYLOAD_TYPE);
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&ts.to_be_bytes());
    p.extend_from_slice(&ssrc.to_be_bytes());
    p
}

/// Packetizes one Annex-B access unit. The marker bit is set only on the last
/// packet; `seq` is advanced (wrapping) once per packet produced.
pub fn packetize(au_annexb: &[u8], seq: &mut u16, ts: u32, ssrc: u32) -> Vec<Vec<u8>> {
    // Each entry: (payload prefix, payload body)
    let mut payloads: Vec<Vec<u8>> = Vec::new();
    for nal in split_annexb(au_annexb) {
        if nal.len() <= MAX_PAYLOAD {
            payloads.push(nal.to_vec());
        } else {
            let indicator = (nal[0] & 0xE0) | 28;
            let ntype = nal[0] & 0x1F;
            let body = &nal[1..];
            let chunks: Vec<&[u8]> = body.chunks(MAX_PAYLOAD - 2).collect();
            let last = chunks.len() - 1;
            for (i, c) in chunks.iter().enumerate() {
                let mut fu = ntype;
                if i == 0 {
                    fu |= 0x80;
                }
                if i == last {
                    fu |= 0x40;
                }
                let mut p = vec![indicator, fu];
                p.extend_from_slice(c);
                payloads.push(p);
            }
        }
    }
    let n = payloads.len();
    payloads
        .into_iter()
        .enumerate()
        .map(|(i, pl)| {
            let mut p = header(i + 1 == n, *seq, ts, ssrc);
            *seq = seq.wrapping_add(1);
            p.extend_from_slice(&pl);
            p
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp::RtpPacket;

    fn nal(header: u8, len: usize) -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1, header];
        v.extend((0..len - 1).map(|i| (i % 251) as u8 + 1));
        v
    }

    #[test]
    fn small_nals_are_single_packets_with_marker_on_last() {
        let mut au = nal(0x67, 10);
        au.extend(nal(0x68, 5));
        au.extend(nal(0x65, 100));
        let mut seq = 7;
        let pkts = packetize(&au, &mut seq, 90000, 0xAABBCCDD);
        assert_eq!(pkts.len(), 3);
        assert_eq!(seq, 10);
        for (i, p) in pkts.iter().enumerate() {
            let r = RtpPacket::parse(p).unwrap();
            assert_eq!(r.payload_type, 96);
            assert_eq!(r.seq, 7 + i as u16);
            assert_eq!(r.timestamp, 90000);
            assert_eq!(r.ssrc, 0xAABBCCDD);
            assert_eq!(r.marker, i == 2);
        }
        assert_eq!(RtpPacket::parse(&pkts[0]).unwrap().payload, &au[4..14]);
    }

    #[test]
    fn large_nal_is_fragmented_with_fu_a() {
        let au = nal(0x65, 5000);
        let mut seq = 0;
        let pkts = packetize(&au, &mut seq, 1, 2);
        assert!(pkts.len() >= 5);
        for (i, p) in pkts.iter().enumerate() {
            let r = RtpPacket::parse(p).unwrap();
            assert!(r.payload.len() <= 1200);
            assert_eq!(r.payload[0], 0x60 | 28);
            assert_eq!(r.payload[1] & 0x1F, 5);
            assert_eq!(r.payload[1] & 0x80 != 0, i == 0);
            assert_eq!(r.payload[1] & 0x40 != 0, i == pkts.len() - 1);
            assert_eq!(r.marker, i == pkts.len() - 1);
        }
    }

    #[test]
    fn nal_of_exactly_1200_is_single() {
        let au = nal(0x41, 1200);
        let mut seq = 0;
        assert_eq!(packetize(&au, &mut seq, 1, 2).len(), 1);
        let au = nal(0x41, 1201);
        assert_eq!(packetize(&au, &mut seq, 1, 2).len(), 2);
    }

    #[test]
    fn seq_wraps() {
        let mut au = nal(0x67, 10);
        au.extend(nal(0x68, 5));
        au.extend(nal(0x65, 100));
        let mut seq = 65535;
        let pkts = packetize(&au, &mut seq, 1, 2);
        let seqs: Vec<u16> = pkts
            .iter()
            .map(|p| RtpPacket::parse(p).unwrap().seq)
            .collect();
        assert_eq!(seqs, vec![65535, 0, 1]);
        assert_eq!(seq, 2);
    }

    fn fnv1a64(data: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for &b in data {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }

    /// Fixed cross-check vector; the identical vector is asserted in the
    /// Android test `RtpPacketizerTest.matchesRustVector`.
    #[test]
    fn packetizer_matches_kotlin_vector() {
        let mut au = vec![0, 0, 0, 1, 0x67, 0x42, 0xC0, 0x1F];
        au.extend([0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80]);
        au.extend([0, 0, 0, 1, 0x65]);
        au.extend((0..2500).map(|i| (i % 251) as u8));
        let mut seq: u16 = 65534;
        let pkts = packetize(&au, &mut seq, 3000, 0x01020304);
        assert_eq!(pkts.len(), 5);
        let lens: Vec<usize> = pkts.iter().map(|p| p.len()).collect();
        assert_eq!(lens, vec![16, 16, 1212, 1212, 118]);
        let heads = [
            "8060FFFE00000BB8010203046742C01F",
            "8060FFFF00000BB80102030468CE3C80",
            "8060000000000BB8010203047C850001",
            "8060000100000BB8010203047C05C2C3",
            "80E0000200000BB8010203047C45898A",
        ];
        for (p, h) in pkts.iter().zip(heads) {
            let hex: String = p[..16].iter().map(|b| format!("{b:02X}")).collect();
            assert_eq!(hex, h);
        }
        assert_eq!(fnv1a64(&pkts.concat()), 0xCEF0980C0484355C);
    }
}
