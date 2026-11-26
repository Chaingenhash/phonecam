//! RFC 6184 H.264 depacketizer with loss gating.
//!
//! Frames are emitted only when complete. Any loss forces a wait for the next
//! IDR so the decoder never sees a broken reference chain.

use crate::rtp::RtpPacket;
use std::collections::HashMap;

/// RTP payload type the sender uses for H.264.
pub const PAYLOAD_TYPE: u8 = 96;
const START_CODE: [u8; 4] = [0, 0, 0, 1];
/// Upper bound on packets buffered for one frame; beyond it the frame is junk.
const MAX_FRAME_PACKETS: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct AccessUnit {
    /// Annex-B, `00 00 00 01` before each NAL.
    pub data: Vec<u8>,
    pub timestamp: u32,
    pub is_idr: bool,
    /// Orientation from the first packet of the frame that carried it.
    pub orientation: Option<[i16; 4]>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DepacketizerStats {
    pub packets: u64,
    /// Missing sequence numbers (gaps), wrapping-aware.
    pub lost: u64,
    pub frames_emitted: u64,
    pub frames_dropped: u64,
}

struct Frame {
    timestamp: u32,
    /// seq -> (marker, payload)
    packets: HashMap<u16, (bool, Vec<u8>)>,
    marker_seq: Option<u16>,
    orientation: Option<[i16; 4]>,
}

pub struct Depacketizer {
    ssrc: Option<u32>,
    need_idr: bool,
    /// Marker seq of the last finished frame; None when continuity is unknown
    /// (start, SSRC change, or after an incomplete frame lost its marker).
    prev_end: Option<u16>,
    /// Timestamp of the last frame emitted or dropped.
    last_done_ts: Option<u32>,
    frame: Option<Frame>,
    stats: DepacketizerStats,
}

impl Default for Depacketizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Depacketizer {
    pub fn new() -> Self {
        Depacketizer {
            ssrc: None,
            need_idr: true,
            prev_end: None,
            last_done_ts: None,
            frame: None,
            stats: DepacketizerStats::default(),
        }
    }

    pub fn stats(&self) -> DepacketizerStats {
        self.stats
    }

    /// Drops everything until the next self-contained IDR, e.g. after the
    /// decoder rejected an access unit and its references can't be trusted.
    pub fn require_idr(&mut self) {
        self.need_idr = true;
    }

    fn reset(&mut self) {
        self.need_idr = true;
        self.prev_end = None;
        self.last_done_ts = None;
        self.frame = None;
    }

    /// Drops the frame in progress, which never completed.
    fn drop_incomplete(&mut self) {
        let Some(f) = self.frame.take() else { return };
        self.stats.frames_dropped += 1;
        self.need_idr = true;
        self.last_done_ts = Some(f.timestamp);
        // Anchor on any held packet; offsets are relative so wrapping is safe.
        let Some(&anchor) = f.packets.keys().next() else {
            self.prev_end = None;
            return;
        };
        let off = |s: u16| s.wrapping_sub(anchor) as i16;
        let min = f
            .packets
            .keys()
            .copied()
            .min_by_key(|&s| off(s))
            .unwrap_or(anchor);
        let max = f
            .packets
            .keys()
            .copied()
            .max_by_key(|&s| off(s))
            .unwrap_or(anchor);
        let span = off(max) as i64 - off(min) as i64 + 1;
        self.stats.lost += (span - f.packets.len() as i64).max(0) as u64;
        if let Some(p) = self.prev_end {
            let gap = min.wrapping_sub(p.wrapping_add(1)) as i16;
            if gap > 0 {
                self.stats.lost += gap as u64;
            }
        }
        self.prev_end = f.marker_seq.map(|_| max);
    }

    pub fn push(&mut self, pkt: &RtpPacket) -> Option<AccessUnit> {
        self.stats.packets += 1;
        if pkt.payload_type != PAYLOAD_TYPE {
            return None;
        }
        if self.ssrc != Some(pkt.ssrc) {
            self.reset();
            self.ssrc = Some(pkt.ssrc);
        }

        let ts = pkt.timestamp;
        // Late: not newer than the last finished frame.
        if let Some(done) = self.last_done_ts {
            if (ts.wrapping_sub(done) as i32) <= 0 {
                return None;
            }
        }
        // Older than the frame being assembled.
        if let Some(f) = &self.frame {
            if (ts.wrapping_sub(f.timestamp) as i32) < 0 {
                return None;
            }
        }

        if self.frame.as_ref().is_none_or(|f| f.timestamp != ts) {
            self.drop_incomplete();
            self.frame = Some(Frame {
                timestamp: ts,
                packets: HashMap::new(),
                marker_seq: None,
                orientation: None,
            });
        }

        let frame = self.frame.as_mut()?;
        frame
            .packets
            .insert(pkt.seq, (pkt.marker, pkt.payload.to_vec()));
        if frame.orientation.is_none() {
            frame.orientation = pkt.orientation;
        }
        if pkt.marker {
            frame.marker_seq = Some(pkt.seq);
        }
        if frame.packets.len() > MAX_FRAME_PACKETS {
            self.drop_incomplete();
            return None;
        }
        // The marker packet may have arrived before its predecessors.
        let marker_seq = frame.marker_seq?;
        if !is_contiguous(frame, marker_seq) || !edges_are_nal_boundaries(frame, marker_seq) {
            return None;
        }

        let frame = self.frame.take()?;
        self.last_done_ts = Some(ts);
        let first = marker_seq.wrapping_sub(frame.packets.len() as u16 - 1);
        let mut prev_end = self.prev_end.replace(marker_seq);

        // Continuity with the previous frame: a hole means lost packets. The
        // hole may be whole frames (the sender drops queued P frames, then
        // sends a keyframe), so don't drop this frame outright: treat
        // continuity as unknown and let a self-contained IDR resync below.
        if let Some(p) = prev_end {
            let gap = first.wrapping_sub(p.wrapping_add(1)) as i16;
            if gap != 0 {
                if gap > 0 {
                    self.stats.lost += gap as u64;
                }
                self.need_idr = true;
                prev_end = None;
            }
        }
        let Some((data, is_idr)) = reassemble(&frame) else {
            self.stats.frames_dropped += 1;
            self.need_idr = true;
            return None;
        };
        if self.need_idr {
            // Without known continuity a leading hole is undetectable, so
            // insist on a self-contained IDR access unit starting with SPS.
            let ok = is_idr && (prev_end.is_some() || data.get(4).is_some_and(|b| b & 0x1F == 7));
            if !ok {
                self.stats.frames_dropped += 1;
                return None;
            }
        }
        self.need_idr = false;
        self.stats.frames_emitted += 1;
        Some(AccessUnit {
            data,
            timestamp: ts,
            is_idr,
            orientation: frame.orientation,
        })
    }
}

/// True when the held packets form a contiguous seq run ending at `marker_seq`.
fn is_contiguous(frame: &Frame, marker_seq: u16) -> bool {
    let n = frame.packets.len();
    // Every packet must lie at or before the marker, within n of it.
    let mut min_back = 0u16;
    for &s in frame.packets.keys() {
        let back = marker_seq.wrapping_sub(s);
        if back as usize >= n {
            return false;
        }
        min_back = min_back.max(back);
    }
    min_back as usize == n - 1
}

/// A contiguous run can still be a tail (earlier packets reordered behind the
/// marker): the first packet must begin a NAL and the marker packet end one.
fn edges_are_nal_boundaries(frame: &Frame, marker_seq: u16) -> bool {
    let n = frame.packets.len() as u16;
    let first = marker_seq.wrapping_sub(n - 1);
    let begins = |p: &[u8]| match p.first().map(|b| b & 0x1F) {
        Some(28) => p.get(1).is_some_and(|h| h & 0x80 != 0),
        Some(_) => true,
        None => false,
    };
    let ends = |p: &[u8]| match p.first().map(|b| b & 0x1F) {
        Some(28) => p.get(1).is_some_and(|h| h & 0x40 != 0),
        Some(_) => true,
        None => false,
    };
    let first_ok = frame.packets.get(&first).is_some_and(|(_, p)| begins(p));
    let last_ok = frame.packets.get(&marker_seq).is_some_and(|(_, p)| ends(p));
    first_ok && last_ok
}

fn push_nal(out: &mut Vec<u8>, nal: &[u8], is_idr: &mut bool) {
    if nal[0] & 0x1F == 5 {
        *is_idr = true;
    }
    out.extend_from_slice(&START_CODE);
    out.extend_from_slice(nal);
}

/// Returns None if the frame contains anything malformed.
fn reassemble(frame: &Frame) -> Option<(Vec<u8>, bool)> {
    let marker_seq = frame
        .packets
        .iter()
        .find(|(_, (m, _))| *m)
        .map(|(s, _)| *s)?;
    let n = frame.packets.len() as u16;
    let first = marker_seq.wrapping_sub(n - 1);

    let mut out = Vec::new();
    let mut is_idr = false;
    let mut fu: Option<Vec<u8>> = None;
    for i in 0..n {
        let payload = &frame.packets.get(&first.wrapping_add(i))?.1;
        let first_byte = *payload.first()?;
        match first_byte & 0x1F {
            1..=23 => {
                if fu.is_some() {
                    return None;
                }
                push_nal(&mut out, payload, &mut is_idr);
            }
            24 => {
                if fu.is_some() {
                    return None;
                }
                let mut rest = &payload[1..];
                if rest.is_empty() {
                    return None;
                }
                while !rest.is_empty() {
                    if rest.len() < 2 {
                        return None;
                    }
                    let size = u16::from_be_bytes([rest[0], rest[1]]) as usize;
                    rest = &rest[2..];
                    if size == 0 || size > rest.len() {
                        return None;
                    }
                    push_nal(&mut out, &rest[..size], &mut is_idr);
                    rest = &rest[size..];
                }
            }
            28 => {
                if payload.len() < 2 {
                    return None;
                }
                let fu_hdr = payload[1];
                let (start, end) = (fu_hdr & 0x80 != 0, fu_hdr & 0x40 != 0);
                if start {
                    if fu.is_some() {
                        return None;
                    }
                    let mut nal = vec![(first_byte & 0xE0) | (fu_hdr & 0x1F)];
                    nal.extend_from_slice(&payload[2..]);
                    fu = Some(nal);
                } else {
                    fu.as_mut()?.extend_from_slice(&payload[2..]);
                }
                if end {
                    push_nal(&mut out, &fu.take()?, &mut is_idr);
                }
            }
            _ => return None,
        }
    }
    if fu.is_some() || out.is_empty() {
        return None;
    }
    Some((out, is_idr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packetize::packetize;

    fn nal(header: u8, len: usize) -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1, header];
        v.extend((0..len - 1).map(|i| (i % 251) as u8 + 1));
        v
    }

    fn idr_au() -> Vec<u8> {
        let mut au = nal(0x67, 10);
        au.extend(nal(0x68, 5));
        au.extend(nal(0x65, 100));
        au
    }

    fn idr_big() -> Vec<u8> {
        let mut au = nal(0x67, 10);
        au.extend(nal(0x65, 3000));
        au
    }

    fn feed(d: &mut Depacketizer, pkts: &[Vec<u8>]) -> Vec<AccessUnit> {
        pkts.iter()
            .filter_map(|p| d.push(&RtpPacket::parse(p).unwrap()))
            .collect()
    }

    #[test]
    fn single_nal_frame_roundtrip() {
        let au = idr_au();
        let mut seq = 0;
        let pkts = packetize(&au, &mut seq, 1000, 1);
        let mut d = Depacketizer::new();
        let out = feed(&mut d, &pkts);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, au);
        assert_eq!(out[0].timestamp, 1000);
        assert!(out[0].is_idr);
        assert_eq!(d.stats().frames_emitted, 1);
    }

    /// Rewrites a plain RTP packet to carry the orientation extension.
    fn with_orientation(pkt: &[u8], o: [i16; 4]) -> Vec<u8> {
        let mut out = pkt[..12].to_vec();
        out[0] |= 0x10;
        out.extend_from_slice(&[0xBE, 0xDE, 0x00, 0x03, 0x17]);
        for v in o {
            out.extend_from_slice(&v.to_be_bytes());
        }
        out.extend_from_slice(&[0, 0, 0]);
        out.extend_from_slice(&pkt[12..]);
        out
    }

    #[test]
    fn orientation_from_any_packet_of_the_au() {
        let mut au = nal(0x67, 10);
        au.extend(nal(0x65, 3000));
        let mut seq = 0;
        let mut pkts = packetize(&au, &mut seq, 1000, 1);
        assert!(pkts.len() >= 3);
        let o = [100, -200, 300, -400];
        pkts[1] = with_orientation(&pkts[1], o);
        let mut d = Depacketizer::new();
        let out = feed(&mut d, &pkts);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].orientation, Some(o));

        let mut seq = 0;
        let plain = packetize(&au, &mut seq, 1000, 1);
        let mut d = Depacketizer::new();
        let out = feed(&mut d, &plain);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].orientation, None);
    }

    #[test]
    fn fu_a_reassembly() {
        let mut au = nal(0x67, 10);
        au.extend(nal(0x68, 5));
        au.extend(nal(0x65, 5000));
        let mut seq = 0;
        let pkts = packetize(&au, &mut seq, 1000, 1);
        assert!(pkts.len() >= 5);
        let mut d = Depacketizer::new();
        let out = feed(&mut d, &pkts);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, au);
    }

    #[test]
    fn reorder_within_frame() {
        let mut au = nal(0x67, 10);
        au.extend(nal(0x68, 5));
        au.extend(nal(0x65, 5000));
        let mut seq = 0;
        let mut pkts = packetize(&au, &mut seq, 1000, 1);
        let n = pkts.len();
        pkts.swap(0, 3);
        pkts.swap(1, n - 1);
        pkts.swap(2, 3);
        let mut d = Depacketizer::new();
        let out = feed(&mut d, &pkts);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, au);
        assert_eq!(d.stats().lost, 0);
    }

    #[test]
    fn loss_drops_until_idr() {
        let mut seq = 0;
        let mut idr = nal(0x67, 10);
        idr.extend(nal(0x65, 3000));
        let p = nal(0x41, 3000);
        let mut d = Depacketizer::new();
        let mut out = Vec::new();
        out.extend(feed(&mut d, &packetize(&idr, &mut seq, 1000, 1)));
        out.extend(feed(&mut d, &packetize(&p, &mut seq, 2000, 1)));
        let mut broken = packetize(&p, &mut seq, 3000, 1);
        broken.remove(1);
        out.extend(feed(&mut d, &broken));
        out.extend(feed(&mut d, &packetize(&p, &mut seq, 4000, 1)));
        out.extend(feed(&mut d, &packetize(&idr, &mut seq, 5000, 1)));
        let ts: Vec<u32> = out.iter().map(|a| a.timestamp).collect();
        assert_eq!(ts, vec![1000, 2000, 5000]);
        assert_eq!(d.stats().frames_dropped, 2);
        assert_eq!(d.stats().lost, 1);
    }

    #[test]
    fn first_frame_must_be_idr() {
        let mut seq = 0;
        let p = nal(0x41, 100);
        let mut d = Depacketizer::new();
        assert!(feed(&mut d, &packetize(&p, &mut seq, 1000, 1)).is_empty());
        assert!(feed(&mut d, &packetize(&p, &mut seq, 2000, 1)).is_empty());
        let out = feed(&mut d, &packetize(&idr_au(), &mut seq, 3000, 1));
        assert_eq!(out.len(), 1);
        assert!(out[0].is_idr);
        let out = feed(&mut d, &packetize(&p, &mut seq, 4000, 1));
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn seq_wraparound_is_not_loss() {
        let mut seq = 65530;
        let mut d = Depacketizer::new();
        let mut out = feed(&mut d, &packetize(&idr_big(), &mut seq, 1000, 1));
        out.extend(feed(
            &mut d,
            &packetize(&nal(0x41, 3000), &mut seq, 2000, 1),
        ));
        out.extend(feed(
            &mut d,
            &packetize(&nal(0x41, 3000), &mut seq, 3000, 1),
        ));
        assert_eq!(out.len(), 3);
        assert!(seq < 100, "seq should have wrapped, got {seq}");
        assert_eq!(d.stats().lost, 0);
    }

    #[test]
    fn ssrc_change_resyncs() {
        let mut d = Depacketizer::new();
        let mut seq = 500;
        assert_eq!(
            feed(&mut d, &packetize(&idr_au(), &mut seq, 9000, 1)).len(),
            1
        );
        assert_eq!(
            feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 12000, 1)).len(),
            1
        );
        let mut seq = 0;
        let p = nal(0x41, 50);
        assert!(feed(&mut d, &packetize(&p, &mut seq, 0, 2)).is_empty());
        let out = feed(&mut d, &packetize(&idr_au(), &mut seq, 3000, 2));
        assert_eq!(out.len(), 1);
        assert!(out[0].is_idr);
    }

    #[test]
    fn late_packet_discarded() {
        let mut seq = 0;
        let mut d = Depacketizer::new();
        let first = packetize(&idr_au(), &mut seq, 1000, 1);
        assert_eq!(feed(&mut d, &first).len(), 1);
        assert_eq!(
            feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 2000, 1)).len(),
            1
        );
        assert!(feed(&mut d, &first).is_empty());
        assert_eq!(d.stats().frames_emitted, 2);
    }

    fn good_stream() -> (Depacketizer, u16) {
        let mut d = Depacketizer::new();
        let mut seq = 100;
        assert_eq!(
            feed(&mut d, &packetize(&idr_big(), &mut seq, 1000, 1)).len(),
            1
        );
        (d, seq)
    }

    #[test]
    fn reorder_in_later_frame_is_not_loss() {
        let (mut d, mut seq) = good_stream();
        let mut p = packetize(&nal(0x41, 3000), &mut seq, 2000, 1);
        p.swap(0, 1);
        let mut out = feed(&mut d, &p);
        out.extend(feed(
            &mut d,
            &packetize(&nal(0x41, 3000), &mut seq, 3000, 1),
        ));
        assert_eq!(out.len(), 2);
        assert_eq!(d.stats().lost, 0);
        assert_eq!(d.stats().frames_dropped, 0);
    }

    #[test]
    fn idr_missing_leading_packet_is_dropped() {
        let (mut d, mut seq) = good_stream();
        let mut broken = packetize(&idr_au(), &mut seq, 2000, 1);
        broken.remove(0); // SPS
        assert!(feed(&mut d, &broken).is_empty());
        assert_eq!(d.stats().lost, 1);
        assert_eq!(
            feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 3000, 1)).len(),
            0
        );
        let out = feed(&mut d, &packetize(&idr_au(), &mut seq, 4000, 1));
        assert_eq!(out.len(), 1);
        assert!(out[0].is_idr);
    }

    #[test]
    fn first_frame_without_sps_is_dropped() {
        let mut d = Depacketizer::new();
        let mut seq = 0;
        assert!(feed(&mut d, &packetize(&nal(0x65, 100), &mut seq, 1000, 1)).is_empty());
        assert_eq!(
            feed(&mut d, &packetize(&idr_au(), &mut seq, 2000, 1)).len(),
            1
        );
    }

    #[test]
    fn marker_packet_loss_drops_frame() {
        let (mut d, mut seq) = good_stream();
        let mut broken = packetize(&nal(0x41, 3000), &mut seq, 2000, 1);
        broken.pop();
        assert!(feed(&mut d, &broken).is_empty());
        assert!(feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 3000, 1)).is_empty());
        assert_eq!(d.stats().frames_dropped, 2);
        assert_eq!(
            feed(&mut d, &packetize(&idr_au(), &mut seq, 4000, 1)).len(),
            1
        );
    }

    #[test]
    fn whole_frame_loss_requires_idr() {
        let (mut d, mut seq) = good_stream();
        assert_eq!(
            feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 2000, 1)).len(),
            1
        );
        let _lost = packetize(&nal(0x41, 50), &mut seq, 3000, 1);
        assert!(feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 4000, 1)).is_empty());
        assert_eq!(d.stats().lost, 1);
        assert!(feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 5000, 1)).is_empty());
        let out = feed(&mut d, &packetize(&idr_au(), &mut seq, 6000, 1));
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn idr_after_whole_frame_gap_resyncs() {
        // The phone's send queue drops whole P access units after their seqs
        // were assigned, then sends a keyframe: that IDR must resync at once.
        let (mut d, mut seq) = good_stream(); // IDR@1000
        let _dropped = packetize(&nal(0x41, 3000), &mut seq, 2000, 1);
        let _dropped = packetize(&nal(0x41, 3000), &mut seq, 3000, 1);
        let mut out = feed(&mut d, &packetize(&idr_big(), &mut seq, 4000, 1));
        out.extend(feed(
            &mut d,
            &packetize(&nal(0x41, 3000), &mut seq, 5000, 1),
        ));
        let ts: Vec<u32> = out.iter().map(|a| a.timestamp).collect();
        assert_eq!(ts, vec![4000, 5000]);
        assert!(out[0].is_idr);
        assert!(d.stats().lost > 0);
    }

    #[test]
    fn require_idr_drops_p_frames_until_idr() {
        let (mut d, mut seq) = good_stream();
        d.require_idr();
        assert!(feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 2000, 1)).is_empty());
        let out = feed(&mut d, &packetize(&idr_au(), &mut seq, 3000, 1));
        assert_eq!(out.len(), 1);
        assert_eq!(
            feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 4000, 1)).len(),
            1
        );
    }

    #[test]
    fn idr_without_sps_after_gap_is_dropped() {
        let (mut d, mut seq) = good_stream();
        let _dropped = packetize(&nal(0x41, 50), &mut seq, 2000, 1);
        assert!(feed(&mut d, &packetize(&nal(0x65, 100), &mut seq, 3000, 1)).is_empty());
        assert!(feed(&mut d, &packetize(&nal(0x41, 50), &mut seq, 4000, 1)).is_empty());
    }

    #[test]
    fn malformed_payloads_never_panic() {
        let mut d = Depacketizer::new();
        for (i, payload) in [
            vec![],
            vec![0x1C],
            vec![0x1C, 0x00],
            vec![0x1C, 0x40, 1],
            vec![0x18],
            vec![0x18, 0xFF, 0xFF, 1],
            vec![0x00],
            vec![0x19, 1, 2],
            vec![0x1F, 1],
        ]
        .into_iter()
        .enumerate()
        {
            let p = RtpPacket {
                marker: true,
                payload_type: 96,
                seq: i as u16,
                timestamp: i as u32 + 1,
                ssrc: 1,
                payload: &payload,
                orientation: None,
            };
            assert!(d.push(&p).is_none());
        }
    }

    #[test]
    fn other_payload_types_ignored() {
        let mut d = Depacketizer::new();
        let p = RtpPacket {
            marker: true,
            payload_type: 111,
            seq: 0,
            timestamp: 1,
            ssrc: 1,
            payload: &[0x65, 1],
            orientation: None,
        };
        assert!(d.push(&p).is_none());
        assert_eq!(d.stats().packets, 1);
        assert_eq!(d.stats().frames_dropped, 0);
    }
}
