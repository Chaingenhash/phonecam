package io.github.chaingenhash.phonecam

import android.content.BroadcastReceiver
import android.content.Context
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Log
import io.github.chaingenhash.phonecam.ready.BootPolicy
import io.github.chaingenhash.phonecam.ready.BootStart
import io.github.chaingenhash.phonecam.ready.LastBoot

/**
 * Starts ready mode after a reboot. A camera service started from the background may not open
 * the camera (Android 11+), so when allowed to draw over other apps we start it from an
 * invisible activity instead ([BootTrampolineActivity]).
 */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED) return
        val prefs = Prefs(ctx)
        val mode = BootPolicy.decide(prefs.pairing != null, Settings.canDrawOverlays(ctx))
        Log.i(TAG, "boot: $mode")
        val requestedAt = System.currentTimeMillis()
        when (mode) {
            BootStart.NONE -> prefs.lastBoot = LastBoot(requestedAt, mode)
            BootStart.TRAMPOLINE -> try {
                ctx.startActivity(Intent(ctx, BootTrampolineActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                // The trampoline records itself; Android may drop the start silently (e.g. MIUI's
                // background pop-up permission off), so check and fall back.
                val pending = goAsync()
                Handler(Looper.getMainLooper()).postDelayed({
                    try {
                        if (!BootPolicy.trampolineRan(prefs.lastBoot, requestedAt)) {
                            Log.w(TAG, "boot: trampoline did not open; starting directly, camera may be blocked")
                            direct(ctx, prefs)
                        }
                    } finally {
                        pending.finish()
                    }
                }, TRAMPOLINE_WAIT_MS)
            } catch (e: Exception) {
                Log.w(TAG, "boot: cannot open the trampoline, starting directly (camera may be blocked): $e")
                direct(ctx, prefs)
            }
            BootStart.DIRECT -> {
                Log.w(TAG, "boot: not allowed to draw over other apps; starting directly, camera may be blocked")
                direct(ctx, prefs)
            }
        }
    }

    private fun direct(ctx: Context, prefs: Prefs) {
        prefs.lastBoot = LastBoot(System.currentTimeMillis(), BootStart.DIRECT)
        if (BootPolicy.directStartWorks(Build.VERSION.SDK_INT)) {
            startDirect(ctx)
        } else {
            Log.w(TAG, "boot: Android ${Build.VERSION.SDK_INT} cannot start the camera service from the background; asking the user")
            notifyOpenApp(ctx)
        }
    }

    /** A plain notification that opens the app (opening it starts ready mode). */
    private fun notifyOpenApp(ctx: Context) {
        try {
            val nm = ctx.getSystemService(NotificationManager::class.java)
            nm.createNotificationChannel(NotificationChannel(CHANNEL, "Start after reboot", NotificationManager.IMPORTANCE_HIGH))
            val open = PendingIntent.getActivity(
                ctx, 0, Intent(ctx, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
            )
            nm.notify(NOTIF_ID, Notification.Builder(ctx, CHANNEL)
                .setSmallIcon(android.R.drawable.ic_menu_camera)
                .setContentTitle("phonecam is not running")
                .setContentText("Tap to start the camera. Allow Display over other apps to start by itself.")
                .setContentIntent(open)
                .setAutoCancel(true)
                .build())
        } catch (e: Exception) {
            Log.e(TAG, "boot: cannot post the start notification", e)
        }
    }

    private fun startDirect(ctx: Context) = try {
        ReadyService.start(ctx)
    } catch (e: Exception) {
        Log.e(TAG, "boot: cannot start the ready service", e)
    }

    private companion object {
        const val TAG = "phonecam"
        /** Within goAsync's ~10 s budget; the trampoline opens in well under a second. */
        const val TRAMPOLINE_WAIT_MS = 5000L
        const val CHANNEL = "boot"
        const val NOTIF_ID = 2
    }
}
