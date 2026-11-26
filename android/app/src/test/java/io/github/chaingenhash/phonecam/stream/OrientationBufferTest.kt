package io.github.chaingenhash.phonecam.stream

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.atan
import kotlin.math.cos
import kotlin.math.sin

class OrientationBufferTest {
    private val ms = 1_000_000L

    @Test
    fun interpolatesBetweenSamples() {
        val b = OrientationBuffer()
        // identity at t=0, 90 degrees about z at t=20 ms: halfway is 45 degrees.
        b.add(0, 1f, 0f, 0f, 0f)
        val h = (PI / 4).toFloat()
        b.add(20 * ms, cos(h), 0f, 0f, sin(h))
        val s = b.sampleAt(10 * ms)!!
        val q = (PI / 8)
        assertEquals(Math.round(cos(q) * 32767).toInt(), s[0].toInt())
        assertEquals(0, s[1].toInt())
        assertEquals(0, s[2].toInt())
        assertEquals(Math.round(sin(q) * 32767).toInt(), s[3].toInt())
    }

    @Test
    fun exactSampleAndSignFlipTakeShortestPath() {
        val b = OrientationBuffer()
        b.add(0, 1f, 0f, 0f, 0f)
        b.add(10 * ms, -1f, 0f, 0f, 0f) // same rotation, opposite sign
        val s = b.sampleAt(5 * ms)!!
        assertEquals(32767, s[0].toInt())
    }

    @Test
    fun nullWhenNoSampleWithin50ms() {
        val b = OrientationBuffer()
        assertNull(b.sampleAt(0))
        b.add(0, 1f, 0f, 0f, 0f)
        b.add(10 * ms, 1f, 0f, 0f, 0f)
        assertTrue(b.sampleAt(55 * ms) != null)
        assertNull(b.sampleAt(61 * ms))
        assertNull(b.sampleAt(-51 * ms))
    }

    @Test
    fun ringDropsOldest() {
        val b = OrientationBuffer(capacity = 3)
        for (i in 0 until 10) b.add(i * 100 * ms, 1f, 0f, 0f, 0f)
        assertNull(b.sampleAt(0))
        assertTrue(b.sampleAt(900 * ms) != null)
    }

    @Test
    fun sampleAtConvertsClocks() {
        // frame on realtime clock: pts is already elapsedRealtime
        assertEquals(5_000_000L, frameTsToSensorNs(5_000, true, 111_000_000L, 999_000_000L))
        // frame on monotonic: age against mono now, applied to realtime now
        // frame 20 ms old => realtimeNow - 20 ms
        assertEquals(980_000_000L, frameTsToSensorNs(80_000, false, 100_000_000L, 1_000_000_000L))
    }

    @Test
    fun hfovForFullWidth4by3() {
        val d = hfovDeg(5.0f, 6.4f, 4000, 3000, 1440, 1080)
        assertEquals(2 * atan(3.2 / 5.0) * 180 / PI, d.toDouble(), 0.05)
        assertEquals(65.2, d.toDouble(), 0.1)
    }

    @Test
    fun hfovCropsWiderActiveArray() {
        // 4:3 crop of a 4000x2250 (16:9) array: width used is 3000 of 4000.
        val d = hfovDeg(5.0f, 6.4f, 4000, 2250, 1440, 1080)
        assertEquals(2 * atan(3.2 * 0.75 / 5.0) * 180 / PI, d.toDouble(), 0.05)
        assertTrue(abs(d - 65.2f) > 5)
    }

    @Test
    fun pickCaptureSizeExactOrNearest4by3OrNull() {
        val sup = listOf(1920 to 1080, 1440 to 1080, 1280 to 960, 640 to 480)
        assertEquals(1440 to 1080, pickCaptureSize(sup, 1440 to 1080, 720))
        assertEquals(1280 to 960, pickCaptureSize(sup - (1440 to 1080), 1440 to 1080, 720))
        assertNull(pickCaptureSize(listOf(1920 to 1080, 640 to 480), 1440 to 1080, 720))
    }

    @Test
    fun lensHfovNullWhenGeometryMissing() {
        assertEquals(null, lensHfovOrNull(null, 6.4f, 4000, 3000, 1440, 1080))
        assertEquals(null, lensHfovOrNull(5.0f, null, 4000, 3000, 1440, 1080))
        assertEquals(null, lensHfovOrNull(5.0f, 6.4f, null, null, 1440, 1080))
        assertEquals(hfovDeg(5.0f, 6.4f, 4000, 3000, 1440, 1080), lensHfovOrNull(5.0f, 6.4f, 4000, 3000, 1440, 1080)!!, 1e-4f)
    }
}
