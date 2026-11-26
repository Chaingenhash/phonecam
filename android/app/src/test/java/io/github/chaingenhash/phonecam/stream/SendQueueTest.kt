package io.github.chaingenhash.phonecam.stream

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SendQueueTest {
    private fun drain(q: SendQueue<String>): List<String> = generateSequence { q.poll() }.toList()

    @Test
    fun belowCapacityKeepsOrder() {
        val q = SendQueue<String>(3)
        assertTrue(q.offer("I0", true)); assertTrue(q.offer("P1", false)); assertTrue(q.offer("P2", false))
        assertEquals(listOf("I0", "P1", "P2"), drain(q))
        assertEquals(0L, q.dropped)
        assertFalse(q.waitingForKeyframe)
    }

    @Test
    fun fullQueuePlusPClearsAndWaitsForKeyframe() {
        val q = SendQueue<String>(3)
        q.offer("I0", true); q.offer("P1", false); q.offer("P2", false)
        assertFalse(q.offer("P3", false))
        assertTrue(q.waitingForKeyframe)
        assertNull(q.poll())
        assertEquals(4L, q.dropped) // 3 cleared + the incoming P
    }

    @Test
    fun pWhileWaitingIsDropped() {
        val q = SendQueue<String>(3)
        q.offer("I0", true); q.offer("P1", false); q.offer("P2", false); q.offer("P3", false)
        assertFalse(q.offer("P4", false))
        assertFalse(q.offer("P5", false))
        assertNull(q.poll())
        assertEquals(6L, q.dropped)
        assertTrue(q.waitingForKeyframe)
    }

    @Test
    fun keyframeWhileWaitingIsEnqueuedAndResumesNormalMode() {
        val q = SendQueue<String>(3)
        q.offer("I0", true); q.offer("P1", false); q.offer("P2", false); q.offer("P3", false)
        q.offer("P4", false)
        assertTrue(q.offer("I5", true))
        assertFalse(q.waitingForKeyframe)
        assertTrue(q.offer("P6", false))
        assertEquals(listOf("I5", "P6"), drain(q))
    }

    @Test
    fun keyframeOnFullQueueReplacesBacklog() {
        val q = SendQueue<String>(3)
        q.offer("I0", true); q.offer("P1", false); q.offer("P2", false)
        assertTrue(q.offer("I3", true))
        assertFalse(q.waitingForKeyframe)
        assertEquals(listOf("I3"), drain(q))
        assertEquals(3L, q.dropped)
    }

    @Test
    fun takeBlocksUntilOffer() {
        val q = SendQueue<String>(3)
        val t = Thread { Thread.sleep(50); q.offer("I0", true) }.apply { start() }
        assertEquals("I0", q.take())
        t.join()
    }
}
