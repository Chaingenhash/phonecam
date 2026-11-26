package io.github.chaingenhash.phonecam

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Log
import io.github.chaingenhash.phonecam.stream.CameraStreamer
import io.github.chaingenhash.phonecam.stream.StreamConfig

/** Foreground (camera) service that owns the CameraStreamer. Start with [start], stop with [stop]. */
class StreamService : Service() {
    private var streamer: CameraStreamer? = null
    private val main = Handler(Looper.getMainLooper())
    private var failed = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val host = intent?.getStringExtra(EXTRA_HOST)
        if (host.isNullOrBlank()) {
            Log.e(TAG, "service: started without host")
            stopSelf()
            return START_NOT_STICKY
        }
        val cfg = StreamConfig(
            host = host,
            port = intent.getIntExtra(EXTRA_PORT, 5004),
            width = intent.getIntExtra(EXTRA_WIDTH, 1280),
            height = intent.getIntExtra(EXTRA_HEIGHT, 720),
        )
        startForeground(NOTIF_ID, notification("Streaming to ${cfg.host}:${cfg.port}"),
            ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA)
        streamer?.stop()
        status = "starting"
        failed = false
        running = true
        streamer = try {
            CameraStreamer(this, cfg,
                onStatus = { status = it },
                onFatal = { msg -> main.post { failed = true; status = msg; stopSelf() } },
            ).also { it.start() }
        } catch (e: Exception) {
            Log.e(TAG, "service: failed to start streaming", e)
            status = "error: ${e.message}"
            failed = true
            stopSelf()
            null
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        streamer?.stop()
        streamer = null
        running = false
        if (!failed) status = "stopped" // keep the error visible in MainActivity's status line
        Log.i(TAG, "service: destroyed")
        super.onDestroy()
    }

    private fun notification(text: String): Notification {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel(CHANNEL, "Streaming", NotificationManager.IMPORTANCE_LOW))
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(android.R.drawable.ic_menu_camera)
            .setContentTitle("phonecam")
            .setContentText(text)
            .setOngoing(true)
            .build()
    }

    companion object {
        private const val TAG = "phonecam"
        private const val CHANNEL = "stream"
        private const val NOTIF_ID = 1
        const val EXTRA_HOST = "host"
        const val EXTRA_PORT = "port"
        const val EXTRA_WIDTH = "width"
        const val EXTRA_HEIGHT = "height"

        @Volatile var running = false
            private set
        @Volatile var status = "idle"
            private set

        fun start(ctx: Context, cfg: StreamConfig) {
            ctx.startForegroundService(Intent(ctx, StreamService::class.java)
                .putExtra(EXTRA_HOST, cfg.host).putExtra(EXTRA_PORT, cfg.port)
                .putExtra(EXTRA_WIDTH, cfg.width).putExtra(EXTRA_HEIGHT, cfg.height))
        }

        fun stop(ctx: Context) {
            ctx.stopService(Intent(ctx, StreamService::class.java))
        }
    }
}
