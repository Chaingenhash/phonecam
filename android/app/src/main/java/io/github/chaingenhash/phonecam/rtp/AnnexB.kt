package io.github.chaingenhash.phonecam.rtp

object AnnexB {
    /** Splits an Annex-B access unit into NAL units, stripping 3- and 4-byte start codes. */
    fun splitNals(au: ByteArray): List<ByteArray> {
        val begins = ArrayList<Int>() // index of first byte after each start code
        val codes = ArrayList<Int>() // index of each start code's 00 00 01
        var i = 0
        while (i + 3 <= au.size) {
            if (au[i].toInt() == 0 && au[i + 1].toInt() == 0 && au[i + 2].toInt() == 1) {
                codes.add(i)
                begins.add(i + 3)
                i += 3
            } else {
                i++
            }
        }
        val nals = ArrayList<ByteArray>()
        for (k in begins.indices) {
            val begin = begins[k]
            var end = if (k + 1 < codes.size) codes[k + 1] else au.size
            // A 4-byte start code leaves one extra zero on the previous NAL.
            if (k + 1 < codes.size && end > begin && au[end - 1].toInt() == 0) end--
            if (end > begin) nals.add(au.copyOfRange(begin, end))
        }
        return nals
    }
}
