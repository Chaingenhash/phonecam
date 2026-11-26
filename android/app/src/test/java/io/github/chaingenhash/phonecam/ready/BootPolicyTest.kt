package io.github.chaingenhash.phonecam.ready

import org.junit.Assert.assertEquals
import org.junit.Test

class BootPolicyTest {
    @Test
    fun bootWithoutPairingDoesNothing() {
        assertEquals(BootStart.NONE, BootPolicy.decide(paired = false, overlayAllowed = true))
        assertEquals(BootStart.NONE, BootPolicy.decide(paired = false, overlayAllowed = false))
    }

    @Test
    fun bootWithOverlayUsesTrampoline() =
        assertEquals(BootStart.TRAMPOLINE, BootPolicy.decide(paired = true, overlayAllowed = true))

    @Test
    fun bootWithoutOverlayStartsServiceDirectly() =
        assertEquals(BootStart.DIRECT, BootPolicy.decide(paired = true, overlayAllowed = false))

    @Test
    fun trampolineRanOnlyIfItRecordedAfterTheRequest() {
        assertEquals(false, BootPolicy.trampolineRan(null, requestedAtMs = 1_000))
        assertEquals(false, BootPolicy.trampolineRan(LastBoot(500, BootStart.TRAMPOLINE), requestedAtMs = 1_000))
        assertEquals(false, BootPolicy.trampolineRan(LastBoot(2_000, BootStart.DIRECT), requestedAtMs = 1_000))
        assertEquals(true, BootPolicy.trampolineRan(LastBoot(1_200, BootStart.TRAMPOLINE), requestedAtMs = 1_000))
    }

    @Test
    fun directStartCanUseTheCameraOnlyUpToAndroid13() {
        assertEquals(true, BootPolicy.directStartWorks(sdk = 33))
        assertEquals(false, BootPolicy.directStartWorks(sdk = 34))
        assertEquals(false, BootPolicy.directStartWorks(sdk = 37))
    }
}
