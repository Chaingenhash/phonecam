package io.github.chaingenhash.phonecam.stream

import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraDevice

/**
 * Text of the `error` message sent to the PC when the camera fails. Android refusing the
 * camera by policy (app not started from the screen) gets [BLOCKED_PREFIX] so the PC can say
 * so. Takes the raw codes because CameraAccessException is a stub in JVM unit tests.
 */
object CameraFailure {
    const val BLOCKED_PREFIX = "camera_blocked:"

    /** [accessReason]: CameraAccessException.reason; [deviceError]: StateCallback.onError code. */
    fun message(accessReason: Int?, deviceError: Int?, detail: String): String {
        val blocked = accessReason == CameraAccessException.CAMERA_DISABLED ||
            deviceError == CameraDevice.StateCallback.ERROR_CAMERA_DISABLED
        return if (blocked) "$BLOCKED_PREFIX $detail" else "camera: $detail"
    }
}
