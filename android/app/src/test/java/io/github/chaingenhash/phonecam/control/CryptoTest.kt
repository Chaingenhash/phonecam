package io.github.chaingenhash.phonecam.control

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CryptoTest {
    @Test
    fun matchesSharedVectors() {
        val pcPub = X25519.publicKey(Vectors.inBytes("pc_priv"))
        val phonePub = X25519.publicKey(Vectors.inBytes("phone_priv"))
        assertArrayEquals(Vectors.exBytes("pc_pub"), pcPub)
        assertArrayEquals(Vectors.exBytes("phone_pub"), phonePub)
        val shared = X25519.shared(Vectors.inBytes("phone_priv"), pcPub)
        assertArrayEquals(Vectors.exBytes("shared"), shared)
        assertArrayEquals(Vectors.exBytes("commit"), Crypto.commit(pcPub))

        val nonce = Vectors.inBytes("nonce")
        val (secret, confirmKey) = Crypto.derivePairKeys(shared, nonce, pcPub, phonePub)
        assertArrayEquals(Vectors.exBytes("secret"), secret)
        assertArrayEquals(Vectors.exBytes("confirm_key"), confirmKey)
        assertEquals(Vectors.ex("code"), Crypto.pairCode(confirmKey))
        assertArrayEquals(Vectors.exBytes("pc_confirm"), Crypto.confirmMac(confirmKey, "pc-confirm"))
        assertArrayEquals(Vectors.exBytes("phone_confirm"), Crypto.confirmMac(confirmKey, "phone-confirm"))

        val pcNonce = Vectors.inBytes("pc_nonce")
        assertArrayEquals(Vectors.exBytes("mac_pc"), Crypto.authMacPc(secret, nonce, pcNonce))
        assertArrayEquals(Vectors.exBytes("mac_phone"), Crypto.authMacPhone(secret, nonce, pcNonce))
    }

    @Test
    fun pairCodeReadsUnsignedAndZeroPads() {
        // Search confirm keys until the first HMAC byte has its top bit set (a
        // signed Int read would go negative) and until the code needs padding.
        var sawHighBit = false
        var sawPadding = false
        for (i in 0 until 2000) {
            val key = ByteArray(32).also { it[0] = (i and 0xff).toByte(); it[1] = (i shr 8).toByte() }
            val mac = Crypto.confirmMac(key, "code")
            val u32 = ((mac[0].toLong() and 0xff) shl 24) or ((mac[1].toLong() and 0xff) shl 16) or
                ((mac[2].toLong() and 0xff) shl 8) or (mac[3].toLong() and 0xff)
            val want = (u32 % 1_000_000).toString().padStart(6, '0')
            val code = Crypto.pairCode(key)
            assertEquals(want, code)
            assertEquals(6, code.length)
            if (mac[0] < 0) sawHighBit = true
            if (code.startsWith("0")) sawPadding = true
        }
        assertTrue(sawHighBit && sawPadding)
    }

    @Test
    fun eqIsExact() {
        assertTrue(Crypto.eq(byteArrayOf(1, 2), byteArrayOf(1, 2)))
        assertFalse(Crypto.eq(byteArrayOf(1, 2), byteArrayOf(1, 3)))
        assertFalse(Crypto.eq(byteArrayOf(1, 2), byteArrayOf(1, 2, 3)))
    }

    @Test
    fun hexDecodesEitherCaseEncodesLower() {
        assertArrayEquals(byteArrayOf(0xab.toByte(), 0x0f), Hex.decode("AB0f"))
        assertEquals("ab0f", Hex.encode(byteArrayOf(0xab.toByte(), 0x0f)))
        assertEquals(null, Hex.decodeOrNull("abc"))
        assertEquals(null, Hex.decodeOrNull("zz"))
        assertEquals(null, Hex.decodeOrNull("\uff11\uff12")) // fullwidth digits are not hex
        assertEquals(null, Hex.decode32OrNull("ab"))
    }
}
