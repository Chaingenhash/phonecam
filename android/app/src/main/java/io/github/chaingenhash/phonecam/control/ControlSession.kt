package io.github.chaingenhash.phonecam.control

import org.json.JSONException
import org.json.JSONObject
import java.security.SecureRandom

/** What the server/service must do after feeding a message to a [ControlSession]. */
sealed interface SessionAction {
    /** Send [msg] on this connection. */
    data class Reply(val msg: JSONObject) : SessionAction {
        // JSONObject has identity equality; compare by content so actions are testable.
        override fun equals(other: Any?) = other is Reply && other.msg.toString() == msg.toString()
        override fun hashCode() = msg.toString().hashCode()
    }

    /** Close this connection (after sending any preceding replies). */
    data object Close : SessionAction

    /** Open the camera and stream RTP to [peerIp]:[udpPort] (restart if running). */
    data class StartCamera(
        val width: Int,
        val height: Int,
        val fps: Int,
        val bitrate: Int,
        val udpPort: Int,
        val peerIp: String,
    ) : SessionAction

    data object StopCamera : SessionAction

    /** Display the 6-digit pairing code and the (sanitised) name of the PC pairing. */
    data class ShowCode(val code: String, val pcName: String) : SessionAction

    /** Remove the pairing code from the screen (pairing finished or aborted). */
    data object HideCode : SessionAction

    /**
     * Persist this pairing, replacing any previous one (one PC per phone), and
     * drop any existing authenticated controller session.
     */
    class SavePairing(val pcId: String, val pcName: String, val secret: ByteArray) : SessionAction {
        override fun toString() = "SavePairing(pcId=$pcId, pcName=$pcName)" // never log the secret
    }
}

/** The one PC this phone is paired with. */
class StoredPairing(val pcId: String, val pcName: String, val secret: ByteArray) {
    override fun toString() = "StoredPairing(pcId=$pcId, pcName=$pcName)"
}

/** The camera as the service last reported it; [start] is null if its parameters are unknown. */
data class CameraState(val start: SessionAction.StartCamera?, val ssrc: Int, val clock: String)

/**
 * Pairing mode ("Pair new PC"): open for [DURATION_MS], closed early by a
 * successful pairing or [MAX_FAILED_CONFIRMS] wrong confirmations. One instance
 * is shared by every connection (each failed confirm closes its connection).
 * Only one connection may pair at a time: the first `pair_start` takes the
 * lock ([tryAcquire]) until that session ends ([release]).
 * Thread-safe; time is passed in.
 */
class PairingWindow {
    private var until: Long? = null
    private var failures = 0
    private var owner: Any? = null

    @get:Synchronized
    val untilMs: Long? get() = until

    @get:Synchronized
    val failedConfirms: Int get() = failures

    @Synchronized
    fun open(nowMs: Long, durationMs: Long = DURATION_MS) {
        until = nowMs + durationMs
        failures = 0
        owner = null // a new window: no leaked owner can block it
    }

    @Synchronized
    fun close() {
        until = null
        owner = null
    }

    /** Lock pairing to [who]; false if the window is closed or another session holds it. */
    @Synchronized
    fun tryAcquire(who: Any, nowMs: Long): Boolean {
        if (!isOpen(nowMs) || (owner != null && owner !== who)) return false
        owner = who
        return true
    }

    @Synchronized
    fun release(who: Any) {
        if (owner === who) owner = null
    }

    @Synchronized
    fun isOpen(nowMs: Long): Boolean = until?.let { nowMs < it } ?: false

    /** Open and locked to [who]: the pairing steps after `pair_start` require this. */
    @Synchronized
    fun isOwnedBy(who: Any, nowMs: Long): Boolean = isOpen(nowMs) && owner === who

    @Synchronized
    fun recordFailedConfirm() {
        failures += 1
        if (failures >= MAX_FAILED_CONFIRMS) until = null
    }

    companion object {
        const val DURATION_MS = 120_000L
        const val MAX_FAILED_CONFIRMS = 3
    }
}

/**
 * Phone side of control protocol v1 for one TCP connection: a pure, synchronous
 * state machine. The server sends [hello] on connect, feeds every received
 * message to [onMessage], performs the returned actions in order, and closes the
 * connection at [closeDeadlineMs] (unauthenticated limits; keepalive is the
 * server's job once authenticated). Not thread-safe: one thread per session.
 *
 * Behavioural reference: receiver/tests/fake_phone/mod.rs.
 */
class ControlSession(
    private val phoneId: String,
    private val name: String,
    private var pairing: StoredPairing?,
    private val pairingWindow: PairingWindow,
    private val rng: SecureRandom,
    private val peerIp: String,
    private var openedAtMs: Long,
    /** `phone_us` for `pong`, in the camera timestamp clock domain (see `started.clock`). */
    private val clockUs: () -> Long,
    /** The camera if it is already running when this connection opens. */
    camera: CameraState? = null,
) {
    private sealed interface PairState {
        data object Idle : PairState
        class Committed(
            val pcId: String,
            val pcName: String,
            val pcCommit: ByteArray,
            val phonePriv: ByteArray,
            val phonePub: ByteArray,
        ) : PairState
        class Revealed(val pcId: String, val pcName: String, val secret: ByteArray, val confirmKey: ByteArray) :
            PairState
    }

    private val nonce = ByteArray(32).also { rng.nextBytes(it) }
    private var pair: PairState = PairState.Idle
    private var lastRequested: SessionAction.StartCamera? = null

    /** Camera state as last known; the service may also update it directly. */
    var camera: CameraState? = camera

    var authenticated: Boolean = false
        private set

    /** In the pairing flow (after `pair_start`): exempt from connection eviction. */
    val isPairing: Boolean get() = pair != PairState.Idle

    fun hello(): JSONObject = JSONObject()
        .put("t", "hello")
        .put("v", 1)
        .put("phone_id", phoneId)
        .put("name", name)
        .put("paired", pairing != null)
        .put("nonce", Hex.encode(nonce))

    /**
     * When the server must close this connection: 5 s after it opened while
     * unauthenticated; the end of the pairing window once `pair_pub` was sent
     * (a human is reading the code); null once authenticated.
     */
    fun closeDeadlineMs(): Long? = when {
        authenticated -> null
        pair != PairState.Idle -> pairingWindow.untilMs ?: openedAtMs
        else -> openedAtMs + UNAUTH_LIMIT_MS
    }

    fun onMessage(msg: JSONObject, nowMs: Long): List<SessionAction> {
        val out = try {
            dispatch(msg, nowMs)
        } catch (e: JSONException) {
            listOf(SessionAction.Close) // a known message with missing/mistyped fields
        }
        // Every path that closes the connection also ends a pairing in progress.
        val i = out.indexOf(SessionAction.Close)
        return if (i >= 0 && pair != PairState.Idle) out.subList(0, i) + endPairing() + out.subList(i, out.size) else out
    }

    /**
     * The connection is gone (EOF, I/O error, deadline, server shutdown). Hides
     * a code this session showed and releases the pairing lock. Idempotent.
     */
    fun onClosed(): List<SessionAction> = endPairing()

    /** The camera is running; announces `started` to an authenticated PC. */
    fun onCameraStarted(ssrc: Int, clock: String): List<SessionAction> {
        camera = CameraState(lastRequested, ssrc, clock)
        return ifAuthed { started(ssrc, clock) }
    }

    /** The camera closed; reason `requested`, `error` or `thermal`. */
    fun onCameraStopped(reason: String): List<SessionAction> {
        camera = null
        return ifAuthed { JSONObject().put("t", "stopped").put("reason", reason) }
    }

    /** Encoder/camera failure (also implies stopped). */
    fun onCameraError(message: String): List<SessionAction> {
        camera = null
        return ifAuthed { JSONObject().put("t", "error").put("msg", message) }
    }

    fun stats(fps: Double, kbps: Int, droppedAus: Long, batteryC: Double): List<SessionAction> = ifAuthed {
        JSONObject().put("t", "stats").put("fps", fps).put("kbps", kbps)
            .put("dropped_aus", droppedAus).put("battery_c", batteryC)
    }

    private fun ifAuthed(msg: () -> JSONObject): List<SessionAction> =
        if (authenticated) listOf(SessionAction.Reply(msg())) else emptyList()

    private fun dispatch(msg: JSONObject, nowMs: Long): List<SessionAction> {
        val t = msg.getString("t")
        if (authenticated) {
            return when (t) {
                "ping" -> reply(
                    JSONObject().put("t", "pong").put("pc_us", msg.getLong("pc_us")).put("phone_us", clockUs()),
                )
                "start" -> onStart(msg)
                "stop" -> listOf(SessionAction.StopCamera)
                else -> emptyList() // repeated auth, pairing, unknown: ignored
            }
        }
        return when (t) {
            "auth" -> onAuth(msg)
            "pair_start" -> if (pair == PairState.Idle) onPairStart(msg, nowMs) else close()
            "pair_reveal" -> (pair as? PairState.Committed)?.let { onPairReveal(it, msg, nowMs) } ?: close()
            "pair_confirm" -> (pair as? PairState.Revealed)?.let { onPairConfirm(it, msg, nowMs) } ?: close()
            "pair_abort" -> endPairing() + SessionAction.Close
            in KNOWN_TYPES -> close() // anything else before authentication (start, ping, ...)
            else -> emptyList() // unknown "t": forward compatibility
        }
    }

    private fun onAuth(msg: JSONObject): List<SessionAction> {
        val p = pairing
        val pcId = msg.getString("pc_id")
        val pcNonce = Hex.decode32OrNull(msg.getString("pc_nonce"))
        val mac = Hex.decode32OrNull(msg.getString("mac"))
        val ok = p != null && pcNonce != null && mac != null &&
            p.pcId == pcId &&
            Crypto.eq(Crypto.authMacPc(p.secret, nonce, pcNonce), mac)
        if (!ok) return listOf(SessionAction.Reply(JSONObject().put("t", "auth_fail")), SessionAction.Close)
        authenticated = true
        val out = endPairing().toMutableList() // an authenticated connection does not pair
        out.add(
            SessionAction.Reply(
                JSONObject().put("t", "auth_ok").put("mac", Hex.encode(Crypto.authMacPhone(p!!.secret, nonce, pcNonce!!))),
            ),
        )
        // The phone announces a stream that survived the previous controller.
        camera?.let { out += SessionAction.Reply(started(it.ssrc, it.clock)) }
        return out
    }

    private fun onStart(msg: JSONObject): List<SessionAction> {
        fun positive(k: String, max: Long = Int.MAX_VALUE.toLong()): Int {
            val v = msg.getLong(k)
            if (v !in 1..max) throw JSONException("$k out of range: $v")
            return v.toInt()
        }
        val req = SessionAction.StartCamera(
            width = positive("width"),
            height = positive("height"),
            fps = positive("fps"),
            bitrate = positive("bitrate"),
            udpPort = positive("udp_port", 65535),
            peerIp = peerIp,
        )
        // Same parameters (and destination) while streaming: no-op, video never stopped.
        if (camera?.start == req) return emptyList()
        lastRequested = req
        return listOf(req)
    }

    private fun onPairStart(msg: JSONObject, nowMs: Long): List<SessionAction> {
        val pcId = msg.getString("pc_id")
        val pcName = sanitizeName(msg.getString("pc_name"))
        val commitHex = msg.getString("pc_commit")
        // Closed window, or another connection is already pairing: refuse.
        if (!pairingWindow.tryAcquire(this, nowMs)) {
            return listOf(SessionAction.Reply(JSONObject().put("t", "pair_refused")), SessionAction.Close)
        }
        val commit = Hex.decode32OrNull(commitHex) ?: return abort() // abort() releases the lock
        val priv = ByteArray(32).also { rng.nextBytes(it) }
        val pub = X25519.publicKey(priv)
        pair = PairState.Committed(pcId, pcName, commit, priv, pub)
        return reply(JSONObject().put("t", "pair_pub").put("phone_pub", Hex.encode(pub)))
    }

    private fun onPairReveal(st: PairState.Committed, msg: JSONObject, nowMs: Long): List<SessionAction> {
        val pcPub = Hex.decode32OrNull(msg.getString("pc_pub"))
        if (!pairingWindow.isOwnedBy(this, nowMs)) return abort() // window ended or lock lost
        if (pcPub == null || !Crypto.eq(Crypto.commit(pcPub), st.pcCommit)) return abort()
        val shared = X25519.shared(st.phonePriv, pcPub)
        if (shared.all { it == 0.toByte() }) return abort() // low-order point: not contributory
        val (secret, confirmKey) = Crypto.derivePairKeys(shared, nonce, pcPub, st.phonePub)
        pair = PairState.Revealed(st.pcId, st.pcName, secret, confirmKey)
        return listOf(SessionAction.ShowCode(Crypto.pairCode(confirmKey), st.pcName))
    }

    private fun onPairConfirm(st: PairState.Revealed, msg: JSONObject, nowMs: Long): List<SessionAction> {
        val mac = Hex.decode32OrNull(msg.getString("mac"))
        if (!pairingWindow.isOwnedBy(this, nowMs)) return abort() // window ended or lock lost
        if (mac == null || !Crypto.eq(Crypto.confirmMac(st.confirmKey, "pc-confirm"), mac)) {
            pairingWindow.recordFailedConfirm()
            return abort()
        }
        val saved = StoredPairing(st.pcId, st.pcName, st.secret)
        pairing = saved
        val hide = endPairing()
        pairingWindow.close()
        openedAtMs = nowMs // back to an ordinary unauthenticated connection: a fresh 5 s
        return listOf<SessionAction>(SessionAction.SavePairing(saved.pcId, saved.pcName, saved.secret)) + hide + listOf(
            SessionAction.Reply(
                JSONObject().put("t", "pair_ok").put("mac", Hex.encode(Crypto.confirmMac(st.confirmKey, "phone-confirm"))),
            ),
        )
    }

    /** Leave the pairing flow: release the pairing lock; HideCode if a code was on screen. */
    private fun endPairing(): List<SessionAction> {
        val shown = pair is PairState.Revealed
        pairingWindow.release(this)
        pair = PairState.Idle
        return if (shown) listOf(SessionAction.HideCode) else emptyList()
    }

    private fun abort(): List<SessionAction> =
        listOf(SessionAction.Reply(JSONObject().put("t", "pair_abort"))) + endPairing() + SessionAction.Close

    private fun started(ssrc: Int, clock: String): JSONObject =
        JSONObject().put("t", "started").put("ssrc", ssrc.toLong() and 0xffffffffL).put("clock", clock)

    private fun reply(m: JSONObject) = listOf(SessionAction.Reply(m))
    private fun close() = listOf(SessionAction.Close)

    companion object {
        const val UNAUTH_LIMIT_MS = 5_000L
        const val MAX_NAME = 64

        /** For display: no control or bidi/format characters, at most [MAX_NAME] chars. */
        fun sanitizeName(s: String): String = s
            .filter { !Character.isISOControl(it) && Character.getType(it) != Character.FORMAT.toInt() }
            .trim()
            .take(MAX_NAME)
            .let { if (it.isNotEmpty() && it.last().isHighSurrogate()) it.dropLast(1) else it }

        /** Every v1 message type; any of these out of place before auth closes the connection. */
        private val KNOWN_TYPES = setOf(
            "hello", "auth", "auth_ok", "auth_fail", "pair_start", "pair_pub", "pair_reveal",
            "pair_confirm", "pair_ok", "pair_abort", "pair_refused", "start", "stop", "ping",
            "pong", "started", "stopped", "error", "stats",
        )
    }
}
