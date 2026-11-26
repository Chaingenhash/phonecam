package io.github.chaingenhash.phonecam

import android.app.Activity
import android.os.Bundle
import android.util.Log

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
        try {
            ReadyService.start(this)
        } catch (e: Exception) {
            Log.e("phonecam", "boot: trampoline cannot start ready mode", e)
        }
        window.decorView.postDelayed({ finish() }, CLOSE_AFTER_MS)
    }

    private companion object { const val CLOSE_AFTER_MS = 1500L }
}
