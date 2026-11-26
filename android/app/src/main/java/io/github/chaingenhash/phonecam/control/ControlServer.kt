package io.github.chaingenhash.phonecam.control

import android.os.SystemClock
import android.util.Log
import io.github.chaingenhash.phonecam.ready.KeepAlive
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket

/**
 * Control protocol v1 server: TCP on 0.0.0.0:[port], an accept thread and one
 * thread per connection, each with its own [ControlSession].
 *
 * - At most one authenticated controller: a newly authenticated session
 *   becomes the controller and the old connection is closed *before* its
 *   `auth_ok` is sent. A pairing connection may run alongside.
 * - Read timeout per connection from [ControlSession.closeDeadlineMs]
 *   (5 s unauthenticated, the pairing window after `pair_pub`); once
 *   authenticated, 5 s without inbound traffic closes it ([KeepAlive]).
 * - [SessionAction.Reply]/[SessionAction.Close] are performed here;
 *   [SessionAction.SavePairing] first closes every other connection (their
 *   sessions hold the old secret, and pairing drops the controller); every
 *   other action goes to [onAction] (called with the connection's lock held:
 *   do not block, post to your own thread).
 * - [onControllerLost] fires when the controller's connection ends (not when
 *   it is replaced by a new controller); [onControllerAuthed] on every new controller.
 * - Every connection ends with [ControlSession.onClosed]; a Throwable from one
 *   client never reaches the app.
 */
class ControlServer(
    private val port: Int = PORT,
    private val sessionFactory: (peerIp: String, nowMs: Long) -> ControlSession,
    private val onAction: (Peer, SessionAction) -> Unit,
    /** Current camera state for sessions (read under each connection's lock). */
    private val cameraProvider: () -> CameraState? = { null },
    private val onControllerAuthed: () -> Unit = {},
    private val onControllerLost: () -> Unit = {},
    private val nowMs: () -> Long = { SystemClock.elapsedRealtime() },
) {
    /** One connection. All session access and writes happen under [lock]. */
    inner class Peer internal constructor(private val socket: Socket, val session: ControlSession) {
        val ip: String = socket.inetAddress?.hostAddress ?: "?"
        internal val lock = Any()
        @Volatile internal var closed = false

        /**
         * Run [block] on this connection's session and perform the returned
         * actions, unless the connection is already closed. For the service's
         * thread (camera events, stats).
         */
        fun call(block: (ControlSession) -> List<SessionAction>) {
            synchronized(lock) {
                if (closed) return
                try {
                    perform(block(session))
                } catch (t: Throwable) {
                    Log.e(TAG, "control[$ip]: ${t.javaClass.simpleName} in a session call", t)
                    closeSocket()
                }
            }
        }

        internal fun handle(msg: JSONObject) {
            synchronized(lock) {
                if (closed) return
                val wasAuthed = session.authenticated
                val actions = session.onMessage(msg, nowMs())
                // Become the controller (closing the old one) before auth_ok goes out.
                if (!wasAuthed && session.authenticated) promote(this)
                perform(actions)
            }
        }

        /** In order; [SessionAction.Close] (or a failed write) ends the list. Lock held. */
        internal fun perform(actions: List<SessionAction>) {
            for (a in actions) {
                when (a) {
                    is SessionAction.Reply -> if (!send(a.msg)) { closeSocket(); return }
                    SessionAction.Close -> { closeSocket(); return }
                    is SessionAction.SavePairing -> {
                        closeAllExcept(this)
                        onAction(this, a)
                    }
                    else -> onAction(this, a)
                }
            }
        }

        internal fun send(msg: JSONObject): Boolean = try {
            Proto.write(socket.getOutputStream(), msg)
            true
        } catch (e: IOException) {
            Log.i(TAG, "control[$ip]: write failed: $e")
            false
        }

        /** Thread-safe; unblocks this connection's reader, whose thread then cleans up. */
        fun closeSocket() {
            closed = true
            try { socket.close() } catch (_: IOException) {}
        }
    }

    private val lock = Any()
    private val peers = mutableSetOf<Peer>()
    private var controller: Peer? = null
    @Volatile private var running = false
    @Volatile private var serverSocket: ServerSocket? = null
    private var acceptThread: Thread? = null
    private val connections = java.util.concurrent.atomic.AtomicInteger()

    fun start() {
        if (running) return
        running = true
        acceptThread = Thread(::acceptLoop, "phonecam-ctl-accept").apply { isDaemon = true; start() }
    }

    fun shutdown() {
        running = false
        try { serverSocket?.close() } catch (_: IOException) {}
        closeAllExcept(null)
    }

    fun controller(): Peer? = synchronized(lock) { controller }

    /** Close every connection (Forget PC: no session may keep the old secret). */
    fun closeAll() = closeAllExcept(null)

    /** Re-read [cameraProvider] into every session (after the camera changed). */
    fun refreshCamera() {
        for (p in synchronized(lock) { peers.toList() }) {
            synchronized(p.lock) { if (!p.closed) p.session.camera = cameraProvider() }
        }
    }

    private fun closeAllExcept(keep: Peer?) {
        for (p in synchronized(lock) { peers.toList() }) if (p !== keep) p.closeSocket()
    }

    private fun promote(p: Peer) {
        val old = synchronized(lock) {
            val o = controller
            controller = p
            o
        }
        if (old != null && old !== p) {
            Log.i(TAG, "control[${p.ip}]: new controller replaces ${old.ip}")
            old.closeSocket()
        }
        onControllerAuthed()
    }

    private fun acceptLoop() {
        while (running) {
            val ss = try {
                ServerSocket().apply {
                    reuseAddress = true
                    bind(InetSocketAddress(InetAddress.getByName("0.0.0.0"), port))
                }
            } catch (e: IOException) {
                Log.w(TAG, "control: cannot bind 0.0.0.0:$port ($e); retrying")
                try { Thread.sleep(BIND_RETRY_MS) } catch (_: InterruptedException) { return }
                continue
            }
            serverSocket = ss
            if (!running) { ss.close(); return }
            Log.i(TAG, "control: listening on 0.0.0.0:$port")
            try {
                while (running) {
                    val s = ss.accept()
                    if (connections.incrementAndGet() > MAX_CONNECTIONS) {
                        connections.decrementAndGet()
                        Log.w(TAG, "control: ${s.inetAddress?.hostAddress} refused, $MAX_CONNECTIONS connections open")
                        try { s.close() } catch (_: IOException) {}
                        continue
                    }
                    Thread({
                        try { serve(s) } finally { connections.decrementAndGet() }
                    }, "phonecam-ctl-conn").apply { isDaemon = true; start() }
                }
            } catch (e: IOException) {
                if (running) Log.w(TAG, "control: accept failed: $e")
            } catch (t: Throwable) {
                Log.e(TAG, "control: accept loop", t)
            } finally {
                try { ss.close() } catch (_: IOException) {}
            }
        }
    }

    private fun serve(socket: Socket) {
        var peer: Peer? = null
        try {
            socket.tcpNoDelay = true
            val ip = socket.inetAddress?.hostAddress ?: throw IOException("no peer address")
            val p = Peer(socket, sessionFactory(ip, nowMs()))
            peer = p
            synchronized(lock) { peers += p }
            Log.i(TAG, "control[$ip]: connected")
            // The deadline is enforced on every socket read, not once per frame, so a
            // client trickling a frame byte by byte cannot outlive its 5 s.
            val input = BufferedInputStream(DeadlineInputStream(socket) {
                synchronized(p.lock) { KeepAlive.readTimeoutMs(p.session.closeDeadlineMs(), nowMs()) }
            })
            synchronized(p.lock) {
                // After registering, so a concurrent refreshCamera() cannot be missed.
                p.session.camera = cameraProvider()
                if (!p.send(p.session.hello())) return
            }
            while (running && !p.closed) {
                p.handle(Proto.read(input)) // deadline, silence, EOF, framing/JSON error: IOException
            }
        } catch (e: IOException) {
            Log.i(TAG, "control[${peer?.ip}]: closed: $e")
        } catch (t: Throwable) {
            Log.e(TAG, "control[${peer?.ip}]: ${t.javaClass.simpleName}", t)
        } finally {
            try { socket.close() } catch (_: IOException) {}
            peer?.let(::cleanUp)
        }
    }

    private fun cleanUp(p: Peer) {
        try {
            synchronized(p.lock) {
                p.closed = true
                // HideCode / pairing-lock release; Reply/Close are moot on a closed socket.
                for (a in p.session.onClosed()) {
                    if (a !is SessionAction.Reply && a != SessionAction.Close) onAction(p, a)
                }
            }
        } catch (t: Throwable) {
            Log.e(TAG, "control[${p.ip}]: cleanup", t)
        }
        val wasController = synchronized(lock) {
            peers -= p
            (controller === p).also { if (it) controller = null }
        }
        if (wasController) {
            Log.i(TAG, "control[${p.ip}]: controller lost")
            try { onControllerLost() } catch (t: Throwable) { Log.e(TAG, "control: onControllerLost", t) }
        }
    }

    /** Sets the socket timeout before each read from [timeoutMs]; null = deadline passed. */
    private class DeadlineInputStream(private val socket: Socket, private val timeoutMs: () -> Long?) :
        java.io.InputStream() {
        private val inner = socket.getInputStream()

        private fun arm() {
            val t = timeoutMs() ?: throw java.net.SocketTimeoutException("deadline passed")
            socket.soTimeout = t.toInt()
        }

        override fun read(): Int { arm(); return inner.read() }
        override fun read(b: ByteArray, off: Int, len: Int): Int { arm(); return inner.read(b, off, len) }
        override fun available(): Int = inner.available()
        override fun close() = inner.close()
    }

    companion object {
        const val PORT = 5005
        private const val TAG = "phonecam"
        private const val BIND_RETRY_MS = 2_000L
        /** Controller + a pairing connection + reconnect overlap, with room to spare; more is a flood. */
        private const val MAX_CONNECTIONS = 16
    }
}
