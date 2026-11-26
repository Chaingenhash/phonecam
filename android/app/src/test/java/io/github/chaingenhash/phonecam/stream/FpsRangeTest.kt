package io.github.chaingenhash.phonecam.stream

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FpsRangeTest {
    @Test
    fun exactFixedRangeIsSupported() {
        assertTrue(hasFixedFpsRange(listOf(15 to 30, 30 to 30), 30))
    }

    @Test
    fun variableRangeAloneIsNotAFixedRange() {
        assertFalse(hasFixedFpsRange(listOf(15 to 30, 24 to 24), 30))
    }

    @Test
    fun unknownRangesAreNotSupported() {
        assertFalse(hasFixedFpsRange(null, 30))
    }
}
