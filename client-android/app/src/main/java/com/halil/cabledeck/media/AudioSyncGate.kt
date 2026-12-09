package com.halil.cabledeck.media

import kotlin.math.roundToLong

class AudioSyncGate(
    private val dropThresholdUs: Long = SKEW_DROP_THRESHOLD_US,
    private val resumeThresholdUs: Long = SKEW_RESUME_THRESHOLD_US,
    private val minBacklogUs: Long = MIN_BACKLOG_FOR_SYNC_DROP_US,
    private val ewmaAlpha: Double = EWMA_ALPHA
) {
    private var skewEwmaUs: Double = 0.0
    private var dropping: Boolean = false

    val smoothedSkewUs: Long
        get() = skewEwmaUs.roundToLong()

    val isDropping: Boolean
        get() = dropping

    fun shouldDrop(rawSkewUs: Long, bufferedAudioUs: Long): Boolean {
        skewEwmaUs += (rawSkewUs.toDouble() - skewEwmaUs) * ewmaAlpha
        val smoothedUs = skewEwmaUs.roundToLong()
        val canDrainBacklog = bufferedAudioUs > minBacklogUs

        if (dropping) {
            if (rawSkewUs < resumeThresholdUs || !canDrainBacklog) {
                dropping = false
                skewEwmaUs = minOf(rawSkewUs, resumeThresholdUs).toDouble()
                return false
            }
            return true
        }

        if (smoothedUs > dropThresholdUs && canDrainBacklog) {
            dropping = true
            return true
        }
        return false
    }

    fun reset() {
        skewEwmaUs = 0.0
        dropping = false
    }

    companion object {
        const val SKEW_DROP_THRESHOLD_US = 80_000L
        const val SKEW_RESUME_THRESHOLD_US = 40_000L
        const val MIN_BACKLOG_FOR_SYNC_DROP_US = 40_000L
        const val EWMA_ALPHA = 0.125
    }
}
