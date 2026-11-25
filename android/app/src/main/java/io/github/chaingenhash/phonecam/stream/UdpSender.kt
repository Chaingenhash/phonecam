package io.github.chaingenhash.phonecam.stream

import android.util.Log
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.util.concurrent.ArrayBlockingQueue

/** Sends RTP packets from its own thread. [send] never blocks; it drops when the queue is full. */
class UdpSender(private val host: String, private val port: Int) {
    private val queue = ArrayBlockingQueue<List<ByteArray>>(120)
    @Volatile private var running = true
    private val socket = DatagramSocket()
    @Volatile var droppedAccessUnits = 0L
        private set

    private val thread = Thread({ loop() }, "phonecam-udp").apply { start() }

    fun send(packets: List<ByteArray>) {
        if (!queue.offer(packets)) droppedAccessUnits++
    }

    fun close() {
        running = false
        thread.interrupt()
        socket.close()
    }

    private fun loop() {
        val addr = try {
            InetAddress.getByName(host)
        } catch (e: Exception) {
            Log.e(TAG, "udp: cannot resolve $host", e)
            return
        }
        Log.i(TAG, "udp: sending to ${addr.hostAddress}:$port")
        while (running) {
            val batch = try { queue.take() } catch (_: InterruptedException) { break }
            for (p in batch) {
                try {
                    socket.send(DatagramPacket(p, p.size, addr, port))
                } catch (e: Exception) {
                    if (running) Log.w(TAG, "udp: send failed: $e")
                    break
                }
            }
        }
    }

    private companion object { const val TAG = "phonecam" }
}
