package io.github.chaingenhash.phonecam.ready

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HorizonSupportTest {
    @Test
    fun noSensorMeansNotAvailable() = assertFalse(horizonLockAvailable(false, listOf(1440 to 1080)))

    @Test
    fun no4by3SizeMeansNotAvailable() = assertFalse(horizonLockAvailable(true, listOf(1280 to 720, 1920 to 1080)))

    @Test
    fun sensorAndSizeMeansAvailable() = assertTrue(horizonLockAvailable(true, listOf(1280 to 720, 1440 to 1080)))
}
