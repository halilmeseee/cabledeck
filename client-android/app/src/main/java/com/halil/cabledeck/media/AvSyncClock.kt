package com.halil.cabledeck.media

import android.os.SystemClock
import kotlin.math.roundToLong

class AvSyncClock(
    private val nowUs: () -> Long = { SystemClock.elapsedRealtimeNanos() / 1_000L }
) {
    private val lock = Any()

    private var minRttUs: Long = Long.MAX_VALUE
    private var offsetBaseUs: Long = 0L
    private var offsetDeltaEwma: Double = 0.0
    private var videoLatencyEwma: Double = 0.0
    private var hasVideoSample: Boolean = false
    private var windowFrames: Int = 0
    private var windowSumUs: Long = 0L
    private var windowMaxUs: Long = 0L

    @Volatile private var _hasOffset: Boolean = false
    @Volatile private var _rttUs: Long = 0L
    @Volatile private var _offsetUs: Long = 0L
    @Volatile private var _videoLatencyUs: Long = 0L
    @Volatile private var _lastSkewUs: Long = 0L

    val hasOffset: Boolean get() = _hasOffset
    val rttUs: Long get() = _rttUs
    val offsetUs: Long get() = _offsetUs
    val videoLatencyUs: Long get() = _videoLatencyUs
    val lastSkewUs: Long get() = _lastSkewUs

    fun updateLinkStats(rttUs: Long, offsetUs: Long) {
        val safeRtt = rttUs.coerceAtLeast(0L)
        synchronized(lock) {
            _rttUs = safeRtt
            if (!_hasOffset) {
                minRttUs = safeRtt
                offsetBaseUs = offsetUs
                offsetDeltaEwma = 0.0
                _offsetUs = offsetUs
                _hasOffset = true
                return
            }

            if (safeRtt < minRttUs) {
                minRttUs = safeRtt
            }

            val threshold = if (minRttUs > (Long.MAX_VALUE - OUTLIER_MARGIN_US) / OUTLIER_RTT_MULTIPLIER) {
                Long.MAX_VALUE
            } else {
                OUTLIER_RTT_MULTIPLIER * minRttUs + OUTLIER_MARGIN_US
            }
            if (safeRtt > threshold) return

            val delta = (offsetUs - offsetBaseUs).toDouble()
            offsetDeltaEwma += (delta - offsetDeltaEwma) * EWMA_ALPHA
            _offsetUs = offsetBaseUs + offsetDeltaEwma.roundToLong()
        }
    }

    fun hostToLocalUs(hostUs: Long): Long = hostUs - _offsetUs

    fun onVideoFrameRendered(hostTsUs: Long) {
        val nowLocal = nowUs()
        synchronized(lock) {
            if (!_hasOffset) return
            val sampleLatencyUs = nowLocal - (hostTsUs - _offsetUs)
            windowFrames++
            windowSumUs += sampleLatencyUs
            windowMaxUs = maxOf(windowMaxUs, sampleLatencyUs)
            if (!hasVideoSample) {
                videoLatencyEwma = sampleLatencyUs.toDouble()
                _videoLatencyUs = sampleLatencyUs
                hasVideoSample = true
            } else {
                videoLatencyEwma += (sampleLatencyUs.toDouble() - videoLatencyEwma) * EWMA_ALPHA
                _videoLatencyUs = videoLatencyEwma.roundToLong()
            }
        }
    }

    /** Decoded frames since the last call, with their average and worst latency. */
    data class VideoWindow(val frames: Int, val averageUs: Long, val maxUs: Long)

    fun takeVideoWindow(): VideoWindow = synchronized(lock) {
        val w = VideoWindow(windowFrames, if (windowFrames > 0) windowSumUs / windowFrames else 0L, windowMaxUs)
        windowFrames = 0
        windowSumUs = 0L
        windowMaxUs = 0L
        w
    }

    fun audioSkewUs(hostTsUs: Long, bufferedAudioUs: Long): Long {
        val nowLocal = nowUs()
        synchronized(lock) {
            if (!_hasOffset || !hasVideoSample) {
                _lastSkewUs = 0L
                return 0L
            }
            val audioLatencyUs = (nowLocal + bufferedAudioUs) - (hostTsUs - _offsetUs)
            val skewUs = audioLatencyUs - _videoLatencyUs
            _lastSkewUs = skewUs
            return skewUs
        }
    }

    fun reset() {
        synchronized(lock) {
            minRttUs = Long.MAX_VALUE
            offsetBaseUs = 0L
            offsetDeltaEwma = 0.0
            videoLatencyEwma = 0.0
            hasVideoSample = false
            windowFrames = 0
            windowSumUs = 0L
            windowMaxUs = 0L
            _hasOffset = false
            _rttUs = 0L
            _offsetUs = 0L
            _videoLatencyUs = 0L
            _lastSkewUs = 0L
        }
    }

    companion object {
        private const val EWMA_ALPHA = 0.125
        private const val OUTLIER_RTT_MULTIPLIER = 3L
        private const val OUTLIER_MARGIN_US = 2_000L
    }
}
