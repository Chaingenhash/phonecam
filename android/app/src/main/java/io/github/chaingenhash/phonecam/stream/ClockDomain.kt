package io.github.chaingenhash.phonecam.stream

/**
 * Which clock the encoder's `presentationTimeUs` (and so the RTP timestamps) is on.
 * SENSOR_INFO_TIMESTAMP_SOURCE is not reliable for that: on some phones it says
 * REALTIME while the encoder output is on monotonic (System.nanoTime), and the two
 * differ by the phone's accumulated deep sleep. So it is measured on the first frame.
 * Pure; unit-tested.
 */
internal object ClockDomain {
    /** A frame timestamp may run this far ahead of the clock it is on (vsync-adjusted timestamps). */
    const val MAX_AHEAD_US = 300_000L

    /**
     * True if [ptsUs] (a just-encoded frame) is on the realtime clock, false if on monotonic.
     * [monoUs] and [realtimeUs] are both clocks read now. The clock the frame is closest to wins,
     * as long as the frame is not more than [MAX_AHEAD_US] in its future; [guess] (the sensor's
     * timestamp source) when neither fits or both are equally close.
     */
    fun pickRealtime(ptsUs: Long, monoUs: Long, realtimeUs: Long, guess: Boolean): Boolean {
        val ageMono = monoUs - ptsUs
        val ageRt = realtimeUs - ptsUs
        val monoOk = ageMono >= -MAX_AHEAD_US
        val rtOk = ageRt >= -MAX_AHEAD_US
        return when {
            monoOk && rtOk -> {
                val (m, r) = Math.abs(ageMono) to Math.abs(ageRt)
                if (m == r) guess else r < m
            }
            rtOk -> true
            monoOk -> false
            else -> guess
        }
    }
}
