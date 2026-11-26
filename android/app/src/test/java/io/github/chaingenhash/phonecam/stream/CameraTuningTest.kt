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

    @Test
    fun supportedValuesPassThrough() {
        assertEquals(
            ResolvedTuning(2, 3, 4),
            resolveTuning(CameraTuning(), intArrayOf(1, 2, 0, 3), intArrayOf(0, 1, 2, 3, 4), intArrayOf(0, 6)),
        )
    }

    @Test
    fun missingCapabilitiesLeaveTemplate() {
        assertEquals(ResolvedTuning(null, null, null), resolveTuning(CameraTuning(), null, null, null))
        assertEquals(ResolvedTuning(null, 3, null), resolveTuning(CameraTuning(), intArrayOf(0, 1), intArrayOf(3), intArrayOf(0)))
    }

    @Test
    fun sharpnessClampedToRange() {
        assertEquals(2, resolveTuning(CameraTuning(sharpness = 4), null, null, intArrayOf(0, 2)).sharpness)
        assertEquals(1, resolveTuning(CameraTuning(sharpness = 0), null, null, intArrayOf(1, 6)).sharpness)
    }
}
