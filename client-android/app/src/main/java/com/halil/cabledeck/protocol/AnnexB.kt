package com.halil.cabledeck.protocol

import java.io.ByteArrayOutputStream

/**
 * Minimal HEVC (H.265) and H.264 (AVC) Annex-B NAL parser and keyframe parameter-set splitter.
 * Supports reading slices directly from backed [java.nio.ByteBuffer]s or [ByteArray]s.
 */
object AnnexB {
    const val HEVC_NAL_IDR_W_RADL = 19
    const val HEVC_NAL_IDR_N_LP = 20
    const val HEVC_NAL_CRA = 21
    const val HEVC_NAL_VPS = 32
    const val HEVC_NAL_SPS = 33
    const val HEVC_NAL_PPS = 34

    const val H264_NAL_IDR = 5
    const val H264_NAL_SPS = 7
    const val H264_NAL_PPS = 8

    private val START_CODE_4 = byteArrayOf(0, 0, 0, 1)

    data class NalSlice(
        val offset: Int,
        val length: Int,
        val nalType: Int
    )

    data class SplitKeyframe(
        val parameterSets: ByteArray,
        val frameData: ByteArray
    )

    fun findNalSlices(data: ByteArray, length: Int = data.size): List<NalSlice> =
        findNalSlicesWith(data, length, isH264 = false)

    fun findH264NalSlices(data: ByteArray, length: Int = data.size): List<NalSlice> =
        findNalSlicesWith(data, length, isH264 = true)

    private fun findNalSlicesWith(data: ByteArray, length: Int, isH264: Boolean): List<NalSlice> {
        val safeLen = length.coerceIn(0, data.size)
        val starts = IntArray(16)
        var count = 0
        var i = 0
        val limit = safeLen - 2
        while (i < limit) {
            if (data[i] == 0.toByte() && data[i + 1] == 0.toByte() && data[i + 2] == 1.toByte()) {
                val nalStart = i + 3
                if (count == starts.size) {
                    return findNalSlicesDynamic(data, safeLen, isH264)
                }
                starts[count++] = nalStart
                i = nalStart
            } else {
                i++
            }
        }
        if (count == 0) return emptyList()
        return buildSlices(data, safeLen, starts, count, isH264)
    }

    private fun findNalSlicesDynamic(data: ByteArray, length: Int, isH264: Boolean): List<NalSlice> {
        val starts = ArrayList<Int>(32)
        var i = 0
        val limit = length - 2
        while (i < limit) {
            if (data[i] == 0.toByte() && data[i + 1] == 0.toByte() && data[i + 2] == 1.toByte()) {
                starts.add(i + 3)
                i += 3
            } else {
                i++
            }
        }
        if (starts.isEmpty()) return emptyList()
        val arr = IntArray(starts.size) { starts[it] }
        return buildSlices(data, length, arr, arr.size, isH264)
    }

    private fun buildSlices(
        data: ByteArray,
        dataLen: Int,
        starts: IntArray,
        count: Int,
        isH264: Boolean
    ): List<NalSlice> {
        val result = ArrayList<NalSlice>(count)
        for (k in 0 until count) {
            val s = starts[k]
            var end = if (k + 1 < count) starts[k + 1] - 3 else dataLen
            while (end > s && data[end - 1] == 0.toByte()) {
                end--
            }
            val len = end - s
            if (len > 0) {
                val nalType = if (isH264) {
                    data[s].toInt() and 0x1F
                } else {
                    ((data[s].toInt() and 0xFF) ushr 1) and 0x3F
                }
                result.add(NalSlice(offset = s, length = len, nalType = nalType))
            }
        }
        return result
    }

    fun isParameterSet(nalType: Int): Boolean =
        nalType == HEVC_NAL_VPS || nalType == HEVC_NAL_SPS || nalType == HEVC_NAL_PPS

    fun isH264ParameterSet(nalType: Int): Boolean =
        nalType == H264_NAL_SPS || nalType == H264_NAL_PPS

    fun containsIdr(data: ByteArray, length: Int = data.size): Boolean =
        findNalSlices(data, length).any {
            it.nalType == HEVC_NAL_IDR_W_RADL || it.nalType == HEVC_NAL_IDR_N_LP || it.nalType == HEVC_NAL_CRA
        }

    fun containsH264Idr(data: ByteArray, length: Int = data.size): Boolean =
        findH264NalSlices(data, length).any { it.nalType == H264_NAL_IDR }

    fun splitKeyframe(data: ByteArray, length: Int = data.size): SplitKeyframe? =
        splitKeyframeInternal(data, length, isH264 = false)

    fun splitH264Keyframe(data: ByteArray, length: Int = data.size): SplitKeyframe? =
        splitKeyframeInternal(data, length, isH264 = true)

    private fun splitKeyframeInternal(data: ByteArray, length: Int, isH264: Boolean): SplitKeyframe? {
        val safeLen = length.coerceIn(0, data.size)
        val slices = if (isH264) findH264NalSlices(data, safeLen) else findNalSlices(data, safeLen)
        if (slices.isEmpty()) return null

        var seenParamsMask = 0
        val requiredParamsMask = if (isH264) 0b011 else 0b111

        val csdOut = ByteArrayOutputStream(256)
        val frameOut = ByteArrayOutputStream(safeLen)

        for (slice in slices) {
            val paramBit = if (isH264) {
                when (slice.nalType) {
                    H264_NAL_SPS -> 0b001
                    H264_NAL_PPS -> 0b010
                    else -> 0
                }
            } else {
                when (slice.nalType) {
                    HEVC_NAL_VPS -> 0b001
                    HEVC_NAL_SPS -> 0b010
                    HEVC_NAL_PPS -> 0b100
                    else -> 0
                }
            }
            if (paramBit != 0) {
                seenParamsMask = seenParamsMask or paramBit
                csdOut.write(START_CODE_4)
                csdOut.write(data, slice.offset, slice.length)
            } else {
                frameOut.write(START_CODE_4)
                frameOut.write(data, slice.offset, slice.length)
            }
        }

        if (seenParamsMask != requiredParamsMask || frameOut.size() == 0) {
            return null
        }

        return SplitKeyframe(
            parameterSets = csdOut.toByteArray(),
            frameData = frameOut.toByteArray()
        )
    }
}
