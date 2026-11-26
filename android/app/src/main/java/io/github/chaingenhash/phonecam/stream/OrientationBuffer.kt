package io.github.chaingenhash.phonecam.stream

import kotlin.math.PI
import kotlin.math.acos
import kotlin.math.abs
import kotlin.math.atan
import kotlin.math.roundToInt
import kotlin.math.sin
import kotlin.math.sqrt

/**
 * Recent device orientation samples (unit quaternions, sensor clock = elapsedRealtimeNanos),
 * for pairing each video frame with the phone's attitude at its capture time.
 * Written by the sensor thread, read by the encoder thread. Pure; unit-tested.
 */
class OrientationBuffer(private val capacity: Int = 400) {
    private val ts = LongArray(capacity)
    private val q = FloatArray(capacity * 4)
    private var head = 0 // next write slot
    private var count = 0

    @Synchronized
    fun add(tsNs: Long, w: Float, x: Float, y: Float, z: Float) {
        // Samples are monotonic in practice; a late one is dropped to keep the ring ordered.
        if (count > 0 && tsNs <= ts[(head - 1 + capacity) % capacity]) return
        ts[head] = tsNs
        q[head * 4] = w; q[head * 4 + 1] = x; q[head * 4 + 2] = y; q[head * 4 + 3] = z
        head = (head + 1) % capacity
        if (count < capacity) count++
    }

    /** `[w,x,y,z]` x 32767 at [tsNs] (slerp), or null if no sample is within [MAX_GAP_NS] of it. */
    @Synchronized
    fun sampleAt(tsNs: Long): ShortArray? {
        if (count == 0) return null
        fun idx(i: Int) = (head - count + i + capacity) % capacity // i-th oldest
        // First sample with ts >= tsNs.
        var lo = 0
        var hi = count
        while (lo < hi) {
            val mid = (lo + hi) ushr 1
            if (ts[idx(mid)] < tsNs) lo = mid + 1 else hi = mid
        }
        val out = FloatArray(4)
        when {
            lo == 0 -> {
                val i = idx(0)
                if (ts[i] - tsNs > MAX_GAP_NS) return null
                System.arraycopy(q, i * 4, out, 0, 4)
            }
            lo == count -> {
                val i = idx(count - 1)
                if (tsNs - ts[i] > MAX_GAP_NS) return null
                System.arraycopy(q, i * 4, out, 0, 4)
            }
            else -> {
                val a = idx(lo - 1)
                val b = idx(lo)
                // Nearest neighbour must be close enough; between two close samples we interpolate.
                if (minOf(tsNs - ts[a], ts[b] - tsNs) > MAX_GAP_NS) return null
                val span = (ts[b] - ts[a]).toDouble()
                slerp(q, a * 4, b * 4, ((tsNs - ts[a]) / span).coerceIn(0.0, 1.0), out)
            }
        }
        return ShortArray(4) { (out[it] * 32767f).roundToInt().coerceIn(-32768, 32767).toShort() }
    }

    private fun slerp(q: FloatArray, a: Int, b: Int, t: Double, out: FloatArray) {
        var bw = q[b].toDouble(); var bx = q[b + 1].toDouble(); var by = q[b + 2].toDouble(); var bz = q[b + 3].toDouble()
        var dot = q[a] * bw + q[a + 1] * bx + q[a + 2] * by + q[a + 3] * bz
        if (dot < 0) { bw = -bw; bx = -bx; by = -by; bz = -bz; dot = -dot }
        val k0: Double
        val k1: Double
        if (dot > 0.9995) { // nearly parallel: lerp
            k0 = 1 - t; k1 = t
        } else {
            val th = acos(dot)
            val s = sin(th)
            k0 = sin((1 - t) * th) / s; k1 = sin(t * th) / s
        }
        val w = k0 * q[a] + k1 * bw
        val x = k0 * q[a + 1] + k1 * bx
        val y = k0 * q[a + 2] + k1 * by
        val z = k0 * q[a + 3] + k1 * bz
        val n = sqrt(w * w + x * x + y * y + z * z)
        out[0] = (w / n).toFloat(); out[1] = (x / n).toFloat(); out[2] = (y / n).toFloat(); out[3] = (z / n).toFloat()
    }

    companion object {
        const val MAX_GAP_NS = 50_000_000L
    }
}

/**
 * A frame's `presentationTimeUs` on the sensor clock (`elapsedRealtimeNanos`). Realtime frames
 * are already on it; monotonic ones are placed by their age against the monotonic clock.
 */
fun frameTsToSensorNs(framePtsUs: Long, frameRealtime: Boolean, monoNowNs: Long, realtimeNowNs: Long): Long =
    if (frameRealtime) framePtsUs * 1000L else realtimeNowNs - (monoNowNs - framePtsUs * 1000L)

/**
 * Horizontal field of view of the captured image. The capture is the largest [captureW]:[captureH]
 * (4:3) window of the active array, so a wider array loses width.
 */
fun hfovDeg(focalMm: Float, sensorWidthMm: Float, activeW: Int, activeH: Int, captureW: Int, captureH: Int): Float {
    val usedW = minOf(activeW.toDouble(), activeH.toDouble() * captureW / captureH)
    val widthMm = sensorWidthMm * usedW / activeW
    return (2 * atan(widthMm / 2 / focalMm) * 180 / PI).toFloat()
}

/** Exact [want], else the supported size closest in pixel count that is 4:3 with height >= [minHeight], else null. */
fun pickCaptureSize(supported: List<Pair<Int, Int>>, want: Pair<Int, Int>, minHeight: Int): Pair<Int, Int>? {
    if (want in supported) return want
    val target = want.first.toLong() * want.second
    return supported
        .filter { it.first * 3 == it.second * 4 && it.second >= minHeight }
        .minByOrNull { abs(it.first.toLong() * it.second - target) }
}

/**
 * [hfovDeg] when the camera reports its lens geometry, else null (some phones omit it; the
 * stream then runs without horizon lock instead of failing).
 */
fun lensHfovOrNull(
    focalMm: Float?, sensorWidthMm: Float?, activeW: Int?, activeH: Int?, captureW: Int, captureH: Int,
): Float? {
    if (focalMm == null || sensorWidthMm == null || activeW == null || activeH == null) return null
    return hfovDeg(focalMm, sensorWidthMm, activeW, activeH, captureW, captureH)
}
