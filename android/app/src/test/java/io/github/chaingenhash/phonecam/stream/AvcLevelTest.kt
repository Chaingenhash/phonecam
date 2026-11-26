package io.github.chaingenhash.phonecam.stream

import android.media.MediaCodecInfo.CodecProfileLevel
import org.junit.Assert.assertEquals
import org.junit.Test

class AvcLevelTest {
    @Test fun p720Is31() = assertEquals(CodecProfileLevel.AVCLevel31, avcLevelFor(1280, 720, 30))
    @Test fun p1440x1080Is4() = assertEquals(CodecProfileLevel.AVCLevel4, avcLevelFor(1440, 1080, 30))
    @Test fun p1080Is4() = assertEquals(CodecProfileLevel.AVCLevel4, avcLevelFor(1920, 1080, 30))
    @Test fun p1920x1440Is5() = assertEquals(CodecProfileLevel.AVCLevel5, avcLevelFor(1920, 1440, 30))
    @Test fun p2048x1536Is5() = assertEquals(CodecProfileLevel.AVCLevel5, avcLevelFor(2048, 1536, 30))
}
