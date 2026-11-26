package io.github.chaingenhash.phonecam.ready

import io.github.chaingenhash.phonecam.control.CameraState
import io.github.chaingenhash.phonecam.control.SessionAction.StartCamera

/** Pure timing and state rules of ready mode; the Android glue lives in ReadyService/ControlServer. */

/** Read timeout for one control connection. */
object KeepAlive {
    /** Close an authenticated connection after this long without inbound traffic (PC pings every 1 s). */
    const val SILENCE_MS = 5_000L

    /**
     * Socket read timeout from `ControlSession.closeDeadlineMs()`: the time left
     * until the deadline while unauthenticated (or pairing), [SILENCE_MS] once
     * authenticated (null deadline). Null means the deadline has passed: close
     * now (a socket timeout of 0 would wait forever).
     */
    fun readTimeoutMs(closeDeadlineMs: Long?, nowMs: Long): Long? {
        if (closeDeadlineMs == null) return SILENCE_MS
        val left = closeDeadlineMs - nowMs
        return if (left <= 0) null else minOf(left, Int.MAX_VALUE.toLong())
    }
}

/**
 * The phone keeps the camera and RTP (to the same IP) for at most [graceMs]
 * after losing its authenticated controller; a re-auth within that time
 * cancels. Not thread-safe.
 */
class OrphanTimer(val graceMs: Long = GRACE_MS) {
    private var lostAt: Long? = null

    /** The controller connection ended. A loss already pending keeps its start. */
    fun controllerLost(nowMs: Long) {
        if (lostAt == null) lostAt = nowMs
    }

    fun controllerAuthed() {
        lostAt = null
    }

    fun expired(nowMs: Long): Boolean = lostAt?.let { nowMs - it >= graceMs } ?: false

    /** Milliseconds until expiry (0 if due), null if no loss is pending. */
    fun dueInMs(nowMs: Long): Long? = lostAt?.let { maxOf(0L, it + graceMs - nowMs) }

    companion object {
        const val GRACE_MS = 10_000L
    }
}

/**
 * Camera lifecycle: idle → starting (opening) → streaming. A `start` identical to
 * the one being opened or streamed is a no-op; anything else opens a new camera
 * under a new generation so late callbacks from a replaced camera are ignored.
 * Not thread-safe (the service calls it from one thread).
 */
class CameraTracker {
    private var generation = 0L
    private var current: StartCamera? = null

    /** Set once the current generation reports it is capturing. */
    var streaming: CameraState? = null
        private set

    /** Starting or streaming. */
    val active: Boolean get() = current != null

    val request: StartCamera? get() = current

    /** The generation to open, or null when [req] is already being opened or streamed. */
    fun request(req: StartCamera): Long? {
        if (current == req) return null
        current = req
        streaming = null
        return ++generation
    }

    /** Generation [gen] is capturing; null if it was replaced or stopped meanwhile. */
    fun started(gen: Long, ssrc: Int, clock: String): CameraState? {
        if (gen != generation || current == null) return null
        return CameraState(current, ssrc, clock).also { streaming = it }
    }

    /** Generation [gen] failed; true if it was the current camera (now idle). */
    fun failed(gen: Long): Boolean {
        if (gen != generation || current == null) return false
        reset()
        return true
    }

    /** True if a camera was starting or streaming. */
    fun stop(): Boolean {
        val was = active
        reset()
        return was
    }

    private fun reset() {
        current = null
        streaming = null
        generation++
    }
}

/** Cumulative counters of one streamer. */
data class StreamCounters(val frames: Long, val bytes: Long, val dropped: Long)

data class StatsSample(val fps: Double, val kbps: Int, val droppedAus: Long, val batteryC: Double)

object StatsMath {
    /** Finite and non-negative, else 0 (JSON has no NaN; the PC parses f32/u32/u64). */
    fun clean(x: Double): Double = if (x.isFinite() && x > 0) x else 0.0

    fun sample(prev: StreamCounters, cur: StreamCounters, elapsedMs: Long, batteryC: Double): StatsSample {
        val frames = maxOf(0L, cur.frames - prev.frames)
        val bytes = maxOf(0L, cur.bytes - prev.bytes)
        val fps = if (elapsedMs > 0) frames * 1000.0 / elapsedMs else 0.0
        val kbps = if (elapsedMs > 0) bytes * 8.0 / elapsedMs else 0.0 // bits per ms = kbit/s
        return StatsSample(
            fps = clean(fps),
            kbps = minOf(clean(kbps), Int.MAX_VALUE.toDouble()).toInt(),
            droppedAus = maxOf(0L, cur.dropped),
            batteryC = clean(batteryC),
        )
    }
}

object ReadyText {
    /** Notification text: "Not paired", "Ready" or "Streaming to <pc>". */
    fun notification(pcName: String?, streaming: Boolean): String = when {
        pcName == null -> "Not paired"
        streaming -> "Streaming to $pcName"
        else -> "Ready"
    }
}

/**
 * Video goes only to the current authenticated controller's IP (or, for at
 * most the orphan grace, to the IP of the controller that was lost).
 */
object ControllerRule {
    /** May a camera streaming to [streamingTo] keep running under a controller at [controllerIp]? */
    fun cameraKeeps(streamingTo: String?, controllerIp: String): Boolean =
        streamingTo == null || streamingTo == controllerIp

    /** What a session at [peerIp] is told about the camera: only a stream that goes to it. */
    fun cameraFor(state: CameraState?, peerIp: String): CameraState? =
        state?.takeIf { it.start?.peerIp == peerIp }
}

/** A connection as the admission policy sees it. */
data class ConnInfo<K>(
    val key: K,
    val ip: String,
    val openedAtMs: Long,
    val authenticated: Boolean,
    val pairing: Boolean,
)

sealed interface Admission {
    data object Accept : Admission
    data object Refuse : Admission
    /** Accept after closing the connection with this key. */
    data class Evict<K>(val key: K) : Admission
}

/**
 * Admission of a new (unauthenticated) TCP connection, so a LAN client cannot
 * lock the PC out: at most [MAX_UNAUTH_PER_IP] unauthenticated connections per
 * source IP; at [MAX_TOTAL] the oldest unauthenticated connection that is not
 * pairing is evicted (refused if there is none). [conns] are the open ones.
 */
object ConnectionPolicy {
    const val MAX_TOTAL = 16
    const val MAX_UNAUTH_PER_IP = 4

    fun <K> admit(ip: String, conns: List<ConnInfo<K>>): Admission {
        if (conns.count { it.ip == ip && !it.authenticated } >= MAX_UNAUTH_PER_IP) return Admission.Refuse
        if (conns.size < MAX_TOTAL) return Admission.Accept
        val victim = conns.filter { !it.authenticated && !it.pairing }.minByOrNull { it.openedAtMs }
            ?: return Admission.Refuse
        return Admission.Evict(victim.key)
    }
}
