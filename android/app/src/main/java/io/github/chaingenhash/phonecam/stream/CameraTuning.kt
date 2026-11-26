package io.github.chaingenhash.phonecam.stream

import android.hardware.camera2.CaptureRequest
import org.json.JSONObject

/**
 * Image-quality settings for the capture request, as Camera2 values. The defaults are the
 * sharpest set found on the Redmi Note 11 indoors (high-quality edges, minimal noise
 * reduction, vendor sharpness 4): FAST noise reduction smears high-ISO noise into a waxy look.
 */
data class CameraTuning(
    val edgeMode: Int = CaptureRequest.EDGE_MODE_HIGH_QUALITY,
    val noiseReductionMode: Int = CaptureRequest.NOISE_REDUCTION_MODE_MINIMAL,
    val sharpness: Int = 4,
) {
    companion object {
        const val MAX_SHARPNESS = 6

        private val EDGE = mapOf(
            "off" to CaptureRequest.EDGE_MODE_OFF,
            "fast" to CaptureRequest.EDGE_MODE_FAST,
            "hq" to CaptureRequest.EDGE_MODE_HIGH_QUALITY,
        )
        private val NOISE_REDUCTION = mapOf(
            "off" to CaptureRequest.NOISE_REDUCTION_MODE_OFF,
            "fast" to CaptureRequest.NOISE_REDUCTION_MODE_FAST,
            "hq" to CaptureRequest.NOISE_REDUCTION_MODE_HIGH_QUALITY,
            "minimal" to CaptureRequest.NOISE_REDUCTION_MODE_MINIMAL,
        )

        /**
         * The `camera` object of `start`. Lenient on purpose: a value this phone does not know
         * (e.g. from a newer PC) falls back to the default for that field and is reported to
         * [warn]; it never stops the stream.
         */
        fun fromJson(o: JSONObject?, warn: (String) -> Unit = {}): CameraTuning {
            val d = CameraTuning()
            if (o == null) return d
            fun <T> field(key: String, default: T, parse: (Any) -> T?): T {
                val v = o.opt(key)
                if (v == null || v == JSONObject.NULL) return default
                return parse(v) ?: default.also { warn("camera.$key: unsupported value $v, using default") }
            }
            return CameraTuning(
                edgeMode = field("edge", d.edgeMode) { EDGE[it as? String] },
                noiseReductionMode = field("noise_reduction", d.noiseReductionMode) { NOISE_REDUCTION[it as? String] },
                sharpness = field("sharpness", d.sharpness) { v ->
                    (v as? Number)?.toLong()?.takeIf { it in 0..MAX_SHARPNESS }?.toInt()
                },
            )
        }
    }
}

/** What to put in the capture request; `null` = leave the template's value. */
data class ResolvedTuning(val edgeMode: Int?, val noiseReductionMode: Int?, val sharpness: Int?)

/**
 * Keeps each requested mode only if the camera advertises it; clamps sharpness to the vendor
 * range `[min, max]` (null when the camera has no such range, i.e. not a Qualcomm HAL).
 */
fun resolveTuning(t: CameraTuning, edgeModes: IntArray?, nrModes: IntArray?, sharpRange: IntArray?): ResolvedTuning =
    ResolvedTuning(
        edgeMode = t.edgeMode.takeIf { edgeModes?.contains(it) == true },
        noiseReductionMode = t.noiseReductionMode.takeIf { nrModes?.contains(it) == true },
        sharpness = sharpRange?.takeIf { it.size == 2 && it[0] <= it[1] }?.let { t.sharpness.coerceIn(it[0], it[1]) },
    )
