package io.github.chaingenhash.phonecam.stream

import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * Tiny bounded queue of access units between the encoder and the UDP thread, sized so it can never
 * hold more than ~100 ms of video. When an AU arrives and the queue is full, the backlog is cleared
 * and non-key AUs are dropped until the next keyframe (P-frames after a gap are useless to the
 * receiver, which gates on IDR anyway). A keyframe always gets in and ends the wait.
 */
class SendQueue<T>(private val capacity: Int = 3) {
    private val lock = ReentrantLock()
    private val notEmpty = lock.newCondition()
    private val items = ArrayDeque<T>()

    /** Access units discarded by the policy (cleared backlog + rejected arrivals). */
    @Volatile var dropped = 0L
        private set
    @Volatile var waitingForKeyframe = false
        private set

    /** Never blocks. Returns false if [item] was dropped. */
    fun offer(item: T, isKey: Boolean): Boolean = lock.withLock {
        if (waitingForKeyframe) {
            if (!isKey) { dropped++; return false }
            waitingForKeyframe = false
        } else if (items.size >= capacity) {
            dropped += items.size
            items.clear()
            if (!isKey) { dropped++; waitingForKeyframe = true; return false }
        }
        items.addLast(item)
        notEmpty.signal()
        true
    }

    /** Blocks until an item is available; throws InterruptedException when interrupted. */
    fun take(): T = lock.withLock {
        while (items.isEmpty()) notEmpty.await()
        items.removeFirst()
    }

    fun poll(): T? = lock.withLock { items.removeFirstOrNull() }
}
