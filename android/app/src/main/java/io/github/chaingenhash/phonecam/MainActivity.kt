package io.github.chaingenhash.phonecam

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Typeface
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView

/**
 * Status line, paired PC, **Pair new PC** (2-min pairing mode; the 6-digit code
 * is shown large) and **Forget PC**. Opening the app starts ready mode (the
 * camera foreground service must start while the app is visible).
 * Headless control: `--ez ready true` starts ready mode, `--ez quit true` stops it.
 */
class MainActivity : Activity() {
    private lateinit var statusView: TextView
    private lateinit var pairedView: TextView
    private lateinit var pairButton: Button
    private lateinit var forgetButton: Button
    private lateinit var codeLabel: TextView
    private lateinit var codeView: TextView
    private val handler = Handler(Looper.getMainLooper())
    private val prefs by lazy { Prefs(this) }
    private var pendingStart = false

    private val ticker = object : Runnable {
        override fun run() {
            render()
            handler.postDelayed(this, 1000)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val pad = (16 * resources.displayMetrics.density).toInt()
        statusView = TextView(this).apply { setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f) }
        pairedView = TextView(this).apply { setPadding(0, pad / 2, 0, pad) }
        pairButton = Button(this).apply { setOnClickListener { onPairClicked() } }
        forgetButton = Button(this).apply {
            text = "Forget PC"
            setOnClickListener { confirmForget() }
        }
        codeLabel = TextView(this).apply { setPadding(0, pad * 2, 0, 0); gravity = Gravity.CENTER }
        codeView = TextView(this).apply {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 72f)
            typeface = Typeface.MONOSPACE
            gravity = Gravity.CENTER
        }
        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
            addView(statusView); addView(pairedView); addView(pairButton); addView(forgetButton)
            addView(codeLabel); addView(codeView)
        })
        handleIntent(intent, launch = true)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIntent(intent, launch = false)
    }

    override fun onResume() {
        super.onResume()
        ReadyService.listener = ::render
        handler.post(ticker)
    }

    override fun onPause() {
        handler.removeCallbacks(ticker)
        ReadyService.listener = null
        super.onPause()
    }

    private fun handleIntent(i: Intent, launch: Boolean) {
        when {
            i.getBooleanExtra("quit", false) -> {
                Log.i(TAG, "activity: quit requested by intent")
                ReadyService.stop(this)
            }
            // Opening the app enters ready mode; a later intent only if it asks.
            launch || i.getBooleanExtra("ready", false) -> requestReady()
        }
    }

    private fun requestReady() {
        val missing = listOf(Manifest.permission.CAMERA, Manifest.permission.POST_NOTIFICATIONS)
            .filter { checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }
        if (missing.isNotEmpty()) {
            pendingStart = true
            requestPermissions(missing.toTypedArray(), 1)
            return
        }
        ReadyService.start(this)
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (!pendingStart) return
        pendingStart = false
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            ReadyService.start(this)
        } else {
            statusView.text = "Camera permission denied"
        }
    }

    private fun onPairClicked() {
        if (ReadyService.pairingWindow.isOpen(SystemClock.elapsedRealtime())) {
            ReadyService.cancelPairing()
        } else {
            if (!ReadyService.running) requestReady()
            ReadyService.openPairing()
        }
        render()
    }

    private fun confirmForget() {
        val pc = prefs.pairing?.pcName ?: return
        AlertDialog.Builder(this)
            .setMessage("Forget $pc? It will have to pair again.")
            .setPositiveButton("Forget") { _, _ ->
                ReadyService.forget(this)
                handler.postDelayed(::render, 300)
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private fun render() {
        val pc = prefs.pairing?.pcName
        statusView.text = if (!ReadyService.running) {
            "Not running"
        } else {
            ReadyService.status + (ReadyService.lastError?.let { " (last error: $it)" } ?: "")
        }
        pairedView.text = if (pc != null) "Paired with: $pc" else "No PC paired"
        forgetButton.visibility = if (pc != null) View.VISIBLE else View.GONE

        val until = ReadyService.pairingWindow.untilMs
        val now = SystemClock.elapsedRealtime()
        val left = if (until != null && now < until) (until - now) / 1000 else null
        pairButton.text = if (left != null) "Cancel pairing (%d:%02d)".format(left / 60, left % 60) else "Pair new PC"
        val code = ReadyService.code
        when {
            code != null -> {
                codeLabel.text = "Type this code into  phonecam pair  on ${code.second}"
                codeView.text = code.first
            }
            left != null -> {
                codeLabel.text = "Pairing mode: run  phonecam pair  on the PC"
                codeView.text = ""
            }
            else -> {
                codeLabel.text = ""
                codeView.text = ""
            }
        }
    }

    private companion object { const val TAG = "phonecam" }
}
