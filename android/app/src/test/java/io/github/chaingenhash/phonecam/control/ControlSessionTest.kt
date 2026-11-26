package io.github.chaingenhash.phonecam.control

import io.github.chaingenhash.phonecam.control.SessionAction.Close
import io.github.chaingenhash.phonecam.control.SessionAction.Reply
import io.github.chaingenhash.phonecam.control.SessionAction.SavePairing
import io.github.chaingenhash.phonecam.control.SessionAction.ShowCode
import io.github.chaingenhash.phonecam.control.SessionAction.StartCamera
import io.github.chaingenhash.phonecam.control.SessionAction.StopCamera
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.security.SecureRandom

class ControlSessionTest {
    /** Hands out scripted byte arrays in order (hello nonce, then phone_priv). */
    private class ScriptedRandom(vararg chunks: ByteArray) : SecureRandom() {
        private val queue = ArrayDeque(chunks.toList())
        override fun nextBytes(bytes: ByteArray) {
            val next = queue.removeFirstOrNull() ?: ByteArray(bytes.size) { 0x55 }
            next.copyInto(bytes)
        }
    }

    private val t0 = 1_000_000L
    private val pcId = "pc-0123"
    private val pcName = "laptop"
    private val peer = "192.168.1.10"
    private val nonce = Vectors.inBytes("nonce")
    private val pcNonce = Vectors.inBytes("pc_nonce")
    private val secret = Vectors.exBytes("secret")

    private fun session(
        pairing: StoredPairing? = StoredPairing(pcId, pcName, secret),
        window: PairingWindow = PairingWindow(),
        camera: CameraState? = null,
    ) = ControlSession(
        phoneId = "0123456789abcdef0123456789abcdef",
        name = "Redmi",
        pairing = pairing,
        pairingWindow = window,
        rng = ScriptedRandom(nonce, Vectors.inBytes("phone_priv")),
        peerIp = peer,
        openedAtMs = t0,
        clockUs = { 42L },
        camera = camera,
    )

    private fun msg(t: String, vararg kv: Pair<String, Any>) =
        JSONObject().put("t", t).also { o -> kv.forEach { (k, v) -> o.put(k, v) } }

    private fun auth(mac: String = Vectors.ex("mac_pc"), id: String = pcId) =
        msg("auth", "pc_id" to id, "pc_nonce" to Hex.encode(pcNonce), "mac" to mac)

    private val startMsg get() =
        msg("start", "width" to 1280, "height" to 720, "fps" to 30, "bitrate" to 4_000_000, "udp_port" to 5004)

    private fun List<SessionAction>.replies() = filterIsInstance<Reply>().map { it.msg }
    private fun List<SessionAction>.types() = replies().map { it.getString("t") }

    private fun authed(camera: CameraState? = null) = session(camera = camera).also {
        val out = it.onMessage(auth(), t0 + 10)
        assertEquals(listOf("auth_ok"), out.types())
    }

    private fun openWindow() = PairingWindow().also { it.open(t0) }

    // ---- hello / auth -------------------------------------------------------

    @Test
    fun helloCarriesIdentityAndNonce() {
        val h = session().hello()
        assertEquals("hello", h.getString("t"))
        assertEquals(1, h.getInt("v"))
        assertEquals("0123456789abcdef0123456789abcdef", h.getString("phone_id"))
        assertEquals("Redmi", h.getString("name"))
        assertTrue(h.getBoolean("paired"))
        assertEquals(Vectors.inputs.getString("nonce"), h.getString("nonce"))
        assertFalse(session(pairing = null).hello().getBoolean("paired"))
    }

    @Test
    fun authOkWithRightMac() {
        val s = session()
        assertFalse(s.authenticated)
        val out = s.onMessage(auth(), t0 + 10)
        assertEquals(1, out.size)
        val ok = (out[0] as Reply).msg
        assertEquals("auth_ok", ok.getString("t"))
        assertEquals(Vectors.ex("mac_phone"), ok.getString("mac"))
        assertTrue(s.authenticated)
        assertNull(s.closeDeadlineMs())
    }

    @Test
    fun authAcceptsUppercaseHex() {
        val s = session()
        val out = s.onMessage(
            msg("auth", "pc_id" to pcId, "pc_nonce" to Hex.encode(pcNonce).uppercase(),
                "mac" to Vectors.ex("mac_pc").uppercase()),
            t0,
        )
        assertEquals(listOf("auth_ok"), out.types())
    }

    @Test
    fun authFailWithWrongMac() {
        val bad = Vectors.exBytes("mac_pc").also { it[0] = (it[0].toInt() xor 1).toByte() }
        val s = session()
        val out = s.onMessage(auth(mac = Hex.encode(bad)), t0)
        assertEquals("auth_fail", (out[0] as Reply).msg.getString("t"))
        assertEquals(Close, out.last())
        assertFalse(s.authenticated)
    }

    @Test
    fun authFailWithWrongPcIdOrNoPairingOrBadHex() {
        val wrongId = session().onMessage(auth(id = "other-pc"), t0)
        assertEquals(listOf("auth_fail"), wrongId.types()); assertEquals(Close, wrongId.last())
        val unpaired = session(pairing = null).onMessage(auth(), t0)
        assertEquals(listOf("auth_fail"), unpaired.types()); assertEquals(Close, unpaired.last())
        val badHex = session().onMessage(auth(mac = "zz"), t0)
        assertEquals(listOf("auth_fail"), badHex.types()); assertEquals(Close, badHex.last())
    }

    @Test
    fun reauthAnnouncesRunningStream() {
        val running = CameraState(StartCamera(1280, 720, 30, 4_000_000, 5004, peer), ssrc = -2, clock = "realtime")
        val s = session(camera = running)
        val out = s.onMessage(auth(), t0)
        assertEquals(listOf("auth_ok", "started"), out.types())
        val started = out.replies()[1]
        assertEquals(0xFFFFFFFEL, started.getLong("ssrc")) // u32 on the wire
        assertEquals("realtime", started.getString("clock"))
        // Same parameters again from the re-authenticated PC: no-op.
        assertEquals(emptyList<SessionAction>(), s.onMessage(startMsg, t0 + 1))
    }

    // ---- commands -----------------------------------------------------------

    @Test
    fun start_before_auth_is_rejected() {
        val s = session()
        val out = s.onMessage(startMsg, t0)
        assertEquals(listOf<SessionAction>(Close), out)
        assertTrue(out.none { it is StartCamera })
        // Also while a pairing is in progress.
        val p = session(window = openWindow())
        p.onMessage(msg("pair_start", "pc_id" to pcId, "pc_name" to pcName, "pc_commit" to Vectors.ex("commit")), t0)
        assertEquals(listOf<SessionAction>(Close), p.onMessage(startMsg, t0))
    }

    @Test
    fun otherCommandsBeforeAuthClose() {
        for (m in listOf(msg("stop"), msg("ping", "pc_us" to 1L), msg("pair_reveal", "pc_pub" to "00"))) {
            assertEquals(m.toString(), listOf<SessionAction>(Close), session().onMessage(m, t0))
        }
    }

    @Test
    fun startAfterAuthStartsCamera() {
        val s = authed()
        val out = s.onMessage(startMsg, t0 + 20)
        assertEquals(listOf<SessionAction>(StartCamera(1280, 720, 30, 4_000_000, 5004, peer)), out)

        val started = s.onCameraStarted(0x12345678, "monotonic").replies().single()
        assertEquals("started", started.getString("t"))
        assertEquals(0x12345678L, started.getLong("ssrc"))
        assertEquals("monotonic", started.getString("clock"))

        // Identical parameters while streaming: no-op.
        assertEquals(emptyList<SessionAction>(), s.onMessage(startMsg, t0 + 30))
        // Different parameters: restart.
        val other = JSONObject(startMsg.toString()).put("bitrate", 2_000_000)
        assertEquals(listOf<SessionAction>(StartCamera(1280, 720, 30, 2_000_000, 5004, peer)), s.onMessage(other, t0 + 40))
    }

    @Test
    fun malformedStartCloses() {
        val s = authed()
        assertEquals(listOf<SessionAction>(Close), s.onMessage(msg("start", "width" to 1280), t0))
        val badPort = JSONObject(startMsg.toString()).put("udp_port", 70000)
        assertEquals(listOf<SessionAction>(Close), authed().onMessage(badPort, t0))
    }

    @Test
    fun stopAndStoppedReply() {
        val s = authed()
        s.onMessage(startMsg, t0)
        s.onCameraStarted(1, "monotonic")
        assertEquals(listOf<SessionAction>(StopCamera), s.onMessage(msg("stop"), t0))
        val stopped = s.onCameraStopped("requested").replies().single()
        assertEquals("stopped", stopped.getString("t"))
        assertEquals("requested", stopped.getString("reason"))
        assertNull(s.camera)
        // After stopping, the same start opens the camera again.
        assertTrue(s.onMessage(startMsg, t0).single() is StartCamera)
    }

    @Test
    fun cameraEventsBeforeAuthAreNotSent() {
        val s = session()
        assertEquals(emptyList<SessionAction>(), s.onCameraStarted(1, "monotonic"))
        assertEquals(emptyList<SessionAction>(), s.onCameraStopped("error"))
    }

    @Test
    fun errorAndStatsReplies() {
        val s = authed()
        s.onMessage(startMsg, t0)
        s.onCameraStarted(1, "monotonic")
        val stats = s.stats(29.9, 4012, 3, 31.5).replies().single()
        assertEquals("stats", stats.getString("t"))
        assertEquals(4012, stats.getInt("kbps"))
        assertEquals(3L, stats.getLong("dropped_aus"))
        val err = s.onCameraError("encoder died").replies().single()
        assertEquals("error", err.getString("t"))
        assertEquals("encoder died", err.getString("msg"))
        assertNull(s.camera)
        assertEquals(emptyList<SessionAction>(), session().stats(1.0, 1, 0, 1.0))
    }

    @Test
    fun pingPong() {
        val s = authed()
        val pong = s.onMessage(msg("ping", "pc_us" to 123_456_789_012L), t0).replies().single()
        assertEquals("pong", pong.getString("t"))
        assertEquals(123_456_789_012L, pong.getLong("pc_us"))
        assertEquals(42L, pong.getLong("phone_us"))
    }

    @Test
    fun unknownTypeIgnored() {
        assertEquals(emptyList<SessionAction>(), session().onMessage(msg("keyframe"), t0))
        assertEquals(emptyList<SessionAction>(), authed().onMessage(msg("set_bitrate", "bitrate" to 1), t0))
    }

    // ---- pairing ------------------------------------------------------------

    private fun pairStart(s: ControlSession, commit: String = Vectors.ex("commit")) =
        s.onMessage(msg("pair_start", "pc_id" to "new-pc", "pc_name" to "desk", "pc_commit" to commit), t0 + 100)

    @Test
    fun pairStartRefusedOutsidePairingMode() {
        val out = pairStart(session())
        assertEquals(listOf("pair_refused"), out.types())
        assertEquals(Close, out.last())
        // An expired window counts as closed.
        val expired = PairingWindow().also { it.open(t0 - PairingWindow.DURATION_MS) }
        assertEquals(listOf("pair_refused"), pairStart(session(window = expired)).types())
    }

    @Test
    fun pairRevealMismatchAborts() {
        val s = session(window = openWindow())
        assertEquals(listOf("pair_pub"), pairStart(s).types())
        val wrongPub = X25519.publicKey(ByteArray(32) { 7 })
        val out = s.onMessage(msg("pair_reveal", "pc_pub" to Hex.encode(wrongPub)), t0 + 200)
        assertEquals(listOf("pair_abort"), out.types())
        assertEquals(Close, out.last())
        assertTrue(out.none { it is ShowCode })
    }

    @Test
    fun pairRevealOfLowOrderPointAborts() {
        val zero = ByteArray(32)
        val s = session(window = openWindow())
        pairStart(s, commit = Hex.encode(Crypto.commit(zero)))
        val out = s.onMessage(msg("pair_reveal", "pc_pub" to Hex.encode(zero)), t0 + 200)
        assertEquals(listOf("pair_abort"), out.types())
        assertEquals(Close, out.last())
    }

    @Test
    fun pairHappyPathShowsCodeAndSaves() {
        val window = openWindow()
        val s = session(pairing = null, window = window)
        val pub = pairStart(s).replies().single()
        assertEquals(Vectors.ex("phone_pub"), pub.getString("phone_pub"))

        val reveal = s.onMessage(msg("pair_reveal", "pc_pub" to Vectors.ex("pc_pub")), t0 + 200)
        assertEquals(listOf<SessionAction>(ShowCode(Vectors.ex("code"), "desk")), reveal)

        val confirm = s.onMessage(msg("pair_confirm", "mac" to Vectors.ex("pc_confirm")), t0 + 300)
        val save = confirm.filterIsInstance<SavePairing>().single()
        assertEquals("new-pc", save.pcId)
        assertEquals("desk", save.pcName)
        assertArrayEquals(secret, save.secret)
        val ok = confirm.replies().single()
        assertEquals("pair_ok", ok.getString("t"))
        assertEquals(Vectors.ex("phone_confirm"), ok.getString("mac"))
        assertTrue(confirm.indexOf(save) < confirm.indexOfFirst { it is Reply })
        assertTrue(confirm.none { it == Close })
        assertFalse(window.isOpen(t0 + 300))

        // Back to an ordinary unauthenticated connection with a fresh 5 s ...
        assertEquals(t0 + 300 + ControlSession.UNAUTH_LIMIT_MS, s.closeDeadlineMs())
        // ... that can authenticate with the new pairing.
        val authOut = s.onMessage(auth(id = "new-pc"), t0 + 400)
        assertEquals(listOf("auth_ok"), authOut.types())
        assertEquals(Vectors.ex("mac_phone"), authOut.replies()[0].getString("mac"))
    }

    @Test
    fun badConfirmAbortsAndCounts() {
        val window = openWindow()
        val s = session(window = window)
        pairStart(s)
        s.onMessage(msg("pair_reveal", "pc_pub" to Vectors.ex("pc_pub")), t0)
        val out = s.onMessage(msg("pair_confirm", "mac" to Vectors.ex("phone_confirm")), t0)
        assertEquals(listOf("pair_abort"), out.types())
        assertTrue(out.contains(SessionAction.HideCode))
        assertEquals(Close, out.last())
        assertTrue(out.none { it is SavePairing })
        assertEquals(1, window.failedConfirms)
        assertTrue(window.isOpen(t0))
    }

    @Test
    fun threeBadConfirmsEndPairingMode() {
        val window = openWindow()
        repeat(3) { i ->
            assertTrue("attempt $i", window.isOpen(t0))
            val s = session(window = window)
            assertEquals(listOf("pair_pub"), pairStart(s).types())
            s.onMessage(msg("pair_reveal", "pc_pub" to Vectors.ex("pc_pub")), t0)
            val out = s.onMessage(msg("pair_confirm", "mac" to "00".repeat(32)), t0)
            assertEquals(listOf("pair_abort"), out.types())
        }
        assertFalse(window.isOpen(t0))
        assertEquals(listOf("pair_refused"), pairStart(session(window = window)).types())
    }

    @Test
    fun pcAbortClosesAndHidesCode() {
        val s = session(window = openWindow())
        pairStart(s)
        s.onMessage(msg("pair_reveal", "pc_pub" to Vectors.ex("pc_pub")), t0)
        assertEquals(listOf(SessionAction.HideCode, Close), s.onMessage(msg("pair_abort"), t0))
    }

    @Test
    fun pairingMessagesAfterWindowEndClose() {
        val window = openWindow()
        val s = session(window = window)
        pairStart(s)
        val late = t0 + PairingWindow.DURATION_MS
        val out = s.onMessage(msg("pair_reveal", "pc_pub" to Vectors.ex("pc_pub")), late)
        assertEquals(Close, out.last())
        assertTrue(out.none { it is ShowCode })
    }

    @Test
    fun pairingIgnoredOnAuthenticatedConnection() {
        val s = authed()
        assertEquals(emptyList<SessionAction>(), pairStart(s))
        assertEquals(emptyList<SessionAction>(), s.onMessage(auth(), t0))
    }

    // ---- deadlines ----------------------------------------------------------

    @Test
    fun closeDeadlines() {
        val window = openWindow()
        val s = session(window = window)
        assertEquals(t0 + ControlSession.UNAUTH_LIMIT_MS, s.closeDeadlineMs())
        pairStart(s)
        // After pair_pub: only the pairing window bounds the connection.
        assertEquals(t0 + PairingWindow.DURATION_MS, s.closeDeadlineMs())
        s.onMessage(msg("pair_reveal", "pc_pub" to Vectors.ex("pc_pub")), t0)
        assertEquals(t0 + PairingWindow.DURATION_MS, s.closeDeadlineMs())
        assertNull(authed().closeDeadlineMs())
    }

    // ---- the code never outlives its session; one pairing connection at a time ----

    private val pairReveal get() = msg("pair_reveal", "pc_pub" to Vectors.ex("pc_pub"))

    /** A session that has shown the code (state Revealed) and holds the pairing lock. */
    private fun revealed(window: PairingWindow): ControlSession = session(window = window).also {
        assertEquals(listOf("pair_pub"), pairStart(it).types())
        assertTrue(it.onMessage(pairReveal, t0).single() is ShowCode)
    }

    private fun assertHidesThenCloses(out: List<SessionAction>) {
        assertEquals(1, out.count { it == SessionAction.HideCode })
        assertTrue(out.indexOf(SessionAction.HideCode) < out.indexOf(Close))
        assertEquals(Close, out.last())
    }

    @Test
    fun codeHiddenOnEveryClosingMessage() {
        val bad = Vectors.exBytes("mac_pc").also { it[0] = (it[0].toInt() xor 1).toByte() }
        val closing = listOf(
            auth(mac = Hex.encode(bad)), // auth_fail
            startMsg, // known type out of place
            msg("pair_start", "pc_id" to "x", "pc_name" to "y", "pc_commit" to Vectors.ex("commit")), // repeated
            msg("pair_reveal", "pc_pub" to Vectors.ex("pc_pub")), // out of order
            msg("pair_confirm"), // malformed
        )
        for (m in closing) {
            val window = openWindow()
            val s = revealed(window)
            assertHidesThenCloses(s.onMessage(m, t0))
            // The lock is free again for another connection.
            assertEquals(m.toString(), listOf("pair_pub"), pairStart(session(window = window)).types())
        }
    }

    @Test
    fun codeHiddenOnSuccessfulAuth() {
        val window = openWindow()
        val s = revealed(window)
        val out = s.onMessage(auth(), t0)
        assertEquals(SessionAction.HideCode, out.first())
        assertEquals(listOf("auth_ok"), out.types())
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
    }

    @Test
    fun onClosedHidesCodeAndReleasesLock() {
        val window = openWindow()
        val s = revealed(window)
        assertEquals(listOf<SessionAction>(SessionAction.HideCode), s.onClosed())
        assertEquals(emptyList<SessionAction>(), s.onClosed()) // idempotent
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
        // A session that never paired has nothing to hide.
        assertEquals(emptyList<SessionAction>(), session().onClosed())
        assertEquals(emptyList<SessionAction>(), authed().onClosed())
    }

    @Test
    fun onClosedAfterPairPubReleasesLockWithoutHiding() {
        val window = openWindow()
        val s = session(window = window)
        pairStart(s)
        assertEquals(emptyList<SessionAction>(), s.onClosed())
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
    }

    @Test
    fun secondConcurrentPairStartRefused() {
        val window = openWindow()
        val first = session(window = window)
        assertEquals(listOf("pair_pub"), pairStart(first).types())
        val out = pairStart(session(window = window))
        assertEquals(listOf("pair_refused"), out.types())
        assertEquals(Close, out.last())
        // The first pairing is unaffected and completes.
        assertTrue(first.onMessage(pairReveal, t0).single() is ShowCode)
        first.onClosed()
        // Lock released: a new connection may pair.
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
    }

    @Test
    fun lockReleasedAfterBadConfirm() {
        val window = openWindow()
        val s = revealed(window)
        s.onMessage(msg("pair_confirm", "mac" to "00".repeat(32)), t0)
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
    }

    @Test
    fun pcNameIsSanitised() {
        assertEquals("evil pc", ControlSession.sanitizeName("ev\u0000il\u202e pc\n"))
        assertEquals(64, ControlSession.sanitizeName("x".repeat(500)).length)
        // Never ends on half a surrogate pair.
        val name = ControlSession.sanitizeName("a".repeat(63) + "\uD83D\uDE00")
        assertEquals(63, name.length)
        val s = session(window = openWindow())
        s.onMessage(msg("pair_start", "pc_id" to "p", "pc_name" to "lap\u0007top", "pc_commit" to Vectors.ex("commit")), t0)
        assertEquals(ShowCode(Vectors.ex("code"), "laptop"), s.onMessage(pairReveal, t0).single())
    }

    @Test
    fun sessionThatLostTheLockCannotShowACode() {
        val window = openWindow()
        val a = session(window = window)
        assertEquals(listOf("pair_pub"), pairStart(a).types())
        // Window closed and reopened ("Pair new PC" again): a's lock is gone.
        window.close()
        window.open(t0 + 1)
        val b = session(window = window)
        assertEquals(listOf("pair_pub"), pairStart(b).types())
        val out = a.onMessage(pairReveal, t0 + 2)
        assertEquals(listOf("pair_abort"), out.types())
        assertEquals(Close, out.last())
        assertTrue(out.none { it is ShowCode })
        // b still holds the lock and proceeds.
        assertTrue(b.onMessage(pairReveal, t0 + 3).single() is ShowCode)
    }

    @Test
    fun confirmRequiresTheLock() {
        val window = openWindow()
        val a = revealed(window)
        window.open(t0 + 1) // reopening drops the owner
        val out = a.onMessage(msg("pair_confirm", "mac" to Vectors.ex("pc_confirm")), t0 + 2)
        assertTrue(out.none { it is SavePairing })
        assertEquals(listOf("pair_abort"), out.types())
        assertTrue(out.contains(SessionAction.HideCode))
        assertEquals(Close, out.last())
    }

    @Test
    fun reopeningClearsALeakedOwner() {
        val window = openWindow()
        pairStart(session(window = window)) // never closed: the lock leaks
        assertEquals(listOf("pair_refused"), pairStart(session(window = window)).types())
        window.open(t0 + 1)
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
    }
}
