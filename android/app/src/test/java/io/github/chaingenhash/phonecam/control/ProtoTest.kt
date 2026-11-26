package io.github.chaingenhash.phonecam.control

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.IOException

class ProtoTest {
    private fun frame(body: ByteArray, len: Int = body.size): ByteArray =
        byteArrayOf((len ushr 24).toByte(), (len ushr 16).toByte(), (len ushr 8).toByte(), len.toByte()) + body

    @Test
    fun roundtrip() {
        val out = ByteArrayOutputStream()
        val msg = JSONObject().put("t", "hello").put("v", 1).put("name", "Réé").put("paired", true)
        Proto.write(out, msg)
        Proto.write(out, JSONObject().put("t", "ping").put("pc_us", 1_700_000_000_000_000L))
        val inp = ByteArrayInputStream(out.toByteArray())
        val a = Proto.read(inp)
        assertEquals("hello", a.getString("t"))
        assertEquals("Réé", a.getString("name"))
        assertEquals(true, a.getBoolean("paired"))
        assertEquals(1_700_000_000_000_000L, Proto.read(inp).getLong("pc_us"))
    }

    @Test
    fun lengthIsBigEndianUtf8Bytes() {
        val out = ByteArrayOutputStream()
        Proto.write(out, JSONObject().put("t", "é"))
        val bytes = out.toByteArray()
        val body = """{"t":"é"}""".toByteArray(Charsets.UTF_8)
        assertEquals(body.size, bytes.size - 4)
        assertEquals(listOf<Byte>(0, 0, 0, body.size.toByte()), bytes.take(4))
    }

    @Test
    fun readsAFrameWrittenByThePc() {
        // Byte layout as receiver/src/control/proto.rs writes it.
        val body = """{"t":"start","width":1280,"height":720,"fps":30,"bitrate":4000000,"udp_port":5004}"""
            .toByteArray(Charsets.UTF_8)
        val m = Proto.read(ByteArrayInputStream(frame(body)))
        assertEquals(5004, m.getInt("udp_port"))
    }

    @Test
    fun oversizeRejected() {
        val big = JSONObject().put("t", "x").put("pad", "a".repeat(Proto.MAX_FRAME))
        assertThrows(IOException::class.java) { Proto.write(ByteArrayOutputStream(), big) }
        // Declared length over the limit: rejected before reading the body.
        assertThrows(IOException::class.java) {
            Proto.read(ByteArrayInputStream(frame(ByteArray(0), Proto.MAX_FRAME + 1)))
        }
        // Length with the top bit set must not wrap to a negative size.
        assertThrows(IOException::class.java) {
            Proto.read(ByteArrayInputStream(frame(ByteArray(0), -1)))
        }
    }

    @Test
    fun maxFrameAccepted() {
        val prefix = """{"t":"x","p":""""
        val body = (prefix + "a".repeat(Proto.MAX_FRAME - prefix.length - 2) + "\"}").toByteArray()
        assertEquals(Proto.MAX_FRAME, body.size)
        assertEquals("x", Proto.read(ByteArrayInputStream(frame(body))).getString("t"))
    }

    @Test
    fun badJsonOrMissingTypeOrTruncationRejected() {
        for (bad in listOf("not json", "[1,2]", """{"v":1}""", """{"t":5}""", """{"t":"a"} {"t":"b"}""")) {
            assertThrows(bad, IOException::class.java) {
                Proto.read(ByteArrayInputStream(frame(bad.toByteArray())))
            }
        }
        assertThrows(IOException::class.java) {
            Proto.read(ByteArrayInputStream(frame("""{"t":"a"}""".toByteArray()).copyOf(6)))
        }
        assertThrows(IOException::class.java) { Proto.read(ByteArrayInputStream(ByteArray(0))) }
    }

    private fun readText(text: String) = Proto.read(ByteArrayInputStream(frame(text.toByteArray())))

    @Test
    fun deepNestingRejected() {
        val deep = "{\"t\":\"x\",\"a\":" + "[".repeat(20_000) + "]".repeat(20_000) + "}"
        assertThrows(IOException::class.java) { readText(deep) }
        // Rejected by our count, not by the test jar's own depth limit (Android's org.json has none).
        assertEquals(20_001, Proto.openBrackets(deep))
    }

    @Test
    fun bracketLimitIsInclusive() {
        val n = Proto.MAX_OPEN_BRACKETS - 1 // + the outer object
        assertEquals("x", readText("{\"t\":\"x\",\"a\":" + "[".repeat(n) + "]".repeat(n) + "}").getString("t"))
        assertThrows(IOException::class.java) {
            readText("{\"t\":\"x\",\"a\":" + "[".repeat(n + 1) + "]".repeat(n + 1) + "}")
        }
    }

    @Test
    fun bracketsCountEvenWhenQuotedOrCommented() {
        val n = Proto.MAX_OPEN_BRACKETS
        // Strings: brackets inside a value count too (strict but sound).
        assertThrows(IOException::class.java) { readText("{\"t\":\"x\",\"s\":\"" + "[".repeat(n) + "\"}") }
        // Bypasses of a quote-aware scanner via syntax only Android's lenient org.json accepts.
        val bypasses = listOf(
            "{\"t\":\"x\",\"a\":/*\"*/", // block comment hiding a quote
            "{\"t\":\"x\",\"a\":'\"',\"b\":", // single-quoted string containing a quote
            "{\"t\":\"x\",\"a\":\"" + "]".repeat(1000) + "\",\"b\":", // closers in a string vs. a net count
        )
        for (prefix in bypasses) {
            val text = prefix + "[".repeat(5000) + "]".repeat(5000) + "}"
            assertThrows(prefix, IOException::class.java) { readText(text) }
            assertTrue(Proto.openBrackets(text) > n)
        }
    }

    @Test
    fun hostnameFullOfBracketsStillFits() {
        val name = "[{".repeat(32) // 64 bytes, the Linux hostname maximum
        val m = readText(JSONObject().put("t", "pair_start").put("pc_id", "a").put("pc_name", name)
            .put("pc_commit", "00").toString())
        assertEquals(name, m.getString("pc_name"))
    }
}
