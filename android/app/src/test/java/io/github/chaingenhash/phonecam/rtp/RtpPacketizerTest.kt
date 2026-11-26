package io.github.chaingenhash.phonecam.rtp

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class RtpPacketizerTest {
    private fun nalAu(header: Int, len: Int): ByteArray {
        val b = ByteArray(4 + len)
        b[3] = 1
        b[4] = header.toByte()
        for (i in 1 until len) b[4 + i] = ((i % 251) + 1).toByte()
        return b
    }

    private fun u8(p: ByteArray, i: Int) = p[i].toInt() and 0xFF
    private fun seq(p: ByteArray) = (u8(p, 2) shl 8) or u8(p, 3)
    private fun ts(p: ByteArray) =
        (u8(p, 4).toLong() shl 24) or (u8(p, 5).toLong() shl 16) or (u8(p, 6).toLong() shl 8) or u8(p, 7).toLong()

    @Test
    fun smallNalsAreSinglePackets() {
        val au = nalAu(0x67, 10) + nalAu(0x68, 5) + nalAu(0x65, 100)
        val pkts = RtpPacketizer(ssrc = 0x11223344, initialSeq = 7).packetize(au, 90000)
        assertEquals(3, pkts.size)
        pkts.forEachIndexed { i, p ->
            assertEquals(0x80, u8(p, 0))
            assertEquals(if (i == 2) 0xE0 else 0x60, u8(p, 1))
            assertEquals(7 + i, seq(p))
            assertEquals(90000L, ts(p))
        }
        assertEquals(0x67, u8(pkts[0], 12))
        assertEquals(12 + 10, pkts[0].size)
    }

    @Test
    fun largeNalIsFuA() {
        val nal = ByteArray(3000) { if (it == 0) 0x65 else ((it % 251) + 1).toByte() }
        val au = byteArrayOf(0, 0, 0, 1) + nal
        val pkts = RtpPacketizer(ssrc = 1, initialSeq = 0).packetize(au, 1)
        assertEquals(3, pkts.size)
        val frags = ArrayList<Byte>()
        pkts.forEachIndexed { i, p ->
            assertEquals(0x7C, u8(p, 12))
            val fu = when (i) { 0 -> 0x85; 2 -> 0x45; else -> 0x05 }
            assertEquals(fu, u8(p, 13))
            assertEquals(i == 2, (u8(p, 1) and 0x80) != 0)
            assertEquals(true, p.size - 12 <= 1200)
            for (k in 14 until p.size) frags.add(p[k])
        }
        assertArrayEquals(nal.copyOfRange(1, nal.size), frags.toByteArray())
    }

    @Test
    fun seqWrapsAt65536() {
        val au = nalAu(0x67, 10) + nalAu(0x68, 5)
        val pkts = RtpPacketizer(ssrc = 1, initialSeq = 65535).packetize(au, 1)
        assertEquals(listOf(65535, 0), pkts.map { seq(it) })
    }

    @Test
    fun nalOfExactly1200IsSingle() {
        val pk = RtpPacketizer(ssrc = 1, initialSeq = 0)
        assertEquals(1, pk.packetize(nalAu(0x41, 1200), 1).size)
        assertEquals(2, pk.packetize(nalAu(0x41, 1201), 1).size)
    }

    private fun hex(b: ByteArray, n: Int) = (0 until n).joinToString("") { "%02X".format(b[it]) }

    private fun fnv1a64(data: ByteArray): Long {
        var h = -3750763034362895579L // 0xcbf29ce484222325
        for (b in data) {
            h = h xor (b.toLong() and 0xFF)
            h *= 0x100000001b3L
        }
        return h
    }

    // Same vector as receiver/src/packetize.rs `packetizer_matches_kotlin_vector`.
    @Test
    fun matchesRustVector() {
        fun b(vararg v: Int) = ByteArray(v.size) { v[it].toByte() }
        val au = b(0, 0, 0, 1, 0x67, 0x42, 0xC0, 0x1F) +
            b(0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80) +
            b(0, 0, 0, 1, 0x65) +
            ByteArray(2500) { (it % 251).toByte() }
        val pkts = RtpPacketizer(ssrc = 0x01020304, payloadType = 96, initialSeq = 65534)
            .packetize(au, 3000)
        assertEquals(5, pkts.size)
        assertEquals(listOf(16, 16, 1212, 1212, 118), pkts.map { it.size })
        val heads = listOf(
            "8060FFFE00000BB8010203046742C01F",
            "8060FFFF00000BB80102030468CE3C80",
            "8060000000000BB8010203047C850001",
            "8060000100000BB8010203047C05C2C3",
            "80E0000200000BB8010203047C45898A",
        )
        assertEquals(heads, pkts.map { hex(it, 16) })
        val all = pkts.fold(ByteArray(0)) { a, p -> a + p }
        assertEquals(0xCEF0980C0484355CuL.toLong(), fnv1a64(all))
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsPayloadTooSmallForFuA() {
        RtpPacketizer(ssrc = 1, maxPayload = 2)
    }

    @Test
    fun smallestPayloadStillFragments() {
        val au = nalAu(0x65, 5)
        val pkts = RtpPacketizer(ssrc = 1, maxPayload = 3, initialSeq = 0).packetize(au, 0)
        // 4 body bytes after the NAL header, 1 per FU-A packet.
        assertEquals(4, pkts.size)
    }

    @Test
    fun extensionOnEveryPacket() {
        val au = nalAu(0x65, 2500) // 3 FU-A packets at 1200 - 12
        val o = shortArrayOf(32767, -2, 300, -32768)
        val plain = RtpPacketizer(ssrc = 1, initialSeq = 0).packetize(au, 90000)
        val pkts = RtpPacketizer(ssrc = 1, initialSeq = 0).packetize(au, 90000, o)
        assertEquals(3, pkts.size)
        val rebuilt = java.io.ByteArrayOutputStream()
        pkts.forEachIndexed { i, p ->
            assertEquals(0x90, u8(p, 0))
            assertEquals(if (i == 2) 0xE0 else 0x60, u8(p, 1))
            assertEquals(i, seq(p))
            assertEquals(
                listOf(0xBE, 0xDE, 0, 3, 0x17, 0x7F, 0xFF, 0xFF, 0xFE, 0x01, 0x2C, 0x80, 0x00, 0, 0, 0),
                (12 until 28).map { u8(p, it) },
            )
            assertTrue(p.size <= plain[0].size) // the extension comes out of the payload budget
            rebuilt.write(p, 28 + 2, p.size - 28 - 2)
        }
        val orig = nalAu(0x65, 2500)
        assertArrayEquals(orig.copyOfRange(5, orig.size), rebuilt.toByteArray())
    }

    @Test
    fun noExtensionWithoutOrientation() {
        val au = nalAu(0x65, 2500) + nalAu(0x41, 20)
        val a = RtpPacketizer(ssrc = 9, initialSeq = 5).packetize(au, 1234)
        val b = RtpPacketizer(ssrc = 9, initialSeq = 5).packetize(au, 1234, null)
        assertEquals(a.size, b.size)
        a.indices.forEach { assertArrayEquals(a[it], b[it]) }
        assertEquals(0x80, u8(a[0], 0))
    }
}
