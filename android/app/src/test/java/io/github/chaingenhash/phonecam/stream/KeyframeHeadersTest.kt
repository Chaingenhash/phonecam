package io.github.chaingenhash.phonecam.stream

import io.github.chaingenhash.phonecam.rtp.AnnexB
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

class KeyframeHeadersTest {
    private val sc = byteArrayOf(0, 0, 0, 1)
    private val sps = byteArrayOf(0x67, 0x42, 0xC0.toByte(), 0x1F)
    private val pps = byteArrayOf(0x68, 0xCE.toByte(), 0x3C, 0x80.toByte())
    private val idr = byteArrayOf(0x65, 0x88.toByte(), 0x84.toByte(), 0x00, 0x21)
    private val aud = byteArrayOf(0x09, 0xF0.toByte())
    private val config = sc + sps + sc + pps

    private fun types(au: ByteArray) = AnnexB.splitNals(au).map { it[0].toInt() and 0x1F }

    @Test
    fun keyframeWithHeadersIsUnchanged() {
        val au = config + sc + idr
        val (out, prepended) = KeyframeHeaders.ensure(au, config)
        assertArrayEquals(au, out)
        assertEquals(false, prepended)
    }

    @Test
    fun bareIdrGetsCachedConfigPrepended() {
        val (out, prepended) = KeyframeHeaders.ensure(sc + idr, config)
        assertEquals(listOf(7, 8, 5), types(out))
        assertEquals(true, prepended)
    }

    @Test
    fun leadingAudIsDroppedSoSpsComesFirst() {
        val (out, _) = KeyframeHeaders.ensure(sc + aud + config + sc + idr, config)
        assertEquals(listOf(7, 8, 5), types(out))
        val (out2, _) = KeyframeHeaders.ensure(sc + aud + sc + idr, config)
        assertEquals(listOf(7, 8, 5), types(out2))
    }

    @Test
    fun bareIdrWithoutCachedConfigIsLeftAlone() {
        val (out, prepended) = KeyframeHeaders.ensure(sc + idr, null)
        assertEquals(listOf(5), types(out))
        assertEquals(false, prepended)
    }

    @Test
    fun nalTypeOfFirstNal() {
        assertEquals(7, KeyframeHeaders.firstNalType(config))
        assertEquals(-1, KeyframeHeaders.firstNalType(byteArrayOf(1, 2, 3)))
    }
}
