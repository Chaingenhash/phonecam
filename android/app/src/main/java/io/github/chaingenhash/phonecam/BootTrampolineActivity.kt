package io.github.chaingenhash.phonecam

import android.app.Activity
import android.os.Bundle
import android.util.Log
import io.github.chaingenhash.phonecam.ready.BootStart
import io.github.chaingenhash.phonecam.ready.LastBoot

/**
 * Invisible, short-lived activity opened at boot: a camera service started while the app has a
 * visible activity may use the camera later. Starts ready mode and closes.
 */
class BootTrampolineActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setShowWhenLocked(true)
        setTurnScreenOn(true)
        Log.i("phonecam", "boot: trampoline visible, starting ready mode")
        // Proof that the activity ran: BootReceiver falls back to a direct start otherwise.
        Prefs(this).lastBoot = LastBoot(System.currentTimeMillis(), BootStart.TRAMPOLINE)
        try {
            ReadyService.start(this)
        } catch (e: Exception) {
            Log.e("phonecam", "boot: trampoline cannot start ready mode", e)
        }
        window.decorView.postDelayed({ finish() }, CLOSE_AFTER_MS)
    }

    private companion object { const val CLOSE_AFTER_MS = 1500L }
}
