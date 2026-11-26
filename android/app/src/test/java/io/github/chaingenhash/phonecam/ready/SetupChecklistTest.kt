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
        assertEquals("Last boot: not seen yet", lastBootText(null, 0))
        assertTrue(lastBootText(LastBoot(0, BootStart.TRAMPOLINE), 60_000).startsWith("Last boot: started automatically"))
        assertTrue(lastBootText(LastBoot(0, BootStart.DIRECT), 60_000).contains("camera may be blocked"))
        assertTrue(lastBootText(LastBoot(0, BootStart.NONE), 60_000).contains("not paired"))
    }
}
