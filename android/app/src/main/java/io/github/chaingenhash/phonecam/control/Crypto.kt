package io.github.chaingenhash.phonecam.control

import java.security.MessageDigest
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/** Lowercase hex out; either case in. */
object Hex {
    private const val DIGITS = "0123456789abcdef"

    fun encode(b: ByteArray): String {
        val sb = StringBuilder(b.size * 2)
        for (x in b) {
            val v = x.toInt() and 0xff
            sb.append(DIGITS[v ushr 4]).append(DIGITS[v and 0xf])
        }
        return sb.toString()
    }

    fun decodeOrNull(s: String): ByteArray? {
        if (s.length % 2 != 0) return null
        val out = ByteArray(s.length / 2)
        for (i in out.indices) {
            val hi = nibble(s[2 * i])
            val lo = nibble(s[2 * i + 1])
            if (hi < 0 || lo < 0) return null
            out[i] = ((hi shl 4) or lo).toByte()
        }
        return out
    }

    /** ASCII hex only (Character.digit would also accept e.g. fullwidth digits). */
    private fun nibble(c: Char): Int = when (c) {
        in '0'..'9' -> c - '0'
        in 'a'..'f' -> c - 'a' + 10
        in 'A'..'F' -> c - 'A' + 10
        else -> -1
    }

    /** Exactly 32 bytes (64 hex digits), else null. */
    fun decode32OrNull(s: String): ByteArray? = decodeOrNull(s)?.takeIf { it.size == 32 }

    fun decode(s: String): ByteArray = decodeOrNull(s) ?: throw IllegalArgumentException("bad hex")
}

/**
 * Pairing and auth crypto of control protocol v1 (see
 * docs/test-vectors/pairing-v1.json and receiver/src/control/crypto.rs).
 * Labels are ASCII; '‖' is plain concatenation of raw bytes.
 */
object Crypto {
    private const val COMMIT_LABEL = "phonecam-v1 commit"
    private const val PAIR_LABEL = "phonecam-v1 pair"
    private const val AUTH_PC_LABEL = "phonecam-v1 auth-pc"
    private const val AUTH_PHONE_LABEL = "phonecam-v1 auth-phone"

    private fun ascii(s: String) = s.toByteArray(Charsets.US_ASCII)

    fun hmac(key: ByteArray, vararg parts: ByteArray): ByteArray {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(key, "HmacSHA256"))
        for (p in parts) mac.update(p)
        return mac.doFinal()
    }

    fun sha256(vararg parts: ByteArray): ByteArray {
        val md = MessageDigest.getInstance("SHA-256")
        for (p in parts) md.update(p)
        return md.digest()
    }

    /** HMAC-SHA256(secret, "phonecam-v1 auth-pc" ‖ nonce ‖ pcNonce). */
    fun authMacPc(secret: ByteArray, nonce: ByteArray, pcNonce: ByteArray): ByteArray =
        hmac(secret, ascii(AUTH_PC_LABEL), nonce, pcNonce)

    /** HMAC-SHA256(secret, "phonecam-v1 auth-phone" ‖ pcNonce ‖ nonce). */
    fun authMacPhone(secret: ByteArray, nonce: ByteArray, pcNonce: ByteArray): ByteArray =
        hmac(secret, ascii(AUTH_PHONE_LABEL), pcNonce, nonce)

    /** SHA-256("phonecam-v1 commit" ‖ pcPub). */
    fun commit(pcPub: ByteArray): ByteArray = sha256(ascii(COMMIT_LABEL), pcPub)

    /**
     * HKDF-SHA256(ikm = shared, salt = nonce, info = "phonecam-v1 pair" ‖ pcPub ‖ phonePub),
     * 64 bytes → (secret, confirmKey).
     */
    fun derivePairKeys(
        shared: ByteArray,
        nonce: ByteArray,
        pcPub: ByteArray,
        phonePub: ByteArray,
    ): Pair<ByteArray, ByteArray> {
        val info = ascii(PAIR_LABEL) + pcPub + phonePub
        val prk = hmac(nonce, shared) // extract
        val t1 = hmac(prk, info, byteArrayOf(1)) // expand, 2 blocks of 32
        val t2 = hmac(prk, t1, info, byteArrayOf(2))
        return t1 to t2
    }

    /** u32_be(HMAC-SHA256(confirmKey, "code")[0..4]) mod 1_000_000, 6 digits. */
    fun pairCode(confirmKey: ByteArray): String {
        val m = hmac(confirmKey, ascii("code"))
        var u32 = 0L
        for (i in 0 until 4) u32 = (u32 shl 8) or (m[i].toLong() and 0xff)
        return (u32 % 1_000_000).toString().padStart(6, '0')
    }

    /** HMAC-SHA256(confirmKey, label), label "pc-confirm" or "phone-confirm". */
    fun confirmMac(confirmKey: ByteArray, label: String): ByteArray = hmac(confirmKey, ascii(label))

    /** Constant-time comparison for MACs and commits. */
    fun eq(a: ByteArray, b: ByteArray): Boolean = MessageDigest.isEqual(a, b)
}
