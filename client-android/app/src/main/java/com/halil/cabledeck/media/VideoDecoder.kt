package com.halil.cabledeck.media

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.Process
import android.util.Log
import android.view.Surface
import com.halil.cabledeck.protocol.AnnexB
import com.halil.cabledeck.protocol.ByteBufferPool
import com.halil.cabledeck.protocol.VideoConfig
import java.nio.ByteBuffer
import java.util.ArrayDeque

/**
 * Low-latency hardware HEVC / H.264 MediaCodec decoder backed by [ByteBufferPool].
 * Pooled packet buffers are copied straight into MediaCodec input buffers and immediately recycled,
 * eliminating per-frame heap allocation overhead at 120 Hz.
 */
class VideoDecoder(
    private val config: VideoConfig,
    private val surface: Surface,
    private val bufferPool: ByteBufferPool,
    private val avSyncClock: AvSyncClock? = null,
    private val onFirstFrameRendered: () -> Unit,
    private val onRequestKeyframe: () -> Unit,
    private val onFatalError: (Throwable) -> Unit = {}
) {
    private data class QueuedFrame(
        val buffer: ByteBuffer?,
        val byteArray: ByteArray?,
        val length: Int,
        val ptsUs: Long,
        val flags: Int
    )

    private val isH264: Boolean = config.codec.equals("h264", ignoreCase = true)
    private val mimeType: String = if (isH264) {
        MediaFormat.MIMETYPE_VIDEO_AVC
    } else {
        MediaFormat.MIMETYPE_VIDEO_HEVC
    }
    private val codecLabel: String = if (isH264) "H.264" else "HEVC"

    private val lock = Any()
    private val availableInputs = ArrayDeque<Int>()
    private val pendingFrames = ArrayDeque<QueuedFrame>()
    private val retryHandler = Handler(Looper.getMainLooper())

    private var codec: MediaCodec? = null
    private var callbackThread: HandlerThread? = null
    private var pendingRetryRunnable: Runnable? = null

    private var waitingForKeyframe: Boolean = true
    private var firstFrameNotified: Boolean = false
    private var baseTimestampUs: Long? = null
    private var lastCsd: ByteArray? = null
    private var droppedBeforeKeyframe: Long = 0
    private var recoveryPending: Boolean = false
    private var stopped: Boolean = false

    fun start() {
        synchronized(lock) {
            if (stopped) return
            startCodecLocked()
        }
    }

    private fun startCodecLocked() {
        val thread = HandlerThread("CableDeck-Video", Process.THREAD_PRIORITY_URGENT_DISPLAY).apply {
            start()
        }
        callbackThread = thread
        val handler = Handler(thread.looper)

        var mediaCodec: MediaCodec? = null
        try {
            val selected = selectHardwareDecoder(mimeType)
            val created = if (selected != null) {
                Log.i(TAG, "Using $codecLabel decoder: $selected (${config.width}x${config.height}@${config.fps})")
                MediaCodec.createByCodecName(selected)
            } else {
                MediaCodec.createDecoderByType(mimeType)
            }
            mediaCodec = created

            created.setCallback(object : MediaCodec.Callback() {
                override fun onInputBufferAvailable(mc: MediaCodec, index: Int) {
                    synchronized(lock) {
                        if (stopped || mc !== codec) return
                        availableInputs.addLast(index)
                        drainInputsLocked()
                    }
                }

                override fun onOutputBufferAvailable(
                    mc: MediaCodec,
                    index: Int,
                    info: MediaCodec.BufferInfo
                ) {
                    val notifyFirst: Boolean
                    val renderedHostTsUs: Long?
                    synchronized(lock) {
                        if (stopped || mc !== codec) return
                        val render = info.size > 0
                        try {
                            mc.releaseOutputBuffer(index, render)
                        } catch (_: IllegalStateException) {
                            return
                        }
                        renderedHostTsUs = if (render) {
                            baseTimestampUs?.let { base -> info.presentationTimeUs + base }
                        } else {
                            null
                        }
                        notifyFirst = !firstFrameNotified && render
                        if (notifyFirst) firstFrameNotified = true
                    }
                    if (renderedHostTsUs != null) {
                        avSyncClock?.onVideoFrameRendered(renderedHostTsUs)
                    }
                    if (notifyFirst) {
                        onFirstFrameRendered()
                    }
                }

                override fun onError(mc: MediaCodec, e: MediaCodec.CodecException) {
                    Log.e(TAG, "MediaCodec error (recoverable=${e.isRecoverable}, transient=${e.isTransient})", e)
                    val shouldRequest = synchronized(lock) {
                        if (stopped || mc !== codec) {
                            false
                        } else if (e.isTransient) {
                            waitingForKeyframe = true
                            clearPendingFramesLocked()
                            true
                        } else if (e.isRecoverable) {
                            waitingForKeyframe = true
                            lastCsd = null
                            availableInputs.clear()
                            clearPendingFramesLocked()
                            try {
                                mc.flush()
                                mc.start()
                                true
                            } catch (ex: Exception) {
                                Log.e(TAG, "Codec flush failed; recreating", ex)
                                recreateCodecLocked()
                            }
                        } else {
                            waitingForKeyframe = true
                            lastCsd = null
                            availableInputs.clear()
                            clearPendingFramesLocked()
                            recreateCodecLocked()
                        }
                    }
                    if (shouldRequest) onRequestKeyframe()
                }

                override fun onOutputFormatChanged(mc: MediaCodec, format: MediaFormat) {
                    Log.i(TAG, "Video output format changed: $format")
                }
            }, handler)

            configureCodecWithFallback(created)
            created.start()
            codec = created
        } catch (t: Throwable) {
            try {
                mediaCodec?.release()
            } catch (_: Exception) {
            }
            if (callbackThread === thread) callbackThread = null
            thread.quitSafely()
            throw t
        }
    }

    private fun isLowLatencySupported(mediaCodec: MediaCodec): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return false
        return try {
            mediaCodec.codecInfo
                .getCapabilitiesForType(mimeType)
                .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
        } catch (_: Exception) {
            false
        }
    }

    private fun configureCodecWithFallback(mediaCodec: MediaCodec) {
        val supportsLowLatency = isLowLatencySupported(mediaCodec)
        val maxInputSize = maxOf(config.width * config.height, 2 * 1024 * 1024)

        val candidates = listOf(
            MediaFormat.createVideoFormat(mimeType, config.width, config.height).apply {
                if (supportsLowLatency) setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                setInteger(MediaFormat.KEY_PRIORITY, 0)
                setInteger(MediaFormat.KEY_FRAME_RATE, config.fps.coerceAtLeast(1))
                setInteger(MediaFormat.KEY_OPERATING_RATE, maxOf(config.fps, 120))
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, maxInputSize)
            },
            MediaFormat.createVideoFormat(mimeType, config.width, config.height).apply {
                if (supportsLowLatency) setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                setInteger(MediaFormat.KEY_PRIORITY, 0)
            },
            MediaFormat.createVideoFormat(mimeType, config.width, config.height).apply {
                setInteger(MediaFormat.KEY_PRIORITY, 0)
            },
            MediaFormat.createVideoFormat(mimeType, config.width, config.height)
        )

        var lastError: Exception? = null
        for (fmt in candidates) {
            try {
                mediaCodec.configure(fmt, surface, null, 0)
                return
            } catch (e: Exception) {
                lastError = e
            }
        }
        throw lastError ?: IllegalStateException("Failed to configure $codecLabel decoder")
    }

    private fun recreateCodecLocked(): Boolean {
        cancelPendingRetryLocked()

        val oldCodec = codec
        codec = null
        try { oldCodec?.stop() } catch (_: Exception) {}
        try { oldCodec?.release() } catch (_: Exception) {}
        val oldThread = callbackThread
        callbackThread = null
        oldThread?.quitSafely()

        availableInputs.clear()
        clearPendingFramesLocked()
        lastCsd = null
        waitingForKeyframe = true

        if (stopped || !surface.isValid) {
            recoveryPending = false
            return false
        }

        return try {
            startCodecLocked()
            recoveryPending = false
            true
        } catch (e: Throwable) {
            Log.e(TAG, "Failed to recreate $codecLabel decoder; scheduling retry", e)
            recoveryPending = true
            scheduleRecoveryRetryLocked(0)
            false
        }
    }

    private fun scheduleRecoveryRetryLocked(attemptIndex: Int) {
        cancelPendingRetryLocked()
        if (stopped || !surface.isValid) {
            recoveryPending = false
            return
        }
        val delayMs = RETRY_BACKOFF_MS[attemptIndex]
        val runnable = Runnable { attemptCodecRecovery(attemptIndex) }
        pendingRetryRunnable = runnable
        retryHandler.postDelayed(runnable, delayMs)
    }

    private fun attemptCodecRecovery(attemptIndex: Int) {
        var recovered = false
        var fatalError: Throwable? = null
        synchronized(lock) {
            pendingRetryRunnable = null
            if (stopped || codec != null || !surface.isValid) {
                recoveryPending = false
                return
            }
            availableInputs.clear()
            clearPendingFramesLocked()
            lastCsd = null
            waitingForKeyframe = true

            try {
                startCodecLocked()
                recoveryPending = false
                recovered = true
            } catch (e: Throwable) {
                val next = attemptIndex + 1
                if (next < RETRY_BACKOFF_MS.size) {
                    scheduleRecoveryRetryLocked(next)
                } else {
                    recoveryPending = false
                    fatalError = e
                }
            }
        }
        if (recovered) {
            onRequestKeyframe()
        } else if (fatalError != null) {
            onFatalError(fatalError!!)
        }
    }

    private fun cancelPendingRetryLocked() {
        pendingRetryRunnable?.let {
            pendingRetryRunnable = null
            retryHandler.removeCallbacks(it)
        }
    }

    /**
     * Takes ownership of [pooledBuffer] (position=0, limit=[length]) and recycles it to [bufferPool]
     * as soon as the frame is queued into MediaCodec or discarded.
     */
    fun submitPacket(pooledBuffer: ByteBuffer, length: Int, timestampUs: Long, isKeyframe: Boolean) {
        if (length <= 0) {
            bufferPool.release(pooledBuffer)
            return
        }

        var requestKeyframe = false
        var shouldReleaseCallerBuf = false

        synchronized(lock) {
            if (stopped || codec == null) {
                if (recoveryPending) waitingForKeyframe = true
                shouldReleaseCallerBuf = true
            } else if (waitingForKeyframe && !isKeyframe) {
                droppedBeforeKeyframe++
                shouldReleaseCallerBuf = true
            } else {
                if (waitingForKeyframe) {
                    waitingForKeyframe = false
                    droppedBeforeKeyframe = 0
                }
                if (baseTimestampUs == null) baseTimestampUs = timestampUs
                val ptsUs = (timestampUs - baseTimestampUs!!).coerceAtLeast(0L)

                if (pendingFrames.size >= MAX_PENDING_FRAMES) {
                    if (isKeyframe) {
                        clearPendingFramesLocked()
                    } else {
                        clearPendingFramesLocked()
                        waitingForKeyframe = true
                        requestKeyframe = true
                        shouldReleaseCallerBuf = true
                    }
                }

                if (!requestKeyframe) {
                    if (isKeyframe) {
                        val backing = pooledBuffer.array()
                        val split = if (isH264) {
                            AnnexB.splitH264Keyframe(backing, length)
                        } else {
                            AnnexB.splitKeyframe(backing, length)
                        }
                        if (split != null) {
                            shouldReleaseCallerBuf = true
                            if (lastCsd == null || !lastCsd!!.contentEquals(split.parameterSets)) {
                                lastCsd = split.parameterSets
                                pendingFrames.addLast(
                                    QueuedFrame(
                                        buffer = null,
                                        byteArray = split.parameterSets,
                                        length = split.parameterSets.size,
                                        ptsUs = 0L,
                                        flags = MediaCodec.BUFFER_FLAG_CODEC_CONFIG
                                    )
                                )
                            }
                            pendingFrames.addLast(
                                QueuedFrame(
                                    buffer = null,
                                    byteArray = split.frameData,
                                    length = split.frameData.size,
                                    ptsUs = ptsUs,
                                    flags = MediaCodec.BUFFER_FLAG_KEY_FRAME
                                )
                            )
                        } else {
                            pendingFrames.addLast(
                                QueuedFrame(
                                    buffer = pooledBuffer,
                                    byteArray = null,
                                    length = length,
                                    ptsUs = ptsUs,
                                    flags = MediaCodec.BUFFER_FLAG_KEY_FRAME
                                )
                            )
                        }
                    } else {
                        pendingFrames.addLast(
                            QueuedFrame(
                                buffer = pooledBuffer,
                                byteArray = null,
                                length = length,
                                ptsUs = ptsUs,
                                flags = 0
                            )
                        )
                    }
                    drainInputsLocked()
                }
            }
        }

        if (shouldReleaseCallerBuf) {
            bufferPool.release(pooledBuffer)
        }
        if (requestKeyframe) {
            onRequestKeyframe()
        }
    }

    private fun drainInputsLocked() {
        val mc = codec ?: return
        while (!stopped && availableInputs.isNotEmpty() && pendingFrames.isNotEmpty()) {
            val index = availableInputs.removeFirst()
            val frame = pendingFrames.removeFirst()
            try {
                val inputBuffer = mc.getInputBuffer(index)
                if (inputBuffer == null) {
                    mc.queueInputBuffer(index, 0, 0, 0L, 0)
                    continue
                }
                if (inputBuffer.capacity() < frame.length) {
                    mc.queueInputBuffer(index, 0, 0, 0L, 0)
                    clearPendingFramesLocked()
                    waitingForKeyframe = true
                    onRequestKeyframe()
                    return
                }
                inputBuffer.clear()
                if (frame.buffer != null) {
                    frame.buffer.position(0)
                    frame.buffer.limit(frame.length)
                    inputBuffer.put(frame.buffer)
                } else if (frame.byteArray != null) {
                    inputBuffer.put(frame.byteArray, 0, frame.length)
                }
                mc.queueInputBuffer(index, 0, frame.length, frame.ptsUs, frame.flags)
            } catch (e: IllegalStateException) {
                Log.w(TAG, "queueInputBuffer failed: ${e.message}")
                return
            } finally {
                bufferPool.release(frame.buffer)
            }
        }
    }

    private fun clearPendingFramesLocked() {
        while (pendingFrames.isNotEmpty()) {
            val frame = pendingFrames.removeFirst()
            bufferPool.release(frame.buffer)
        }
    }

    fun release() {
        val mc: MediaCodec?
        val thread: HandlerThread?
        synchronized(lock) {
            if (stopped) return
            stopped = true
            recoveryPending = false
            cancelPendingRetryLocked()
            availableInputs.clear()
            clearPendingFramesLocked()
            mc = codec
            codec = null
            thread = callbackThread
            callbackThread = null
        }
        try { mc?.stop() } catch (_: Exception) {}
        try { mc?.release() } catch (_: Exception) {}
        thread?.quitSafely()
    }

    companion object {
        private const val TAG = "CableDeckVideo"
        private const val MAX_PENDING_FRAMES = 10
        private val RETRY_BACKOFF_MS = longArrayOf(100L, 300L, 1_000L)

        private fun selectHardwareDecoder(mimeType: String): String? {
            val codecList = MediaCodecList(MediaCodecList.REGULAR_CODECS)
            var fallbackHardware: String? = null
            for (info in codecList.codecInfos) {
                if (info.isEncoder) continue
                if (info.supportedTypes.none { it.equals(mimeType, ignoreCase = true) }) continue
                if (!info.isHardwareAccelerated || info.isSoftwareOnly) continue
                val caps = try {
                    info.getCapabilitiesForType(mimeType)
                } catch (_: Exception) {
                    null
                }
                if (caps?.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency) == true) {
                    return info.name
                }
                if (fallbackHardware == null) fallbackHardware = info.name
            }
            return fallbackHardware
        }
    }
}
