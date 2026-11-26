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
}
