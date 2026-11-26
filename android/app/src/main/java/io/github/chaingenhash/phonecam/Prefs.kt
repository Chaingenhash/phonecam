package io.github.chaingenhash.phonecam

import android.content.Context
import io.github.chaingenhash.phonecam.control.Hex
import io.github.chaingenhash.phonecam.control.StoredPairing
import java.security.SecureRandom
import java.util.Base64
import io.github.chaingenhash.phonecam.ready.BootStart
import io.github.chaingenhash.phonecam.ready.LastBoot

/**
 * App-private preferences: this phone's id and the one PC it is paired with.
 * App-private storage is enough on a dedicated phone (design decision; no
 * EncryptedSharedPreferences). Thread-safe (SharedPreferences is).
 */
class Prefs(ctx: Context) {
    private val sp = ctx.applicationContext.getSharedPreferences("phonecam", Context.MODE_PRIVATE)

    /** Random 128-bit lowercase hex, generated on first use and kept. */
    val phoneId: String
        get() = synchronized(LOCK) {
            sp.getString(KEY_PHONE_ID, null)?.takeIf { it.length == 32 } ?: run {
                val id = Hex.encode(ByteArray(16).also { SecureRandom().nextBytes(it) })
                sp.edit().putString(KEY_PHONE_ID, id).commit()
                id
            }
        }

    /** The stored pairing, or null (also when the stored record is damaged). */
    var pairing: StoredPairing?
        get() {
            val pcId = sp.getString(KEY_PC_ID, null) ?: return null
            val pcName = sp.getString(KEY_PC_NAME, null) ?: return null
            val secret = try {
                Base64.getDecoder().decode(sp.getString(KEY_SECRET, null) ?: return null)
            } catch (_: IllegalArgumentException) {
                return null
            }
            return if (secret.size == 32) StoredPairing(pcId, pcName, secret) else null
        }
        set(p) {
            val e = sp.edit()
            if (p == null) {
                e.remove(KEY_PC_ID).remove(KEY_PC_NAME).remove(KEY_SECRET)
            } else {
                e.putString(KEY_PC_ID, p.pcId).putString(KEY_PC_NAME, p.pcName)
                    .putString(KEY_SECRET, Base64.getEncoder().encodeToString(p.secret))
            }
            // commit, not apply: the next connection's session must see it, and it must survive a crash.
            e.commit()
        }

    /** When and how the app last started at boot (set by [BootReceiver]). */
    var lastBoot: LastBoot?
        get() {
            val at = sp.getLong(KEY_LAST_BOOT_MS, -1L).takeIf { it >= 0 } ?: return null
            val mode = sp.getString(KEY_LAST_BOOT_MODE, null)
                ?.let { runCatching { BootStart.valueOf(it) }.getOrNull() } ?: return null
            return LastBoot(at, mode)
        }
        set(b) {
            val e = sp.edit()
            if (b == null) e.remove(KEY_LAST_BOOT_MS).remove(KEY_LAST_BOOT_MODE)
            else e.putLong(KEY_LAST_BOOT_MS, b.atMs).putString(KEY_LAST_BOOT_MODE, b.mode.name)
            e.apply()
        }

    private companion object {
        val LOCK = Any()
        const val KEY_LAST_BOOT_MS = "last_boot_ms"
        const val KEY_LAST_BOOT_MODE = "last_boot_mode"
        const val KEY_PHONE_ID = "phone_id"
        const val KEY_PC_ID = "pc_id"
        const val KEY_PC_NAME = "pc_name"
        const val KEY_SECRET = "secret_b64"
    }
}
