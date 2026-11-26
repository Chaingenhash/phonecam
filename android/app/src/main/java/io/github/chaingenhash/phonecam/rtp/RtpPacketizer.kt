package io.github.chaingenhash.phonecam.rtp

import kotlin.random.Random

/** H.264 RTP packetizer (RFC 6184): single NAL unit and FU-A modes. Mirrors receiver/src/packetize.rs. */
class RtpPacketizer(
    private val ssrc: Int,
    private val payloadType: Int = 96,
    private val maxPayload: Int = 1200,
    initialSeq: Int = Random.nextInt(0, 65536),
) {
    init {
        // FU-A needs 2 header bytes plus at least 1 byte of NAL body per packet.
        require(maxPayload >= 3) { "maxPayload must be at least 3, got $maxPayload" }
    }

    private var seq = initialSeq and 0xFFFF

    /** Marker bit is set only on the last packet; sequence advances once per packet. */
    fun packetize(accessUnitAnnexB: ByteArray, timestamp90k: Long, orientation: ShortArray? = null): List<ByteArray> {
        require(orientation == null || orientation.size == 4) { "orientation is w,x,y,z" }
        // RFC 8285 one-byte header: 4 + (1 id/len byte + 8 data + 3 pad) = 16 bytes per packet.
        val ext = if (orientation != null) EXT_BYTES else 0
        val maxPayload = maxPayload - ext
        val payloads = ArrayList<ByteArray>()
        for (nal in AnnexB.splitNals(accessUnitAnnexB)) {
            if (nal.size <= maxPayload) {
                payloads.add(nal)
                continue
            }
            val indicator = ((nal[0].toInt() and 0xE0) or 28)
            val type = nal[0].toInt() and 0x1F
            val chunk = maxPayload - 2
            var pos = 1
            while (pos < nal.size) {
                val len = minOf(chunk, nal.size - pos)
                var fu = type
                if (pos == 1) fu = fu or 0x80
                if (pos + len == nal.size) fu = fu or 0x40
                val p = ByteArray(2 + len)
                p[0] = indicator.toByte()
                p[1] = fu.toByte()
                System.arraycopy(nal, pos, p, 2, len)
                payloads.add(p)
                pos += len
            }
        }
        val ts = timestamp90k.toInt() // low 32 bits
        return payloads.mapIndexed { i, pl ->
            val p = ByteArray(12 + ext + pl.size)
            p[0] = (if (orientation != null) 0x90 else 0x80).toByte()
            p[1] = (((if (i == payloads.size - 1) 0x80 else 0) or payloadType)).toByte()
            p[2] = (seq shr 8).toByte()
            p[3] = seq.toByte()
            p[4] = (ts ushr 24).toByte()
            p[5] = (ts ushr 16).toByte()
            p[6] = (ts ushr 8).toByte()
            p[7] = ts.toByte()
            p[8] = (ssrc ushr 24).toByte()
            p[9] = (ssrc ushr 16).toByte()
            p[10] = (ssrc ushr 8).toByte()
            p[11] = ssrc.toByte()
            if (orientation != null) {
                p[12] = 0xBE.toByte(); p[13] = 0xDE.toByte(); p[14] = 0; p[15] = 3
                p[16] = 0x17 // ID 1, length 8 (encoded as 7)
                for (k in 0 until 4) {
                    p[17 + 2 * k] = (orientation[k].toInt() shr 8).toByte()
                    p[18 + 2 * k] = orientation[k].toByte()
                }
            }
            System.arraycopy(pl, 0, p, 12 + ext, pl.size)
            seq = (seq + 1) and 0xFFFF
            p
        }
    }

    private companion object {
        const val EXT_BYTES = 16
    }
}
