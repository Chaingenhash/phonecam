package io.github.chaingenhash.phonecam.ready

/** How the app starts itself at boot. */
enum class BootStart {
    /** Not paired: nothing to serve, stay quiet. */
    NONE,
    /** Invisible activity starts the service, so it may use the camera (needs Display over other apps). */
    TRAMPOLINE,
    /** Service started from the background: the PC connects, but Android may block the camera. */
    DIRECT,
}

/** When and how the app last started at boot. */
data class LastBoot(val atMs: Long, val mode: BootStart)

object BootPolicy {
    fun decide(paired: Boolean, overlayAllowed: Boolean): BootStart = when {
        !paired -> BootStart.NONE
        overlayAllowed -> BootStart.TRAMPOLINE
        else -> BootStart.DIRECT
    }
}
