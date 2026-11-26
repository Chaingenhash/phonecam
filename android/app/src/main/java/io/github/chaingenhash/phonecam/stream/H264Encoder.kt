package io.github.chaingenhash.phonecam.stream

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.Surface
import io.github.chaingenhash.phonecam.rtp.AnnexB

private const val TAG = "phonecam"
private const val MIME = MediaFormat.MIMETYPE_VIDEO_AVC

/**
 * Hardware H.264 encoder fed by [inputSurface]. Every keyframe handed to [onAccessUnit] is an
 * Annex-B access unit that begins SPS, PPS, IDR (the receiver only syncs on that shape).
 * Callbacks run on the encoder's own HandlerThread and must not block.
 */
class H264Encoder(
    private val cfg: StreamConfig,
    private val onAccessUnit: (ByteArray, Long, Boolean) -> Unit,
    private val onFatal: (String) -> Unit = {},
) {
    private val codecInfo: MediaCodecInfo = pickCodec()
    val codecName: String = codecInfo.name
    private val thread = HandlerThread("phonecam-encoder").apply { start() }
    private val codec: MediaCodec = MediaCodec.createByCodecName(codecName)
    val inputSurface: Surface

    @Volatile private var config: ByteArray? = null
    private var headerPathLogged = false

    init {
        Log.i(TAG, "encoder: CBR advertised=" +
            caps.encoderCapabilities.isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR))
        Log.i(TAG, "encoder: using $codecName for ${cfg.width}x${cfg.height}@${cfg.fps} ${cfg.bitrate} bps")
        val format = MediaFormat.createVideoFormat(MIME, cfg.width, cfg.height).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, cfg.bitrate)
            setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
            setInteger(MediaFormat.KEY_FRAME_RATE, cfg.fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
            setInteger(MediaFormat.KEY_PROFILE, pickProfile())
            // ACodec fails configure() with INVALID_OPERATION when a profile is given without a level.
            setInteger(MediaFormat.KEY_LEVEL, levelFor(cfg))
            setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
            // OMX.qcom.video.encoder.avc rejects configure() with BAD_VALUE when low-latency is set
            // but unsupported ("encoder does not support low-latency"), so only ask when advertised.
            if (caps.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)) {
                setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            } else {
                Log.i(TAG, "encoder: $codecName does not advertise low-latency; not requesting it")
            }
            setInteger(MediaFormat.KEY_PRIORITY, 0)
            setInteger(MediaFormat.KEY_PREPEND_HEADER_TO_SYNC_FRAMES, 1)
        }
        try {
            codec.setCallback(Callback(), Handler(thread.looper))
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            inputSurface = codec.createInputSurface()
        } catch (e: Exception) {
            codec.release()
            thread.quitSafely()
            throw e
        }
    }

    fun start() = codec.start()

    fun stop() {
        try { codec.stop() } catch (e: Exception) { Log.w(TAG, "encoder stop: $e") }
        codec.release()
        inputSurface.release()
        thread.quitSafely()
    }

    private inner class Callback : MediaCodec.Callback() {
        override fun onInputBufferAvailable(codec: MediaCodec, index: Int) = Unit // surface input

        override fun onOutputBufferAvailable(codec: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
            val bytes = try {
                val buf = codec.getOutputBuffer(index)
                (if (buf == null || info.size == 0) null else ByteArray(info.size).also {
                    buf.position(info.offset); buf.limit(info.offset + info.size); buf.get(it)
                }).also { codec.releaseOutputBuffer(index, false) }
            } catch (e: IllegalStateException) {
                // A callback already queued when stop() ran sees a stopped/released codec; not an error.
                Log.d(TAG, "encoder: output after stop ignored: $e")
                return
            }
            if (bytes == null) return
            if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                // Cached, never sent on its own: the receiver wants SPS/PPS inside the IDR AU.
                config = bytes
                Log.i(TAG, "encoder: codec config ${bytes.size} B, first NAL type ${KeyframeHeaders.firstNalType(bytes)}")
                return
            }
            val key = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
            var au = bytes
            if (key) {
                val (fixed, prepended) = KeyframeHeaders.ensure(bytes, config)
                if (!headerPathLogged) {
                    headerPathLogged = true
                    Log.i(TAG, if (prepended) {
                        "encoder: first keyframe starts with NAL ${KeyframeHeaders.firstNalType(bytes)}; " +
                            "KEY_PREPEND_HEADER_TO_SYNC_FRAMES not honoured -> prepending cached SPS/PPS"
                    } else {
                        "encoder: first keyframe starts with NAL ${KeyframeHeaders.firstNalType(fixed)}; " +
                            "KEY_PREPEND_HEADER_TO_SYNC_FRAMES honoured -> sending keyframes as-is"
                    })
                }
                if (KeyframeHeaders.firstNalType(fixed) != 7) Log.w(TAG, "encoder: keyframe without SPS (no config yet)")
                au = fixed
            }
            onAccessUnit(au, info.presentationTimeUs, key)
        }

        override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) {
            Log.e(TAG, "encoder error transient=${e.isTransient} recoverable=${e.isRecoverable}", e)
            // Transient errors resolve themselves; anything else (including "recoverable", which needs a
            // stop/configure/start cycle we do not do) leaves the encoder producing nothing, so fail loudly.
            if (!e.isTransient) onFatal("error: encoder ${e.diagnosticInfo}")
        }

        override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) {
            Log.i(TAG, "encoder: output format $format")
        }
    }

    private val caps: MediaCodecInfo.CodecCapabilities get() = codecInfo.getCapabilitiesForType(MIME)

    /** Constrained Baseline if advertised; else Baseline (with no B-frames the stream stays decodable by OpenH264). */
    private fun pickProfile(): Int {
        val cb = MediaCodecInfo.CodecProfileLevel.AVCProfileConstrainedBaseline
        val profiles = caps.profileLevels.map { it.profile }.toSet()
        val chosen = if (cb in profiles) cb else MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline
        Log.i(TAG, "encoder: advertised AVC profiles ${profiles.sorted()}, using profile $chosen")
        return chosen
    }

    private fun levelFor(cfg: StreamConfig): Int = avcLevelFor(cfg.width, cfg.height, cfg.fps)

    private fun pickCodec(): MediaCodecInfo {
        val infos = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.filter { info ->
            info.isEncoder && info.isHardwareAccelerated &&
                info.supportedTypes.any { it.equals(MIME, ignoreCase = true) }
        }
        Log.i(TAG, "encoder: hardware AVC encoders: ${infos.joinToString { it.name }}")
        return infos.firstOrNull() ?: throw IllegalStateException("no hardware H.264 encoder")
    }
}

/** Shapes keyframe access units as SPS, PPS, IDR. Pure; unit-tested. */
internal object KeyframeHeaders {
    private val START = byteArrayOf(0, 0, 0, 1)

    fun firstNalType(au: ByteArray): Int =
        AnnexB.splitNals(au).firstOrNull()?.let { it[0].toInt() and 0x1F } ?: -1

    /**
     * Returns the keyframe AU with any access unit delimiters removed and, if it does not
     * already begin with an SPS, the cached [config] (SPS+PPS) prepended. The boolean is true
     * when [config] was prepended.
     */
    fun ensure(au: ByteArray, config: ByteArray?): Pair<ByteArray, Boolean> {
        val nals = AnnexB.splitNals(au)
        val hasAud = nals.any { (it[0].toInt() and 0x1F) == 9 }
        val kept = if (hasAud) nals.filter { (it[0].toInt() and 0x1F) != 9 } else nals
        val startsWithSps = kept.firstOrNull()?.let { (it[0].toInt() and 0x1F) == 7 } == true
        if (startsWithSps || config == null) {
            return (if (hasAud) join(kept) else au) to false
        }
        return (config + join(kept)) to true
    }

    private fun join(nals: List<ByteArray>): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        for (n in nals) { out.write(START); out.write(n) }
        return out.toByteArray()
    }
}

/**
 * Smallest AVC level whose macroblock limits (per frame and per second) cover
 * the stream: 3.1, 4, 4.2, 5.0, else 5.1. Pure; unit-tested.
 */
internal fun avcLevelFor(width: Int, height: Int, fps: Int): Int {
    val mb = ((width + 15) / 16) * ((height + 15) / 16)
    val mbPerSecond = mb.toLong() * fps
    return when {
        mb <= 3600 && mbPerSecond <= 108_000 -> MediaCodecInfo.CodecProfileLevel.AVCLevel31
        mb <= 8192 && mbPerSecond <= 245_760 -> MediaCodecInfo.CodecProfileLevel.AVCLevel4
        mb <= 8704 && mbPerSecond <= 522_240 -> MediaCodecInfo.CodecProfileLevel.AVCLevel42
        mb <= 22080 && mbPerSecond <= 589_824 -> MediaCodecInfo.CodecProfileLevel.AVCLevel5
        else -> MediaCodecInfo.CodecProfileLevel.AVCLevel51
    }
}
