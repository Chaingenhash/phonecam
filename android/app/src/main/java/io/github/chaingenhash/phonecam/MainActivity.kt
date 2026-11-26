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
import android.text.InputFilter
import android.text.InputType
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import io.github.chaingenhash.phonecam.ready.setupRows
import io.github.chaingenhash.phonecam.ready.lastBootText
import io.github.chaingenhash.phonecam.ready.SetupState
import io.github.chaingenhash.phonecam.ready.SetupRow
import io.github.chaingenhash.phonecam.ready.SetupItem
import android.widget.ScrollView
import android.provider.Settings
import android.os.PowerManager
import android.net.Uri
import android.view.WindowInsets
import io.github.chaingenhash.phonecam.stream.backCameraId
import io.github.chaingenhash.phonecam.ready.horizonLockAvailable
import android.media.MediaCodec
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CameraCharacteristics
import android.hardware.SensorManager
import android.hardware.Sensor

/**
 * Status line, paired PC, **Pair new PC** (2-min pairing mode: once a PC runs
 * `phonecam pair`, a field asks for the 6-digit code that PC shows, with a
 * **Pair** button) and **Forget PC**. Opening the app starts ready mode (the
 * camera foreground service must start while the app is visible).
 * Headless control: `--ez ready true` starts ready mode, `--ez quit true` stops it.
 */
class MainActivity : Activity() {
    private lateinit var statusView: TextView
    private lateinit var pairedView: TextView
    private lateinit var pairButton: Button
    private lateinit var forgetButton: Button
    private lateinit var codeLabel: TextView
    private lateinit var codeInput: EditText
    private lateinit var codeButton: Button
    private lateinit var setupView: LinearLayout
    private lateinit var lastBootView: TextView
    private lateinit var versionView: TextView
    private var shownRows: List<SetupRow>? = null
    private val isMiui by lazy { miuiVersion().isNotEmpty() }
    /** The code request currently on screen (to reset the field when a new one appears). */
    private var shownAsk: Any? = null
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
        codeInput = EditText(this).apply {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 48f)
            typeface = Typeface.MONOSPACE
            gravity = Gravity.CENTER
            inputType = InputType.TYPE_CLASS_NUMBER
            filters = arrayOf(InputFilter.LengthFilter(6))
            hint = "000000"
            imeOptions = EditorInfo.IME_ACTION_DONE
            setOnEditorActionListener { _, id, _ ->
                (id == EditorInfo.IME_ACTION_DONE).also { if (it) submitCode() }
            }
        }
        codeButton = Button(this).apply {
            text = "Pair"
            setOnClickListener { submitCode() }
        }
        setupView = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(0, pad, 0, 0) }
        lastBootView = TextView(this).apply { setPadding(0, pad / 2, 0, 0) }
        versionView = TextView(this).apply {
            setPadding(0, pad, 0, 0)
            text = "phonecam ${BuildConfig.VERSION_NAME}" +
                if (checkHorizonLock()) "" else "\nHorizon lock not available on this phone"
        }
        setContentView(ScrollView(this).apply {
            // Android 15+ draws edge-to-edge for targetSdk 35: content starts under the status
            // and app bars. Keep it below the bars (and clear of the navigation bar).
            setOnApplyWindowInsetsListener { v, insets ->
                val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
                val appBar = if (actionBar?.isShowing == true) actionBarHeight() else 0
                v.setPadding(bars.left, bars.top + appBar, bars.right, bars.bottom)
                insets
            }
            addView(LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(pad, pad, pad, pad)
                addView(statusView); addView(pairedView); addView(pairButton); addView(forgetButton)
                addView(codeLabel); addView(codeInput); addView(codeButton)
                addView(setupView); addView(lastBootView); addView(versionView)
            })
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

    private fun submitCode() {
        val code = codeInput.text.toString().trim()
        if (code.length != 6) {
            codeInput.error = "6 digits"
            return
        }
        codeInput.setText("")
        ReadyService.enterCode(code)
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
        val ask = ReadyService.askCode
        val asking = ask != null
        codeInput.visibility = if (asking) View.VISIBLE else View.GONE
        codeButton.visibility = if (asking) View.VISIBLE else View.GONE
        if (ask !== shownAsk) {
            shownAsk = ask
            if (ask != null) {
                codeInput.setText("")
                codeInput.requestFocus()
                getSystemService(InputMethodManager::class.java)?.showSoftInput(codeInput, 0)
            }
        }
        renderSetup()
        codeLabel.text = when {
            ask != null && ask.failedAttempts > 0 ->
                "Wrong code (${ask.failedAttempts} of 3 attempts used). Type the code shown on ${ask.pcName}:"
            ask != null -> "Code from ${ask.pcName} (shown by  phonecam pair):"
            left != null -> "Pairing mode: run  phonecam pair  on the PC"
            else -> ""
        }
    }

    /** Height of the theme's app bar (it overlaps the content when drawing edge-to-edge). */
    private fun actionBarHeight(): Int {
        val tv = TypedValue()
        return if (theme.resolveAttribute(android.R.attr.actionBarSize, tv, true)) {
            TypedValue.complexToDimensionPixelSize(tv.data, resources.displayMetrics)
        } else 0
    }

    /** Rotation sensor and a 4:3 encoder size on the back camera; false on any error. */
    private fun checkHorizonLock(): Boolean = try {
        val sensor = getSystemService(SensorManager::class.java)
            ?.getDefaultSensor(Sensor.TYPE_GAME_ROTATION_VECTOR) != null
        val mgr = getSystemService(CameraManager::class.java)
        val map = mgr.getCameraCharacteristics(backCameraId(mgr))
            .get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
        val sizes = map?.getOutputSizes(MediaCodec::class.java)?.map { it.width to it.height } ?: emptyList()
        horizonLockAvailable(sensor, sizes)
    } catch (e: Exception) {
        Log.w(TAG, "horizon lock check failed: $e")
        false
    }

    /** Start-at-boot checklist; rows rebuilt only when they change. */
    private fun renderSetup() {
        val rows = setupRows(
            isMiui,
            Settings.canDrawOverlays(this),
            getSystemService(PowerManager::class.java)?.isIgnoringBatteryOptimizations(packageName) == true,
        )
        val bootText = lastBootText(prefs.lastBoot, System.currentTimeMillis() - SystemClock.elapsedRealtime())
        if (lastBootView.text.toString() != bootText) lastBootView.text = bootText
        if (rows == shownRows) return
        shownRows = rows
        setupView.removeAllViews()
        setupView.addView(TextView(this).apply {
            text = "Start after reboot - one-time settings:"
            setTypeface(typeface, Typeface.BOLD)
        })
        for (row in rows) {
            val mark = when (row.state) { SetupState.OK -> "✓"; SetupState.MISSING -> "✗"; SetupState.CHECK -> "?" }
            setupView.addView(LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                addView(TextView(this@MainActivity).apply { text = "$mark  ${row.label}" },
                    LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
                addView(Button(this@MainActivity).apply {
                    text = "Open"
                    setOnClickListener { openSetting(row.item) }
                })
            })
        }
    }

    private fun openSetting(item: SetupItem) {
        val pkg = Uri.parse("package:$packageName")
        val details = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, pkg)
        val intent = when (item) {
            SetupItem.OVERLAY -> Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, pkg)
            // The system prompt sets "Unrestricted" in one tap; its settings list is the fallback.
            SetupItem.BATTERY -> Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, pkg)
            SetupItem.MIUI_AUTOSTART, SetupItem.MIUI_BACKGROUND_POPUPS, SetupItem.MIUI_LOCK_SCREEN ->
                Intent("miui.intent.action.APP_PERM_EDITOR").putExtra("extra_pkgname", packageName)
        }
        try {
            startActivity(intent)
        } catch (e: Exception) {
            Log.w(TAG, "setup: cannot open $item settings ($e); opening app details")
            try { startActivity(details) } catch (e2: Exception) { Log.w(TAG, "setup: no app details screen: $e2") }
        }
    }

    /** `ro.miui.ui.version.name`, empty when not MIUI (or unreadable). */
    private fun miuiVersion(): String = try {
        ProcessBuilder("getprop", "ro.miui.ui.version.name").start().inputStream.bufferedReader().readText().trim()
    } catch (e: Exception) {
        ""
    }

    private companion object { const val TAG = "phonecam" }
}
