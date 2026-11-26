package io.github.chaingenhash.phonecam.control

import org.json.JSONException
import org.json.JSONObject
import org.json.JSONTokener
import java.io.DataInputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream

/**
 * Control protocol v1 framing: 4-byte big-endian length + UTF-8 JSON object,
 * at most [MAX_FRAME] bytes of body. Every message carries a string `"t"`.
 * Any violation is an [IOException]; the caller closes the connection.
 */
object Proto {
    const val MAX_FRAME = 65536

    /**
     * Most `{`/`[` characters accepted in one frame, counted everywhere,
     * including inside strings and comments. Android's org.json parses
     * recursively with no depth limit, so a 64 KiB frame of `[[[[...` would
     * overflow the stack (an Error, which kills the process). The total count is
     * a sound upper bound on parser depth whatever lenient syntax that parser
     * accepts (comments, single quotes, unquoted literals). A depth count that
     * tracks quoting, or a net count that subtracts `]`/`}`, is not: closers or
     * quotes inside strings/comments can hide real nesting. 128 leaves headroom
     * for a legitimate `pair_start` whose pc_name (a hostname, at most 64 bytes)
     * is all brackets; nested 128 deep the parser is still far from the stack limit.
     */
    const val MAX_OPEN_BRACKETS = 128

    fun write(out: OutputStream, msg: JSONObject) {
        val body = msg.toString().toByteArray(Charsets.UTF_8)
        if (body.size > MAX_FRAME) throw IOException("frame too large: ${body.size}")
        val n = body.size
        val buf = ByteArray(4 + n)
        buf[0] = (n ushr 24).toByte()
        buf[1] = (n ushr 16).toByte()
        buf[2] = (n ushr 8).toByte()
        buf[3] = n.toByte()
        body.copyInto(buf, 4)
        out.write(buf)
        out.flush()
    }

    fun read(inp: InputStream): JSONObject {
        val din = DataInputStream(inp)
        val len = din.readInt().toLong() and 0xffffffffL // EOFException on a short read
        if (len > MAX_FRAME) throw IOException("frame too large: $len")
        val body = ByteArray(len.toInt())
        din.readFully(body)
        val text = String(body, Charsets.UTF_8)
        if (openBrackets(text) > MAX_OPEN_BRACKETS) throw IOException("more than $MAX_OPEN_BRACKETS '{'/'[' in frame")
        val msg = try {
            val tok = JSONTokener(text)
            val o = JSONObject(tok)
            if (tok.nextClean() != 0.toChar()) throw IOException("trailing data after JSON object")
            o
        } catch (e: JSONException) {
            throw IOException("bad JSON: ${e.message}", e)
        } catch (e: StackOverflowError) {
            throw IOException("JSON too deeply nested", e) // belt and braces for the scan above
        }
        if (msg.opt("t") !is String) throw IOException("message without a string \"t\"")
        return msg
    }

    /** Number of `{` and `[` characters in [text], quoting ignored on purpose. */
    internal fun openBrackets(text: String): Int = text.count { it == '{' || it == '[' }
}
