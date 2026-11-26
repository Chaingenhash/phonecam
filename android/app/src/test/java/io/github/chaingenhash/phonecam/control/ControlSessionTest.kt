package io.github.chaingenhash.phonecam.control

import io.github.chaingenhash.phonecam.control.SessionAction.Close
import io.github.chaingenhash.phonecam.control.SessionAction.Reply
import io.github.chaingenhash.phonecam.control.SessionAction.SavePairing
import io.github.chaingenhash.phonecam.control.SessionAction.AskCode
import io.github.chaingenhash.phonecam.control.SessionAction.HideCode
import io.github.chaingenhash.phonecam.control.SessionAction.StartCamera
import io.github.chaingenhash.phonecam.control.SessionAction.StopCamera
import io.github.chaingenhash.phonecam.stream.CameraTuning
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

    /** The app's stored pairing, read by sessions at auth time. */
    private class Store(var pairing: StoredPairing?)

    private fun session(
        pairing: StoredPairing? = StoredPairing(pcId, pcName, secret),
        window: PairingWindow = PairingWindow(),
        camera: CameraState? = null,
        store: Store = Store(pairing),
    ) = ControlSession(
        phoneId = "0123456789abcdef0123456789abcdef",
        name = "Redmi",
        pairing = { store.pairing },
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
    fun startCarriesCameraTuning() {
        val m = JSONObject(startMsg.toString()).put("camera", JSONObject().put("sharpness", 2))
        assertEquals(
            listOf<SessionAction>(StartCamera(1280, 720, 30, 4_000_000, 5004, peer, CameraTuning(sharpness = 2))),
            authed().onMessage(m, t0 + 20),
        )
    }

    @Test
    fun cameraChangeRestartsStream() {
        val s = authed()
        assertEquals(listOf<SessionAction>(StartCamera(1280, 720, 30, 4_000_000, 5004, peer)), s.onMessage(startMsg, t0 + 20))
        s.onCameraStarted(0x12345678, "monotonic")
        val fast = JSONObject(startMsg.toString()).put("camera", JSONObject().put("edge", "fast"))
        assertEquals(
            listOf<SessionAction>(StartCamera(1280, 720, 30, 4_000_000, 5004, peer, CameraTuning(edgeMode = 1))),
            s.onMessage(fast, t0 + 30),
        )
        s.onCameraStarted(0x12345679, "monotonic")
        assertEquals(emptyList<SessionAction>(), s.onMessage(fast, t0 + 40))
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

    // ---- the stored pairing is read when it is used --------------------------

    @Test
    fun pairingIsReadAtAuthTimeNotAtConstruction() {
        val store = Store(null)
        val s = session(store = store)
        // Paired after the connection opened (e.g. on another connection).
        store.pairing = StoredPairing(pcId, pcName, secret)
        assertEquals(listOf("auth_ok"), s.onMessage(auth(), t0).types())
    }

    @Test
    fun replacedPairingRejectsTheOldSecret() {
        val store = Store(StoredPairing(pcId, pcName, secret))
        val s = session(store = store)
        // A new pairing replaced the old one after this connection opened.
        store.pairing = StoredPairing(pcId, pcName, ByteArray(32) { 9 })
        val out = s.onMessage(auth(), t0)
        assertEquals(listOf("auth_fail"), out.types())
        assertEquals(Close, out.last())
    }

    // ---- pairing: the PC shows the code, the user types it on the phone ------

    private val code = Vectors.ex("code")
    private val wrongCode get() = "%06d".format((code.toInt() + 1) % 1_000_000)

    private fun pairStart(s: ControlSession, commit: String = Vectors.ex("commit")) =
        s.onMessage(msg("pair_start", "pc_id" to "new-pc", "pc_name" to "desk", "pc_commit" to commit), t0 + 100)

    private val pairReveal get() = msg("pair_reveal", "pc_pub" to Vectors.ex("pc_pub"))
    private fun pairOk(mac: String = Vectors.ex("pc_confirm")) = msg("pair_ok", "mac" to mac)

    /** A session asking for the code (after a checked reveal), holding the pairing lock. */
    private fun asking(window: PairingWindow, store: Store = Store(null)): ControlSession =
        session(window = window, store = store).also {
            assertEquals(listOf("pair_pub"), pairStart(it).types())
            assertEquals(listOf<SessionAction>(AskCode("desk")), it.onMessage(pairReveal, t0))
        }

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
        assertTrue(out.none { it is AskCode })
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
    fun pairHappyPath() {
        val window = openWindow()
        val store = Store(null)
        val s = session(window = window, store = store)
        val pub = pairStart(s).replies().single()
        assertEquals(Vectors.ex("phone_pub"), pub.getString("phone_pub"))

        // The phone asks for the code shown on the PC; it never displays one.
        val reveal = s.onMessage(pairReveal, t0 + 200)
        assertEquals(listOf<SessionAction>(AskCode("desk")), reveal)

        // The user types the right code: the phone confirms first.
        val typed = s.onCodeEntered(code, t0 + 300)
        val confirm = typed.replies().single()
        assertEquals("pair_confirm", confirm.getString("t"))
        assertEquals(Vectors.ex("phone_confirm"), confirm.getString("mac"))
        assertTrue(typed.none { it is SavePairing || it == Close })
        assertTrue(window.isOpen(t0 + 300))
        assertEquals(t0 + PairingWindow.DURATION_MS, s.closeDeadlineMs())

        // The PC's pair_ok verifies: save, hide the code entry, no reply.
        val ok = s.onMessage(pairOk(), t0 + 400)
        val save = ok.filterIsInstance<SavePairing>().single()
        assertEquals("new-pc", save.pcId)
        assertEquals("desk", save.pcName)
        assertArrayEquals(secret, save.secret)
        assertEquals(ok.indexOf(save), 0)
        assertTrue(ok.contains(HideCode))
        assertTrue(ok.replies().isEmpty())
        assertTrue(ok.none { it == Close })
        assertFalse(window.isOpen(t0 + 400))

        // Back to an ordinary unauthenticated connection with a fresh 5 s ...
        assertEquals(t0 + 400 + ControlSession.UNAUTH_LIMIT_MS, s.closeDeadlineMs())
        // ... that can authenticate with the new pairing once the app stored it.
        store.pairing = StoredPairing(save.pcId, save.pcName, save.secret)
        val authOut = s.onMessage(auth(id = "new-pc"), t0 + 500)
        assertEquals(listOf("auth_ok"), authOut.types())
        assertEquals(Vectors.ex("mac_phone"), authOut.replies()[0].getString("mac"))
    }

    @Test
    fun codeEntryToleratesSurroundingWhitespace() {
        val s = asking(openWindow())
        assertEquals(listOf("pair_confirm"), s.onCodeEntered(" $code\n", t0).types())
    }

    @Test
    fun wrongCodeCanBeRetypedWithoutReconnecting() {
        val window = openWindow()
        val s = asking(window)
        val out = s.onCodeEntered(wrongCode, t0)
        // Nothing goes to the PC; the phone asks again, saying the code was wrong.
        assertEquals(listOf<SessionAction>(AskCode("desk", failedAttempts = 1)), out)
        assertEquals(1, window.failedConfirms)
        assertTrue(window.isOpen(t0))
        assertTrue(s.isPairing)
        assertEquals(listOf("pair_confirm"), s.onCodeEntered(code, t0).types())
    }

    @Test
    fun threeWrongCodesAbortAndEndPairingMode() {
        val window = openWindow()
        val s = asking(window)
        assertEquals(listOf<SessionAction>(AskCode("desk", 1)), s.onCodeEntered(wrongCode, t0))
        assertEquals(listOf<SessionAction>(AskCode("desk", 2)), s.onCodeEntered("12", t0))
        val out = s.onCodeEntered(wrongCode, t0)
        assertEquals(listOf("pair_abort"), out.types())
        assertTrue(out.contains(HideCode))
        assertEquals(Close, out.last())
        assertTrue(out.none { it is SavePairing })
        assertFalse(window.isOpen(t0))
        assertEquals(listOf("pair_refused"), pairStart(session(window = window)).types())
    }

    @Test
    fun pairOkBeforeTheCodeWasTypedCloses() {
        // A rogue PC holds a valid confirm_key for its own connection; without the
        // user typing its code into the phone it must get nowhere.
        val window = openWindow()
        val s = asking(window)
        val out = s.onMessage(pairOk(), t0)
        assertTrue(out.none { it is SavePairing })
        assertTrue(out.contains(HideCode))
        assertEquals(Close, out.last())
    }

    @Test
    fun pairConfirmFromThePcCloses() {
        // The old direction: the PC may not confirm; the phone does.
        val s = asking(openWindow())
        val out = s.onMessage(msg("pair_confirm", "mac" to Vectors.ex("pc_confirm")), t0)
        assertTrue(out.none { it is SavePairing })
        assertEquals(Close, out.last())
        assertTrue(s.onCodeEntered(code, t0).isEmpty()) // the pairing is gone
    }

    @Test
    fun badPairOkAbortsAndCounts() {
        val window = openWindow()
        val s = asking(window)
        s.onCodeEntered(code, t0)
        val out = s.onMessage(pairOk(mac = Vectors.ex("phone_confirm")), t0)
        assertEquals(listOf("pair_abort"), out.types())
        assertTrue(out.contains(HideCode))
        assertEquals(Close, out.last())
        assertTrue(out.none { it is SavePairing })
        assertEquals(1, window.failedConfirms)
        // The lock is free again.
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
    }

    @Test
    fun codeEnteredWithoutAPairingIsIgnored() {
        assertTrue(session(window = openWindow()).onCodeEntered(code, t0).isEmpty())
        val committed = session(window = openWindow()).also { pairStart(it) }
        assertTrue(committed.onCodeEntered(code, t0).isEmpty())
        val confirming = asking(openWindow()).also { it.onCodeEntered(code, t0) }
        assertTrue(confirming.onCodeEntered(code, t0).isEmpty())
    }

    @Test
    fun pcAbortClosesAndHidesCodeEntry() {
        val s = asking(openWindow())
        assertEquals(listOf(HideCode, Close), s.onMessage(msg("pair_abort"), t0))
    }

    @Test
    fun pairingMessagesAfterWindowEndClose() {
        val window = openWindow()
        val s = session(window = window)
        pairStart(s)
        val late = t0 + PairingWindow.DURATION_MS
        val out = s.onMessage(pairReveal, late)
        assertEquals(Close, out.last())
        assertTrue(out.none { it is AskCode })
    }

    @Test
    fun codeEnteredAfterWindowEndAborts() {
        val s = asking(openWindow())
        val out = s.onCodeEntered(code, t0 + PairingWindow.DURATION_MS)
        assertEquals(listOf("pair_abort"), out.types())
        assertEquals(Close, out.last())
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
        s.onMessage(pairReveal, t0)
        assertEquals(t0 + PairingWindow.DURATION_MS, s.closeDeadlineMs())
        s.onCodeEntered(code, t0)
        assertEquals(t0 + PairingWindow.DURATION_MS, s.closeDeadlineMs())
        assertNull(authed().closeDeadlineMs())
    }

    // ---- the code entry never outlives its session; one pairing connection at a time ----

    private fun assertHidesThenCloses(out: List<SessionAction>) {
        assertEquals(1, out.count { it == HideCode })
        assertTrue(out.indexOf(HideCode) < out.indexOf(Close))
        assertEquals(Close, out.last())
    }

    @Test
    fun codeEntryHiddenOnEveryClosingMessage() {
        val bad = Vectors.exBytes("mac_pc").also { it[0] = (it[0].toInt() xor 1).toByte() }
        val closing = listOf(
            auth(mac = Hex.encode(bad)), // auth_fail
            startMsg, // known type out of place
            msg("pair_start", "pc_id" to "x", "pc_name" to "y", "pc_commit" to Vectors.ex("commit")), // repeated
            pairReveal, // out of order
            msg("pair_confirm", "mac" to Vectors.ex("pc_confirm")), // the PC may not confirm
            msg("pair_ok"), // out of order and malformed
        )
        for (m in closing) {
            val window = openWindow()
            val s = asking(window)
            assertHidesThenCloses(s.onMessage(m, t0))
            // The lock is free again for another connection.
            assertEquals(m.toString(), listOf("pair_pub"), pairStart(session(window = window)).types())
        }
    }

    @Test
    fun codeEntryHiddenOnSuccessfulAuth() {
        val window = openWindow()
        val s = asking(window, Store(StoredPairing(pcId, pcName, secret)))
        val out = s.onMessage(auth(), t0)
        assertEquals(HideCode, out.first())
        assertEquals(listOf("auth_ok"), out.types())
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
    }

    @Test
    fun onClosedHidesCodeEntryAndReleasesLock() {
        val window = openWindow()
        val s = asking(window)
        assertEquals(listOf<SessionAction>(HideCode), s.onClosed())
        assertEquals(emptyList<SessionAction>(), s.onClosed()) // idempotent
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
        // A session that never paired has nothing to hide.
        assertEquals(emptyList<SessionAction>(), session().onClosed())
        assertEquals(emptyList<SessionAction>(), authed().onClosed())
        // Also while waiting for pair_ok.
        val w2 = openWindow()
        val confirming = asking(w2).also { it.onCodeEntered(code, t0) }
        assertEquals(listOf<SessionAction>(HideCode), confirming.onClosed())
        assertEquals(listOf("pair_pub"), pairStart(session(window = w2)).types())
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
        // The first pairing is unaffected and proceeds.
        assertTrue(first.onMessage(pairReveal, t0).single() is AskCode)
        first.onClosed()
        // Lock released: a new connection may pair.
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
        assertEquals(AskCode("laptop"), s.onMessage(pairReveal, t0).single())
    }

    @Test
    fun sessionThatLostTheLockCannotAskForACode() {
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
        assertTrue(out.none { it is AskCode })
        // b still holds the lock and proceeds.
        assertTrue(b.onMessage(pairReveal, t0 + 3).single() is AskCode)
    }

    @Test
    fun codeEntryAndPairOkRequireTheLock() {
        val window = openWindow()
        val a = asking(window)
        window.open(t0 + 1) // reopening drops the owner
        val out = a.onCodeEntered(code, t0 + 2)
        assertTrue(out.replies().none { it.getString("t") == "pair_confirm" })
        assertEquals(listOf("pair_abort"), out.types())
        assertTrue(out.contains(HideCode))
        assertEquals(Close, out.last())

        val w2 = openWindow()
        val b = asking(w2).also { it.onCodeEntered(code, t0) }
        w2.open(t0 + 1)
        val ok = b.onMessage(pairOk(), t0 + 2)
        assertTrue(ok.none { it is SavePairing })
        assertEquals(listOf("pair_abort"), ok.types())
    }

    @Test
    fun reopeningClearsALeakedOwner() {
        val window = openWindow()
        pairStart(session(window = window)) // never closed: the lock leaks
        assertEquals(listOf("pair_refused"), pairStart(session(window = window)).types())
        window.open(t0 + 1)
        assertEquals(listOf("pair_pub"), pairStart(session(window = window)).types())
    }

    @Test
    fun startParsesLevelFields() {
        val s = authed()
        val m = JSONObject(startMsg.toString())
            .put("orientation", true).put("capture_width", 1440).put("capture_height", 1080)
        val a = s.onMessage(m, t0).single() as StartCamera
        assertTrue(a.orientation)
        assertEquals(1440, a.captureWidth)
        assertEquals(1080, a.captureHeight)
    }

    @Test
    fun startWithoutLevelFieldsIsUnchanged() {
        val s = authed()
        assertEquals(
            listOf<SessionAction>(StartCamera(1280, 720, 30, 4_000_000, 5004, peer)),
            s.onMessage(startMsg, t0),
        )
        // Wrong types fall back to the defaults, never close the connection.
        val bad = JSONObject(startMsg.toString())
            .put("orientation", "yes").put("capture_width", "wide").put("capture_height", -5)
        assertEquals(
            listOf<SessionAction>(StartCamera(1280, 720, 30, 4_000_000, 5004, peer)),
            authed().onMessage(bad, t0),
        )
    }

    @Test
    fun startedCarriesCameraInfo() {
        val s = authed()
        s.onMessage(startMsg, t0)
        val info = CameraInfo(65.2f, 90, 1440, 1080, true)
        val c = s.onCameraStarted(1, "realtime", info).replies().single().getJSONObject("camera")
        assertEquals(65.2, c.getDouble("hfov_deg"), 1e-4)
        assertEquals(90, c.getInt("sensor_orientation"))
        assertEquals(1440, c.getInt("capture_width"))
        assertEquals(1080, c.getInt("capture_height"))
        assertTrue(c.getBoolean("orientation"))
        assertFalse(s.onCameraStarted(1, "realtime").replies().single().has("camera"))
    }
}
