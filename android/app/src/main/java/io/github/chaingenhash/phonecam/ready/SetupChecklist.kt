package io.github.chaingenhash.phonecam.ready

import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

/** One-time phone settings that start-at-boot depends on. */
enum class SetupItem { OVERLAY, BATTERY, MIUI_AUTOSTART, MIUI_BACKGROUND_POPUPS, MIUI_LOCK_SCREEN }

/** CHECK: the app cannot read this setting (MIUI's own toggles); the user checks it. */
enum class SetupState { OK, MISSING, CHECK }

data class SetupRow(val item: SetupItem, val label: String, val state: SetupState)

/** The checklist rows; MIUI's rows only on MIUI. */
fun setupRows(isMiui: Boolean, overlayAllowed: Boolean, batteryUnrestricted: Boolean): List<SetupRow> {
    fun ok(b: Boolean) = if (b) SetupState.OK else SetupState.MISSING
    val rows = mutableListOf(
        SetupRow(SetupItem.OVERLAY, "Display over other apps", ok(overlayAllowed)),
        SetupRow(SetupItem.BATTERY, "Battery: no restrictions", ok(batteryUnrestricted)),
    )
    if (isMiui) {
        rows += SetupRow(SetupItem.MIUI_AUTOSTART, "MIUI Autostart", SetupState.CHECK)
        rows += SetupRow(SetupItem.MIUI_BACKGROUND_POPUPS, "MIUI: pop-ups while in background", SetupState.CHECK)
        rows += SetupRow(SetupItem.MIUI_LOCK_SCREEN, "MIUI: show on lock screen", SetupState.CHECK)
    }
    return rows
}

/**
 * "Last boot: …" line for the main screen. [bootAtMs]: wall-clock time of the current boot; a
 * record older than that means the app did not start itself this time.
 */
fun lastBootText(last: LastBoot?, bootAtMs: Long, zone: ZoneId = ZoneId.systemDefault()): String {
    if (last == null) return "Last boot: not seen yet"
    if (last.atMs < bootAtMs) return "Last boot: app did not start after the last reboot - check the settings above"
    val at = DateTimeFormatter.ofPattern("HH:mm").withZone(zone).format(Instant.ofEpochMilli(last.atMs))
    return "Last boot: " + when (last.mode) {
        BootStart.TRAMPOLINE -> "started automatically at $at"
        BootStart.DIRECT -> "started at $at, camera may be blocked - allow Display over other apps"
        BootStart.NONE -> "not paired, nothing started"
    }
}
