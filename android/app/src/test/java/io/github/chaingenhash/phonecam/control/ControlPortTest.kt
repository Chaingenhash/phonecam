package io.github.chaingenhash.phonecam.control

import io.github.chaingenhash.phonecam.BuildConfig
import org.junit.Assert.assertEquals
import org.junit.Test

/** Unit tests run against the debug variant: it must not share the release app's port. */
class ControlPortTest {
    @Test
    fun debugBuildUsesItsOwnPort() {
        assertEquals(5006, BuildConfig.CONTROL_PORT)
        assertEquals(BuildConfig.CONTROL_PORT, ControlServer.PORT)
    }
}
