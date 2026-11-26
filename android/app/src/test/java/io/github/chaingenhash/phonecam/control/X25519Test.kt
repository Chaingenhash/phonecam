package io.github.chaingenhash.phonecam.control

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

class X25519Test {
    @Test
    fun rfc7748() {
        val alice = Vectors.rfcBytes("alice_priv")
        val bob = Vectors.rfcBytes("bob_priv")
        assertEquals(Vectors.rfc.getString("alice_pub"), Hex.encode(X25519.publicKey(alice)))
        assertEquals(Vectors.rfc.getString("bob_pub"), Hex.encode(X25519.publicKey(bob)))
        val shared = Vectors.rfc.getString("shared")
        assertEquals(shared, Hex.encode(X25519.shared(alice, Vectors.rfcBytes("bob_pub"))))
        assertEquals(shared, Hex.encode(X25519.shared(bob, Vectors.rfcBytes("alice_pub"))))
    }

    @Test
    fun rfc7748IteratedOnce() {
        // RFC 7748 §5.2: k = u = 9, one iteration.
        val nine = ByteArray(32).also { it[0] = 9 }
        assertEquals(
            "422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079",
            Hex.encode(X25519.shared(nine, nine)),
        )
    }

    @Test
    fun pairingVectorKeys() {
        val pcPriv = Vectors.inBytes("pc_priv")
        val phonePriv = Vectors.inBytes("phone_priv")
        assertArrayEquals(Vectors.exBytes("pc_pub"), X25519.publicKey(pcPriv))
        assertArrayEquals(Vectors.exBytes("phone_pub"), X25519.publicKey(phonePriv))
        assertArrayEquals(Vectors.exBytes("shared"), X25519.shared(pcPriv, Vectors.exBytes("phone_pub")))
        assertArrayEquals(Vectors.exBytes("shared"), X25519.shared(phonePriv, Vectors.exBytes("pc_pub")))
    }

    @Test
    fun lowOrderPointGivesAllZeroShared() {
        val shared = X25519.shared(Vectors.inBytes("phone_priv"), ByteArray(32))
        assertArrayEquals(ByteArray(32), shared)
    }

    @Test(expected = IllegalArgumentException::class)
    fun wrongKeyLengthRejected() {
        X25519.publicKey(ByteArray(31))
    }
}
