package io.github.chaingenhash.phonecam

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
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
        prefs.lastBoot = LastBoot(System.currentTimeMillis(), mode)
        when (mode) {
            BootStart.NONE -> Unit
            BootStart.TRAMPOLINE -> try {
                ctx.startActivity(Intent(ctx, BootTrampolineActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            } catch (e: Exception) {
                Log.w(TAG, "boot: cannot open the trampoline, starting the service directly (camera may be blocked): $e")
                startDirect(ctx)
            }
            BootStart.DIRECT -> {
                Log.w(TAG, "boot: not allowed to draw over other apps; starting directly, camera may be blocked")
                startDirect(ctx)
            }
        }
    }

    private fun startDirect(ctx: Context) = try {
        ReadyService.start(ctx)
    } catch (e: Exception) {
        Log.e(TAG, "boot: cannot start the ready service", e)
    }

    private companion object { const val TAG = "phonecam" }
}
