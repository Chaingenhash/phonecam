package io.github.chaingenhash.phonecam

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.InputType
import android.util.Log
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.RadioButton
import android.widget.RadioGroup
import android.widget.TextView
import io.github.chaingenhash.phonecam.stream.StreamConfig

/**
 * Host/port/resolution, Start/Stop, status line. Headless control via intent extras:
 * `--es host H --ei port P [--ei height 1080] --ez autostart true` starts; `--ez stop true` stops.
 */
class MainActivity : Activity() {
    private lateinit var host: EditText
    private lateinit var port: EditText
    private lateinit var p1080: RadioButton
    private lateinit var button: Button
    private lateinit var statusView: TextView
    private val handler = Handler(Looper.getMainLooper())
    private var pendingStart = false
    private val prefs by lazy { getSharedPreferences("phonecam", MODE_PRIVATE) }

    private val ticker = object : Runnable {
        override fun run() {
            button.text = if (StreamService.running) "Stop" else "Start"
            statusView.text = StreamService.status
            handler.postDelayed(this, 1000)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val pad = (16 * resources.displayMetrics.density).toInt()
        host = EditText(this).apply {
            hint = "PC IP address"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            setText(prefs.getString("host", ""))
        }
        port = EditText(this).apply {
            hint = "port"
            inputType = InputType.TYPE_CLASS_NUMBER
            setText(prefs.getInt("port", 5004).toString())
        }
        val p720 = RadioButton(this).apply { text = "720p"; id = 720 }
        p1080 = RadioButton(this).apply { text = "1080p"; id = 1080 }
        val res = RadioGroup(this).apply {
            orientation = RadioGroup.HORIZONTAL
            addView(p720); addView(p1080)
            check(if (prefs.getInt("height", 720) == 1080) 1080 else 720)
        }
        button = Button(this).apply {
            setOnClickListener { if (StreamService.running) StreamService.stop(this@MainActivity) else requestStart() }
        }
        statusView = TextView(this)
        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
            addView(host); addView(port); addView(res); addView(button); addView(statusView)
        })
        handleIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIntent(intent)
    }

    override fun onResume() { super.onResume(); handler.post(ticker) }
    override fun onPause() { handler.removeCallbacks(ticker); super.onPause() }

    private fun handleIntent(i: Intent) {
        i.getStringExtra("host")?.let { host.setText(it) }
        if (i.hasExtra("port")) port.setText(i.getIntExtra("port", 5004).toString())
        if (i.hasExtra("height")) p1080.isChecked = i.getIntExtra("height", 720) == 1080
        if (i.getBooleanExtra("stop", false)) {
            Log.i(TAG, "activity: stop requested by intent")
            StreamService.stop(this)
        } else if (i.getBooleanExtra("autostart", false)) {
            Log.i(TAG, "activity: autostart requested by intent")
            requestStart()
        }
    }

    private fun requestStart() {
        val missing = listOf(Manifest.permission.CAMERA, Manifest.permission.POST_NOTIFICATIONS)
            .filter { checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }
        if (missing.isNotEmpty()) {
            pendingStart = true
            requestPermissions(missing.toTypedArray(), 1)
            return
        }
        startStreaming()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (!pendingStart) return
        pendingStart = false
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) startStreaming()
        else statusView.text = "camera permission denied"
    }

    private fun startStreaming() {
        val h = host.text.toString().trim()
        val p = port.text.toString().toIntOrNull()
        if (h.isEmpty() || p == null || p !in 1..65535) {
            statusView.text = "enter the PC's IP address and port"
            return
        }
        val hd = p1080.isChecked
        prefs.edit().putString("host", h).putInt("port", p).putInt("height", if (hd) 1080 else 720).apply()
        val cfg = StreamConfig(host = h, port = p, width = if (hd) 1920 else 1280, height = if (hd) 1080 else 720)
        StreamService.start(this, cfg)
    }

    private companion object { const val TAG = "phonecam" }
}
