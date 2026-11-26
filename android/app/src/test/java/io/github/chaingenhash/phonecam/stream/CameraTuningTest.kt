package io.github.chaingenhash.phonecam.stream

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class CameraTuningTest {
    @Test
    fun absentMeansSpikeDefaults() {
        assertEquals(CameraTuning(2, 3, 4), CameraTuning.fromJson(null))
        assertEquals(CameraTuning(2, 3, 4), CameraTuning.fromJson(JSONObject()))
    }

    @Test
    fun parsesAllValues() {
        val o = JSONObject("""{"edge":"off","noise_reduction":"hq","sharpness":0}""")
        assertEquals(CameraTuning(0, 2, 0), CameraTuning.fromJson(o))
        assertEquals(1, CameraTuning.fromJson(JSONObject("""{"edge":"fast"}""")).edgeMode)
        assertEquals(3, CameraTuning.fromJson(JSONObject("""{"noise_reduction":"minimal"}""")).noiseReductionMode)
    }

    @Test
    fun unknownCameraValuesFallBackToDefaults() {
        val o = JSONObject("""{"edge":"zsl","noise_reduction":7,"sharpness":9,"future_key":true}""")
        val warnings = mutableListOf<String>()
        assertEquals(CameraTuning(), CameraTuning.fromJson(o) { warnings += it })
        assertEquals(3, warnings.size)
        assertEquals(CameraTuning(), CameraTuning.fromJson(JSONObject("""{"sharpness":"high","edge":null}""")))
    }
}
