package io.github.chaingenhash.phonecam.stream

import android.util.Log
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress

/** Sends RTP packets from its own thread. [send] never blocks; backlog policy is [SendQueue]. */
class UdpSender(private val host: String, private val port: Int) {
    private val queue = SendQueue<List<ByteArray>>(capacity = 3)
    @Volatile private var running = true
    private val socket = DatagramSocket()
    val droppedAccessUnits: Long get() = queue.dropped

    private val thread = Thread({ loop() }, "phonecam-udp").apply { start() }

    fun send(packets: List<ByteArray>, isKey: Boolean) {
        queue.offer(packets, isKey)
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
