package io.github.chaingenhash.phonecam.control

import java.math.BigInteger

/**
 * X25519 (RFC 7748 §5) in plain Kotlin: Montgomery ladder over GF(2^255 - 19)
 * on BigInteger. Not constant-time; it runs once per pairing, on keys that are
 * thrown away afterwards, so clarity wins over speed and side-channel hardening.
 */
object X25519 {
    private val P: BigInteger = BigInteger.ONE.shiftLeft(255).subtract(BigInteger.valueOf(19))
    private val A24: BigInteger = BigInteger.valueOf(121665)
    private val TWO = BigInteger.valueOf(2)
    private val BASE = ByteArray(32).also { it[0] = 9 }

    fun publicKey(priv: ByteArray): ByteArray = shared(priv, BASE)

    /** X25519(priv, peerPub). An all-zero result means a low-order peer point. */
    fun shared(priv: ByteArray, peerPub: ByteArray): ByteArray {
        require(priv.size == 32) { "private key must be 32 bytes" }
        require(peerPub.size == 32) { "public key must be 32 bytes" }
        return encode(ladder(decodeScalar(priv), decodeU(peerPub)))
    }

    private fun decodeScalar(k: ByteArray): BigInteger {
        val c = k.copyOf()
        c[0] = (c[0].toInt() and 248).toByte()
        c[31] = ((c[31].toInt() and 127) or 64).toByte()
        return littleEndian(c)
    }

    private fun decodeU(u: ByteArray): BigInteger {
        val c = u.copyOf()
        c[31] = (c[31].toInt() and 127).toByte() // ignore the top bit
        return littleEndian(c).mod(P) // non-canonical values are reduced
    }

    private fun littleEndian(b: ByteArray): BigInteger = BigInteger(1, b.reversedArray())

    private fun encode(x: BigInteger): ByteArray {
        val be = x.mod(P).toByteArray() // big-endian, maybe with a leading sign byte
        val out = ByteArray(32)
        for (i in 0 until minOf(32, be.size)) out[i] = be[be.size - 1 - i]
        return out
    }

    private fun ladder(k: BigInteger, u: BigInteger): BigInteger {
        val x1 = u
        var x2 = BigInteger.ONE
        var z2 = BigInteger.ZERO
        var x3 = u
        var z3 = BigInteger.ONE
        var swap = 0
        for (t in 254 downTo 0) {
            val kt = if (k.testBit(t)) 1 else 0
            swap = swap xor kt
            if (swap == 1) {
                x2 = x3.also { x3 = x2 }
                z2 = z3.also { z3 = z2 }
            }
            swap = kt
            val a = x2.add(z2).mod(P)
            val aa = a.multiply(a).mod(P)
            val b = x2.subtract(z2).mod(P)
            val bb = b.multiply(b).mod(P)
            val e = aa.subtract(bb).mod(P)
            val c = x3.add(z3).mod(P)
            val d = x3.subtract(z3).mod(P)
            val da = d.multiply(a).mod(P)
            val cb = c.multiply(b).mod(P)
            x3 = da.add(cb).pow(2).mod(P)
            z3 = x1.multiply(da.subtract(cb).pow(2)).mod(P)
            x2 = aa.multiply(bb).mod(P)
            z2 = e.multiply(aa.add(A24.multiply(e))).mod(P)
        }
        if (swap == 1) {
            x2 = x3.also { x3 = x2 }
            z2 = z3.also { z3 = z2 }
        }
        // z2^(p-2) = z2^-1 (and 0 for z2 = 0, giving the all-zero output).
        return x2.multiply(z2.modPow(P.subtract(TWO), P)).mod(P)
    }
}
