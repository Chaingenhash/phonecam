package io.github.chaingenhash.phonecam.stream

import android.annotation.SuppressLint
import android.content.Context
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.CaptureResult
import android.hardware.camera2.TotalCaptureResult
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.media.MediaCodec
import io.github.chaingenhash.phonecam.control.CameraInfo
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import android.util.Range
import io.github.chaingenhash.phonecam.ready.StreamCounters
import io.github.chaingenhash.phonecam.rtp.RtpPacketizer
import java.util.concurrent.Executor
import java.util.concurrent.atomic.AtomicLong
import kotlin.random.Random

/**
 * Wires back camera -> hardware H.264 encoder -> RTP packetizer -> UDP sender.
 * [onCapturing] runs (on the encoder thread) once the first frame is encoded, with the RTP SSRC
 * and whether that frame's timestamp is on the realtime clock (else monotonic; see [ClockDomain]).
 * [clockGuess] is the sensor's timestamp source, used if the frame fits neither clock.
 */
class CameraStreamer(
    private val ctx: Context,
    private val requested: StreamConfig,
    private val onStatus: (String) -> Unit = {},
    private val onFatal: (String) -> Unit = {},
    private val clockGuess: Boolean = false,
    private val onCapturing: (ssrc: Int, realtime: Boolean, info: CameraInfo?) -> Unit = { _, _, _ -> },
) {
    private val camThread = HandlerThread("phonecam-camera").apply { start() }
    private val camHandler = Handler(camThread.looper)
    private val camExecutor = Executor { camHandler.post(it) }
    private var encoder: H264Encoder? = null
    @Volatile private var sender: UdpSender? = null
    private var camera: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    @Volatile private var stopped = false
    private val ssrc = Random.nextInt()

    // The config the pipeline really runs: at the capture size when orientation is on (see resolveOrientation).
    private var cfg: StreamConfig = requested
    private var cameraInfo: CameraInfo? = null
    private val orientationBuffer = OrientationBuffer()
    private var sensorThread: HandlerThread? = null
    private var sensorManager: SensorManager? = null
    private var sensorListener: SensorEventListener? = null
    // Encoder thread only: the clock of the frame timestamps, set on the first frame.
    private var frameRealtime = false

    // Cumulative, for the 2 s `stats` message (read from the service thread).
    private val totalFrames = AtomicLong()
    private val totalBytes = AtomicLong()

    fun counters(): StreamCounters =
        StreamCounters(totalFrames.get(), totalBytes.get(), sender?.droppedAccessUnits ?: 0L)

    // Touched only on the encoder thread.
    private var firstFrameSeen = false
    // Stats; touched only on the encoder thread.
    private var windowStartMs = 0L
    private var windowFrames = 0
    private var windowBytes = 0L

    fun start() {
        val packetizer = RtpPacketizer(ssrc)
        try {
            resolveOrientation()
        } catch (e: Exception) {
            Log.w(TAG, "orientation: cannot set up, streaming without it: $e")
            stopSensor()
            cfg = requested
            cameraInfo = if (requested.orientation) CameraInfo(0f, 0, requested.width, requested.height, false) else null
        }
        try {
            val udp = UdpSender(cfg.host, cfg.port).also { sender = it }
            Log.i(TAG, "streamer: start ${cfg.width}x${cfg.height}@${cfg.fps} -> ${cfg.host}:${cfg.port} ssrc=%08x".format(ssrc))
            val enc = H264Encoder(cfg, onAccessUnit = { au, ptsUs, isKey ->
                if (!firstFrameSeen) {
                    firstFrameSeen = true
                    val monoUs = System.nanoTime() / 1000
                    val rtUs = SystemClock.elapsedRealtimeNanos() / 1000
                    val realtime = ClockDomain.pickRealtime(ptsUs, monoUs, rtUs, clockGuess)
                    Log.i(TAG, "clock: first frame pts $ptsUs us, monotonic $monoUs us, realtime $rtUs us " +
                        "-> ${PhoneClock.clockName(realtime)} (sensor says ${PhoneClock.clockName(clockGuess)})")
                    frameRealtime = realtime
                    onCapturing(ssrc, realtime, cameraInfo)
                }
                val orientation = if (cameraInfo?.orientation == true) {
                    orientationBuffer.sampleAt(
                        frameTsToSensorNs(ptsUs, frameRealtime, System.nanoTime(), SystemClock.elapsedRealtimeNanos()),
                    )
                } else null
                val packets = packetizer.packetize(au, ptsUs * 90 / 1000, orientation)
                udp.send(packets, isKey)
                countFrame(au.size)
            }, onFatal = ::fail)
            encoder = enc
            enc.start()
            openCamera(enc)
        } catch (e: Exception) {
            stop() // release whatever was created before rethrowing
            throw e
        }
    }

    fun stop() {
        if (stopped) return
        stopped = true
        Log.i(TAG, "streamer: stop")
        stopSensor()
        // Close the camera on its own thread and wait, so the encoder surface is no longer a target.
        val done = java.util.concurrent.CountDownLatch(1)
        camHandler.post {
            try { session?.stopRepeating() } catch (_: Exception) {}
            session?.close(); session = null
            camera?.close(); camera = null
            done.countDown()
        }
        done.await(2, java.util.concurrent.TimeUnit.SECONDS)
        camThread.quitSafely()
        encoder?.stop(); encoder = null
        sender?.close(); sender = null
    }

    /**
     * With [StreamConfig.orientation]: pick the capture size, read the lens geometry and start the
     * rotation-vector sensor. Falls back to the output size and `orientation = false` if the camera
     * has no suitable size or the phone has no rotation-vector sensor.
     */
    private fun resolveOrientation() {
        if (!requested.orientation) return
        val mgr = ctx.getSystemService(CameraManager::class.java)
        val chars = mgr.getCameraCharacteristics(backCameraId(mgr))
        val sm = ctx.getSystemService(SensorManager::class.java)
        val sensor = sm?.getDefaultSensor(Sensor.TYPE_GAME_ROTATION_VECTOR)
        val sizes = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
            ?.getOutputSizes(MediaCodec::class.java)?.map { it.width to it.height } ?: emptyList()
        val want = (requested.captureWidth ?: requested.width) to (requested.captureHeight ?: requested.height)
        val capture = if (requested.captureWidth != null && requested.captureHeight != null) {
            pickCaptureSize(sizes, want, requested.height)
        } else null
        val so = chars.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0
        if (capture == null || sensor == null) {
            Log.i(TAG, "orientation: off (capture size ${capture ?: "none"}, sensor present ${sensor != null}); streaming ${requested.width}x${requested.height}")
            cameraInfo = CameraInfo(0f, so, requested.width, requested.height, false)
            return
        }
        val focal = chars.get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS)?.firstOrNull()
        val phys = chars.get(CameraCharacteristics.SENSOR_INFO_PHYSICAL_SIZE)
        val active = chars.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE)
        val hfov = lensHfovOrNull(focal, phys?.width, active?.width(), active?.height(), capture.first, capture.second)
        if (hfov == null) {
            Log.i(TAG, "orientation: off (lens geometry missing); streaming ${requested.width}x${requested.height}")
            cameraInfo = CameraInfo(0f, so, requested.width, requested.height, false)
            return
        }
        Log.i(TAG, "orientation: on, capture ${capture.first}x${capture.second}, hfov %.1f deg, sensor_orientation $so, sensor present true".format(hfov))
        cfg = requested.copy(width = capture.first, height = capture.second)
        cameraInfo = CameraInfo(hfov, so, capture.first, capture.second, true)

        val thread = HandlerThread("phonecam-sensor").apply { start() }
        sensorThread = thread
        val q = FloatArray(4)
        val listener = object : SensorEventListener {
            override fun onSensorChanged(e: SensorEvent) {
                SensorManager.getQuaternionFromVector(q, e.values) // w, x, y, z
                orientationBuffer.add(e.timestamp, q[0], q[1], q[2], q[3])
            }
            override fun onAccuracyChanged(s: Sensor, accuracy: Int) {}
        }
        sensorListener = listener
        sensorManager = sm
        if (!sm.registerListener(listener, sensor, SensorManager.SENSOR_DELAY_FASTEST, Handler(thread.looper))) {
            throw IllegalStateException("registerListener refused")
        }
    }

    private fun stopSensor() {
        sensorListener?.let { sensorManager?.unregisterListener(it) }
        sensorListener = null
        sensorThread?.quitSafely()
        sensorThread = null
    }

    private fun countFrame(size: Int) {
        totalFrames.incrementAndGet()
        totalBytes.addAndGet(size.toLong())
        val now = SystemClock.elapsedRealtime()
        if (windowStartMs == 0L) windowStartMs = now
        windowFrames++
        windowBytes += size
        val elapsed = now - windowStartMs
        if (elapsed >= 5000) {
            val fps = windowFrames * 1000.0 / elapsed
            val kbps = windowBytes * 8.0 / elapsed
            val status = "%.1f fps, %.0f kbps, %d AUs dropped by send queue".format(fps, kbps, sender?.droppedAccessUnits ?: 0)
            Log.i(TAG, "stats: $status")
            onStatus(status)
            windowStartMs = now; windowFrames = 0; windowBytes = 0
        }
    }

    @SuppressLint("MissingPermission") // granted before the service is started
    private fun openCamera(enc: H264Encoder) {
        val mgr = ctx.getSystemService(CameraManager::class.java)
        val id = backCameraId(mgr)
        val ranges = mgr.getCameraCharacteristics(id).get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
        Log.i(TAG, "camera: AE fps ranges ${ranges?.joinToString()}")
        if (!hasFixedFpsRange(ranges?.map { it.lower to it.upper }, cfg.fps)) {
            Log.w(TAG, "camera: no fixed [${cfg.fps},${cfg.fps}] AE range advertised; the request may be rejected or frame rate may vary")
        }
        val tuning = resolveCameraTuning(mgr.getCameraCharacteristics(id))
        mgr.openCamera(id, camExecutor, object : CameraDevice.StateCallback() {
            override fun onOpened(device: CameraDevice) {
                if (stopped) { device.close(); return }
                camera = device
                // These run on the camera thread: an exception here would crash the app, so report it instead.
                try {
                    val outputs = listOf(OutputConfiguration(enc.inputSurface))
                    device.createCaptureSession(SessionConfiguration(SessionConfiguration.SESSION_REGULAR, outputs, camExecutor,
                        object : CameraCaptureSession.StateCallback() {
                            override fun onConfigured(s: CameraCaptureSession) {
                                if (stopped) { s.close(); return }
                                session = s
                                try {
                                    val req = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD).apply {
                                        addTarget(enc.inputSurface)
                                        set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, Range(cfg.fps, cfg.fps))
                                        applyTuning(this, tuning)
                                    }.build()
                                    s.setRepeatingRequest(req, AppliedTuningLogger(), camHandler)
                                    Log.i(TAG, "camera: capturing")
                                } catch (e: Exception) {
                                    fail("camera: cannot start capture: $e")
                                }
                            }

                            override fun onConfigureFailed(s: CameraCaptureSession) = fail("camera: session configure failed")
                        }))
                } catch (e: Exception) {
                    fail("camera: cannot create capture session: $e")
                }
            }

            override fun onDisconnected(device: CameraDevice) {
                device.close(); camera = null
                fail("camera: disconnected")
            }

            override fun onError(device: CameraDevice, error: Int) {
                device.close(); camera = null
                fail(CameraFailure.message(null, error, "error $error"))
            }
        })
    }

    /** What of [StreamConfig.tuning] this camera supports; logs each skipped setting. */
    private fun resolveCameraTuning(chars: CameraCharacteristics): ResolvedTuning {
        val sharpRange = try { chars.get(SHARPNESS_RANGE) } catch (e: Exception) { null }
        val r = resolveTuning(
            cfg.tuning,
            chars.get(CameraCharacteristics.EDGE_AVAILABLE_EDGE_MODES),
            chars.get(CameraCharacteristics.NOISE_REDUCTION_AVAILABLE_NOISE_REDUCTION_MODES),
            sharpRange,
        )
        Log.i(TAG, "camera: tuning requested ${cfg.tuning}, applying $r")
        if (r.edgeMode == null) Log.i(TAG, "camera: edge mode ${cfg.tuning.edgeMode} not supported, using template")
        if (r.noiseReductionMode == null) Log.i(TAG, "camera: noise reduction ${cfg.tuning.noiseReductionMode} not supported, using template")
        if (r.sharpness == null) Log.i(TAG, "camera: sharpness not supported, using template")
        return r
    }

    private fun applyTuning(b: CaptureRequest.Builder, r: ResolvedTuning) {
        r.edgeMode?.let { b.set(CaptureRequest.EDGE_MODE, it) }
        r.noiseReductionMode?.let { b.set(CaptureRequest.NOISE_REDUCTION_MODE, it) }
        r.sharpness?.let {
            try { b.set(SHARPNESS, it) } catch (e: Exception) { Log.w(TAG, "camera: cannot set sharpness: $e") }
        }
    }

    /** Logs what the camera actually applied, once, about a second into the stream. */
    private class AppliedTuningLogger : CameraCaptureSession.CaptureCallback() {
        private var seen = 0
        override fun onCaptureCompleted(session: CameraCaptureSession, request: CaptureRequest, result: TotalCaptureResult) {
            if (seen++ != 30) return
            val sharp = try { result.get(SHARPNESS_RESULT) } catch (e: Exception) { null }
            Log.i(TAG, "camera: applied edge=${result.get(CaptureResult.EDGE_MODE)} " +
                "nr=${result.get(CaptureResult.NOISE_REDUCTION_MODE)} sharpness=$sharp " +
                "iso=${result.get(CaptureResult.SENSOR_SENSITIVITY)} exposure_ns=${result.get(CaptureResult.SENSOR_EXPOSURE_TIME)}")
        }
    }

    private fun fail(msg: String) {
        Log.e(TAG, msg)
        if (!stopped) onFatal(msg)
    }

    private companion object {
        const val TAG = "phonecam"
        // Qualcomm vendor tags (absent on other HALs; get/set may throw there).
        private const val SHARPNESS_TAG = "org.codeaurora.qcamera3.sharpness.strength"
        val SHARPNESS_RANGE = CameraCharacteristics.Key("org.codeaurora.qcamera3.sharpness.range", IntArray::class.java)
        val SHARPNESS = CaptureRequest.Key(SHARPNESS_TAG, Int::class.javaObjectType)
        val SHARPNESS_RESULT = CaptureResult.Key(SHARPNESS_TAG, Int::class.javaObjectType)
    }
}

/** The back camera with the largest pixel array (the main lens). */
internal fun backCameraId(mgr: CameraManager): String {
    val backs = mgr.cameraIdList.filter {
            mgr.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_BACK
        }
        val best = backs.maxByOrNull { id ->
            val px = mgr.getCameraCharacteristics(id).get(CameraCharacteristics.SENSOR_INFO_PIXEL_ARRAY_SIZE)
            if (px == null) 0L else px.width.toLong() * px.height
        } ?: throw IllegalStateException("no back camera")
    Log.i("phonecam", "camera: back cameras ${backs.joinToString()}, using $best")
    return best
}

/**
 * The clock of the encoder's frame timestamps (and so of the RTP timestamps):
 * `pong.phone_us` must be read on it, and `started.clock` names it. [realtime] starts as the
 * sensor's SENSOR_INFO_TIMESTAMP_SOURCE (a guess) and is set from the first encoded frame of a
 * stream (see [ClockDomain]) before `started` goes out.
 */
class PhoneClock(@Volatile var realtime: Boolean) {
    /** `"realtime"` (elapsedRealtimeNanos, counts deep sleep) or `"monotonic"` (System.nanoTime). */
    val name: String get() = clockName(realtime)

    fun nowUs(): Long = if (realtime) SystemClock.elapsedRealtimeNanos() / 1000 else System.nanoTime() / 1000

    companion object {
        fun clockName(realtime: Boolean) = if (realtime) "realtime" else "monotonic"

        /** From SENSOR_INFO_TIMESTAMP_SOURCE of the back camera; monotonic if it cannot be read. */
        fun forBackCamera(ctx: Context): PhoneClock = try {
            val mgr = ctx.getSystemService(CameraManager::class.java)
            val src = mgr.getCameraCharacteristics(backCameraId(mgr)).get(CameraCharacteristics.SENSOR_INFO_TIMESTAMP_SOURCE)
            PhoneClock(src == CameraCharacteristics.SENSOR_INFO_TIMESTAMP_SOURCE_REALTIME)
        } catch (e: Exception) {
            Log.w("phonecam", "clock: cannot read the camera timestamp source, assuming monotonic: $e")
            PhoneClock(false)
        }
    }
}

/** True if the camera advertises the fixed AE target range [fps, fps]. */
internal fun hasFixedFpsRange(ranges: List<Pair<Int, Int>>?, fps: Int): Boolean =
    ranges?.any { (lo, hi) -> lo == fps && hi == fps } ?: false
