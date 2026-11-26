package io.github.chaingenhash.phonecam.stream

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ClockDomainTest {
    // The phone slept 2.2 h in total: realtime is that far ahead of monotonic.
    private val mono = 50_000_000_000L
    private val sleep = 7_978_485_000L
    private val rt = mono + sleep

    @Test
    fun monotonicPtsIsDetectedEvenWhenTheSensorSaysRealtime() {
        val pts = mono - 40_000 // encoded 40 ms after capture
        assertFalse(ClockDomain.pickRealtime(pts, monoUs = mono, realtimeUs = rt, guess = true))
    }

    @Test
    fun realtimePtsIsDetected() {
        val pts = rt - 40_000
        assertTrue(ClockDomain.pickRealtime(pts, monoUs = mono, realtimeUs = rt, guess = false))
    }

    @Test
    fun ptsSlightlyAheadOfTheClockStillCounts() {
        // Timestamps a little in the future (vsync-adjusted) are within tolerance.
        val pts = mono + 100_000
        assertFalse(ClockDomain.pickRealtime(pts, monoUs = mono, realtimeUs = rt, guess = true))
    }

    @Test
    fun ptsFarAheadOfBothClocksKeepsTheGuess() {
        val pts = rt + 60_000_000
        assertTrue(ClockDomain.pickRealtime(pts, monoUs = mono, realtimeUs = rt, guess = true))
        assertFalse(ClockDomain.pickRealtime(pts, monoUs = mono, realtimeUs = rt, guess = false))
    }

    @Test
    fun aheadOfMonotonicButBehindRealtimeIsRealtime() {
        // pts 1 s ahead of monotonic cannot be monotonic; 2.2 h behind realtime can be.
        val pts = mono + 1_000_000
        assertTrue(ClockDomain.pickRealtime(pts, monoUs = mono, realtimeUs = rt, guess = false))
    }

    @Test
    fun noDeepSleepYetKeepsTheGuessWhenBothAreEqual() {
        val pts = mono - 30_000
        assertTrue(ClockDomain.pickRealtime(pts, monoUs = mono, realtimeUs = mono, guess = true))
        assertFalse(ClockDomain.pickRealtime(pts, monoUs = mono, realtimeUs = mono, guess = false))
    }

    @Test
    fun phoneClockSwitchesDomainAndName() {
        val c = PhoneClock(true)
        assertEquals("realtime", c.name)
        c.realtime = false
        assertEquals("monotonic", c.name)
    }
}
