package io.github.chaingenhash.phonecam.ready

import io.github.chaingenhash.phonecam.stream.pickCaptureSize

/** Same request as the streamer makes when the PC asks for orientation. */
private val WANT = 1440 to 1080
private const val MIN_HEIGHT = 720

/**
 * Whether this phone can do horizon lock: it needs a rotation-vector sensor and a 4:3 size the
 * camera can feed the encoder with. Without either it streams a plain picture.
 */
fun horizonLockAvailable(hasRotationSensor: Boolean, encoderSizes: List<Pair<Int, Int>>): Boolean =
    hasRotationSensor && pickCaptureSize(encoderSizes, WANT, MIN_HEIGHT) != null
