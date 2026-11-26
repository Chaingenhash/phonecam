package io.github.chaingenhash.phonecam.ready

import io.github.chaingenhash.phonecam.control.SessionAction.StartCamera
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class KeepAliveWindowTest {
    @Test
    fun authenticatedUsesTheFiveSecondSilenceRule() {
        assertEquals(5_000L, KeepAlive.readTimeoutMs(closeDeadlineMs = null, nowMs = 123_456L))
    }

    @Test
    fun unauthenticatedWaitsUntilTheDeadline() {
        assertEquals(3_000L, KeepAlive.readTimeoutMs(closeDeadlineMs = 10_000L, nowMs = 7_000L))
    }

    @Test
    fun pastOrPresentDeadlineMeansCloseNow() {
        // A socket timeout of 0 would wait forever: never hand that out.
        assertNull(KeepAlive.readTimeoutMs(closeDeadlineMs = 10_000L, nowMs = 10_000L))
        assertNull(KeepAlive.readTimeoutMs(closeDeadlineMs = 10_000L, nowMs = 12_000L))
    }

    @Test
    fun pairingWindowDeadlineIsNotCutToFiveSeconds() {
        // After pair_pub only the 2-min window bounds the connection.
        assertEquals(119_000L, KeepAlive.readTimeoutMs(closeDeadlineMs = 120_000L, nowMs = 1_000L))
    }

    @Test
    fun hugeDeadlineFitsAnIntSocketTimeout() {
        val t = KeepAlive.readTimeoutMs(closeDeadlineMs = Long.MAX_VALUE, nowMs = 0L)!!
        assertEquals(Int.MAX_VALUE.toLong(), t)
    }
}

class OrphanTimerTest {
    @Test
    fun nothingExpiresWithoutALoss() {
        val t = OrphanTimer()
        assertFalse(t.expired(1_000_000L))
        assertNull(t.dueInMs(1_000_000L))
    }

    @Test
    fun expiresTenSecondsAfterTheControllerIsLost() {
        val t = OrphanTimer()
        t.controllerLost(1_000L)
        assertFalse(t.expired(10_999L))
        assertEquals(1L, t.dueInMs(10_999L))
        assertTrue(t.expired(11_000L))
        assertEquals(0L, t.dueInMs(12_000L))
    }

    @Test
    fun reAuthWithinTheGraceCancels() {
        val t = OrphanTimer()
        t.controllerLost(1_000L)
        t.controllerAuthed()
        assertFalse(t.expired(60_000L))
    }

    @Test
    fun aSecondLossDoesNotExtendTheGrace() {
        // Lost, then a connection that never re-authenticated also ends: the first loss counts.
        val t = OrphanTimer()
        t.controllerLost(1_000L)
        t.controllerLost(9_000L)
        assertTrue(t.expired(11_000L))
    }

    @Test
    fun lossAfterReAuthStartsAFreshGrace() {
        val t = OrphanTimer()
        t.controllerLost(1_000L)
        t.controllerAuthed()
        t.controllerLost(20_000L)
        assertFalse(t.expired(29_999L))
        assertTrue(t.expired(30_000L))
    }
}

class ReplaceSessionPolicyTest {
    private fun req(w: Int = 1280, ip: String = "10.0.0.2") = StartCamera(w, 720, 30, 4_000_000, 5004, ip)

    @Test
    fun firstStartOpensTheCamera() {
        val c = CameraTracker()
        assertNotNull(c.request(req()))
        assertTrue(c.active)
    }

    @Test
    fun identicalStartWhileOpeningIsANoOp() {
        val c = CameraTracker()
        c.request(req())
        assertNull(c.request(req()))
    }

    @Test
    fun identicalStartWhileStreamingIsANoOp() {
        val c = CameraTracker()
        val g = c.request(req())!!
        assertNotNull(c.started(g, 7, "realtime"))
        assertNull(c.request(req()))
    }

    @Test
    fun differentParametersOrPeerRestart() {
        val c = CameraTracker()
        val g1 = c.request(req())!!
        val g2 = c.request(req(w = 1920))!!
        assertTrue(g2 != g1)
        val g3 = c.request(req(w = 1920, ip = "10.0.0.3"))!!
        assertTrue(g3 != g2)
    }

    @Test
    fun staleCallbacksFromAReplacedCameraAreIgnored() {
        val c = CameraTracker()
        val g1 = c.request(req())!!
        val g2 = c.request(req(w = 1920))!!
        assertNull(c.started(g1, 1, "realtime"))
        assertFalse(c.failed(g1))
        val st = c.started(g2, 2, "realtime")!!
        assertEquals(req(w = 1920), st.start)
        assertEquals(2, st.ssrc)
        assertEquals(st, c.streaming)
    }

    @Test
    fun failureOfTheCurrentCameraGoesIdle() {
        val c = CameraTracker()
        val g = c.request(req())!!
        assertTrue(c.failed(g))
        assertFalse(c.active)
        assertNotNull(c.request(req())) // a later identical start reopens
    }

    @Test
    fun stopMakesItIdleAndInvalidatesTheGeneration() {
        val c = CameraTracker()
        val g = c.request(req())!!
        assertTrue(c.stop())
        assertFalse(c.active)
        assertNull(c.started(g, 1, "realtime"))
        assertFalse(c.stop()) // nothing to stop
    }
}

class StatsClampTest {
    @Test
    fun ratesFromCounterDeltas() {
        val s = StatsMath.sample(
            prev = StreamCounters(frames = 100, bytes = 1_000_000, dropped = 3),
            cur = StreamCounters(frames = 160, bytes = 2_000_000, dropped = 5),
            elapsedMs = 2_000,
            batteryC = 31.5,
        )
        assertEquals(30.0, s.fps, 1e-9)
        assertEquals(4_000, s.kbps) // 1 MB in 2 s = 4000 kbit/s
        assertEquals(5L, s.droppedAus)
        assertEquals(31.5, s.batteryC, 1e-9)
    }

    @Test
    fun nonFiniteAndNegativeBecomeZero() {
        assertEquals(0.0, StatsMath.clean(Double.NaN), 0.0)
        assertEquals(0.0, StatsMath.clean(Double.POSITIVE_INFINITY), 0.0)
        assertEquals(0.0, StatsMath.clean(-4.0), 0.0)
        assertEquals(2.5, StatsMath.clean(2.5), 0.0)
    }

    @Test
    fun zeroElapsedOrCounterResetGivesZeroNotNaN() {
        val s = StatsMath.sample(StreamCounters(10, 10, 0), StreamCounters(10, 10, 0), elapsedMs = 0, batteryC = Double.NaN)
        assertEquals(0.0, s.fps, 0.0)
        assertEquals(0, s.kbps)
        assertEquals(0.0, s.batteryC, 0.0)
        // Counters went backwards (new streamer): no negative rates.
        val r = StatsMath.sample(StreamCounters(500, 9_000_000, 9), StreamCounters(10, 10, -1), 2_000, -3.0)
        assertEquals(0.0, r.fps, 0.0)
        assertEquals(0, r.kbps)
        assertEquals(0L, r.droppedAus)
        assertEquals(0.0, r.batteryC, 0.0)
    }

    @Test
    fun kbpsSaturatesInsteadOfOverflowing() {
        val s = StatsMath.sample(StreamCounters(0, 0, 0), StreamCounters(1, Long.MAX_VALUE / 2, 0), 1, 0.0)
        assertEquals(Int.MAX_VALUE, s.kbps)
    }
}

class ReadyTextTest {
    @Test
    fun notificationStates() {
        assertEquals("Not paired", ReadyText.notification(pcName = null, streaming = false))
        assertEquals("Ready", ReadyText.notification(pcName = "desk", streaming = false))
        assertEquals("Streaming to desk", ReadyText.notification(pcName = "desk", streaming = true))
    }
}

class ControllerRuleTest {
    private val toA = StartCamera(1280, 720, 30, 4_000_000, 5004, "10.0.0.2")
    private val state = io.github.chaingenhash.phonecam.control.CameraState(toA, 7, "realtime")

    @Test
    fun cameraKeepsOnlyForAControllerAtTheSameIp() {
        assertTrue(ControllerRule.cameraKeeps(streamingTo = "10.0.0.2", controllerIp = "10.0.0.2"))
        assertFalse(ControllerRule.cameraKeeps(streamingTo = "10.0.0.2", controllerIp = "10.0.0.3"))
        assertTrue(ControllerRule.cameraKeeps(streamingTo = null, controllerIp = "10.0.0.3")) // nothing to stop
    }

    @Test
    fun aReAnnouncedCameraKeepsItsInfo() {
        val info = io.github.chaingenhash.phonecam.control.CameraInfo(65.2f, 90, 1440, 1080, true)
        assertEquals(info, ControllerRule.cameraFor(state.copy(info = info), "10.0.0.2")?.info)
    }

    @Test
    fun sessionsAreToldAboutTheCameraOnlyIfItStreamsToThem() {
        assertEquals(state, ControllerRule.cameraFor(state, "10.0.0.2"))
        assertNull(ControllerRule.cameraFor(state, "10.0.0.3")) // B must not hear `started` for A's stream
        assertNull(ControllerRule.cameraFor(null, "10.0.0.2"))
        assertNull(ControllerRule.cameraFor(state.copy(start = null), "10.0.0.2")) // destination unknown
    }

    @Test
    fun orphanTimerIsClearedOnlyByAMatchingController() {
        // The service's rule: re-auth from the streamed-to IP cancels the grace; another IP stops the camera.
        val t = OrphanTimer()
        t.controllerLost(0L)
        if (ControllerRule.cameraKeeps("10.0.0.2", "10.0.0.3")) t.controllerAuthed()
        assertTrue(t.expired(10_000L))
        if (ControllerRule.cameraKeeps("10.0.0.2", "10.0.0.2")) t.controllerAuthed()
        assertFalse(t.expired(10_000L))
    }
}

class ConnectionPolicyTest {
    private fun c(key: Int, ip: String, at: Long, authed: Boolean = false, pairing: Boolean = false) =
        ConnInfo(key, ip, at, authed, pairing)

    @Test
    fun acceptsUnderTheLimits() {
        assertEquals(Admission.Accept, ConnectionPolicy.admit("10.0.0.9", listOf(c(1, "10.0.0.2", 0, authed = true))))
    }

    @Test
    fun fifthUnauthenticatedFromOneIpIsRefused() {
        val four = (1..4).map { c(it, "10.0.0.66", it.toLong()) }
        assertEquals(Admission.Refuse, ConnectionPolicy.admit("10.0.0.66", four))
        assertEquals(Admission.Accept, ConnectionPolicy.admit("10.0.0.2", four)) // the PC still gets in
    }

    @Test
    fun authenticatedConnectionsDoNotCountTowardsThePerIpCap() {
        val conns = (1..3).map { c(it, "10.0.0.2", it.toLong()) } + c(4, "10.0.0.2", 0, authed = true)
        assertEquals(Admission.Accept, ConnectionPolicy.admit("10.0.0.2", conns))
    }

    @Test
    fun atTheGlobalCapTheOldestPlainUnauthenticatedIsEvicted() {
        val conns = listOf(
            c(1, "10.0.0.2", 0, authed = true),
            c(2, "10.0.0.3", 1, pairing = true),
        ) + (3..ConnectionPolicy.MAX_TOTAL).map { c(it, "10.0.${it}.1", 100L + it) }
        assertEquals(ConnectionPolicy.MAX_TOTAL, conns.size)
        assertEquals(Admission.Evict(3), ConnectionPolicy.admit("10.0.0.2", conns))
    }

    @Test
    fun atTheGlobalCapWithNothingEvictableTheNewOneIsRefused() {
        val conns = (1..ConnectionPolicy.MAX_TOTAL).map { c(it, "10.0.$it.1", it.toLong(), authed = it == 1, pairing = it != 1) }
        assertEquals(Admission.Refuse, ConnectionPolicy.admit("10.0.0.2", conns))
    }
}
