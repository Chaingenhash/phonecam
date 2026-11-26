package io.github.chaingenhash.phonecam.control

import android.os.SystemClock
import android.util.Log
import io.github.chaingenhash.phonecam.ready.Admission
import io.github.chaingenhash.phonecam.ready.ConnInfo
import io.github.chaingenhash.phonecam.ready.ConnectionPolicy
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
 * - [SessionAction.Reply]/[SessionAction.Close] are performed here; every
 *   other action goes to [onAction] (called with the connection's lock held:
 *   do not block, post to your own thread). [SessionAction.SavePairing] goes to
 *   [onAction] first (which must persist it synchronously, so connections
 *   accepted from then on get the new pairing), then every other connection is
 *   closed (old secret; pairing drops the controller), then [onPairingSaved].
 * - [onControllerLost] fires when the controller's connection ends (not when
 *   it is replaced by a new controller); [onControllerAuthed] (with its IP) on
 *   every new controller.
 * - Admission ([ConnectionPolicy]): at most 4 unauthenticated connections per
 *   source IP; at 16 the oldest unauthenticated, non-pairing one is evicted.
 * - The session reads the stored pairing when a PC authenticates, so a pairing
 *   saved (or forgotten) after a connection opened applies to it.
 * - [enterCode] passes the code the user typed to the session asking for it.
 * - Every connection ends with [ControlSession.onClosed]; a Throwable from one
 *   client never reaches the app.
 */
class ControlServer(
    private val port: Int = PORT,
    private val sessionFactory: (peerIp: String, nowMs: Long) -> ControlSession,
    private val onAction: (Peer, SessionAction) -> Unit,
    /** Camera state to tell a session at this IP (read under its connection's lock). */
    private val cameraProvider: (peerIp: String) -> CameraState? = { null },
    private val onControllerAuthed: (peerIp: String) -> Unit = {},
    private val onControllerLost: () -> Unit = {},
    private val onPairingSaved: () -> Unit = {},
    private val nowMs: () -> Long = { SystemClock.elapsedRealtime() },
) {
    /** One connection. All session access and writes happen under [lock]. */
    inner class Peer internal constructor(
        private val socket: Socket,
        val ip: String,
        val session: ControlSession,
        internal val openedAtMs: Long,
    ) {
        internal val lock = Any()
        /** Set as soon as the connection is being closed, by any thread. */
        @Volatile var closed = false
            internal set
        // Mirrors of the session's state for the accept thread's admission policy.
        @Volatile internal var authenticated = false
        @Volatile internal var pairing = false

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
                authenticated = session.authenticated
                pairing = session.isPairing
                perform(actions)
                pairing = session.isPairing
            }
        }

        /** In order; [SessionAction.Close] (or a failed write) ends the list. Lock held. */
        internal fun perform(actions: List<SessionAction>) {
            for (a in actions) {
                when (a) {
                    is SessionAction.Reply -> if (!send(a.msg)) { closeSocket(); return }
                    SessionAction.Close -> { closeSocket(); return }
                    is SessionAction.SavePairing -> {
                        onAction(this, a) // persisted before anything else can connect with the old pairing
                        closeAllExcept(this)
                        onPairingSaved()
                    }
                    else -> if (!closed) onAction(this, a)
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

        internal fun socketForServe(): Socket = socket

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

    /**
     * The user typed [code] on the phone: hand it to the session asking for it
     * (at most one: the pairing lock). Does network I/O: not on the main thread.
     */
    fun enterCode(code: String) {
        val p = synchronized(lock) { peers.toList() }.firstOrNull { !it.closed && it.pairing }
        p?.call { s -> s.onCodeEntered(code, nowMs()).also { p.pairing = s.isPairing } }
            ?: Log.i(TAG, "control: a code was typed but no pairing is waiting for one")
    }

    /** Re-read [cameraProvider] into every session (after the camera changed). */
    fun refreshCamera() {
        for (p in synchronized(lock) { peers.toList() }) {
            synchronized(p.lock) { if (!p.closed) p.session.camera = cameraProvider(p.ip) }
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
        onControllerAuthed(p.ip)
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
                    val p = admit(s) ?: continue
                    Thread({ serve(p) }, "phonecam-ctl-conn").apply { isDaemon = true; start() }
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

    /** Registers a Peer for [s] if [ConnectionPolicy] admits it (evicting another if it says so). */
    private fun admit(s: Socket): Peer? {
        try {
            val ip = s.inetAddress?.hostAddress ?: throw IOException("no peer address")
            val now = nowMs()
            val p = Peer(s, ip, sessionFactory(ip, now), now)
            val decision = synchronized(lock) {
                val open = peers.filter { !it.closed }
                val d = ConnectionPolicy.admit(ip, open.map { ConnInfo(it, it.ip, it.openedAtMs, it.authenticated, it.pairing) })
                if (d != Admission.Refuse) peers += p
                d
            }
            when (decision) {
                Admission.Accept -> Unit
                Admission.Refuse -> {
                    Log.w(TAG, "control[$ip]: refused (connection limits)")
                    s.close()
                    return null
                }
                is Admission.Evict<*> -> {
                    val victim = decision.key as Peer
                    Log.w(TAG, "control[${victim.ip}]: evicted for $ip (connection limit)")
                    victim.closeSocket()
                }
            }
            return p
        } catch (t: Throwable) {
            Log.w(TAG, "control: admission failed: $t")
            try { s.close() } catch (_: IOException) {}
            return null
        }
    }

    private fun serve(p: Peer) {
        val socket = p.socketForServe()
        try {
            socket.tcpNoDelay = true
            Log.i(TAG, "control[${p.ip}]: connected")
            // The deadline is enforced on every socket read, not once per frame, so a
            // client trickling a frame byte by byte cannot outlive its 5 s.
            val input = BufferedInputStream(DeadlineInputStream(socket) {
                synchronized(p.lock) { KeepAlive.readTimeoutMs(p.session.closeDeadlineMs(), nowMs()) }
            })
            synchronized(p.lock) {
                // After registering, so a concurrent refreshCamera() cannot be missed.
                p.session.camera = cameraProvider(p.ip)
                if (!p.send(p.session.hello())) return
            }
            while (running && !p.closed) {
                p.handle(Proto.read(input)) // deadline, silence, EOF, framing/JSON error: IOException
            }
        } catch (e: IOException) {
            Log.i(TAG, "control[${p.ip}]: closed: $e")
        } catch (t: Throwable) {
            Log.e(TAG, "control[${p.ip}]: ${t.javaClass.simpleName}", t)
        } finally {
            try { socket.close() } catch (_: IOException) {}
            cleanUp(p)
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
        /** 5005 for the release app, 5006 for the debug app (both advertised over mDNS). */
        val PORT = io.github.chaingenhash.phonecam.BuildConfig.CONTROL_PORT
        private const val TAG = "phonecam"
        private const val BIND_RETRY_MS = 2_000L
    }
}
