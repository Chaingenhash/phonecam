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
    fun rfc7748Section52() {
        // Second u has its top bit set: it must be masked, not rejected.
        assertEquals(
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552",
            Hex.encode(X25519.shared(
                Hex.decode("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"),
                Hex.decode("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c"),
            )),
        )
        assertEquals(
            "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957",
            Hex.encode(X25519.shared(
                Hex.decode("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d"),
                Hex.decode("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493"),
            )),
        )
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
