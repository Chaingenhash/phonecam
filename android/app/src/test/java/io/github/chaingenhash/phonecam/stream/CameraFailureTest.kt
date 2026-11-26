package io.github.chaingenhash.phonecam.stream

import org.junit.Assert.assertEquals
import org.junit.Test

class CameraFailureTest {
    @Test
    fun accessDisabledIsBlocked() =
        assertEquals("camera_blocked: disabled by policy", CameraFailure.message(1, null, "disabled by policy"))

    @Test
    fun deviceErrorDisabledIsBlocked() =
        assertEquals("camera_blocked: error 3", CameraFailure.message(null, 3, "error 3"))

    @Test
    fun otherFailuresAreGeneric() {
        assertEquals("camera: error 4", CameraFailure.message(null, 4, "error 4"))
        assertEquals("camera: busy", CameraFailure.message(2, null, "busy"))
    }
}
