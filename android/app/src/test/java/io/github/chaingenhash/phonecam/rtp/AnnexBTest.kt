package io.github.chaingenhash.phonecam.rtp

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

class AnnexBTest {
    private fun bytes(vararg v: Int) = ByteArray(v.size) { v[it].toByte() }

    @Test
    fun splitsMixedStartCodes() {
        val au = bytes(0, 0, 0, 1, 0x67, 0xAA, 0, 0, 1, 0x68, 0xBB, 0, 0, 0, 1, 0x65, 0xCC)
        val nals = AnnexB.splitNals(au)
        assertEquals(3, nals.size)
        assertArrayEquals(bytes(0x67, 0xAA), nals[0])
        assertArrayEquals(bytes(0x68, 0xBB), nals[1])
        assertArrayEquals(bytes(0x65, 0xCC), nals[2])
    }

    @Test
    fun noStartCodeYieldsNothing() {
        assertEquals(0, AnnexB.splitNals(bytes(1, 2, 3)).size)
    }
}
