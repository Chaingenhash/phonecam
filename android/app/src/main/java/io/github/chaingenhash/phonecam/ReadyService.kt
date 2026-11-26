package io.github.chaingenhash.phonecam

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import io.github.chaingenhash.phonecam.control.Advertiser
import io.github.chaingenhash.phonecam.control.CameraState
import io.github.chaingenhash.phonecam.control.ControlServer
import io.github.chaingenhash.phonecam.control.ControlSession
import io.github.chaingenhash.phonecam.control.PairingWindow
import io.github.chaingenhash.phonecam.control.SessionAction
import io.github.chaingenhash.phonecam.control.StoredPairing
import io.github.chaingenhash.phonecam.ready.CameraTracker
import io.github.chaingenhash.phonecam.ready.ControllerRule
import io.github.chaingenhash.phonecam.ready.OrphanTimer
import io.github.chaingenhash.phonecam.ready.ReadyText
import io.github.chaingenhash.phonecam.ready.StatsMath
import io.github.chaingenhash.phonecam.ready.StreamCounters
import io.github.chaingenhash.phonecam.stream.CameraStreamer
import io.github.chaingenhash.phonecam.stream.PhoneClock
import io.github.chaingenhash.phonecam.stream.StreamConfig
import java.security.SecureRandom
import io.github.chaingenhash.phonecam.stream.CameraFailure

/**
 * Ready mode: a foreground service (type camera, started while the activity is
 * visible so it may open the camera later from the background) that keeps the
 * camera closed until an authenticated PC sends `start`. Owns the control
 * server, the NSD advertisement and the camera.
 *
 * Camera, orphan timer and stats run on one thread ([ctl]); connection threads
 * post to it. Rules: identical `start` while opening or streaming is a no-op;
 * after `stop` the requester always gets `stopped`; when the authenticated
 * controller's connection ends the camera keeps streaming to the same IP for at
 * most 10 s, then stops unless a PC re-authenticated.
 */
class ReadyService : Service() {
    private lateinit var prefs: Prefs
    /** Pongs read it; set from each stream's first frame (ctl thread). */
    private lateinit var clock: PhoneClock
    /** SENSOR_INFO_TIMESTAMP_SOURCE: the guess when a frame fits neither clock. */
    private var sensorRealtime = false
    private lateinit var server: ControlServer
    private lateinit var advertiser: Advertiser
    private val ctlThread = HandlerThread("phonecam-ready").apply { start() }
    private val ctl = Handler(ctlThread.looper)
    private val rng = SecureRandom()

    // ctl thread only.
    private val tracker = CameraTracker()
    private val orphan = OrphanTimer()
    private var streamer: CameraStreamer? = null
    private var prevCounters = StreamCounters(0, 0, 0)
    private var prevStatsAt = 0L
    private var wakeLock: PowerManager.WakeLock? = null

    /** What new sessions are told about the camera (written on ctl, read by connection threads). */
    @Volatile private var cameraState: CameraState? = null
    /** Set first thing in onDestroy: no camera may start after it. */
    @Volatile private var destroyed = false
    private var multicastLock: WifiManager.MulticastLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    /** Run [block] on the ctl thread; an exception there must not kill the app. */
    private fun onCtl(block: () -> Unit) {
        ctl.post(guarded(block))
    }

    private fun guarded(block: () -> Unit) = Runnable {
        try { block() } catch (t: Throwable) { Log.e(TAG, "ready: ${t.javaClass.simpleName} on the control thread", t) }
    }

    override fun onCreate() {
        super.onCreate()
        instance = this
        prefs = Prefs(this)
        clock = PhoneClock.forBackCamera(this)
        sensorRealtime = clock.realtime
        Log.i(TAG, "ready: phone_id ${prefs.phoneId}, camera clock ${clock.name} (sensor; checked on the first frame)")
        server = ControlServer(
            sessionFactory = ::newSession,
            onAction = ::onAction,
            cameraProvider = { ip -> ControllerRule.cameraFor(cameraState, ip) },
            onControllerAuthed = { ip -> onCtl { controllerAuthed(ip) } },
            onControllerLost = { onCtl(::controllerLost) },
            onPairingSaved = {
                // The old controller (closed by the server) is no longer trusted: no orphan grace.
                onCtl {
                    if (tracker.active) Log.i(TAG, "ready: new pairing, stopping the camera")
                    stopCameraAndForget()
                }
            },
        )
        advertiser = Advertiser(this, ControlServer.PORT, prefs.phoneId, Build.MODEL)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            startForeground(NOTIF_ID, notification(statusText()), ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA)
        } catch (e: Exception) {
            // E.g. a sticky restart from the background: a camera FGS needs the app visible to start.
            Log.e(TAG, "ready: cannot enter the foreground: $e")
            stopSelf()
            return START_NOT_STICKY
        }
        if (!running) {
            running = true
            multicastLock = getSystemService(WifiManager::class.java)
                ?.createMulticastLock("phonecam-mdns")?.apply { setReferenceCounted(false); acquire() }
            server.start()
            advertiser.start()
            Log.i(TAG, "ready: started")
        }
        if (intent?.action == ACTION_FORGET) onCtl(::forget)
        onCtl(::updateStatus)
        return START_STICKY
    }

    override fun onDestroy() {
        destroyed = true
        instance = null
        running = false
        advertiser.stop()
        server.shutdown()
        onCtl {
            stopCamera()
            cameraState = null
        }
        ctlThread.quitSafely()
        multicastLock?.let { if (it.isHeld) it.release() }
        hideCode()
        status = "stopped"
        notifyUi()
        Log.i(TAG, "ready: destroyed")
        super.onDestroy()
    }

    private fun newSession(peerIp: String, nowMs: Long) = ControlSession(
        phoneId = prefs.phoneId,
        name = Build.MODEL,
        pairing = { prefs.pairing }, // read at use: a later SavePairing/Forget applies
        pairingWindow = pairingWindow,
        rng = rng,
        peerIp = peerIp,
        openedAtMs = nowMs,
        clockUs = clock::nowUs,
    )

    /** From connection threads, with that connection's lock held: never block here. */
    private fun onAction(peer: ControlServer.Peer, a: SessionAction) {
        when (a) {
            is SessionAction.StartCamera -> onCtl { startCamera(peer, a) }
            SessionAction.StopCamera -> onCtl {
                stopCameraAndForget()
                peer.call { it.onCameraStopped("requested") } // always, even if nothing was running
            }
            is SessionAction.AskCode -> {
                askCode = a
                notifyUi()
            }
            SessionAction.HideCode -> hideCode()
            is SessionAction.SavePairing -> {
                // Synchronously: the server closes the other connections right after, and
                // any connection accepted from now on must get the new pairing.
                prefs.pairing = StoredPairing(a.pcId, a.pcName, a.secret)
                Log.i(TAG, "ready: paired with ${a.pcName} (${a.pcId})")
            }
            is SessionAction.Reply, SessionAction.Close -> Unit // performed by the server
        }
    }

    // --- ctl thread --------------------------------------------------------

    private fun startCamera(peer: ControlServer.Peer, req: SessionAction.StartCamera) {
        // Posted from a connection thread: by now that peer may have been replaced,
        // closed (Forget, new pairing) or the service destroyed. Video only for the current controller.
        if (destroyed || peer.closed || server.controller() !== peer) {
            Log.i(TAG, "ready: start from ${peer.ip} dropped (no longer the controller)")
            return
        }
        val gen = tracker.request(req) ?: run {
            Log.i(TAG, "ready: identical start while the camera is opening or streaming: no-op")
            return
        }
        stopStreamer()
        cameraState = null
        server.refreshCamera()
        Log.i(TAG, "ready: start ${req.width}x${req.height}@${req.fps} ${req.bitrate} bps ${req.tuning} -> ${req.peerIp}:${req.udpPort}")
        val cfg = StreamConfig(req.peerIp, req.udpPort, req.width, req.height, req.fps, req.bitrate, req.tuning,
            req.orientation, req.captureWidth, req.captureHeight)
        acquireWakeLock()
        try {
            streamer = CameraStreamer(
                this, cfg,
                onFatal = { msg -> onCtl { cameraFailed(gen, msg) } },
                clockGuess = sensorRealtime,
                onCapturing = { ssrc, realtime, info -> onCtl { cameraCapturing(gen, ssrc, realtime, info) } },
            ).also { it.start() }
        } catch (e: Exception) {
            Log.e(TAG, "ready: cannot start the camera", e)
            val reason = (e as? android.hardware.camera2.CameraAccessException)?.reason
            cameraFailed(gen, CameraFailure.message(reason, null, e.message ?: e.javaClass.simpleName))
        }
        updateStatus()
    }

    /** The first frame of generation [gen] is encoded; its timestamps are on [realtime] or monotonic. */
    private fun cameraCapturing(gen: Long, ssrc: Int, realtime: Boolean, info: io.github.chaingenhash.phonecam.control.CameraInfo?) {
        val st = tracker.started(gen, ssrc, PhoneClock.clockName(realtime)) ?: return
        // Before `started` goes out: every pong from now on is on the stream's clock.
        if (clock.realtime != realtime) Log.i(TAG, "ready: pong clock now ${PhoneClock.clockName(realtime)} (was ${clock.name})")
        clock.realtime = realtime
        // With the info: refreshCamera() re-reads cameraState for every session, and re-announces it.
        val withInfo = st.copy(info = info)
        cameraState = withInfo
        server.controller()?.takeIf { it.ip == st.start?.peerIp }
            ?.call { s -> s.onCameraStarted(ssrc, st.clock, info) }
        server.refreshCamera()
        prevCounters = streamer?.counters() ?: StreamCounters(0, 0, 0)
        prevStatsAt = SystemClock.elapsedRealtime()
        ctl.removeCallbacks(statsTick)
        ctl.postDelayed(statsTick, STATS_MS)
        updateStatus()
    }

    private fun cameraFailed(gen: Long, msg: String) {
        if (!tracker.failed(gen)) return
        Log.e(TAG, "ready: camera failed: $msg")
        if (msg.startsWith(CameraFailure.BLOCKED_PREFIX)) {
            Log.w(TAG, "ready: camera blocked by Android policy (app not started from the screen; check Display over other apps)")
        }
        stopStreamer()
        cameraState = null
        server.controller()?.call { it.onCameraError(msg) }
        server.refreshCamera()
        lastError = msg
        updateStatus()
    }

    private fun controllerLost() {
        orphan.controllerLost(SystemClock.elapsedRealtime())
        if (tracker.active) Log.i(TAG, "ready: controller lost; camera kept for ${orphan.graceMs / 1000} s")
        ctl.removeCallbacks(orphanCheck)
        ctl.postDelayed(orphanCheck, orphan.dueInMs(SystemClock.elapsedRealtime()) ?: 0L)
        updateStatus()
    }

    /**
     * A PC authenticated. A camera streaming to another IP stops now: video goes
     * only to the current controller (it sends `start` if it wants video).
     */
    private fun controllerAuthed(ip: String) {
        if (!ControllerRule.cameraKeeps(tracker.request?.peerIp, ip)) {
            Log.i(TAG, "ready: new controller $ip is not the stream's destination ${tracker.request?.peerIp}; stopping the camera")
            stopCameraAndForget()
        }
        orphan.controllerAuthed()
        updateStatus()
    }

    private val orphanCheck: Runnable = guarded {
        val now = SystemClock.elapsedRealtime()
        val c = server.controller()
        if (c != null) {
            controllerAuthed(c.ip)
        } else if (orphan.expired(now)) {
            orphan.controllerAuthed() // handled: clear the pending loss
            if (tracker.active) {
                Log.i(TAG, "ready: no controller for ${orphan.graceMs / 1000} s, stopping the camera")
                stopCameraAndForget()
            }
        } else {
            orphan.dueInMs(now)?.let { reschedule(it) }
        }
    }

    private fun reschedule(ms: Long) {
        ctl.removeCallbacks(orphanCheck)
        ctl.postDelayed(orphanCheck, ms)
    }

    private val statsTick: Runnable = guarded(::sendStats)

    private fun sendStats() {
        val s = streamer ?: return
        if (tracker.streaming == null) return
        ctl.postDelayed(statsTick, STATS_MS)
        val now = SystemClock.elapsedRealtime()
        val cur = s.counters()
        val sample = StatsMath.sample(prevCounters, cur, now - prevStatsAt, batteryC())
        prevCounters = cur
        prevStatsAt = now
        server.controller()?.call { it.stats(sample.fps, sample.kbps, sample.droppedAus, sample.batteryC) }
    }

    /** Battery temperature in °C; NaN if unknown (StatsMath turns that into 0). */
    private fun batteryC(): Double = try {
        val i = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val tenths = i?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, Int.MIN_VALUE) ?: Int.MIN_VALUE
        if (tenths == Int.MIN_VALUE) Double.NaN else tenths / 10.0
    } catch (e: Exception) {
        Double.NaN
    }

    private fun forget() {
        Log.i(TAG, "ready: forgetting the paired PC")
        prefs.pairing = null
        server.closeAll() // no session may keep the old secret
        stopCameraAndForget()
    }

    /** Stop the camera and tell every session it is gone. */
    private fun stopCameraAndForget() {
        stopCamera()
        cameraState = null
        server.refreshCamera()
        updateStatus()
    }

    private fun stopCamera() {
        tracker.stop()
        stopStreamer()
    }

    private fun stopStreamer() {
        ctl.removeCallbacks(statsTick)
        streamer?.let {
            try { it.stop() } catch (e: Exception) { Log.w(TAG, "ready: streamer stop: $e") }
        }
        streamer = null
        wakeLock?.let { if (it.isHeld) it.release() }
        wakeLock = null
    }

    /** CPU stays up while streaming with the screen off (encoder + UDP threads). */
    private fun acquireWakeLock() {
        if (wakeLock?.isHeld == true) return
        wakeLock = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "phonecam:stream")
            .apply { setReferenceCounted(false); acquire() }
    }

    private fun statusText(): String =
        ReadyText.notification(prefs.pairing?.pcName, streaming = cameraState != null)

    private fun updateStatus() {
        val text = statusText()
        if (text != status) {
            status = text
            if (running) getSystemService(NotificationManager::class.java).notify(NOTIF_ID, notification(text))
        }
        if (cameraState != null) lastError = null
        notifyUi()
    }

    private fun notification(text: String): Notification {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel(CHANNEL, "Ready mode", NotificationManager.IMPORTANCE_LOW))
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
        )
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(android.R.drawable.ic_menu_camera)
            .setContentTitle("phonecam")
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .build()
    }

    companion object {
        private const val TAG = "phonecam"
        private const val CHANNEL = "ready"
        private const val NOTIF_ID = 1
        private const val STATS_MS = 2_000L
        private const val ACTION_READY = "io.github.chaingenhash.phonecam.READY"
        private const val ACTION_FORGET = "io.github.chaingenhash.phonecam.FORGET"

        /** "Pair new PC" opens it; shared by every connection. */
        val pairingWindow = PairingWindow()

        // UI-facing state; MainActivity reads it on the main thread after [listener] fires.
        @Volatile var running = false
            private set
        @Volatile var status = "stopped"
            private set
        @Volatile var lastError: String? = null
            private set
        /** While a pairing asks the user for the code shown on the PC. */
        @Volatile var askCode: SessionAction.AskCode? = null
            private set

        @Volatile private var instance: ReadyService? = null

        /** Called on the main thread whenever the state above changes. */
        var listener: (() -> Unit)? = null

        private val main = Handler(Looper.getMainLooper())

        private fun notifyUi() {
            main.post { listener?.invoke() }
        }

        fun hideCode() {
            askCode = null
            notifyUi()
        }

        /** The user typed [code] (shown by `phonecam pair` on the PC) and tapped Pair. */
        fun enterCode(code: String) {
            val svc = instance ?: return
            svc.onCtl { svc.server.enterCode(code) } // socket I/O: off the main thread
        }

        /** Must be called while the activity is visible (camera FGS rule). */
        fun start(ctx: Context) {
            ctx.startForegroundService(Intent(ctx, ReadyService::class.java).setAction(ACTION_READY))
        }

        fun forget(ctx: Context) {
            ctx.startForegroundService(Intent(ctx, ReadyService::class.java).setAction(ACTION_FORGET))
        }

        fun stop(ctx: Context) {
            ctx.stopService(Intent(ctx, ReadyService::class.java))
        }

        fun openPairing() {
            pairingWindow.open(SystemClock.elapsedRealtime())
            notifyUi()
        }

        fun cancelPairing() {
            pairingWindow.close()
            hideCode()
        }
    }
}
