package io.github.chaingenhash.phonecam.stream

data class StreamConfig(
    val host: String,
    val port: Int = 5004,
    val width: Int = 1280,
    val height: Int = 720,
    val fps: Int = 30,
    val bitrate: Int = 4_000_000,
    val tuning: CameraTuning = CameraTuning(),
    val orientation: Boolean = false,
    val captureWidth: Int? = null,
    val captureHeight: Int? = null,
)
