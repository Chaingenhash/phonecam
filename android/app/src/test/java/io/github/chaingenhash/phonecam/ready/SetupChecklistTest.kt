package io.github.chaingenhash.phonecam.ready

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SetupChecklistTest {
    @Test
    fun nonMiuiHasNoMiuiRows() =
        assertEquals(listOf(SetupItem.OVERLAY, SetupItem.BATTERY), setupRows(false, true, true).map { it.item })

    @Test
    fun miuiRowsAreAlwaysCheck() {
        val rows = setupRows(true, overlayAllowed = false, batteryUnrestricted = true)
        assertEquals(5, rows.size)
        assertEquals(SetupState.MISSING, rows.first { it.item == SetupItem.OVERLAY }.state)
        assertEquals(SetupState.OK, rows.first { it.item == SetupItem.BATTERY }.state)
        assertTrue(rows.filter { it.item.name.startsWith("MIUI") }.all { it.state == SetupState.CHECK })
    }

    @Test
    fun labelsAreExact() =
        assertEquals(
            listOf("Display over other apps", "Battery: no restrictions", "MIUI Autostart",
                "MIUI: pop-ups while in background", "MIUI: show on lock screen"),
            setupRows(true, true, true).map { it.label },
        )

    @Test
    fun lastBootTexts() {
        assertEquals("Last boot: not seen yet", lastBootText(null, bootAtMs = 0))
        assertTrue(lastBootText(LastBoot(60_000, BootStart.TRAMPOLINE), bootAtMs = 0).startsWith("Last boot: started automatically"))
        assertTrue(lastBootText(LastBoot(60_000, BootStart.DIRECT), bootAtMs = 0).contains("camera may be blocked"))
        assertTrue(lastBootText(LastBoot(60_000, BootStart.NONE), bootAtMs = 0).contains("not paired"))
    }

    @Test
    fun staleLastBootSaysNotStarted() {
        // Recorded before the current boot: the app did not start this time.
        val text = lastBootText(LastBoot(1_000, BootStart.TRAMPOLINE), bootAtMs = 50_000)
        assertTrue(text, text.contains("did not start after the last reboot"))
    }
}
