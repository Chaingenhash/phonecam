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
        val msg = try {
            val tok = JSONTokener(String(body, Charsets.UTF_8))
            val o = JSONObject(tok)
            if (tok.nextClean() != 0.toChar()) throw IOException("trailing data after JSON object")
            o
        } catch (e: JSONException) {
            throw IOException("bad JSON: ${e.message}", e)
        }
        if (msg.opt("t") !is String) throw IOException("message without a string \"t\"")
        return msg
    }
}
