package io.github.chaingenhash.phonecam.control

import org.json.JSONObject

/** `docs/test-vectors/pairing-v1.json`, loaded from the unit-test classpath. */
object Vectors {
    val root: JSONObject by lazy {
        val stream = Vectors::class.java.classLoader!!.getResourceAsStream("pairing-v1.json")
            ?: error("pairing-v1.json not on the test classpath")
        JSONObject(stream.bufferedReader(Charsets.UTF_8).use { it.readText() })
    }
    val rfc: JSONObject get() = root.getJSONObject("rfc7748")
    val inputs: JSONObject get() = root.getJSONObject("pairing").getJSONObject("inputs")
    val expected: JSONObject get() = root.getJSONObject("pairing").getJSONObject("expected")

    fun rfcBytes(k: String) = Hex.decode(rfc.getString(k))
    fun inBytes(k: String) = Hex.decode(inputs.getString(k))
    fun exBytes(k: String) = Hex.decode(expected.getString(k))
    fun ex(k: String): String = expected.getString(k)
}
